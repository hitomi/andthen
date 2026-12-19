import AppKit
import XCTest

@testable import AndThen
@testable import struct AndThen.LibraryItem

@MainActor final class CaptureEditorWindowTests: XCTestCase {
    func testThumbnailWindowKeepsOriginalPixelsAcrossScreensAndRetry() async throws {
        try VisualTest.requireVisiblePanels()
        _ = NSApplication.shared
        let name = "AndThen.thumbnail." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        let owner = CaptureController(defaults: defaults)
        defer { owner.cancel(); owner.thumbnail.dismiss() }
        let size = CGSize(width: 960, height: 540)
        let context = try CaptureBitmap.context(size)
        context.setFillColor(CGColor(red: 0.12, green: 0.38, blue: 0.66, alpha: 1))
        context.fill(CGRect(origin: .zero, size: size))
        let image = try XCTUnwrap(context.makeImage())
        let png = try CaptureBitmap.png(image)
        let origin = CaptureEditRevision(LibraryItem(kind: .capture, version: 4))
        let doc = CaptureDocument(id: origin.id, original: png, composite: png, editOrigin: origin)
        let screens = CaptureScreen.current
        XCTAssertFalse(screens.isEmpty)
        for (index, screen) in screens.enumerated() {
            let area = try XCTUnwrap(NSScreen.screens.first { $0.frame == screen.frame }).visibleFrame
            let source = CGRect(x: area.midX - 240, y: area.midY - 135, width: 480, height: 270)
            owner.thumbnail.show(image, from: source, on: screen) {
                owner.edit(doc, on: screen)
            }
            try await waitUntil { owner.thumbnail.panel?.ignoresMouseEvents == false }
            let button = try XCTUnwrap(owner.thumbnail.panel?.contentView as? NSButton)
            button.performClick(nil)
            try await waitUntil { owner.editors.first?.editorWindow?.isVisible == true }
            XCTAssertFalse(owner.isActive)
            let child = try XCTUnwrap(owner.editors.first)
            let window = try XCTUnwrap(child.editorWindow)
            XCTAssertNil(child.thumbnail.panel)
            XCTAssertTrue(window.isVisible)
            XCTAssertTrue(window.styleMask.contains([.titled, .closable, .resizable]))
            XCTAssertEqual(window.level, .normal)
            XCTAssertTrue(area.contains(window.frame))
            XCTAssertLessThan(window.frame.width, area.width)
            XCTAssertLessThan(window.frame.height, area.height)
            let before = try XCTUnwrap(child.selection)
            if index > 0 {
                window.performClose(nil)
                XCTAssertFalse(child.isActive)
                XCTAssertTrue(owner.editors.isEmpty)
                continue
            }

            try await VisualTest.saveWindow(window, name: "window-editor-native")
            window.setContentSize(CGSize(width: 480, height: 350))
            window.setFrameOrigin(CGPoint(x: area.midX - 240, y: area.midY - 185))
            // Moving the window can publish the old inspector width before
            // Auto Layout makes the compact editor's canvas fill the space.
            let content = try XCTUnwrap(window.contentView)
            try await waitUntil {
                content.layoutSubtreeIfNeeded()
                guard let rect = child.selection else { return false }
                return rect.width > content.bounds.width / 2 && window.frame.contains(rect)
            }
            let rect = try XCTUnwrap(child.selection)
            XCTAssertNotEqual(before, rect)
            XCTAssertTrue(window.frame.contains(rect))
            XCTAssertEqual(rect.width / rect.height, size.width / size.height, accuracy: 0.001)
            let canvas = try XCTUnwrap(child.canvas)
            canvas.tool = .rectangle
            func mouse(_ type: NSEvent.EventType, _ fraction: CGFloat) throws {
                let point = CGPoint(x: rect.minX + rect.width * fraction, y: rect.minY + rect.height * fraction)
                let event = try XCTUnwrap(NSEvent.mouseEvent(with: type, location: window.convertPoint(fromScreen: point),
                    modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                    windowNumber: window.windowNumber, context: nil, eventNumber: 1, clickCount: 1, pressure: 1))
                window.sendEvent(event)
            }
            try mouse(.leftMouseDown, 0.25)
            try mouse(.leftMouseDragged, 0.75)
            try mouse(.leftMouseUp, 0.75)
            let mark = try XCTUnwrap(canvas.editableMarks.first)
            XCTAssertEqual(mark.start.x, 240, accuracy: 2)
            XCTAssertEqual(mark.start.y, 135, accuracy: 2)
            XCTAssertEqual(mark.end.x, 720, accuracy: 2)
            XCTAssertEqual(mark.end.y, 405, accuracy: 2)
            try saveSnapshot(XCTUnwrap(window.contentView), name: "window-editor")
            var color: String?
            child.onCopyText = { color = $0 }
            child.togglePicker()
            try mouse(.leftMouseDown, 0.5)
            try mouse(.leftMouseUp, 0.5)
            XCTAssertNotNil(color)
            XCTAssertFalse(child.picking)

            var saved: CaptureDocument?
            child.onSave = { value, action in
                if action == .export { throw CancellationError() }
                saved = value
            }
            for action in [CaptureAction.export, .save] {
                child.commit(action)
                try await waitUntil { !child.busy }
                XCTAssertFalse(child.busy)
                if action == .export {
                    XCTAssertTrue(window.isVisible)
                    XCTAssertTrue(child.editorWindow === window)
                }
            }
            let result = try XCTUnwrap(saved)
            XCTAssertEqual(result.original, png)
            XCTAssertEqual(result.editOrigin, origin)
            XCTAssertEqual(try CaptureMarkup.decode(result.markup).marks.count, 1)
            XCTAssertNil(result.screenRect)
            XCTAssertFalse(window.isVisible)
            XCTAssertFalse(child.isActive)
            XCTAssertTrue(owner.editors.isEmpty)
        }
        owner.edit(doc, on: try XCTUnwrap(screens.first))
        let editor = try XCTUnwrap(owner.editors.first)
        let reopened = try XCTUnwrap(editor.editorWindow)
        if let other = NSScreen.screens.first(where: { $0.frame != screens.first?.frame }) {
            // Moving an existing editor must update both the display and the canvas coordinates.
            let area = other.visibleFrame
            reopened.setContentSize(CGSize(width: 480, height: 350))
            reopened.setFrameOrigin(CGPoint(x: area.midX - reopened.frame.width / 2,
                                            y: area.midY - reopened.frame.height / 2))
            try await waitUntil {
                guard let selection = editor.selection else { return false }
                return editor.activeScreen?.frame == other.frame && reopened.frame.contains(selection)
            }
            XCTAssertEqual(reopened.screen?.frame, other.frame)
        }
        reopened.performClose(nil)
        XCTAssertTrue(owner.editors.isEmpty)
        XCTAssertFalse(owner.isActive)
    }
}

