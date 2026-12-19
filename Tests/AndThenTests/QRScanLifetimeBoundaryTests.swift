import AppKit
import SwiftUI
import XCTest

@testable import AndThen

private struct QRHandoffReader: CaptureImageReading {
    let edit: @MainActor @Sendable () -> Void
    let previous: [CaptureQR]
    func recognizeText(_ prepared: RecognitionInput) async throws -> String { "" }
    func detectQR(_ prepared: RecognitionInput) async throws -> [CaptureQR] {
        await edit()
        return previous
    }
}

extension WorkspaceTests {
    private func hiddenScan(_ workspace: Workspace) throws -> ScanCodeView {
        let window = try XCTUnwrap(workspace.scanHost.window)
        XCTAssertFalse(window.isVisible)
        return try XCTUnwrap(window.contentViewController as? NSHostingController<ScanCodeView>).rootView
    }

    func testConfirmAfterCopyingQRKeepsClipboardAndSavesCapture() async throws {
        try await withWorkspace { w, board in
            let doc = try QRArtwork(text: "海岸", side: 256).document
            let screen = CaptureScreen(id: 1, frame: CGRect(x: 0, y: 0, width: 900, height: 700), scale: 1)
            let codes = try await VisionImageReader().detectQR(doc)
            let owner = w.capture
            defer { w.scanHost.close(); owner.cancel() }
            owner.prepareEditor(try MarkupCanvas(document: doc), on: screen)
            w.scanSelection(doc, codes: codes, present: false)
            let scan = try self.hiddenScan(w)
            XCTAssertFalse(owner.hasCopiedResult)
            scan.action(.copy, try XCTUnwrap(codes.first).payload)
            XCTAssertEqual(board.string(forType: .string), "海岸")
            let count = board.changeCount
            w.scanHost.close()
            scan.action(.copy, "旧窗口")
            let rect = try XCTUnwrap(owner.selection)
            owner.begin(at: CGPoint(x: rect.midX, y: rect.midY), clicks: 2)
            try await waitUntil { !owner.busy }
            XCTAssertNil(owner.canvas)
            XCTAssertEqual(try w.store.items(kind: .capture).count, 1)
            XCTAssertEqual(board.changeCount, count)
            XCTAssertEqual(board.string(forType: .string), "海岸")
        }
    }

    func testQRBoundarySelectionCancelReplaceAndReeditInvalidatePreviousResults() async throws {
        try await withWorkspace { w, board in
            let doc = try QRArtwork(text: "海岸", side: 256).document
            let screen = CaptureScreen(id: 1, frame: CGRect(x: -900, y: 0, width: 900, height: 700), scale: 1)
            let codes = try await VisionImageReader().detectQR(doc)
            XCTAssertEqual(codes.map(\.payload), ["海岸"])
            let count = board.changeCount
            defer {
                w.scanHost.close()
                w.capture.cancel()
            }
            let canvas = try MarkupCanvas(document: doc)
            w.capture.prepareEditor(canvas, on: screen)
            w.scanSelection(doc, codes: codes, present: false)
            let first = try self.hiddenScan(w)
            XCTAssertTrue(first.canAct())
            w.capture.cancel()
            XCTAssertNil(w.scanHost.window)
            XCTAssertFalse(first.canAct())
            w.capture.prepareEditor(canvas, on: screen)
            w.scanSelection(doc, codes: codes, present: false)
            let second = try self.hiddenScan(w)
            let next = try MarkupCanvas(document: doc)
            w.capture.prepareEditor(next, on: screen)
            XCTAssertNil(w.scanHost.window)
            XCTAssertFalse(second.canAct())
            w.scanSelection(doc, codes: codes, present: false)
            let third = try self.hiddenScan(w)
            next.tool = .mask
            XCTAssertTrue(third.canAct())
            next.begin(at: CGPoint(x: 35, y: 36), clicks: 1)
            next.end(at: CGPoint(x: 55, y: 59), shift: false)
            XCTAssertNil(w.scanHost.window)
            XCTAssertFalse(third.canAct())
            let masked = try next.snapshot()
            let result = try await QRScanRequest(masked, supplied: codes).load(with: VisionImageReader())
            XCTAssertTrue(result.codes.isEmpty)
            XCTAssertEqual(board.changeCount, count)
        }
    }

