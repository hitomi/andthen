import AppKit
import SwiftUI
import XCTest

@testable import AndThen

extension WorkspaceTests {
    func testStalePinDismissalCannotCloseAnotherScan() async throws {
        try await withWorkspace { w, board in
            let original = try QRArtwork(text: "第一个", side: 256).document
            let next = try QRArtwork(text: "第二个", side: 256).document
            let placement = PinPlacement(CGRect(x: 0, y: 0, width: 256, height: 256), screens: [])
            let pin = PinSession(controller: w.pins, state: PinState(placement: placement, hidden: true), document: original)
            defer { w.scanHost.close(); pin.shutdown() }
            var closed = 0
            w.scan(original, codes: [], pin: pin, present: false) { closed += 1 }
            let first = try XCTUnwrap(w.scanHost.window?.contentViewController as? NSHostingController<ScanCodeView>)
            XCTAssertTrue(first.rootView.canAct())
            let oldDismiss = try XCTUnwrap(pin.onScanInvalidated)
            w.scan(next, codes: [], present: false) { closed += 1 }
            let second = try XCTUnwrap(w.scanHost.window)
            XCTAssertFalse(first.rootView.canAct())
            oldDismiss()
            XCTAssertTrue(w.scanHost.window === second)
            XCTAssertEqual(closed, 1)
            XCTAssertFalse(second.isVisible)
            XCTAssertNil(board.string(forType: .string))
        }
    }

