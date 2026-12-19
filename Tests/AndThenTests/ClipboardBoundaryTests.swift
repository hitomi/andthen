import AppKit
import XCTest

@testable import AndThen

@MainActor final class ClipboardBoundaryTests: XCTestCase {
    private func withBoard(_ body: (NSPasteboard, SystemPasteboard) throws -> Void) throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        try body(board, SystemPasteboard(board))
    }

    private func image() throws -> Data {
        let context = try CaptureBitmap.context(CGSize(width: 48, height: 20))
        context.setFillColor(CaptureColor.scarlet.color)
        context.fill(CGRect(x: 0, y: 0, width: 48, height: 20))
        return try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
    }

    func testMultipleTextItemsPreserveLiteralUTF8AndAppKitSeparators() throws {
        try withBoard { board, system in
            let lines = ["\u{FEFF}首段\n", "\u{FEFF}e\u{301}\u{0} 🧭", "  "]
            let items = lines.map { line in
                let item = NSPasteboardItem()
                XCTAssertTrue(item.setString(line, forType: .string))
                return item
            }
            XCTAssertTrue(board.writeObjects(items))
            let content = try system.read()
            XCTAssertEqual(Array(content.text.utf8), Array(lines.joined(separator: "\n").utf8))
            XCTAssertTrue(content.formats.isEmpty)
            try system.write(content)
            XCTAssertEqual(board.data(forType: .string), Data(content.text.utf8))
        }
    }

    func testInvalidImageCannotReplaceClipboardOrTouchTimeline() throws {
        try withBoard { board, system in
            let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            defer { try? FileManager.default.removeItem(at: root) }
            let store = try LibraryStore(root: root)
            let engine = ClipboardEngine(store: store, board: system)
            engine.allowed = { _ in true }
            defer { engine.stop() }
            let png = try image()
            try system.write(PasteContent(text: "保留"))
            let before = board.changeCount
            for fragment in [png.prefix(24), png.dropLast(20)] {
                let item = try store.saveWithImages(LibraryItem(kind: .clipboard), image: Data(fragment),
                                                    event: UsageEvent(action: .copy))
                XCTAssertThrowsError(try engine.send(PasteContent(item, store: store), from: item, to: nil))
                XCTAssertEqual(try store.item(id: item.id)?.events.count, 1)
                XCTAssertEqual(board.changeCount, before)
                XCTAssertEqual(board.string(forType: .string), "保留")
            }
        }
    }

    func testBrokenPNGCanUseCompleteAlternativeButCannotBeRecordedAlone() throws {
        try withBoard { board, system in
            let png = try image()
            let damaged = Data(png.dropLast(20))
            func place(_ tiff: Data?) {
                let item = NSPasteboardItem()
                XCTAssertTrue(item.setData(damaged, forType: .png))
                if let tiff { XCTAssertTrue(item.setData(tiff, forType: .tiff)) }
                board.clearContents()
                XCTAssertTrue(board.writeObjects([item]))
            }
            place(nil)
            XCTAssertThrowsError(try system.read())
            let tiff = try XCTUnwrap(NSBitmapImageRep(data: png)?.tiffRepresentation)
            place(tiff)
            XCTAssertEqual(try system.read().image, tiff)
            try system.write(PasteContent(image: tiff))
            let output = try XCTUnwrap(board.data(forType: .png))
            XCTAssertEqual(try CaptureBitmap.image(output).captureSize, CGSize(width: 48, height: 20))
        }
    }

    func testFileReferencesCannotResolveToAnotherNameOrDropInvalidPart() throws {
        try withBoard { board, system in
            func place(_ raw: String) {
                let item = NSPasteboardItem()
                XCTAssertTrue(item.setString(raw, forType: .fileURL))
                XCTAssertTrue(item.setString("不可自动粘贴的备用文本", forType: .string))
                board.clearContents()
                XCTAssertTrue(board.writeObjects([item]))
            }
            for raw in ["file:///tmp/a?b", "file:///tmp/a#b", "file:///tmp/one%00two",
                        "file:///tmp/a%2Fb", "file://any@localhost:42/tmp/a"] {
                place(raw)
                XCTAssertThrowsError(try system.read(), raw)
            }
            let literal = "/tmp/海 #?%2F%00.txt"
            place(URL(fileURLWithPath: literal).absoluteString)
            XCTAssertEqual(try system.read().files, [literal])
        }
    }
}

