import AppKit
import XCTest

@testable import AndThen

@MainActor private final class ImageCopyTarget: PasteDestination {
    let name: String? = "图片测试"
    let bundle: String? = "org.example.image"
    let documentURL: String? = nil
    let selectedText: String? = nil
    var isCurrent = true
    let copy: () throws -> Void
    init(_ copy: @escaping () throws -> Void) { self.copy = copy }
    func validate() throws {}
    func send(_ key: Int) throws { try copy() }
}

@MainActor final class ClipboardImageHandoffTests: XCTestCase {
    private func fixture(_ test: (ClipboardEngine, NSPasteboard) async throws -> Void) async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let board = NSPasteboard.withUniqueName()
        defer {
            board.releaseGlobally()
            try? FileManager.default.removeItem(at: root)
        }
        let store = try LibraryStore(root: root, mergeMasks: { try ImageProtection.merge($0, $1) })
        let engine = ClipboardEngine(store: store, board: SystemPasteboard(board))
        defer { engine.stop() }
        try await test(engine, board)
    }

    private func coveredQR() throws -> CaptureDocument {
        let qr = try QRArtwork(text: "AndThen local sample", side: 360)
        let markup = CaptureMarkup(marks: [
            CaptureMark(tool: .mask, start: CGPoint(x: 180, y: 180), end: CGPoint(x: 184, y: 184))
        ])
        let rendered = try MarkupRenderer.render(CaptureBitmap.image(qr.png), markup)
        return CaptureDocument(original: qr.png, composite: try CaptureBitmap.png(rendered), markup: try markup.encoded())
    }

    func testPinCurrentWhileHistoryPausedDoesNotReopenCoveredQR() async throws {
        try await fixture { engine, board in
            let doc = try coveredQR()
            try engine.copyImage(doc)
            let count = board.changeCount
            XCTAssertEqual(board.pasteboardItems?.first?.types, [.png])
            XCTAssertEqual(board.data(forType: .png), doc.composite)
            let reader = VisionImageReader()
            let bare = CaptureDocument(original: doc.composite, composite: doc.composite)
            let before = try await reader.detectQR(bare)
            XCTAssertEqual(before.map(\.payload), ["AndThen local sample"])
            let value = try await engine.resolvingMasks(engine.current())
            let masks = try CaptureMarkup.decode(value.masks)
            XCTAssertTrue(masks.marks.isEmpty)
            XCTAssertEqual(masks.sealedMasks.count, 1)
            let pins = PinController(store: engine.store)
            pins.pin(document: try XCTUnwrap(value.imageDocument), hidden: true)
            let pin = try XCTUnwrap(pins.sessions.first)
            defer {
                pins.close(pin)
                pins.flush()
            }
            let pinned = try XCTUnwrap(pin.document)
            XCTAssertEqual(pinned.original, doc.composite)
            let codes = try await reader.detectQR(pinned)
            XCTAssertTrue(codes.isEmpty)
            XCTAssertEqual(board.changeCount, count)
            XCTAssertTrue(try engine.store.items(kind: .clipboard).isEmpty)
        }
    }

    func testTwoPendingCopiesMergeMasksAndChangingBoardDoesNotReplaceGesture() async throws {
        try await fixture { engine, board in
            let pixels = try coveredQR().composite
            let left = CGRect(x: 0, y: 0, width: 0.25, height: 0.5)
            let right = CGRect(x: 0.75, y: 0, width: 0.25, height: 0.5)
            engine.allowed = { _ in true }
            for rect in [left, right] {
                try engine.copy(PasteContent(image: pixels, masks: CaptureMarkup(sealedMasks: [rect]).encoded()))
            }
            let snapshot = try engine.current()
            try SystemPasteboard(board).write(PasteContent(text: "下一次复制"))
            let value = try await engine.resolvingMasks(snapshot)
            XCTAssertEqual(value.image, pixels)
            XCTAssertEqual(try CaptureMarkup.decode(value.masks).sealedMasks, [left, right])
            let rows = try engine.store.items(kind: .clipboard)
            XCTAssertEqual(rows.count, 1)
            XCTAssertEqual(rows.first?.events.count, 2)
            XCTAssertEqual(try engine.current().text, "下一次复制")
            let other = try QRArtwork(text: "different", side: 360)
            let unrelated = try await engine.resolvingMasks(PasteContent(image: other.png))
            XCTAssertNil(unrelated.masks)
        }
    }

    func testCorruptRestrictionsDoNotSilentlyBecomeUnrestricted() async throws {
        try await fixture { engine, board in
            let pixels = try coveredQR().composite
            let row = try engine.store.saveWithImages(
                LibraryItem(kind: .clipboard, markup: Data([0xff])), image: pixels)
            try SystemPasteboard(board).write(PasteContent(image: pixels))
            do {
                _ = try await engine.resolvingMasks(engine.current())
                XCTFail("损坏的遮挡范围不应被忽略")
            } catch CaptureError.unsupportedMarkup {}
            XCTAssertEqual(try engine.store.item(id: row.id)?.markup, Data([0xff]))
        }
    }

    func testNextOwnerDoesNotInheritMasksIncludingIdenticalPixelsWhenPaused() async throws {
        try await fixture { engine, board in
            let doc = try coveredQR()
            try engine.copyImage(doc)
            XCTAssertNotNil(try engine.current().masks)
            try SystemPasteboard(board).write(PasteContent(image: doc.composite))
            XCTAssertNil(try engine.current().masks)
            try engine.copyImage(doc)
            try engine.copyText("new")
            XCTAssertNil(try engine.current().masks)
        }
    }

    func testSpecialCopyAfterReopenUsesRecordedRectanglesWithVolumeOffline() async throws {
        try await fixture { engine, board in
            let doc = try coveredQR()
            engine.allowed = { _ in true }
            try engine.copyImage(doc)
            engine.stop()
            let entry = try XCTUnwrap(engine.store.items(kind: .clipboard).first)
            let volume = try XCTUnwrap(engine.store.sealVolume())
            try FileManager.default.moveItem(at: volume.file, to: engine.store.root.appendingPathComponent("offline"))
            let reopened = try LibraryStore(root: engine.store.root, mergeMasks: { try ImageProtection.merge($0, $1) })
            let access = SystemPasteboard(board)
            let another = ClipboardEngine(store: reopened, board: access)
            defer { another.stop() }
            let target = ImageCopyTarget { try access.write(PasteContent(image: doc.composite)) }
            let result = try await another.special(from: target)
            XCTAssertEqual(result.value.masks, entry.markup)
            XCTAssertNil(result.copyEventID)
            XCTAssertEqual(try reopened.item(id: entry.id)?.events.count, 1)
            XCTAssertEqual(try reopened.item(id: entry.id)?.lastUsed, entry.lastUsed)
        }
    }
}