    func testQRScanSourceCheckedBeforeDelayedStoreNotification() async throws {
        try await withWorkspace { w, board in
            defer { w.scanHost.close() }
            let source = "https://example.invalid/old"
            let art = try QRArtwork(text: source, side: 256)
            var item = try w.store.saveWithImages(LibraryItem(kind: .capture), image: art.png)
            let codes = try await VisionImageReader().detectQR(art.document)
            let key = QRScanRequest(art.document, supplied: codes)
            let session = QRScanSession()
            await session.read(key, with: VisionImageReader())
            w.scan(art.document, codes: codes, item: item, present: false)
            let host = try XCTUnwrap(w.scanHost.window?.contentViewController as? NSHostingController<ScanCodeView>)
            let canAct = host.rootView.canAct
            XCTAssertEqual(session.text(for: key, at: 0, canAct: canAct), source)
            item.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 1, height: 1)]).encoded()
            _ = try w.store.saveWithImages(item, image: art.png)
            // Do not yield to the asynchronous change observer before the queued action.
            XCTAssertNil(session.text(for: key, at: 0, canAct: canAct))
            XCTAssertNil(w.scanHost.window)
            XCTAssertFalse(canAct())
            XCTAssertNil(board.string(forType: .string))
        }
    }

    func testQRTextRetainsEmbeddedNULAndBOMInClipboardAndHistory() async throws {
        try await withWorkspace { w, board in
            w.prefs.record = true
            let source = "\u{FEFF}海岸\u{0}🌊e\u{301}"
            let art = try QRArtwork(text: source, side: 512)
            let key = QRScanRequest(art.document)
            let session = QRScanSession()
            await session.read(key, with: VisionImageReader())
            let text = try XCTUnwrap(session.text(for: key, at: 0))
            XCTAssertEqual(Array(text.utf8), Array(source.utf8))
            try w.clipboard.copyText(text)
            w.clipboard.stop()
            XCTAssertEqual(board.data(forType: .string), Data(source.utf8))
            XCTAssertEqual(Array(try SystemPasteboard(board).read().text.utf8), Array(source.utf8))
            let item = try XCTUnwrap(w.store.items().first)
            XCTAssertEqual(Array(item.text.utf8), Array(source.utf8))
        }
    }

    private func generator(_ w: Workspace, _ source: String) async throws -> GenerateCodeView {
        w.generate(source, present: false)
        let panel = try XCTUnwrap(w.codeHost.window)
        XCTAssertFalse(panel.isVisible)
        let host = try XCTUnwrap(panel.contentViewController as? NSHostingController<GenerateCodeView>)
        host.view.layoutSubtreeIfNeeded()
        let view = host.rootView
        for _ in 0..<150 where view.model.current == nil {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertTrue(view.isCurrent(view.model))
        XCTAssertTrue(view.model.current?.request.text.utf8.elementsEqual(source.utf8) == true)
        return view
    }

    func testGeneratedPNGMatchesPinnedRestoredExportedAndCopiedBytes() async throws {
        try await withWorkspace { w, board in
            w.prefs.record = true
            w.clipboard.onImage = { _ in }
            let original = "海岸 🌊\nhttps://example.invalid/shore?left=1&name=a%20b\n“光” e\u{301}\n"
            let count = board.changeCount
            let view = try await self.generator(w, original)
            defer {
                w.codeHost.close()
                for session in w.pins.sessions { w.pins.close(session) }
            }
            let expected = try XCTUnwrap(view.model.current)
            XCTAssertEqual(expected.request.side, 512)
            XCTAssertEqual(board.changeCount, count)
            XCTAssertTrue(try w.store.items().isEmpty)
            let exported = w.store.root.appendingPathComponent("二维码.png")
            view.deliver(.save) { exported }
            view.deliver(.pin)
            let session = try XCTUnwrap(w.pins.sessions.first)
            XCTAssertFalse(session.panel.isVisible || session.tools.isVisible)
            XCTAssertTrue(try w.store.items().isEmpty)
            XCTAssertEqual(board.changeCount, count)
            view.deliver(.copy)
            w.clipboard.stop()
            w.codeHost.close()
            XCTAssertNil(w.codeHost.window)
            XCTAssertTrue(w.pins.sessions.first === session)
            try w.pins.flushSafely()
            let copies = try PinRecovery(store: w.store).restore { XCTFail($0.localizedDescription) }
            XCTAssertEqual(copies.count, 1)
            let pin = try XCTUnwrap(copies.first?.1)
            let rows = try w.store.items()
            XCTAssertEqual(rows.count, 1)
            let entry = try XCTUnwrap(rows.first)
            XCTAssertEqual(entry.kind, .clipboard)
            XCTAssertEqual(entry.events.count, 1)
            XCTAssertNil(board.string(forType: .string))
            let images = [
                try Data(contentsOf: exported), try XCTUnwrap(board.data(forType: .png)),
                try session.currentImage().composite, pin.composite, try entry.document(in: w.store).composite
            ]
            for bytes in images {
                XCTAssertEqual(bytes, expected.png)
                let doc = CaptureDocument(original: bytes, composite: bytes)
                let result = try await VisionImageReader().detectQR(doc)
                XCTAssertEqual(result.map { Array($0.payload.utf8) }, [Array(original.utf8)])
            }
        }
    }

    func testReplacedGeneratorControlsAndCancelledSaveCannotDeliverThePriorCode() async throws {
        try await withWorkspace { w, board in
            defer { w.codeHost.close() }
            let count = board.changeCount
            let old = try await self.generator(w, "é")
            let latest = try await self.generator(w, "e\u{301}")
            XCTAssertFalse(old.isCurrent(old.model))
            let path = w.store.root.appendingPathComponent("保留.png")
            let untouched = Data([12, 34, 56])
            try untouched.write(to: path)
            old.deliver(.copy)
            old.deliver(.pin)
            old.deliver(.save) { XCTFail("已换窗口"); return path }
            latest.deliver(.save) { throw CancellationError() }
            latest.deliver(.save) {
                latest.model.input.text = "é"
                return path
            }
            XCTAssertNil(latest.model.current)
            XCTAssertTrue(w.pins.sessions.isEmpty)
            XCTAssertEqual(board.changeCount, count)
            XCTAssertEqual(try Data(contentsOf: path), untouched)
            await latest.model.update()
            latest.deliver(.save) {
                latest.model.input.side = 2048
                return path
            }
            XCTAssertNil(latest.model.current)
            await latest.model.update()
            latest.deliver(.save) {
                w.codeHost.close()
                return path
            }
            XCTAssertNil(w.codeHost.window)
            latest.deliver(.copy)
            XCTAssertEqual(try Data(contentsOf: path), untouched)
            XCTAssertEqual(board.changeCount, count)
            XCTAssertTrue(try w.store.items().isEmpty)
        }
    }

    func testPausedHistoryAndInputCompositionDoNotRetainOrLeakAPreviousCode() async throws {
        try await withWorkspace { w, board in
            w.prefs.record = false
            defer { w.codeHost.close() }
            let view = try await self.generator(w, "海")
            let before = board.changeCount
            view.model.composing = true
            view.deliver(.save) { XCTFail("选字尚未完成"); throw CancellationError() }
            view.deliver(.copy)
            view.deliver(.pin)
            view.model.composing = false
            for invalid in ["", String(repeating: "海", count: 778)] {
                view.model.input.text = invalid
                view.deliver(.save) { XCTFail("无效输入"); throw CancellationError() }
                view.deliver(.pin)
                view.deliver(.copy)
            }
            XCTAssertTrue(w.pins.sessions.isEmpty)
            XCTAssertEqual(board.changeCount, before)
            view.model.input = QRRequest(text: "蓝", side: 256)
            await view.model.update()
            let current = try XCTUnwrap(view.model.current)
            view.deliver(.copy)
            w.clipboard.stop()
            XCTAssertEqual(board.data(forType: .png), current.png)
            XCTAssertTrue(try w.store.items().isEmpty)
        }
    }
}