private struct EditorTestDesktop: DesktopFreezing {
    let scene: FrozenDesktop
    func freeze(pinWindowIDs: [CGWindowID], includingPins: Bool) async throws -> FrozenDesktop { scene }
}

extension CaptureEditorWindowTests {
    func testSpaceAndLastRegionThroughLocalCaptureMonitor() async throws {
        try VisualTest.requireVisiblePanels()
        _ = NSApplication.shared
        let frame = try XCTUnwrap(NSScreen.main).visibleFrame
        let rect = CGRect(x: frame.midX - 320, y: frame.midY - 160, width: 640, height: 320)
        let screen = CaptureScreen(id: 1, frame: rect, scale: 1)
        let bitmap = try XCTUnwrap(CaptureBitmap.context(rect.size).makeImage())
        let scene = FrozenDesktop(displays: [FrozenDisplay(screen: screen, image: bitmap)], windows: [])
        let suite = "AndThen.captureKeys." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let previous = rect.insetBy(dx: 10, dy: 10)
        defaults.set(try JSONEncoder().encode(CaptureRegion(rect: previous, screens: [screen])), forKey: "capture.lastRegion")
        let owner = CaptureController(freezer: EditorTestDesktop(scene: scene), defaults: defaults)
        owner.onSave = { _, _ in XCTFail("恢复选区和输入文字不应提交截图") }
        defer { owner.cancel() }
        owner.start()
        try await waitUntil { owner.activeScreen != nil }
        let panel = try XCTUnwrap(NSApp.windows.first { ($0.contentView as? CaptureBackdrop)?.controller === owner })
        @MainActor func send(_ type: NSEvent.EventType, key: UInt16 = 49, text: String = " ") throws {
            let event = try XCTUnwrap(NSEvent.keyEvent(
                with: type, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: panel.windowNumber,
                context: nil, characters: text, charactersIgnoringModifiers: text,
                isARepeat: false, keyCode: key))
            NSApp.sendEvent(event)
        }
        try send(.keyDown)
        XCTAssertTrue(owner.liveWindowMode)
        try send(.keyUp)
        XCTAssertFalse(owner.liveWindowMode)
        try send(.keyDown)
        NotificationCenter.default.post(name: NSApplication.didResignActiveNotification, object: NSApp)
        XCTAssertFalse(owner.liveWindowMode)
        try send(.keyUp)
        try send(.keyDown, key: 3, text: "f")
        try send(.keyUp, key: 3, text: "f")
        XCTAssertEqual(owner.selection, previous)
        XCTAssertFalse(owner.busy)
        let canvas = try XCTUnwrap(owner.canvas)
        canvas.tool = .text
        owner.begin(at: CGPoint(x: rect.midX, y: rect.midY), host: panel.contentView)
        let field = try XCTUnwrap(canvas.textEditor?.field)
        field.insertText("A", replacementRange: field.selectedRange())
        try send(.keyDown)
        try send(.keyUp)
        XCTAssertFalse(owner.liveWindowMode)
        XCTAssertEqual(field.string, "A ")
        XCTAssertTrue(canvas.finishText())
        try send(.keyUp, key: 36, text: "\r")
        XCTAssertEqual(owner.status, "")
        XCTAssertTrue(owner.canvas === canvas)
    }

