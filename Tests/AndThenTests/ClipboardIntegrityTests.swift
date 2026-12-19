import AppKit
import XCTest
@testable import AndThen

@MainActor private final class ClipboardVerificationTarget: PasteDestination {
    var name: String? = "测试编辑器"
    var bundle: String? = "org.example.testeditor"
    var isCurrent = true
    var documentURL: String? = "https://example.org/selected"
    var selectedText: String?
    var onValidate: () throws -> Void = {}
    var onSend: () throws -> Void = {}
    var issued = 0
    func validate() throws { try onValidate() }
    func send(_ key: Int) throws {
        issued += 1
        try onSend()
    }
}

final class ClipboardIntegrityTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    @MainActor private func text(_ text: String, source: String? = nil, html: String? = nil) -> NSPasteboardItem {
        let item = NSPasteboardItem()
        XCTAssertTrue(item.setString(text, forType: .string))
        if let source { XCTAssertTrue(item.setString(source, forType: .init("org.nspasteboard.source"))) }
        if let html { XCTAssertTrue(item.setData(Data(html.utf8), forType: .html)) }
        return item
    }

    @MainActor func testConflictingSourceMarkersCannotBypassExcludedApplication() throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let access = SystemPasteboard(board)
        let engine = try ClipboardEngine(store: LibraryStore(root: root), board: access)
        engine.allowed = { $0 != "org.example.excluded" }
        let start = board.changeCount
        board.clearContents()
        XCTAssertTrue(board.writeObjects([
            text("公开", source: "org.example.editor"), text("排除", source: "org.example.excluded")
        ]))
        XCTAssertNotEqual(start, board.changeCount)
        XCTAssertEqual(access.sourceMarker, "")
        engine.poll { ("org.example.editor", "模拟编辑器", false, { _ in (false, nil) }) }
        engine.stop()
        XCTAssertTrue(try engine.store.items().isEmpty)
    }

    @MainActor func testMultipleTextItemsMustNotPasteOneItemsRichFormatForAll() throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let access = SystemPasteboard(board)
        XCTAssertTrue(board.writeObjects([
            text("甲", html: "<b>甲</b>"), text("乙", html: "<i>乙</i>")
        ]))
        let value = try access.read()
        XCTAssertTrue(value.text.contains("甲") && value.text.contains("乙"))
        XCTAssertTrue(value.formats.isEmpty)
    }

    @MainActor func testSpecialCopyUsesTransformedTextWithMatchingAppMarker() async throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let access = SystemPasteboard(board)
        let engine = try ClipboardEngine(store: LibraryStore(root: root), board: access)
        engine.allowed = { _ in true }
        let target = ClipboardVerificationTarget()
        let content = text("编辑器格式化后的内容", source: target.bundle)
        target.selectedText = "当前选择"
        target.onSend = {
            let start = board.changeCount
            board.clearContents()
            XCTAssertTrue(board.writeObjects([content]))
            XCTAssertNotEqual(start, board.changeCount)
            XCTAssertEqual(access.sourceMarker, "org.example.testeditor")
        }
        let result = try await engine.special(from: target)
        XCTAssertEqual(result.value.text, "编辑器格式化后的内容")
        engine.stop()
        XCTAssertEqual(try engine.store.items().map(\.text), ["编辑器格式化后的内容"])
    }

    @MainActor func testDeleteDuringTargetValidationCannotWriteStaleHistoryContent() throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let access = SystemPasteboard(board)
        let store = try LibraryStore(root: root)
        let engine = ClipboardEngine(store: store, board: access)
        defer { engine.stop() }
        let item = try store.addClipboard(LibraryItem(kind: .clipboard, text: "旧记录"))
        let target = ClipboardVerificationTarget()
        let count = access.count
        target.onValidate = {
            if try store.item(id: item.id) != nil { try store.delete(id: item.id) }
        }
        XCTAssertThrowsError(try engine.send(PasteContent(text: item.text), from: item, to: target))
        XCTAssertEqual(target.issued, 0)
        XCTAssertEqual(access.count, count)
    }

    @MainActor func testSpecialCopyEventFollowsExactVersionDespitePinAndDeduplication() async throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let access = SystemPasteboard(board)
        let store = try LibraryStore(root: root)
        let engine = ClipboardEngine(store: store, board: access)
        engine.allowed = { _ in true }
        _ = try store.addClipboard(LibraryItem(kind: .clipboard, text: "其他置顶内容", pinned: Date()))
        let target = ClipboardVerificationTarget()
        target.selectedText = "重复复制"
        var copyIDs = [UUID]()
        for style in ["b", "i"] {
            let content = text("重复复制", source: target.bundle, html: "<\(style)>重复复制</\(style)>")
            target.onSend = {
                board.clearContents()
                XCTAssertTrue(board.writeObjects([content]))
            }
            let source = try await engine.special(from: target)
            XCTAssertNil(source.item)
            copyIDs.append(try XCTUnwrap(source.copyEventID))
            engine.poll { ("org.example.testeditor", "测试编辑器", false, { _ in (true, nil) }) }
        }
        engine.allowed = { _ in false }
        target.onSend = { try access.write(PasteContent(text: "重复复制")) }
        let temporary = try await engine.special(from: target)
        XCTAssertNil(temporary.copyEventID)
        engine.stop()
        let items = try store.items(kind: .clipboard)
        XCTAssertEqual(items.count, 2)
        let repeated = try XCTUnwrap(items.first { $0.text == "重复复制" })
        XCTAssertEqual(repeated.events.map(\.id), copyIDs.reversed())
        XCTAssertEqual(Set(copyIDs).count, 2)
        for (id, style) in zip(copyIDs, ["b", "i"]) {
            XCTAssertEqual(try store.clipboardItemID(copyEventID: id), repeated.id)
            let event = try XCTUnwrap(store.copyEvent(id: repeated.id, eventID: id))
            let selected = try PasteContent(repeated, store: store, event: event)
            XCTAssertEqual(selected.formats["public.html"], Data("<\(style)>重复复制</\(style)>".utf8))
        }
    }

    @MainActor func testClipboardHistoryCannotSendARecordOfAnotherKind() throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let store = try LibraryStore(root: root)
        let engine = ClipboardEngine(store: store, board: SystemPasteboard(board))
        defer { engine.stop() }
        var item = try store.save(LibraryItem(kind: .note, text: "笔记"))
        item.kind = .clipboard
        let before = board.changeCount
        XCTAssertThrowsError(try engine.send(PasteContent(text: item.text), from: item, to: nil))
        XCTAssertEqual(before, board.changeCount)
    }

    @MainActor func testDeleteDuringFinalTargetCheckCannotDispatchToTarget() throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let access = SystemPasteboard(board)
        let store = try LibraryStore(root: root)
        let engine = ClipboardEngine(store: store, board: access)
        defer { engine.stop() }
        let item = try store.addClipboard(LibraryItem(kind: .clipboard, text: "候选文字"))
        let target = ClipboardVerificationTarget()
        let count = access.count
        target.onValidate = {
            if access.count != count { try store.delete(id: item.id) }
        }
        XCTAssertThrowsError(try engine.send(PasteContent(text: item.text), from: item, to: target))
        XCTAssertEqual(target.issued, 0)
        XCTAssertEqual(try access.read().text, item.text)
        XCTAssertNil(try store.item(id: item.id))
    }

    @MainActor func testRepeatedTextRetainsPerCopyHTMLAndSourceAfterReopening() throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let access = SystemPasteboard(board)
        let textValue = "  双栏 预览\n"
        let versions = [
            ("甲", "<b>双栏 预览</b>"), ("乙", "<i>双栏 预览</i>"), ("丙", "")
        ]
        do {
            let engine = try ClipboardEngine(store: LibraryStore(root: root), board: access)
            engine.allowed = { _ in true }
            for (index, version) in versions.enumerated() {
                let bundle = "org.example.editor" + String(index)
                let url = "https://example.org/page/" + String(index)
                board.clearContents()
                XCTAssertTrue(board.writeObjects([
                    text(textValue, source: bundle, html: version.1.isEmpty ? nil : version.1)
                ]))
                engine.poll { (bundle, version.0, false, { ($0 == textValue, url) }) }
            }
            engine.stop()
        }
        let store = try LibraryStore(root: root)
        let items = try store.items(kind: .clipboard)
        XCTAssertEqual(items.count, 1)
        let item = try XCTUnwrap(items.first)
        XCTAssertEqual(item.source, "甲")
        XCTAssertEqual(item.text, textValue)
        XCTAssertEqual(item.events.compactMap(\.app), ["丙", "乙", "甲"])
        XCTAssertEqual(item.events.compactMap(\.url), [2, 1, 0].map { "https://example.org/page/" + String($0) })
        XCTAssertTrue(try PasteContent(item, store: store).formats.isEmpty)
        for (index, copy) in item.events.reversed().enumerated() {
            try access.write(PasteContent(item, store: store, event: copy))
            XCTAssertEqual(try access.read().text, textValue)
            XCTAssertEqual(board.data(forType: .html), index == 2 ? nil : Data(versions[index].1.utf8))
            try access.write(PasteContent(item, store: store, event: copy, plain: true))
            XCTAssertNil(board.data(forType: .html))
        }
    }

    @MainActor func testLaterSensitiveItemRejectsEntireNamedBoard() throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let privateItem = text("不应写入")
        XCTAssertTrue(privateItem.setData(Data(), forType: .init("org.nspasteboard.ConcealedType")))
        XCTAssertTrue(board.writeObjects([text("普通文字"), privateItem]))
        XCTAssertThrowsError(try SystemPasteboard(board).read()) { error in
            guard case InputFailure.sensitive = error else { return XCTFail(error.localizedDescription) }
        }
    }

    @MainActor func testOrderedFileReferencesAreNotReplacedByTextWhenAFileDisappears() throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let access = SystemPasteboard(board)
        let store = try LibraryStore(root: root)
        let engine = ClipboardEngine(store: store, board: access)
        engine.allowed = { _ in true }
        let folder = root.appendingPathComponent("目录")
        let file = folder.appendingPathComponent("示例 文件.txt")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
        try Data("不可搜索的文件内容".utf8).write(to: file)
        let paths = [file.path, folder.path]
        try access.write(PasteContent(files: paths))
        engine.poll { ("org.example.files", "文件", false, { _ in (false, nil) }) }
        engine.stop()
        let item = try XCTUnwrap(store.items(kind: .clipboard).first)
        XCTAssertEqual(item.filePaths, paths)
        XCTAssertTrue(try store.items(query: "不可搜索的文件内容").isEmpty)
        XCTAssertTrue(try store.volumes().isEmpty)
        try FileManager.default.removeItem(at: file)
        try access.write(PasteContent(text: "原剪贴板"))
        let count = board.changeCount
        XCTAssertThrowsError(try engine.send(PasteContent(item, store: store), from: item, to: nil))
        XCTAssertEqual(board.changeCount, count)
        XCTAssertEqual(try access.read().text, "原剪贴板")
        XCTAssertEqual(try store.item(id: item.id)?.events.count, 1)
    }
}
