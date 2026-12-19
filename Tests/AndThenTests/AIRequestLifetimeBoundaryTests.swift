import XCTest
@testable import AndThen
@testable import struct AndThen.LibraryItem

private struct NoRequestKeys: AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? {
        XCTFail("模拟传输不读取凭据")
        return nil
    }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { XCTFail("测试不保存凭据") }
}

/// Simulate a transport that can continue delivering data after cancellation.
private actor SuspendedReplies: AITransport {
    private var pending: [Int: CheckedContinuation<Void, Never>] = [:]
    private(set) var calls = 0
    private(set) var returned = Set<Int>()

    func complete(_ request: AIRequest, credentials: any AICredentials,
                  receive: @escaping @Sendable (String) async -> Void) async throws {
        calls += 1
        let call = calls
        await receive("开头\(call)")
        await receive("中段\(call)")
        await withCheckedContinuation { pending[call] = $0 }
        // A delegate can call back from another task without inheriting cancellation.
        await Task.detached { await receive("结尾\(call)") }.value
        returned.insert(call)
    }

    func waiting(_ index: Int) -> Bool { pending[index] != nil }
    func finish(_ index: Int) { pending.removeValue(forKey: index)?.resume() }
    func resumeAll() {
        for continuation in pending.values { continuation.resume() }
        pending.removeAll()
    }
}

@MainActor
final class AIRequestLifetimeBoundaryTests: XCTestCase {
    private let service = SuspendedReplies()
    private let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    private func controller() throws -> AIController {
        let store = try LibraryStore(root: folder)
        let c = AIController(store: store, credentials: NoRequestKeys(), transport: service)
        var settings = c.settings
        settings.services = [AIService(name: "替身", address: "https://mock.invalid/v1",
                                       models: [AIModel(name: "alpha"), AIModel(name: "beta")])]
        settings.defaultModelID = settings.targets.first?.id
        try c.saveSettings(settings)
        addTeardownBlock { [folder, service] in
            await service.resumeAll()
            try FileManager.default.removeItem(at: folder)
        }
        return c
    }

    private func until(_ condition: () async -> Bool) async throws {
        for _ in 0..<200 {
            if await condition() { return }
            try await Task.sleep(for: .milliseconds(5))
        }
        throw AIError("等待模拟请求超时")
    }

    private func begin(_ c: AIController) async throws -> AISession {
        let s = c.makeSession(AIInput())
        s.question = "第一次"
        c.request(s)
        c.confirm(s)
        try await until { await self.service.waiting(1) }
        return s
    }

    func testStopUnlocksHistoryBeforeTransportReturnsAndLateCompletionCannotStopNextTurn() async throws {
        let c = try controller()
        let s = try await begin(c)
        c.stop(s)
        XCTAssertEqual(s.history.last?.answer, "开头1中段1")
        XCTAssertEqual(s.history.last?.status, .stopped)
        XCTAssertFalse(c.isRunning(s.id))
        XCTAssertFalse(s.busy)
        guard !s.busy else { return }
        s.question = "第二次"
        c.request(s)
        try await until { await self.service.waiting(2) }
        await service.finish(1)
        try await until { await self.service.returned.contains(1) }
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertTrue(c.isRunning(s.id))
        XCTAssertTrue(s.busy)
        XCTAssertEqual(s.history.last?.status, .running)
        await service.finish(2)
        try await until { !s.busy }
        let saved = try AIConversation.decode(XCTUnwrap(c.store.item(id: s.id)))
        XCTAssertEqual(saved.turns.map(\.status), [.stopped, .complete])
        XCTAssertEqual(saved.turns.map(\.answer), ["开头1中段1", "开头2中段2结尾2"])
        XCTAssertEqual(saved.turns.last?.context, [])
    }

    func testReleasedHistorySessionCannotStopReopenedRequestWithSameID() async throws {
        let c = try controller()
        let old = try await begin(c)
        await service.finish(1)
        try await until { !old.busy }
        let row = try XCTUnwrap(c.store.item(id: old.id))
        XCTAssertTrue(c.session(item: row, draftID: nil) === old)
        var other = try AIConversation.decode(row)
        other.id = UUID()
        let another = try c.store.save(other.record(merging: nil))
        XCTAssertNotNil(c.session(item: another, draftID: nil))
        let active = try XCTUnwrap(c.session(item: row, draftID: nil))
        XCTAssertFalse(active === old)
        active.question = "重开后继续"
        c.request(active)
        try await until { await self.service.waiting(2) }
        c.stop(old)
        await service.finish(2)
        try await until { !active.busy }
        XCTAssertEqual(active.history.last?.status, .complete)
        XCTAssertEqual(active.history.last?.answer, "开头2中段2结尾2")
    }