extension WorkspaceTests {
    func testClipboardBoundaryCorruptRichDataDoesNotReplaceSelectedText() async throws {
        try await withWorkspace { w, board in
            let clean = PasteContent(text: "四月", formats: ["public.html": Data("<b>四月</b>".utf8)])
            let other = PasteContent(text: "九月", formats: ["public.html": Data("<i>九月</i>".utf8)])
            let event = UsageEvent(action: .copy, app: "浏览器", url: "https://example.org/one",
                                   format: clean.format, payload: clean.serialized)
            let row = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: clean.text), event: event)
            // Structurally valid data from another record must not be pasted
            // when an intact plain text preview still shows the original.
            try w.store.db.run("UPDATE formats SET bytes=?", [.blob(try XCTUnwrap(other.serialized))])
            let before = board.changeCount
            let latest = try XCTUnwrap(w.store.item(id: row.id))
            let plan = PastePlan(latest, event: event)
            XCTAssertThrowsError(try w.input.content(plan)) { error in
                XCTAssertTrue(error.localizedDescription.contains("纯文本"))
            }
            XCTAssertThrowsError(try PasteContent(latest, store: w.store))
            XCTAssertEqual(board.changeCount, before)
            var selected: ContentSource?
            w.input.onAction = { _, source in selected = source }
            w.input.act(.chooseAI, latest)
            XCTAssertEqual(selected?.value.text, clean.text)
            XCTAssertEqual(selected?.app, event.app)
            XCTAssertEqual(selected?.url, event.url)
            XCTAssertTrue(selected?.value.formats.isEmpty == true)
            XCTAssertEqual(board.changeCount, before)
            let (item, plain) = try w.input.content(PastePlan(latest, event: event, plain: true))
            try w.clipboard.send(plain, from: item, to: nil)
            XCTAssertEqual(board.string(forType: .string), clean.text)
            XCTAssertNil(board.data(forType: .html))
        }
    }

    func testClipboardBoundaryUnsupportedOrMissingStyleAllowsExplicitPlainCopy() async throws {
        try await withWorkspace { w, _ in
            let unknown = PasteContent(text: "保留", formats: ["unknown": Data([1])])
            for bytes in [nil, unknown.serialized, Data([0, 1])] {
                let copy = UsageEvent(action: .copy, format: "原格式", payload: bytes)
                let record = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: unknown.text), event: copy)
                XCTAssertThrowsError(try w.input.content(PastePlan(record, event: copy))) { error in
                    XCTAssertTrue(error.localizedDescription.contains("纯文本"))
                }
                let plain = try w.input.content(PastePlan(record, event: copy, plain: true)).1
                XCTAssertEqual(plain.text, unknown.text)
                XCTAssertTrue(plain.formats.isEmpty)
                var selected: String?
                w.input.onAction = { _, source in selected = source.value.text }
                w.input.act(.chooseScript, record)
                XCTAssertEqual(selected, unknown.text)
            }
        }
    }
}

extension WorkspaceTests {
    func testClipboardBoundaryRecommendationsOnlyOfferEnabledScripts() async throws {
        try await withWorkspace { w, board in
            let before = board.changeCount
            let scripts = w.scripts
            var json: [String] { w.input.followUps.recommended(ContentSuggestion.detect("[1]")).map(\.name) }
            var encoded: [String] { w.input.followUps.recommended(ContentSuggestion.detect("SGVsbG8=")).map(\.name) }
            XCTAssertEqual(json, ["整理 JSON", "压缩 JSON"])
            XCTAssertEqual(encoded, ["Base64 解码"])
            var list = scripts.scripts
            let pretty = try XCTUnwrap(list.firstIndex { $0.name == "整理 JSON" })
            list[pretty].enabled = false
            try scripts.commit(list)
            XCTAssertEqual(json, ["压缩 JSON"])
            list[pretty].enabled = true
            list.removeAll { $0.name == "压缩 JSON" }
            let decode = try XCTUnwrap(list.firstIndex { $0.name == "Base64 解码" })
            list[decode].name = "我的脚本"
            try scripts.commit(list)
            XCTAssertEqual(json, ["整理 JSON"])
            XCTAssertTrue(encoded.isEmpty)
            list.append(UserScript(name: UserScript.decodeBase64.name))
            list[pretty].code = "return input"
            try scripts.commit(list)
            XCTAssertTrue(encoded.isEmpty)
            XCTAssertTrue(json.isEmpty)
            XCTAssertThrowsError(try w.runner.run(.script(UserScript.formatJSON),
                source: ContentSource(value: PasteContent(text: "[1]"), origin: "测试")))
            XCTAssertNil(scripts.tip)
            XCTAssertEqual(board.changeCount, before)
            XCTAssertTrue(try w.store.items().isEmpty)
        }
    }
}
