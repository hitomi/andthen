import SwiftUI
import XCTest
@testable import AndThen

@MainActor private final class RejectFirstWrite: PasteboardAccess {
    let board: SystemPasteboard
    init(_ board: NSPasteboard) { self.board = SystemPasteboard(board) }
    var attempts = 0
    var count: Int { board.count }
    var sourceMarker: String? { nil }
    var denied: Bool { false }
    func read() throws -> PasteContent { try board.read() }
    func write(_ content: PasteContent) throws {
        attempts += 1
        if attempts == 1 { throw InputFailure.clipboard }
        try board.write(content)
    }
}

extension WorkspaceTests {
    private func selectMarkedCrop(_ owner: CaptureController) throws -> MarkupCanvas {
        let screen = CaptureScreen(id: 17, frame: CGRect(x: -320, y: 40, width: 320, height: 240), scale: 1)
        let context = try CaptureBitmap.context(screen.frame.size)
        context.setFillColor(CGColor(red: 0.1, green: 0.8, blue: 0.5, alpha: 1))
        context.fill(CGRect(origin: .zero, size: screen.frame.size))
        let display = FrozenDisplay(screen: screen, image: try XCTUnwrap(context.makeImage()))
        let start = CGPoint(x: -300, y: 80)
        try owner.prepareSelection(FrozenDesktop(displays: [display], windows: []), repeatLast: false,
                                   pointer: start, includingPins: false)
        owner.begin(at: start)
        owner.end(at: CGPoint(x: -80, y: 240))
        let canvas = try XCTUnwrap(owner.canvas)
        for (i, tool) in [CaptureTool.rectangle, .oval, .line, .mask].enumerated() {
            canvas.tool = tool
            canvas.begin(at: CGPoint(x: 10 + i * 38, y: 20), clicks: 1)
            canvas.end(at: CGPoint(x: 44 + i * 38, y: 70), shift: false)
        }
        canvas.undoStep()
        canvas.redoStep()
        XCTAssertEqual(canvas.editableMarks.count, 4)
        return canvas
    }

    private func awaitCapture(_ owner: CaptureController) async throws {
        for _ in 0..<500 where owner.busy { try await Task.sleep(for: .milliseconds(5)) }
        XCTAssertFalse(owner.busy)
    }

    func testCaptureOutputWindowCopiesPNGAndEditsOneRevision() async throws {
        try await withWorkspace { w, board in
            let context = try CaptureBitmap.context(CGSize(width: 220, height: 140))
            context.setFillColor(NSColor.systemBlue.cgColor)
            context.fill(CGRect(x: 15, y: 15, width: 190, height: 110))
            let png = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
            var doc = CaptureDocument(original: png, composite: png, receipt: CaptureSaveReceipt())
            let save = try XCTUnwrap(w.capture.onSave)
            try await save(doc, .windowCopy)
            XCTAssertEqual(board.data(forType: .png), png)
            doc.editOrigin = try XCTUnwrap(doc.receipt?.saved)
            doc.receipt = nil
            let canvas = try MarkupCanvas(document: doc)
            XCTAssertEqual(canvas.editOrigin, doc.editOrigin)
            canvas.tool = .rectangle
            canvas.begin(at: CGPoint(x: 35, y: 35), clicks: 1)
            canvas.end(at: CGPoint(x: 90, y: 70), shift: false)
            let edit = try canvas.snapshot()
            try await save(edit, .copy)
            XCTAssertEqual(try w.store.items(kind: .capture).map(\.id), [doc.id])
            let item = try XCTUnwrap(w.store.item(id: doc.id))
            XCTAssertEqual(item.version, 2)
            XCTAssertEqual(try item.document(in: w.store).original, png)
            XCTAssertNotEqual(edit.composite, png)
            XCTAssertEqual(board.data(forType: .png), edit.composite)
        }
    }

