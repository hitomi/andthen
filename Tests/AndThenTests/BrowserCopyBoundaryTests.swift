import AppKit
import XCTest

@testable import AndThen

@MainActor private final class BrowserCopyTarget: PasteDestination {
    var name: String? = "模拟浏览器"
    var bundle: String? = "com.google.Chrome"
    var documentURL: String? = "https://example.invalid/selected"
    var selectedText: String? {
        XCTFail("专用复制不应读取辅助功能选文")
        return nil
    }
    var isCurrent = true
    var onCopy: () -> Void = {}
    func validate() throws { guard isCurrent else { throw InputFailure.noTarget } }
    func send(_ key: Int) throws { onCopy() }
}

@MainActor final class BrowserCopyBoundaryTests: XCTestCase {
    private func isolated(_ run: (ClipboardEngine, BrowserCopyTarget, NSPasteboard) async throws -> Void) async throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let board = NSPasteboard.withUniqueName()
        defer {
            board.releaseGlobally()
            try? FileManager.default.removeItem(at: folder)
        }
        let engine = try ClipboardEngine(store: LibraryStore(root: folder), board: SystemPasteboard(board))
        defer { engine.stop() }
        engine.allowed = { _ in true }
        try await run(engine, BrowserCopyTarget(), board)
    }

    private func simulate(_ target: BrowserCopyTarget, _ board: NSPasteboard, copied: String,
                          marker: String? = nil, html: Data? = nil) {
        target.onCopy = {
            board.clearContents()
            let item = NSPasteboardItem()
            XCTAssertTrue(item.setData(Data(copied.utf8), forType: .string))
            if let marker { XCTAssertTrue(item.setString(marker, forType: .init("org.nspasteboard.source"))) }
            if let html { XCTAssertTrue(item.setData(html, forType: .html)) }
            XCTAssertTrue(board.writeObjects([item]))
        }
    }

    func testCopyHandlerCanReplaceEntireSelectionAndAddAttribution() async throws {
        try await isolated { engine, target, board in
            let text = "完全改写\n附加说明"
            simulate(target, board, copied: text)
            let result = try await engine.special(from: target)
            XCTAssertEqual(result.value.text, text)
            XCTAssertEqual(result.app, target.name)
            XCTAssertEqual(result.url, target.documentURL)
            XCTAssertNotNil(result.copyEventID)
            XCTAssertEqual(board.string(forType: .string), text)
            engine.stop()
            let row = try XCTUnwrap(engine.store.items().first)
            XCTAssertEqual(row.text, text)
            XCTAssertEqual(row.recentCopy?.id, result.copyEventID)
        }
    }

    func testWebDocumentKeepsOriginalRichFormatAndSourceAcrossRepeatedCopies() async throws {
        try await isolated { engine, target, board in
            target.bundle = "org.example.browser"
            let html = Data("<b>Café</b>  正文".utf8)
            let text = "Cafe\u{301}  正文\n"
            simulate(target, board, copied: text, marker: target.bundle, html: html)
            for _ in 0..<2 {
                let source = try await engine.special(from: target)
                XCTAssertEqual(source.value.formats["public.html"], html)
                XCTAssertEqual(source.url, target.documentURL)
            }
            engine.stop()
            let rows = try engine.store.items()
            XCTAssertEqual(rows.count, 1)
            let row = try XCTUnwrap(rows.first)
            XCTAssertEqual(Data(row.text.utf8), Data(text.utf8))
            XCTAssertEqual(row.events.map(\.url), [target.documentURL, target.documentURL])
        }
    }

    func testChromeGeneratedListsTablesAndParagraphsKeepTheClipboardBoundaries() async throws {
        try await isolated { engine, target, board in
            let cases = [
                ("word\n\nexample.", "<p>word</p><p>example.</p>"),
                ("甲\t乙\n丙\t丁", "<table><tr><td>甲</td><td>乙</td></tr><tr><td>丙</td><td>丁</td></tr></table>"),
                ("父\n子\nNext", "<ul><li>父<ul><li>子</li></ul></li><li>Next</li></ul>"),
                ("报告\nABC", "<ol start=\"4\"><li>报告</li><li>ABC</li></ol>"),
                ("👨‍👩‍👦\n\n⚠️ 文字", "<p>👨‍👩‍👦</p><p>⚠️ 文字</p>"),
                ("图  说明", "<img alt='图'><span>  说明</span>")
            ]
            for (text, fragment) in cases {
                let html = Data(("<meta charset='utf-8'>" + fragment).utf8)
                simulate(target, board, copied: text, html: html)
                let result = try await engine.special(from: target)
                XCTAssertEqual(result.url, target.documentURL)
                XCTAssertEqual(result.value.text, text)
                XCTAssertEqual(result.value.formats["public.html"], html)
                XCTAssertNotNil(result.copyEventID)
            }
            engine.stop()
            XCTAssertEqual(try engine.store.items(kind: .clipboard).count, cases.count)
        }
    }

    func testPausedRecordingStillReturnsRichContent() async throws {
        try await isolated { engine, target, board in
            engine.allowed = { _ in false }
            let html = Data("<span>实际复制</span>".utf8)
            simulate(target, board, copied: "实际复制", html: html)
            let result = try await engine.special(from: target)
            XCTAssertEqual(result.value.text, "实际复制")
            XCTAssertEqual(result.value.formats["public.html"], html)
            XCTAssertNil(result.copyEventID)
            engine.stop()
            XCTAssertTrue(try engine.store.items().isEmpty)
        }
    }

    func testExplicitSourceConflictOrLostFocusStillCancelsCopy() async throws {
        try await isolated { engine, target, board in
            for marker in ["", "org.example.other"] {
                simulate(target, board, copied: "A B", marker: marker)
                do { _ = try await engine.special(from: target); XCTFail("错误来源") }
                catch InputFailure.noCopy {}
            }
            simulate(target, board, copied: "A B")
            let copy = target.onCopy
            target.onCopy = { [weak target] in copy(); target?.isCurrent = false }
            do { _ = try await engine.special(from: target); XCTFail("失去焦点") }
            catch InputFailure.noTarget {}
            engine.stop()
            XCTAssertTrue(try engine.store.items().isEmpty)
        }
    }

    func testHTMLSourceAddressCannotReplaceTheTargetURL() async throws {
        try await isolated { engine, target, board in
            let html = Data("SourceURL:https://other.invalid/\r\n<html><body>其他文字</body></html>".utf8)
            simulate(target, board, copied: "其他文字", marker: target.bundle, html: html)
            let result = try await engine.special(from: target)
            XCTAssertEqual(result.url, target.documentURL)
            XCTAssertEqual(result.value.formats["public.html"], html)
            engine.stop()
            XCTAssertEqual(try engine.store.items().first?.recentCopy?.url, target.documentURL)
        }
    }

    func testUnchangedClipboardAndUnfinishedWriteRemainDistinct() async throws {
        try await isolated { engine, target, board in
            XCTAssertTrue(board.setString("网页 内容", forType: .string))
            do { _ = try await engine.special(from: target); XCTFail("不能沿用旧的内容") }
            catch InputFailure.copyTimeout {}
            target.onCopy = { board.clearContents() }
            do { _ = try await engine.special(from: target); XCTFail("不能把清空当成复制") }
            catch InputFailure.copyIncomplete {}
            engine.stop()
            XCTAssertTrue(try engine.store.items().isEmpty)
        }
    }
}
