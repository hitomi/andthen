import AppKit
import Carbon.HIToolbox
import XCTest

@testable import AndThen

@MainActor private final class GenerationBoard: PasteboardAccess {
    var count = 0
    var sourceMarker: String?
    var denied = false
    var isEmpty = false
    var failAfterWriting = false
    var content = PasteContent(text: "上一份")
    func read() throws -> PasteContent { content }
    func write(_ value: PasteContent) throws {
        content = value
        count += 1
        if failAfterWriting { throw InputFailure.clipboard }
    }
}

@MainActor private final class GenerationSource: PasteDestination {
    let bundle: String? = "org.example.generation"
    let name: String? = "选文来源"
    var selectedText: String?
    let documentURL: String? = "https://example.invalid/origin"
    var focus: () -> Bool = { true }
    var isCurrent: Bool { focus() }
    var onCopy: () throws -> Void = {}
    func validate() throws {}
    func send(_ key: Int) throws { if key == kVK_ANSI_C { try onCopy() } }
}

@MainActor final class ClipboardGenerationTests: XCTestCase {
    private func engine(_ board: any PasteboardAccess) throws -> ClipboardEngine {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let engine = try ClipboardEngine(store: LibraryStore(root: root), board: board)
        addTeardownBlock { try FileManager.default.removeItem(at: root) }
        engine.allowed = { _ in true }
        return engine
    }

    func testCopyHintsRespectExclusionsAndClipboardChanges() throws {
        let board = GenerationBoard()
        let engine = try engine(board)
        engine.allowed = { $0 != "excluded" }
        var hints = [(ClipboardHint, Int)]()
        engine.onHint = { hints.append(($0, $1)) }
        func poll(_ app: String = "app", secure: Bool = false) {
            engine.poll { (app, "Source", secure, { _ in (false, nil) }) }
        }
        try board.write(PasteContent(text: "before enabling"))
        engine.configureHints(enabled: true)
        poll()
        try board.write(PasteContent(text: "excluded"))
        poll("excluded")
        try board.write(PasteContent(text: "secure"))
        poll(secure: true)
        board.sourceMarker = "excluded"
        try board.write(PasteContent(text: "excluded marker"))
        poll()
        XCTAssertTrue(hints.isEmpty)
        board.sourceMarker = nil
        try board.write(PasteContent(text: "new text"))
        poll()
        poll()
        XCTAssertEqual(hints.count, 1)
        let (text, first) = try XCTUnwrap(hints.first)
        guard case .text = text else { return XCTFail("Expected text hint") }
        XCTAssertTrue(engine.canOpenHint(first))
        let png = try QRArtwork(text: "hint", side: 360).png
        try board.write(PasteContent(image: png))
        XCTAssertFalse(engine.canOpenHint(first))
        poll()
        XCTAssertEqual(hints.count, 2)
        let (image, second) = try XCTUnwrap(hints.last)
        guard case .image(let bytes) = image else { return XCTFail("Expected image hint") }
        XCTAssertEqual(bytes, png)
        XCTAssertTrue(engine.canOpenHint(second))
        engine.configureHints(enabled: false)
        XCTAssertFalse(engine.canOpenHint(second))
        engine.stop()
        XCTAssertEqual(try engine.store.clipboardIDs().count, 3)
    }

    func testOnlyPassiveCopiesOfferHints() async throws {
        let board = GenerationBoard()
        let engine = try engine(board)
        defer { engine.stop() }
        engine.configureHints(enabled: true)
        var hints = 0
        engine.onHint = { _, _ in hints += 1 }
        func poll() { engine.poll { ("app", "Source", false, { _ in (false, nil) }) } }
        let target = GenerationSource()
        target.onCopy = { try board.write(PasteContent(text: "special")) }
        _ = try await engine.special(from: target)
        poll()
        try engine.copySelection(ContentSource(value: PasteContent(text: "selection"), origin: "划词"), from: target)
        poll()
        try engine.copyText("recognition result")
        poll()
        let png = try QRArtwork(text: "copy", side: 360).png
        try engine.copyImage(CaptureDocument(original: png, composite: png))
        poll()
        let row = try engine.store.addClipboard(LibraryItem(kind: .clipboard, text: "paste"))
        try engine.send(PasteContent(text: row.text), from: row, to: target)
        poll()
        try engine.send(PasteContent(text: row.text), from: row, to: nil)
        poll()
        XCTAssertEqual(hints, 0)
        try board.write(PasteContent(text: "external"))
        poll()
        XCTAssertEqual(hints, 1)
    }

    func testOwnWriteDuringSpecialCopyCannotBeClaimedByOtherApplication() async throws {
        let board = GenerationBoard()
        let engine = try engine(board)
        let target = GenerationSource()
        target.onCopy = { try engine.copyText("AndThen 的独立操作") }
        do {
            _ = try await engine.special(from: target)
            XCTFail("不能将本机写入作为目标应用的复制结果")
        } catch InputFailure.noCopy {}
        engine.stop()
        let rows = try engine.store.items()
        let row = try XCTUnwrap(rows.first)
        let item = try XCTUnwrap(engine.store.item(id: row.id))
        XCTAssertEqual(item.events.map(\.app), ["AndThen"])
        XCTAssertEqual(engine.promptClipboard().app, "AndThen")
    }

