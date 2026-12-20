import AppKit
import Carbon.HIToolbox
import XCTest

@testable import AndThen

extension WorkspaceTests {
    func testClipboardPeekFreezesBoardAndPagesWithoutCopyingOrPasting() async throws {
        try await withWorkspace { w, board in
            let old = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "earlier", pinned: Date()))
            _ = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "live"))
            let recent = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "newer"))
            try SystemPasteboard(board).write(PasteContent(text: "live"))
            let change = board.changeCount
            let input = w.input
            input.peek(present: false)
            let pages = try XCTUnwrap(input.peekPages)
            let first = try XCTUnwrap(pages.source)
            XCTAssertEqual(first.value.text, "live")
            try await waitUntil { pages.count == 3 }
            _ = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "later"))
            @MainActor func press(_ code: Int) throws {
                let event = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [],
                    timestamp: 0, windowNumber: 0, context: nil, characters: "",
                    charactersIgnoringModifiers: "", isARepeat: false, keyCode: UInt16(code)))
                XCTAssertTrue(input.handle(event, marked: false))
            }
            try press(kVK_RightArrow)
            try await waitUntil { pages.source?.item?.id == recent.id }
            input.dispatch(.copy, first)
            XCTAssertEqual(input.mode, .peek)
            try press(kVK_RightArrow)
            try press(kVK_RightArrow)
            try await waitUntil { pages.source?.item?.id == old.id }
            try press(kVK_LeftArrow)
            try press(kVK_LeftArrow)
            XCTAssertEqual(pages.source?.value.text, "live")
            try press(kVK_Escape)
            XCTAssertNil(input.peekPages)
            XCTAssertEqual(input.mode, .none)
            XCTAssertEqual(board.changeCount, change)
            XCTAssertEqual(try w.store.item(id: recent.id)?.events.count, 1)
        }
    }

    func testClipboardPeekShowsUnrecordedImageWithMasksAndSkipsMissingHistory() async throws {
        try await withWorkspace { w, board in
            w.prefs.record = false
            _ = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "A reference from the previous page."))
            let removed = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "removed"))
            let bytes = try QRArtwork(text: "AndThen", side: 360).png
            let mask = CGRect(x: 0, y: 0, width: 0.5, height: 0.5)
            try w.clipboard.copy(PasteContent(image: bytes, masks: CaptureMarkup(sealedMasks: [mask]).encoded()))
            let initial = board.changeCount
            let input = w.input
            input.peek(present: false)
            let pages = try XCTUnwrap(input.peekPages)
            try await waitUntil { pages.count == 3 }
            let image = try XCTUnwrap(pages.source)
            XCTAssertEqual(image.value.image, bytes)
            XCTAssertEqual(try CaptureMarkup.decode(image.value.masks).sealedMasks, [mask])
            try w.store.delete(id: removed.id)
            pages.move(1)
            try await waitUntil { pages.issue != nil }
            XCTAssertNil(pages.source)
            pages.move(1)
            try await waitUntil { pages.source?.value.isText == true }
            XCTAssertEqual(board.changeCount, initial)
            XCTAssertEqual(try w.store.clipboardIDs().count, 1)
            input.peek(present: false)
            XCTAssertEqual(input.mode, .none)
        }
    }

    func testClipboardPeekLoadsOlderImagesAndUsesTheSelectedCopy() async throws {
        try await withWorkspace { w, board in
            w.prefs.record = false
            let bytes = try QRArtwork(text: "history", side: 360).png
            let event = UsageEvent(action: .copy, app: "Browser", url: "https://example.invalid/page")
            let original = try w.store.saveWithImages(LibraryItem(kind: .clipboard), image: bytes, event: event)
            for n in 0..<35 {
                _ = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: String(n)))
            }
            try SystemPasteboard(board).write(PasteContent(text: "unrecorded"))
            w.input.peek(present: false)
            let pages = try XCTUnwrap(w.input.peekPages)
            try await waitUntil { pages.total == 37 }
            XCTAssertEqual(pages.count, 37)
            pages.move(36)
            try await waitUntil { pages.source != nil }
            let source = try XCTUnwrap(pages.source)
            XCTAssertEqual(source.item?.id, original.id)
            XCTAssertEqual(source.value.image, bytes)
            XCTAssertEqual(source.app, event.app)
            XCTAssertEqual(source.url, event.url)
            var received: UUID?
            w.input.onAction = { action, page in
                if case .ocr = action { received = page.item?.id }
            }
            w.input.dispatch(.ocr, source)
            XCTAssertEqual(received, original.id)
            XCTAssertEqual(w.input.mode, .none)
            XCTAssertEqual(try w.clipboard.current().text, "unrecorded")
        }
    }

    func testClipboardHintFollowsHistoryPauseAndResume() async throws {
        try await withWorkspace { w, board in
            w.prefs.record = false
            w.prefs.copyHint = true
            w.input.start()
            var shown = [Int]()
            w.clipboard.onHint = { _, generation in shown.append(generation) }
            @MainActor func externalCopy(_ text: String) throws {
                try SystemPasteboard(board).write(PasteContent(text: text))
                w.clipboard.poll { ("org.example.editor", "Editor", false, { _ in (false, nil) }) }
            }
            try externalCopy("disabled")
            XCTAssertTrue(shown.isEmpty)
            w.prefs.record = true
            try externalCopy("recorded")
            let first = try XCTUnwrap(shown.first)
            XCTAssertTrue(w.clipboard.canOpenHint(first))
            w.prefs.record = false
            XCTAssertFalse(w.clipboard.canOpenHint(first))
            try externalCopy("paused")
            w.prefs.record = true
            XCTAssertTrue(w.prefs.copyHint)
            try externalCopy("resumed")
            XCTAssertEqual(shown.count, 2)
            w.prefs.copyHint = false
            try externalCopy("history only")
            XCTAssertEqual(shown.count, 2)
            w.clipboard.stop()
            XCTAssertEqual(try w.store.clipboardIDs().count, 3)
        }
    }

    func testClipboardPeekRejectsConcealedBoardEvenWithHistory() async throws {
        try await withTestClipboard { board, _, engine in
            _ = try engine.store.addClipboard(LibraryItem(kind: .clipboard, text: "earlier"))
            board.clearContents()
            board.setString("do not read", forType: .string)
            board.setData(Data(), forType: .init("org.nspasteboard.ConcealedType"))
            XCTAssertThrowsError(try ClipboardPeek(engine: engine, anchor: .zero)) { error in
                guard case InputFailure.sensitive = error else { return XCTFail("Unexpected error") }
            }
        }
    }
}