extension WorkspaceTests {
    func testBothDeletionRoutesWaitForRecoverablePinnedImage() async throws {
        try await withWorkspace { w, board in
            let generation = board.changeCount
            w.pins.onMessage = { _ in }
            let bytes = try QRArtwork(text: "retained", side: 256).png
            let masks = try CaptureMarkup(sealedMasks: [CGRect(x: 0.4, y: 0.4, width: 0.1, height: 0.1)]).encoded()
            let row = try w.store.saveWithImages(LibraryItem(kind: .clipboard, markup: masks), image: bytes)
            let doc = try XCTUnwrap(PasteContent(row, store: w.store).imageDocument)
            w.pins.pin(document: doc, sourceID: row.id, hidden: true)
            try w.pins.flushSafely()
            let first = try XCTUnwrap(w.pins.sessions.first)
            defer {
                for pin in w.pins.sessions { w.pins.close(pin) }
                w.pins.flush()
            }
            try w.store.db.run("""
                CREATE TEMP TRIGGER fail_copy BEFORE INSERT ON preferences
                WHEN NEW.namespace='pin-document'
                BEGIN SELECT RAISE(ABORT, '测试副本写入失败'); END
                """)
            w.pins.pin(document: doc, sourceID: row.id, hidden: true)
            w.library.requestDelete([row])
            XCTAssertTrue(w.library.removal?.description.contains("2 个关联贴窗") == true)
            w.library.delete([row.id])
            XCTAssertTrue(w.library.error?.contains("已取消删除") == true)
            XCTAssertNotNil(try w.store.item(id: row.id))
            w.input.remove = [row.id]
            w.input.delete()
            XCTAssertTrue(w.input.failure?.contains("已取消删除") == true)
            XCTAssertNotNil(try w.store.item(id: row.id))

            try w.store.db.run("DROP TRIGGER fail_copy")
            w.library.delete([row.id])
            XCTAssertNil(try w.store.item(id: row.id))
            XCTAssertEqual(w.pins.sessions.count, 2)
            XCTAssertTrue(w.pins.sessions.allSatisfy { !$0.panel.isVisible })
            let recovered = try PinRecovery(store: w.store).restore { XCTFail($0.localizedDescription) }
            XCTAssertEqual(Set(recovered.map { $0.0.id }), Set(w.pins.sessions.map(\.id)))
            XCTAssertTrue(recovered.allSatisfy { $0.1?.markup == masks && $0.1?.composite == bytes })
            w.pins.close(first)
            try w.pins.flushSafely()
            let remaining = try PinRecovery(store: w.store).restore { XCTFail($0.localizedDescription) }
            XCTAssertEqual(remaining.count, 1)
            XCTAssertNotEqual(remaining.first?.0.id, first.id)
            XCTAssertEqual(board.changeCount, generation)
        }
    }
}
