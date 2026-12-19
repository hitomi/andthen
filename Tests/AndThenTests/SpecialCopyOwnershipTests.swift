import AppKit
import XCTest

@testable import AndThen

@MainActor private final class OwnershipTarget: PasteDestination {
    let bundle: String? = "org.example.synthetic"
    let name: String? = "模拟文档"
    let documentURL: String? = "https://example.invalid/current"
    var selectedText: String?
    var isCurrent = true
    var validateFocus: () -> Void = {}
    var dispatch: () -> Void = {}
    func validate() throws { validateFocus() }
    func send(_ key: Int) throws {
        try validate()
        dispatch()
    }
}

@MainActor final class SpecialCopyOwnershipTests: XCTestCase {
    private func isolated(_ test: (ClipboardEngine, NSPasteboard, OwnershipTarget) async throws -> Void) async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let board = NSPasteboard.withUniqueName()
        defer {
            board.releaseGlobally()
            try? FileManager.default.removeItem(at: root)
        }
        let engine = try ClipboardEngine(store: LibraryStore(root: root), board: SystemPasteboard(board))
        defer { engine.stop() }
        engine.allowed = { _ in true }
        try await test(engine, board, OwnershipTarget())
    }

    func testRevocationDuringFocusValidationDoesNotSendCopyOrRead() async throws {
        @MainActor final class RevokedBoard: PasteboardAccess {
            let count = 0
            var denied = false
            var sourceMarker: String? { nil }
            func read() throws -> PasteContent { XCTFail("无权读取"); throw InputFailure.unsupported }
            func write(_ content: PasteContent) throws { XCTFail("不应写入") }
        }
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let board = RevokedBoard()
        let engine = try ClipboardEngine(store: LibraryStore(root: root), board: board)
        defer { engine.stop() }
        var denials = 0
        engine.onDenied = { denials += 1 }
        let target = OwnershipTarget()
        target.validateFocus = { board.denied = true }
        target.dispatch = { XCTFail("已知无法读取，不应发出复制指令") }
        do {
            _ = try await engine.special(from: target)
            XCTFail("不应返回内容")
        } catch is CancellationError {}
        XCTAssertEqual(denials, 1)
    }

    func testDisabledCopyCannotClaimIdenticalTextWrittenDuringFocusValidation() async throws {
        try await isolated { engine, board, target in
            target.selectedText = "同一正文"
            target.validateFocus = {
                board.clearContents()
                XCTAssertTrue(board.setString("同一正文", forType: .string))
            }
            // The simulated menu command itself is disabled and never writes.
            do {
                _ = try await engine.special(from: target)
                XCTFail("发出复制指令之前的写入不属于本次复制")
            } catch InputFailure.noCopy {}
            engine.stop()
            XCTAssertTrue(try engine.store.items().isEmpty)
            XCTAssertNil(engine.promptClipboard().app)
        }
    }

    func testLeavingAndReturningBeforeFirstPollCancelsSpecialCopy() async throws {
        try await isolated { engine, board, target in
            target.dispatch = { [weak target] in
                engine.leavingApplication(target?.bundle)
                board.clearContents()
                XCTAssertTrue(board.setString("其他应用的写入", forType: .string))
                // Already back on the same window at the next foreground check.
            }
            do {
                _ = try await engine.special(from: target)
                XCTFail("原窗口重新获得焦点不能证明复制来自该窗口")
            } catch InputFailure.noTarget {}
            engine.poll { (target.bundle, target.name, false, { _ in (true, target.documentURL) }) }
            engine.stop()
            XCTAssertTrue(try engine.store.items().isEmpty)
            XCTAssertNil(engine.promptClipboard().app)
        }
    }

    func testExplicitUnknownSourceCannotBorrowFrontmostDocument() async throws {
        try await isolated { engine, board, target in
            target.dispatch = {
                board.clearContents()
                let item = NSPasteboardItem()
                XCTAssertTrue(item.setString("", forType: .init("org.nspasteboard.source")))
                XCTAssertTrue(item.setString("来源不明", forType: .string))
                XCTAssertTrue(board.writeObjects([item]))
            }
            do {
                _ = try await engine.special(from: target)
                XCTFail("来源标记明确未知且没有匹配选文")
            } catch InputFailure.noCopy {}
            engine.stop()
            XCTAssertTrue(try engine.store.items().isEmpty)
        }
    }

    func testSourceHintBeforeDelayedBodyDoesNotEndCopyOrDuplicateObservation() async throws {
        try await isolated { engine, board, target in
            target.selectedText = "重复选文"
            let bundle = try XCTUnwrap(target.bundle)
            var writer: Task<Void, Never>?
            target.dispatch = {
                board.clearContents()
                XCTAssertTrue(board.setString(bundle, forType: .init("org.nspasteboard.source")))
                let generation = board.changeCount
                writer = Task { @MainActor in
                    try? await Task.sleep(for: .milliseconds(100))
                    XCTAssertTrue(board.setString("重复选文", forType: .string))
                    XCTAssertEqual(generation, board.changeCount)
                }
            }
            var copies = [UUID]()
            for _ in 0..<2 {
                let outcome: Result<ContentSource, Error>
                do { outcome = .success(try await engine.special(from: target)) }
                catch { outcome = .failure(error) }
                await writer?.value
                let source = try outcome.get()
                XCTAssertEqual(source.value.text, "重复选文")
                copies.append(try XCTUnwrap(source.copyEventID))
                engine.poll { (bundle, target.name, false, { _ in (true, target.documentURL) }) }
            }
            engine.stop()
            let rows = try engine.store.items()
            XCTAssertEqual(rows.count, 1)
            XCTAssertEqual(rows.first?.events.map(\.id), copies.reversed())
        }
    }
}
