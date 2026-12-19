import AppKit
import XCTest

@testable import AndThen

@MainActor private final class DeferredCopyTarget: PasteDestination {
    let bundle: String? = "org.example.original"
    let name: String? = "模拟来源"
    let documentURL: String? = "https://example.invalid/document"
    let selectedText: String? = nil
    var focus: () -> Bool = { true }
    var isCurrent: Bool { focus() }
    var copy: () -> Void = {}
    func validate() throws {}
    func send(_ key: Int) throws { copy() }
}

@MainActor final class ClipboardSourceResolutionTests: XCTestCase {
    private func isolated(_ body: (NSPasteboard, SystemPasteboard, ClipboardEngine) async throws -> Void) async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let board = NSPasteboard.withUniqueName()
        defer {
            board.releaseGlobally()
            try? FileManager.default.removeItem(at: root)
        }
        let access = SystemPasteboard(board)
        let engine = try ClipboardEngine(store: LibraryStore(root: root), board: access)
        engine.allowed = { _ in true }
        defer { engine.stop() }
        try await body(board, access, engine)
    }

    func testLeavingAndReturningBeforeRetryInvalidatesEmptyBoardObservation() async throws {
        try await isolated { board, _, engine in
            let target = DeferredCopyTarget()
            @MainActor func observe() {
                engine.poll { (target.bundle, target.name, false, { _ in (true, target.documentURL) }) }
            }
            board.clearContents()
            let waiting = board.changeCount
            observe()
            engine.leavingApplication(target.bundle)
            XCTAssertTrue(board.setString("迟到的文字", forType: .string))
            XCTAssertEqual(waiting, board.changeCount)
            observe()
            board.clearContents()
            XCTAssertTrue(board.setString("新复制", forType: .string))
            observe()
            engine.stop()
            XCTAssertEqual(try engine.store.items(kind: .clipboard).map(\.text), ["新复制"])
        }
    }

    func testSpecialDoesNotClaimSecondOwnerAfterWaitingForEmptyFirstOwner() async throws {
        try await isolated { board, _, engine in
            let target = DeferredCopyTarget()
            var checks = 0
            target.copy = { board.clearContents() }
            target.focus = {
                checks += 1
                if checks == 2 {
                    board.clearContents()
                    XCTAssertTrue(board.setString("另一次复制", forType: .string))
                }
                return true
            }
            do {
                _ = try await engine.special(from: target)
                XCTFail("专用复制不得把另一轮写入归到当前窗口")
            } catch InputFailure.noCopy {}
            engine.stop()
            XCTAssertTrue(try engine.store.items(kind: .clipboard).isEmpty)
            XCTAssertNil(engine.promptClipboard().app)
        }
    }

    func testRTFCanRecoverSingleMissingOrMalformedTextWithoutLosingValidHTML() async throws {
        try await isolated { board, access, _ in
            let rtf = Data(#"{\rtf1\ansi\b Coast}"#.utf8)
            let html = Data("<b>Coast</b>".utf8)
            for plain in [nil, Data(), Data([0xff, 0xfe, 0xff])] as [Data?] {
                board.clearContents()
                let item = NSPasteboardItem()
                if let plain { XCTAssertTrue(item.setData(plain, forType: .string)) }
                XCTAssertTrue(item.setData(rtf, forType: .rtf))
                XCTAssertTrue(item.setData(html, forType: .html))
                XCTAssertTrue(board.writeObjects([item]))
                let value = try access.read()
                XCTAssertEqual(value.text, "Coast")
                XCTAssertEqual(value.formats, ["public.rtf": rtf, "public.html": html])
                try access.write(value)
                XCTAssertEqual(board.data(forType: .string), Data("Coast".utf8))
                XCTAssertEqual(board.data(forType: .html), html)
            }
        }
    }

    func testValidRTFWithDifferentBodyCannotReplaceSelectedTextOnRestoreOrWrite() async throws {
        try await isolated { board, access, engine in
            let item = NSPasteboardItem()
            XCTAssertTrue(item.setString("Coast", forType: .string))
            XCTAssertTrue(item.setData(Data(#"{\rtf1\ansi\b Wrong}"#.utf8), forType: .rtf))
            XCTAssertTrue(board.writeObjects([item]))
            let value = try access.read()
            XCTAssertEqual(value.text, "Coast")
            let event = UsageEvent(action: .copy, format: value.format, payload: value.serialized)
            let row = try engine.store.addClipboard(.init(kind: .clipboard, text: value.text), event: event)
            XCTAssertThrowsError(try PasteContent(row, store: engine.store, event: event))
            let bytes = try XCTUnwrap(value.serialized)
            XCTAssertThrowsError(try ClipboardFormattedPreview.decode(bytes, matching: value.text))
            let original = board.changeCount
            XCTAssertThrowsError(try access.write(value))
            XCTAssertEqual(board.changeCount, original)
            let plain = try PasteContent(row, store: engine.store, event: event, plain: true)
            XCTAssertEqual(plain.text, "Coast")
            var alternative = value
            let html = Data("<strong>Coast</strong>".utf8)
            alternative.formats["public.html"] = html
            let fallback = try XCTUnwrap(alternative.serialized)
            XCTAssertNil(try ClipboardFormattedPreview.decode(fallback, matching: alternative.text))
            try access.write(alternative)
            XCTAssertNil(board.data(forType: .rtf))
            XCTAssertEqual(board.data(forType: .html), html)
        }
    }

    func testRTFWithConvertedNewlinesStillWorksButCannotFollowAChangedBody() async throws {
        try await isolated { board, access, engine in
            let rtf = Data(#"{\rtf1\ansi\b First\par Second}"#.utf8)
            let content = PasteContent(text: "First\r\nSecond", formats: ["public.rtf": rtf])
            let event = UsageEvent(action: .copy, format: content.format, payload: content.serialized)
            let row = try engine.store.addClipboard(.init(kind: .clipboard, text: content.text), event: event)
            var restored = try PasteContent(row, store: engine.store, event: event)
            try access.write(restored)
            XCTAssertEqual(board.data(forType: .rtf), rtf)
            XCTAssertEqual(board.data(forType: .string), Data(content.text.utf8))
            restored.text = "Replacement"
            let before = board.changeCount
            XCTAssertThrowsError(try access.write(restored))
            XCTAssertEqual(board.changeCount, before)
        }
    }
}