    func testQRBoundaryStaleLibraryAndClosedPinCannotReplaceNewerScan() async throws {
        try await withWorkspace { w, _ in
            let doc = try QRArtwork(text: "第一张", side: 256).document
            let next = try QRArtwork(text: "第二张", side: 256).document
            let placement = PinPlacement(CGRect(x: 0, y: 0, width: 256, height: 256), screens: [])
            let pin = PinSession(
                controller: w.pins, state: PinState(placement: placement, hidden: true), document: doc)
            defer {
                w.scanHost.close()
                pin.shutdown()
            }
            let item = try w.store.saveWithImages(LibraryItem(kind: .capture), image: doc.composite)
            var changed = item
            changed.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 1, height: 1)]).encoded()
            _ = try w.store.saveWithImages(changed, image: doc.composite)
            w.scan(next, codes: [], present: false)
            let live = try self.hiddenScan(w)
            var rejected = 0
            w.scan(doc, codes: [], item: item, present: false) { rejected += 1 }
            XCTAssertTrue(live.canAct())
            pin.shutdown()
            w.scan(doc, codes: [], pin: pin, present: false) { rejected += 1 }
            XCTAssertEqual(rejected, 2)
            XCTAssertTrue(live.canAct())
            XCTAssertNil(pin.onScanInvalidated)
        }
    }

    func testQRBoundaryReentrantReplacementCannotHandOldActionsToAnotherPin() async throws {
        try await withWorkspace { w, _ in
            let doc = try QRArtwork(text: "第一张", side: 256).document
            let replacement = try QRArtwork(text: "最新", side: 256).document
            let placement = PinPlacement(CGRect(x: 0, y: 0, width: 256, height: 256), screens: [])
            let pin = PinSession(
                controller: w.pins, state: PinState(placement: placement, hidden: true), document: replacement)
            defer {
                w.scanHost.close()
                pin.shutdown()
            }
            var closed = 0
            w.scan(doc, codes: [], present: false) {
                w.scan(replacement, codes: [], pin: pin, present: false) { closed += 1 }
            }
            w.scan(doc, codes: [], present: false)
            let current = try self.hiddenScan(w)
            XCTAssertEqual(current.doc.id, replacement.id)
            XCTAssertTrue(current.canAct())
            pin.shutdown()
            XCTAssertEqual(closed, 1)
            XCTAssertNil(w.scanHost.window)
            XCTAssertFalse(current.canAct())
        }
    }

    func testQRBoundaryLatePinDecodeAfterRedactionCannotShowOrCopyUntilUndoAndFreshScan() async throws {
        try await withWorkspace { w, board in
            let doc = try QRArtwork(text: "海岸", side: 256).document
            let codes = try await VisionImageReader().detectQR(doc)
            XCTAssertEqual(codes.map(\.payload), ["海岸"])
            let placement = PinPlacement(CGRect(x: 0, y: 0, width: 256, height: 256), screens: [])
            let pin = PinSession(
                controller: w.pins, state: PinState(placement: placement, hidden: true), document: doc)
            defer {
                w.scanHost.close()
                pin.shutdown()
            }
            let canvas = try MarkupCanvas(document: doc)
            pin.attachEditor(canvas)
            let count = board.changeCount
            w.scan(doc, codes: codes, pin: pin, present: false)
            let old = try self.hiddenScan(w)
            let reader = QRHandoffReader(
                edit: {
                    canvas.tool = .mask
                    canvas.begin(at: CGPoint(x: 35, y: 36), clicks: 1)
                    canvas.end(at: CGPoint(x: 55, y: 59), shift: false)
                }, previous: codes)
            let session = QRScanSession()
            let request = QRScanRequest(doc)
            await session.read(request, with: reader, isCurrent: old.isCurrent)
            XCTAssertNil(session.response)
            XCTAssertNil(w.scanHost.window)
            XCTAssertNil(session.text(for: request, at: 0, canAct: old.canAct))
            let protected = try pin.currentImage()
            let flat = CaptureDocument(
                original: protected.composite, composite: protected.composite,
                markup: try protected.flattenedMarkup())
            let masked = try await QRScanRequest(flat, supplied: codes).load(with: VisionImageReader())
            XCTAssertTrue(masked.codes.isEmpty)
            canvas.undoStep()
            let visible = try pin.currentImage()
            w.scan(visible, codes: codes, pin: pin, present: false)
            let fresh = try self.hiddenScan(w)
            let key = QRScanRequest(visible, supplied: codes)
            await session.read(key, with: VisionImageReader(), isCurrent: fresh.isCurrent)
            XCTAssertNil(session.text(for: key, at: 0, canAct: old.canAct))
            XCTAssertEqual(session.text(for: key, at: 0, canAct: fresh.canAct), "海岸")
            // The old view's task can be enqueued before its window closes,
            // yet first reach the main actor after the replacement has loaded.
            await session.read(request, with: reader, isCurrent: old.isCurrent)
            XCTAssertEqual(session.text(for: key, at: 0, canAct: fresh.canAct), "海岸")
            canvas.redoStep()
            XCTAssertFalse(fresh.canAct())
            XCTAssertNil(w.scanHost.window)
            XCTAssertEqual(board.changeCount, count)
        }
    }
}
