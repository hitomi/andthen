import AppKit
import Combine
import XCTest

@testable import AndThen

private struct BurstTransport: AITransport {
    let count: Int
    var outcome: AITurn.Status = .complete
    func complete(_ request: AIRequest, credentials: any AICredentials,
                  receive: @escaping @Sendable (String) async -> Void) async throws {
        for _ in 0..<count { await receive("杭州⚓️") }
        if outcome == .failed { throw AIError("测试连接中断") }
        if outcome == .stopped { throw CancellationError() }
    }
}

final class PresentationPerformanceTests: XCTestCase {
    @MainActor func testFinalBufferedTextSurvivesFailureAndCancellation() async throws {
        for status in [AITurn.Status.failed, .stopped] {
            let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            defer { try? FileManager.default.removeItem(at: root) }
            let transport = BurstTransport(count: 2, outcome: status)
            let ai = AIController(store: try LibraryStore(root: root), transport: transport)
            try ai.saveService(
                AIService(name: "测试", address: "https://example.invalid", models: [AIModel(name: "test")]), key: nil)
            let session = ai.makeSession(AIInput())
            session.question = "测试尾部"
            ai.request(session)
            ai.confirm(session)
            for _ in 0..<100 where session.busy { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertFalse(session.busy)
            let record = try AIConversation.decode(XCTUnwrap(ai.store.item(id: session.id)))
            XCTAssertEqual(record.turns.last?.status, status)
            XCTAssertEqual(record.turns.last?.answer, "杭州⚓️杭州⚓️")
            XCTAssertEqual(record.turns, session.history)
        }
    }

    @MainActor func testBurstStreamingPreservesTextWithFewerViewUpdates() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let count = 1500
        let ai = AIController(store: try LibraryStore(root: root), transport: BurstTransport(count: count))
        try ai.saveService(AIService(name: "测试", address: "https://example.invalid", models: [AIModel(name: "test")]), key: nil)
        let session = ai.makeSession(AIInput())
        var updates = 0
        let observer = session.$conversation.sink { _ in updates += 1 }
        defer { observer.cancel() }
        session.question = "测试"
        ai.request(session)
        ai.confirm(session)
        for _ in 0..<600 where session.busy { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertFalse(session.busy)
        let record = try AIConversation.decode(XCTUnwrap(ai.store.item(id: session.id)))
        let answer = String(repeating: "杭州⚓️", count: count)
        XCTAssertEqual(session.history.last?.status, .complete)
        XCTAssertEqual(session.history.last?.answer, answer)
        XCTAssertEqual(record.turns.last?.answer, answer)
        print("AI conversation publications for \(count) chunks: \(updates)")
        XCTAssertLessThan(updates, count / 2)
    }

    func testCalendarGroupingRetainsStableRowsAndLiveEdits() throws {
        var page = LibraryPage()
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = try XCTUnwrap(TimeZone(secondsFromGMT: 0))
        let today = Date(timeIntervalSince1970: 1700000000)
        let yesterday = today.addingTimeInterval(-86400)
        page.items = [
            LibraryItem(kind: .conversation, created: today, lastUsed: yesterday),
            LibraryItem(kind: .note, created: yesterday, lastUsed: today),
            LibraryItem(kind: .clipboard, created: today, lastUsed: today)
        ]
        page.groupByDay(conversations: false, calendar: calendar)
        XCTAssertEqual(page.days.map(\.indices), [[0, 2], [1]])
        page.items[1].text = "新内容"
        let index = try XCTUnwrap(page.days.last?.indices.first)
        XCTAssertEqual(page.items[index].text, "新内容")
        page.groupByDay(conversations: true, calendar: calendar)
        XCTAssertEqual(page.days.map(\.indices), [[1, 2], [0]])
    }

    func testCatalogThumbnailKeepsAspectAndBounds() async throws {
        let context = try CaptureBitmap.context(CGSize(width: 320, height: 960))
        let bytes = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        let result = await ThumbnailDecoder.shared.decode(bytes, maxPixels: 96)
        let thumb = try XCTUnwrap(result)
        XCTAssertEqual(thumb.width, 32)
        XCTAssertEqual(thumb.height, 96)
        let bad = await ThumbnailDecoder.shared.decode(Data([0]), maxPixels: 96)
        XCTAssertNil(bad)
    }
}