    func testDetachedSelectionKeepsUndoAndSourceDuringAnotherCapture() async throws {
        _ = NSApplication.shared
        let suite = "AndThen.editor." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let size = CGSize(width: 640, height: 400)
        let screen = CaptureScreen(id: 1, frame: CGRect(origin: .zero, size: size), scale: 1)
        let image = try XCTUnwrap(CaptureBitmap.context(size).makeImage())
        let scene = FrozenDesktop(displays: [FrozenDisplay(screen: screen, image: image)], windows: [])
        let owner = CaptureController(freezer: EditorTestDesktop(scene: scene), defaults: defaults)
        defer { owner.cancel(); for child in owner.editors { child.cancel() } }
        var saves = [CaptureDocument]()
        owner.onSave = { doc, _ in saves.append(doc) }
        let previous = CGRect(x: 20, y: 15, width: 113, height: 90)
        defaults.set(try JSONEncoder().encode(CaptureRegion(rect: previous, screens: [screen])), forKey: "capture.lastRegion")
        owner.sourceApplication = "Original"
        let start = CGPoint(x: 30, y: 40)
        try owner.prepareSelection(scene, repeatLast: false, pointer: start, includingPins: false)
        owner.begin(at: start)
        owner.end(at: CGPoint(x: 530, y: 340))
        let original = try XCTUnwrap(owner.canvas)
        original.tool = .rectangle
        original.begin(at: CGPoint(x: 33, y: 50), clicks: 1)
        original.end(at: CGPoint(x: 142, y: 160), shift: false)
        let marks = original.editableMarks
        XCTAssertEqual(marks.count, 1)
        owner.detachSelection(present: false)
        XCTAssertNil(owner.canvas)
        XCTAssertFalse(owner.isActive)
        let child = try XCTUnwrap(owner.editors.first)
        XCTAssertTrue(child.canvas === original)
        XCTAssertFalse(try XCTUnwrap(child.editorWindow).isVisible)
        XCTAssertTrue(saves.isEmpty)
        original.undoStep()
        XCTAssertTrue(original.editableMarks.isEmpty)
        original.redoStep()
        XCTAssertEqual(original.editableMarks, marks)

        let png = try CaptureBitmap.png(image)
        owner.edit(CaptureDocument(original: png, composite: png), on: screen, present: false)
        XCTAssertEqual(owner.editors.count, 2)
        let other = try XCTUnwrap(owner.editors.last)
        XCTAssertFalse(child.editorWindow === other.editorWindow)
        XCTAssertTrue(try XCTUnwrap(other.canvas).editableMarks.isEmpty)
        owner.sourceApplication = "Another"
        owner.start(repeatLast: true)
        XCTAssertTrue(owner.isActive)
        try await waitUntil { !owner.isActive }
        XCTAssertFalse(owner.isActive)
        XCTAssertEqual(saves.count, 1)
        XCTAssertEqual(saves.first?.screenRect, previous)
        XCTAssertTrue(child.isActive)
        XCTAssertTrue(other.isActive)

        child.commit(.save)
        try await waitUntil { !child.busy }
        XCTAssertEqual(saves.count, 2)
        let detached = try XCTUnwrap(saves.last)
        guard case .application("Original") = detached.source else { return XCTFail("应当保留原选区的来源") }
        XCTAssertEqual(try CaptureMarkup.decode(detached.markup).marks, marks)
        XCTAssertEqual(try CaptureBitmap.image(detached.original).captureSize, CGSize(width: 500, height: 300))
        let stored = try XCTUnwrap(defaults.data(forKey: "capture.lastRegion"))
        XCTAssertEqual(try JSONDecoder().decode(CaptureRegion.self, from: stored).resolved(in: [screen]),
                       CGRect(x: 30, y: 40, width: 500, height: 300))
        XCTAssertEqual(owner.editors.count, 1)
        XCTAssertTrue(owner.editors.first === other)
        other.editorWindow?.performClose(nil)
        XCTAssertTrue(owner.editors.isEmpty)
    }
}