    func testUnsavedAnswerKeepsRetryMessageAfterChangingModelAndCanBeSavedWithoutResending() async throws {
        let c = try controller()
        let s = try await begin(c)
        try c.store.db.run("PRAGMA query_only=ON")
        await service.finish(1)
        try await until { !s.busy }
        XCTAssertTrue(s.unsaved)
        XCTAssertNotNil(s.error)
        s.question = "草稿"
        c.switchModel(s, to: c.settings.targets[1].id)
        XCTAssertNotNil(s.error ?? c.blockingReason(s))
        XCTAssertFalse(c.flushHistoryForExit())
        try c.store.db.run("PRAGMA query_only=OFF")
        XCTAssertTrue(c.flushHistoryForExit())
        XCTAssertEqual(s.question, "草稿")
        let stored = try AIConversation.decode(XCTUnwrap(c.store.item(id: s.id)))
        XCTAssertEqual(stored.turns.map(\.status), [.complete])
        XCTAssertEqual(stored.turns.last?.answer, "开头1中段1结尾1")
        let count = await service.calls
        XCTAssertEqual(count, 1)
    }

    func testDeletedSessionCannotBeRevivedByBufferedTextOrLateCallback() async throws {
        let c = try controller()
        var completions = 0
        c.onCompleted = { completions += 1 }
        let s = try await begin(c)
        let row = try XCTUnwrap(c.store.item(id: s.id))
        let oldText = s.history.last?.answer
        try c.store.delete(id: s.id)
        c.didDelete(ids: [s.id])
        XCTAssertFalse(s.busy)
        XCTAssertFalse(c.hasRunningTasks)
        await service.finish(1)
        try await until { await self.service.returned.contains(1) }
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(s.history.last?.answer, oldText)
        XCTAssertNil(c.session(item: row, draftID: nil))
        XCTAssertNil(try c.store.item(id: s.id))
        XCTAssertEqual(completions, 0)
    }

    func testCancellationDuringCaptureSaveDoesNotSendOrSaveTwice() async throws {
        let c = try controller()
        var saves = 0
        var release: CheckedContinuation<Void, Never>?
        let s = c.makeSession(AIInput(text: "识别文字", origin: "截图", beforeSend: {
            saves += 1
            await withCheckedContinuation { release = $0 }
        }, onAbandon: { XCTFail("截图已保存，不可再次恢复选区") }))
        s.question = "解释"
        c.request(s)
        c.confirm(s)
        try await until { release != nil }
        c.stop(s)
        c.request(s)
        c.confirm(s)
        release?.resume()
        try await until { !s.busy }
        XCTAssertEqual(s.question, "解释")
        XCTAssertNil(s.input.beforeSend)
        XCTAssertFalse(c.hasRunningTasks)
        XCTAssertNil(try c.store.item(id: s.id))
        let calls = await service.calls
        XCTAssertEqual(calls, 0)
        c.request(s)
        c.confirm(s)
        try await until { await self.service.waiting(1) }
        await service.finish(1)
        try await until { !s.busy }
        XCTAssertEqual(saves, 1)
        XCTAssertEqual(s.history.map(\.status), [.complete])
    }

    func testStoppedAnswerIsRetriableBeforeUncooperativeTransportFinishes() async throws {
        let c = try controller()
        let s = try await begin(c)
        try c.store.db.run("PRAGMA query_only=ON")
        c.stop(s)
        XCTAssertTrue(s.unsaved)
        XCTAssertFalse(c.hasRunningTasks)
        var selected: UUID?
        c.onOpen = { selected = $0 }
        XCTAssertFalse(c.flushHistoryForExit())
        XCTAssertEqual(selected, s.id)
        try c.store.db.run("PRAGMA query_only=OFF")
        XCTAssertTrue(c.flushHistoryForExit())
        XCTAssertFalse(s.unsaved)
        await service.finish(1)
        try await until { await self.service.returned.contains(1) }
        let stored = try AIConversation.decode(XCTUnwrap(c.store.item(id: s.id)))
        XCTAssertEqual(stored.turns.map(\.status), [.stopped])
        XCTAssertEqual(stored.turns.last?.answer, "开头1中段1")
        let calls = await service.calls
        XCTAssertEqual(calls, 1)
    }
}