    func testPartiallyFailedWriteDoesNotComeBackThroughPolling() async throws {
        let board = GenerationBoard()
        let engine = try engine(board)
        board.failAfterWriting = true
        XCTAssertThrowsError(try engine.copyText("未完成的写入"))
        engine.poll { ("org.example.generation", "选文来源", false, { _ in (true, nil) }) }
        board.failAfterWriting = false
        try board.write(PasteContent(text: "新内容"))
        engine.poll { ("org.example.generation", "选文来源", false, { _ in (true, nil) }) }
        engine.stop()
        XCTAssertEqual(try engine.store.items().map(\.text), ["新内容"])
    }

    func testRevocationDuringSourceConfirmationSkipsHistory() async throws {
        let board = GenerationBoard()
        let engine = try engine(board)
        var denials = 0
        engine.onDenied = { denials += 1 }
        try board.write(PasteContent(text: "普通复制"))
        engine.poll { ("org.example.generation", "选文来源", false, { _ in
            board.denied = true
            return (true, nil)
        }) }
        board.denied = false
        let target = GenerationSource()
        target.onCopy = { try board.write(PasteContent(text: "专用复制")) }
        var reads = 0
        target.focus = {
            reads += 1
            if reads == 2 { board.denied = true }
            return true
        }
        do {
            _ = try await engine.special(from: target)
            XCTFail("核对来源时撤销访问不应返回正文")
        } catch is CancellationError {}
        engine.stop()
        XCTAssertTrue(try engine.store.items().isEmpty)
        XCTAssertEqual(denials, 2)
    }

    func testDelayedWriteAfterClearUsesOnlyFreshSelectedText() async throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        XCTAssertTrue(board.setString("上一份", forType: .string))
        let engine = try engine(SystemPasteboard(board))
        let target = GenerationSource()
        target.selectedText = "稍后就绪"
        var writer: Task<Void, Never>?
        target.onCopy = {
            board.clearContents()
            writer = Task { @MainActor in
                try? await Task.sleep(for: .milliseconds(110))
                XCTAssertTrue(board.setString("稍后就绪", forType: .string))
            }
        }
        let outcome: Result<ContentSource, Error>
        do { outcome = .success(try await engine.special(from: target)) }
        catch { outcome = .failure(error) }
        await writer?.value
        engine.poll { ("org.example.generation", "选文来源", false, { _ in (true, nil) }) }
        engine.stop()
        XCTAssertEqual(try outcome.get().value.text, "稍后就绪")
        XCTAssertEqual(try engine.store.items().map(\.text), ["稍后就绪"])
    }

    func testMultipleImagesNeverSilentlyReturnOnlyTheFirstItem() async throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let items = try (0...1).map { index in
            let context = try CaptureBitmap.context(CGSize(width: 3, height: 3))
            context.setFillColor(CGColor(gray: CGFloat(index), alpha: 1))
            context.fill(CGRect(x: 0, y: 0, width: 3, height: 3))
            let item = NSPasteboardItem()
            XCTAssertTrue(item.setData(try CaptureBitmap.png(XCTUnwrap(context.makeImage())), forType: .png))
            return item
        }
        board.clearContents()
        XCTAssertTrue(board.writeObjects(items))
        XCTAssertThrowsError(try SystemPasteboard(board).read()) { error in
            guard case InputFailure.unsupported = error else { return XCTFail("\(error)") }
        }
    }

    func testPollRetriesOnlyTheOriginalOwnerAndNeverCrossesResume() async throws {
        let board = GenerationBoard()
        let engine = try engine(board)
        var copies = 0
        engine.didCopy = { copies += 1 }
        func tick(_ bundle: String = "org.example.source") {
            engine.poll { (bundle, "模拟应用", false, { _ in (true, nil) }) }
        }
        func pending(_ text: String) throws {
            try board.write(PasteContent(text: text))
            board.isEmpty = true
            tick()
            board.isEmpty = false
        }
        try pending("同一来源")
        tick()
        tick()
        try pending("跨越暂停")
        engine.resumeRecording()
        tick()
        try pending("已经切换")
        tick("org.example.other")
        tick()
        try pending("已排除")
        engine.allowed = { _ in false }
        tick()
        engine.allowed = { _ in true }
        tick()
        engine.stop()
        XCTAssertEqual(try engine.store.items().map(\.text), ["同一来源"])
        XCTAssertEqual(copies, 4)
    }

    func testResumeDuringCopyObservationDoesNotRecordThePreviousGeneration() async throws {
        let board = GenerationBoard()
        let engine = try engine(board)
        try board.write(PasteContent(text: "暂停前的待处理内容"))
        engine.poll {
            engine.resumeRecording()
            return ("org.example.source", "模拟应用", false, { _ in (true, nil) })
        }
        engine.stop()
        XCTAssertTrue(try engine.store.items().isEmpty)
    }
}
