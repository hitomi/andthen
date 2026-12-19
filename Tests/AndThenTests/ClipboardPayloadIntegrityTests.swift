import AppKit
import XCTest

@testable import AndThen

@MainActor private final class PayloadTarget: PasteDestination {
    let name: String? = "模拟应用"
    let bundle: String? = "org.example.fake"
    let documentURL: String? = "https://example.invalid/selected"
    var selectedText: String?
    var isCurrent = true
    var onValidate: () throws -> Void = {}
    var onSend: () throws -> Void = {}
    var sent = 0
    func validate() throws { try onValidate() }
    func send(_ key: Int) throws {
        sent += 1
        try onSend()
    }
}

@MainActor final class ClipboardPayloadIntegrityTests: XCTestCase {
    private func fixture(_ body: (NSPasteboard, SystemPasteboard, ClipboardEngine) async throws -> Void) async throws {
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

    func testInvalidInnerRepresentationCannotReplaceBoardOrAppendUse() async throws {
        try await fixture { board, access, engine in
            try access.write(PasteContent(text: "保留"))
            let generation = board.changeCount
            for (format, data) in [
                ("public.rtf", Data("一段普通文字".utf8)),
                ("public.rtf", Data(#"{\rtf1\ansi truncated"#.utf8)),
                ("public.rtf", Data(#"{\rtf1\ansi missing root {\b text}"#.utf8)),
                ("public.html", Data([0x89, 0x50, 0x4e, 0x47, 0, 0xff])),
                ("public.html", Data("<span class=\"title\"".utf8)),
                ("public.html", Data("<meta charset='utf-8'><span class=\"title\"".utf8))
            ] {
                let value = PasteContent(text: "正文", formats: [format: data])
                let event = UsageEvent(action: .copy, format: value.format, payload: value.serialized)
                let item = try engine.store.addClipboard(.init(kind: .clipboard, text: value.text), event: event)
                XCTAssertThrowsError(try PasteContent(item, store: engine.store, event: event), "\(format) \(data.count)") { error in
                    guard case InputFailure.originalFormat = error else { return XCTFail("\(error)") }
                }
                XCTAssertThrowsError(try access.write(value))
                let plain = try PasteContent(item, store: engine.store, event: event, plain: true)
                XCTAssertEqual(plain.text, value.text)
                XCTAssertTrue(plain.formats.isEmpty)
                XCTAssertEqual(board.changeCount, generation)
            }
            XCTAssertEqual(try access.read().text, "保留")
        }
    }

    func testRTFPasteTwiceThenCopyPreservesStyleAndDistinctEvents() async throws {
        try await fixture { board, _, engine in
            let rtf = Data(#"{\rtf1\ansi {\b Test} \{a\}}"#.utf8)
            let value = PasteContent(text: "Test {a}", formats: ["public.rtf": rtf])
            let copy = UsageEvent(action: .copy, app: "源应用", format: value.format, payload: value.serialized)
            let item = try engine.store.addClipboard(.init(kind: .clipboard, text: value.text), event: copy)
            try engine.store.addClipboard(.init(kind: .clipboard, text: "另一条"))
            let target = PayloadTarget()
            var restored = try PasteContent(item, store: engine.store, event: copy)
            try engine.send(restored, from: item, to: target)
            try engine.send(restored, from: item, to: target)
            try engine.send(restored, from: item, to: nil)
            XCTAssertEqual(target.sent, 2)
            XCTAssertEqual(board.data(forType: .rtf), rtf)
            restored.formats["public.rtf"] = Data([4, 5, 6])
            XCTAssertThrowsError(try engine.send(restored, from: item, to: nil))
            XCTAssertEqual(board.data(forType: .rtf), rtf)
            let reopened = try LibraryStore(root: engine.store.root, requireExisting: true)
            let history = try reopened.items(kind: .clipboard)
            XCTAssertEqual(history.count, 2)
            let first = try XCTUnwrap(history.first)
            XCTAssertEqual(first.id, item.id)
            XCTAssertEqual(first.created, item.created)
            XCTAssertEqual(first.events.map(\.action), [.copy, .paste, .paste, .copy])
            XCTAssertEqual(first.events.last?.app, "源应用")
            XCTAssertEqual(try XCTUnwrap(first.events.first?.date).timeIntervalSince1970,
                           first.lastUsed.timeIntervalSince1970, accuracy: 0.000001)
            XCTAssertEqual(try PasteContent(first, store: reopened).formats, value.formats)
        }
    }

    func testValidHTMLSurvivesBrokenRTFWithoutPublishingBrokenType() async throws {
        try await fixture { board, access, engine in
            for encoding: String.Encoding in [.utf8, .utf16] {
                let html = try XCTUnwrap("<strong>原文</strong>".data(using: encoding))
                let source = PasteContent(text: "原文", formats: ["public.rtf": Data([1, 2]), "public.html": html])
                let copy = UsageEvent(action: .copy, format: source.format, payload: source.serialized)
                let item = try engine.store.addClipboard(.init(kind: .clipboard, text: source.text), event: copy)
                let restored = try PasteContent(item, store: engine.store, event: copy)
                XCTAssertEqual(restored.formats, ["public.html": html])
                try access.write(restored)
                XCTAssertEqual(board.data(forType: .html), html)
                XCTAssertFalse(board.types?.contains(.rtf) == true)
            }
        }
    }

    func testRTFOnlyAndMixedMultipleItemsKeepEveryParagraphWithoutFirstStyle() async throws {
        try await fixture { board, access, _ in
            for plainSecond in [false, true] {
                let first = NSPasteboardItem()
                let next = NSPasteboardItem()
                XCTAssertTrue(first.setData(Data(#"{\rtf1\ansi\b First}"#.utf8), forType: .rtf))
                if plainSecond {
                    XCTAssertTrue(next.setString(" Next ", forType: .string))
                } else {
                    XCTAssertTrue(next.setData(Data(#"{\rtf1\ansi  Next }"#.utf8), forType: .rtf))
                }
                board.clearContents()
                XCTAssertTrue(board.writeObjects([first, next]))
                let value = try access.read()
                XCTAssertEqual(value.text, "First\n Next ")
                XCTAssertTrue(value.formats.isEmpty)
            }
        }
    }

    func testFileDisappearingAfterWriteCancelsFinalDispatchAndRecordsCopyOnly() async throws {
        try await fixture { _, _, engine in
            let file = engine.store.root.appendingPathComponent("测试文件")
            try Data([0xff]).write(to: file)
            let item = try engine.store.addClipboard(.init(kind: .clipboard, filePaths: [file.path]))
            let target = PayloadTarget()
            var calls = 0
            target.onValidate = {
                calls += 1
                if calls == 2 { try FileManager.default.removeItem(at: file) }
            }
            let value = try PasteContent(item, store: engine.store)
            XCTAssertThrowsError(try engine.send(value, from: item, to: target))
            XCTAssertEqual(target.sent, 0)
            XCTAssertEqual(try engine.store.usageMetadata(id: item.id).map(\.action), [.copy, .copy])
        }
    }

    func testSpecialCopyUsesFilePayloadEvenWhenSelectionIsText() async throws {
        try await fixture { _, access, engine in
            let file = engine.store.root.appendingPathComponent("复制的文件")
            try Data([0x77]).write(to: file)
            let target = PayloadTarget()
            target.selectedText = "只选择了文本"
            target.onSend = { try access.write(PasteContent(files: [file.path])) }
            let result = try await engine.special(from: target)
            XCTAssertEqual(result.value.files, [file.path])
            XCTAssertEqual(result.url, target.documentURL)
            engine.stop()
            XCTAssertEqual(try engine.store.items(kind: .clipboard).first?.filePaths, [file.path])
        }
    }
}