    func testCaptureOutputWindowKeepsClipboardEvenWhenSavingFails() async throws {
        try await withWorkspace { w, board in
            let context = try CaptureBitmap.context(CGSize(width: 85, height: 55))
            let png = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
            let doc = CaptureDocument(original: Data(), composite: png)
            let save = try XCTUnwrap(w.capture.onSave)
            do {
                try await save(doc, .windowCopy)
                XCTFail("损坏的原图不应入库")
            } catch let failure as WindowSaveError {
                XCTAssertTrue(failure.copied)
                XCTAssertEqual(board.data(forType: .png), png)
                XCTAssertNil(try w.store.item(id: doc.id))
            }
        }
    }

    func testCaptureOutputFrozenCropAcrossAllDestinations() async throws {
        try await withWorkspace { w, board in
            let owner = w.capture
            let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".png")
            defer { try? FileManager.default.removeItem(at: url) }
            var proposal: AIInput?
            let output = CaptureOutput(catalog: w.catalog, clipboard: w.clipboard, chooseExport: { url },
                pin: { w.pins.pin(document: $0, sourceID: $0.id, hidden: true) },
                presentAI: { input, _ in proposal = input }, notice: { _ in })
            owner.onSave = { try await output.save($0, action: $1, source: "合成屏幕") }
            defer { owner.onSave = nil }
            var ids = Set<UUID>()
            let actions: [(CaptureAction, Bool)] = [
                (.save, false), (.export, false), (.pin, false), (.ai, false), (.copy, false),
                (.export, true), (.pin, true), (.ai, true), (.copy, true),
            ]
            for (action, framed) in actions {
                let canvas = try selectMarkedCrop(owner)
                let style = CaptureBeauty(radius: 8, padding: 24)
                if framed { canvas.setFrameStyle(style) }
                let expected = try canvas.snapshot()
                let before = board.changeCount
                if framed {
                    XCTAssertEqual(expected.composite, try CaptureBitmap.png(style.render(canvas.rendered())))
                }
                XCTAssertNotEqual(expected.composite, expected.original)
                XCTAssertEqual(try CaptureBitmap.image(expected.original).captureSize, CGSize(width: 220, height: 160))
                proposal = nil
                owner.commit(action)
                if action == .ai {
                    for _ in 0..<300 where proposal == nil { try await Task.sleep(for: .milliseconds(5)) }
                    let input = try XCTUnwrap(proposal)
                    defer { input.onAbandon?() }
                    XCTAssertNil(try w.store.item(id: expected.id))
                    XCTAssertEqual(input.images.map(\.data), [expected.composite])
                    XCTAssertEqual(input.app, "合成屏幕")
                    try await input.beforeSend?()
                    try await input.beforeSend?()
                }
                try await awaitCapture(owner)
                XCTAssertNil(owner.canvas, owner.status)
                let item = try XCTUnwrap(w.store.item(id: expected.id))
                let reopened = try item.document(in: w.store)
                XCTAssertEqual(item.version, 1)
                XCTAssertEqual(reopened.original, expected.original)
                XCTAssertEqual(reopened.composite, expected.composite)
                XCTAssertEqual(try CaptureMarkup.decode(reopened.markup), try CaptureMarkup.decode(expected.markup))
                XCTAssertTrue(ids.insert(item.id).inserted)
                XCTAssertEqual(try w.store.items(kind: .capture).count, ids.count)
                if action == .copy {
                    XCTAssertEqual(board.data(forType: .png), expected.composite)
                } else {
                    XCTAssertEqual(board.changeCount, before)
                }
                if action == .export { XCTAssertEqual(try Data(contentsOf: url), expected.composite) }
                if action == .pin {
                    let pin = try XCTUnwrap(w.pins.sessions.first { $0.state.sourceID == item.id })
                    XCTAssertFalse(pin.panel.isVisible)
                    XCTAssertEqual(pin.document?.composite, expected.composite)
                }
            }
        }
    }

    func testDeletedSavedCropCannotLeaveADeadRetryOrRecreateTheCapture() async throws {
        try await withWorkspace { w, board in
            let failing = RejectFirstWrite(board)
            let clipboard = ClipboardEngine(store: w.store, board: failing)
            let output = CaptureOutput(catalog: w.catalog, clipboard: clipboard,
                chooseExport: { throw CancellationError() }, pin: { _ in XCTFail() },
                presentAI: { _, _ in XCTFail() }, notice: { _ in })
            let owner = w.capture
            defer { owner.cancel() }
            owner.onSave = { try await output.save($0, action: $1, source: nil) }
            let canvas = try selectMarkedCrop(owner)
            let id = try canvas.snapshot().id
            let count = board.changeCount
            owner.commit(.copy)
            try await awaitCapture(owner)
            XCTAssertTrue(owner.retryAvailable)
            XCTAssertEqual(canvas.editOrigin?.id, id)
            try w.store.delete(id: id)
            owner.commit(.retryCopy)
            try await awaitCapture(owner)
            XCTAssertFalse(owner.retryAvailable)
            XCTAssertTrue(owner.canExportOnly)
            XCTAssertTrue(owner.status.contains("已删除"))
            XCTAssertTrue(owner.canvas === canvas)
            canvas.undoStep()
            owner.commit(.copy)
            try await awaitCapture(owner)
            XCTAssertEqual(failing.attempts, 1)
            XCTAssertEqual(board.changeCount, count)
            XCTAssertNil(try w.store.item(id: id))
        }
    }

    func testCaptureOutputFailureAndRetryAcrossClipboardAndCatalog() async throws {
        try await withWorkspace { w, board in
            let failing = RejectFirstWrite(board)
            let clipboard = ClipboardEngine(store: w.store, board: failing)
            clipboard.allowed = { _ in true }
            let output = CaptureOutput(catalog: w.catalog, clipboard: clipboard,
                chooseExport: { throw CancellationError() }, pin: { _ in XCTFail() },
                presentAI: { _, _ in XCTFail() }, notice: { _ in })
            let owner = w.capture
            owner.onSave = { try await output.save($0, action: $1, source: "合成屏幕") }
            for index in 1...2 {
                let canvas = try selectMarkedCrop(owner)
                canvas.setFrameStyle(CaptureBeauty(radius: 8, padding: 24))
                let expected = try canvas.snapshot()
                owner.commit(.copy)
                try await awaitCapture(owner)
                if index == 1 {
                    XCTAssertTrue(owner.retryAvailable)
                    XCTAssertTrue(try w.store.items(kind: .clipboard).isEmpty)
                    XCTAssertEqual(try w.store.items(kind: .capture).map(\.id), [expected.id])
                    owner.commit(.retryCopy)
                    try await awaitCapture(owner)
                }
                clipboard.stop()
                let copied = try w.store.items(kind: .clipboard)
                XCTAssertEqual(copied.count, 1)
                XCTAssertEqual(copied.first?.events.count, index)
                XCTAssertEqual(try w.store.items(kind: .capture).count, index)
                XCTAssertEqual(board.data(forType: .png), expected.composite)
                let flattened = try CaptureMarkup.decode(copied.first?.markup)
                XCTAssertEqual(flattened.sealedMasks.count, 1)
                XCTAssertTrue(flattened.marks.isEmpty)
                XCTAssertNil(flattened.beauty)
            }
            XCTAssertEqual(failing.attempts, 3)
        }
    }

    func testCaptureOutputExportSuccessFollowedByCatalogConflict() async throws {
        try await withWorkspace { w, board in
            let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".png")
            defer { try? FileManager.default.removeItem(at: url) }
            let canvas = try selectMarkedCrop(w.capture)
            let doc = try canvas.snapshot()
            let before = board.changeCount
            _ = try w.store.save(LibraryItem(id: doc.id, kind: .note, text: "保留"))
            let output = CaptureOutput(catalog: w.catalog, clipboard: w.clipboard,
                chooseExport: { url }, pin: { _ in XCTFail() }, presentAI: { _, _ in XCTFail() }, notice: { _ in })
            w.capture.onSave = { try await output.save($0, action: $1, source: nil) }
            w.capture.commit(.export)
            try await awaitCapture(w.capture)
            XCTAssertTrue(w.capture.status.contains("PNG 已导出"), w.capture.status)
            XCTAssertFalse(w.capture.canExportOnly)
            XCTAssertTrue(w.capture.canvas === canvas)
            XCTAssertEqual(try w.store.item(id: doc.id)?.text, "保留")
            XCTAssertEqual(try Data(contentsOf: url), doc.composite)
            XCTAssertEqual(board.changeCount, before)
        }
    }

    private func checkBar(_ bar: CaptureFloatingBar, name: String) throws {
        let compact = bar.compact
        let panel = ToolPanel()
        defer { panel.close() }
        let host = NSHostingView(rootView: bar)
        panel.contentView = host
        panel.setContentSize(host.fittingSize)
        host.layoutSubtreeIfNeeded()
        XCTAssertFalse(panel.isVisible)
        XCTAssertLessThanOrEqual(host.bounds.width, compact ? 320 : 650)
        try saveSnapshot(host, name: "shot-" + name)
    }

    func testCaptureOutputBarsAndUnfinishedEdit() async throws {
        try await withWorkspace { w, _ in
            let owner = w.capture
            let canvas = try selectMarkedCrop(owner)
            XCTAssertNil(owner.preferences.bind("取色", to: "Y"))
            for compact in [false, true] {
                let bar = CaptureFloatingBar(owner: owner, compact: compact)
                XCTAssertEqual(bar.pickerTitle, "取色 (Y)")
                try checkBar(bar, name: compact ? "compact" : "full")
            }
            canvas.begin(at: CGPoint(x: 42, y: 12), clicks: 1)
            owner.commit(.copy)
            XCTAssertFalse(owner.busy)
            do { _ = try await canvas.encodedSnapshot(); XCTFail("未落笔时不得生成旧版本") }
            catch is CancellationError {}
            owner.cancel()
        }
    }

    func testCaptureOutputNarrowStatusAndChooserStayInsidePanel() async throws {
        try await withWorkspace { w, _ in
            let owner = w.capture
            let bar = CaptureFloatingBar(owner: owner, compact: true)
            try checkBar(bar, name: "chooser")
            _ = try selectMarkedCrop(owner)
            owner.onSave = { _, _ in throw CocoaError(.fileWriteOutOfSpace) }
            owner.commit(.copy)
            try await awaitCapture(owner)
            XCTAssertTrue(owner.canExportOnly)
            try checkBar(bar, name: "full-disk")
            owner.onSave = { _, _ in throw CaptureError.copyFailed }
            owner.commit(.copy)
            try await awaitCapture(owner)
            XCTAssertTrue(owner.retryAvailable)
            try checkBar(bar, name: "retry")
        }
    }

    func testCaptureOutputBindingsFollowActiveWorkspaceInBothEditors() async throws {
        try await withWorkspace { w, _ in
            let prefs = w.capture.preferences
            XCTAssertNil(prefs.bind("取色", to: "Y"))
            XCTAssertNil(prefs.bind("矩形", to: "H"))
            let canvas = try selectMarkedCrop(w.capture)
            let doc = try canvas.snapshot()
            let placement = PinPlacement(CGRect(x: 10, y: 10, width: 220, height: 160), screens: [])
            let pin = PinSession(controller: w.pins, state: PinState(placement: placement, hidden: true), document: doc)
            defer { pin.shutdown() }
            let other = try MarkupCanvas(document: doc)
            pin.attachEditor(other)
            for editor in [canvas, other] {
                var picked = false
                editor.onPickColor = { picked = true }
                for key in ["H", "Y"] {
                    let event = try XCTUnwrap(NSEvent.keyEvent(
                        with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                        windowNumber: 0, context: nil, characters: key, charactersIgnoringModifiers: key,
                        isARepeat: false, keyCode: key == "H" ? 4 : 16))
                    XCTAssertTrue(editor.handleKey(event))
                }
                XCTAssertEqual(editor.tool, .rectangle)
                XCTAssertTrue(picked)
            }
        }
    }
}