extension WorkspaceTests {
    func testLibraryMarkupWindowsKeepTheirOwnRevisionAndSource() async throws {
        try await withWorkspace { w, _ in
            let png = try CaptureBitmap.png(XCTUnwrap(CaptureBitmap.context(CGSize(width: 440, height: 310)).makeImage()))
            let shot = try w.store.saveWithImages(.init(kind: .capture, source: "Camera"), image: png)
            let clip = try w.store.saveWithImages(.init(kind: .clipboard, source: "Browser"), image: png)
            let visible = VisualTest.visiblePanels
            w.capture.sourceApplication = "Desktop"

            @MainActor func open(_ item: LibraryItem) async throws -> CaptureController {
                let index = w.capture.editors.count
                w.library.imageAction(item, .edit, presentEditor: visible)
                try await waitUntil { w.capture.editors.count != index }
                XCTAssertEqual(w.capture.editors.count, index + 1)
                XCTAssertFalse(w.capture.isActive)
                XCTAssertNil(w.capture.canvas)
                let child = try XCTUnwrap(w.capture.editors.last)
                XCTAssertEqual(try XCTUnwrap(child.editorWindow).isVisible, visible)
                return child
            }

            let first = try await open(shot)
            let second = try await open(shot)
            let copy = try await open(clip)
            XCTAssertFalse(first.editorWindow === second.editorWindow)
            XCTAssertEqual(w.capture.sourceApplication, "Desktop")
            let canvas = try XCTUnwrap(first.canvas)
            XCTAssertEqual(canvas.editOrigin, CaptureEditRevision(shot))
            canvas.tool = .rectangle
            canvas.begin(at: CGPoint(x: 30, y: 40), clicks: 1)
            canvas.end(at: CGPoint(x: 120, y: 135), shift: false)
            XCTAssertTrue(try XCTUnwrap(second.canvas).editableMarks.isEmpty)
            first.commit(.copy)
            try await waitUntil { !first.busy }
            XCTAssertFalse(first.isActive)
            let saved = try XCTUnwrap(w.store.item(id: shot.id))
            XCTAssertEqual(saved.version, shot.version + 1)
            XCTAssertEqual(try CaptureMarkup.decode(saved.markup).marks, canvas.editableMarks)
            second.commit(.copy)
            try await waitUntil { !second.busy }
            XCTAssertTrue(second.isActive)
            XCTAssertTrue(second.canExportOnly)
            XCTAssertEqual(try w.store.item(id: shot.id)?.markup, saved.markup)
            second.cancel()

            let fresh = try XCTUnwrap(copy.canvas).snapshot()
            XCTAssertNotEqual(fresh.id, clip.id)
            XCTAssertNil(fresh.editOrigin)
            copy.commit(.copy)
            try await waitUntil { !copy.busy }
            let independent = try XCTUnwrap(w.store.item(id: fresh.id))
            XCTAssertEqual(independent.kind, .capture)
            XCTAssertEqual(independent.source, clip.source)
            XCTAssertEqual(try w.store.item(id: clip.id)?.kind, .clipboard)
            XCTAssertTrue(w.capture.editors.isEmpty)
        }
    }

    func testDetachedScanTracksOnlyItsOwnWindow() async throws {
        try await withWorkspace { w, _ in
            let png = try CaptureBitmap.png(XCTUnwrap(CaptureBitmap.context(CGSize(width: 400, height: 310)).makeImage()))
            let doc = CaptureDocument(original: png, composite: png)
            let screen = try XCTUnwrap(CaptureScreen.current.first)
            w.capture.edit(doc, on: screen, present: false)
            let source = try XCTUnwrap(w.capture.editors.first)
            XCTAssertFalse(w.capture.isActive)
            XCTAssertTrue(w.busy)
            w.scanSelection(doc, codes: [], in: source, present: false)
            XCTAssertNotNil(w.scanHost.window)
            w.capture.edit(doc, on: screen, present: false)
            let other = try XCTUnwrap(w.capture.editors.last)
            other.cancel()
            XCTAssertNotNil(w.scanHost.window)
            source.cancel()
            XCTAssertNil(w.scanHost.window)
            XCTAssertTrue(w.capture.editors.isEmpty)
            XCTAssertFalse(w.busy)
        }
    }
}
