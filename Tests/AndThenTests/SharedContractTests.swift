import AndThenCore
import XCTest
@testable import AndThen
@testable import struct AndThen.LibraryItem

extension WorkspaceTests {
    func testSharedClipboardHistoryContract() async throws {
        struct Scenario: Decodable {
            struct Event: Decodable { let app: String, url: String }
            let query: String
            let count: Int
            let repeatIndex: Int
            let events: [Event]
            let beforeRefresh: String
            let remainingAfterRefresh: [String]
        }
        let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent()
        let fixture = root.appendingPathComponent("Packages/AndThenCore/Tests/AndThenCoreTests/Fixtures/history.json")
        let sample = try JSONDecoder().decode(Scenario.self, from: Data(contentsOf: fixture))
        try await withWorkspace { w, _ in
            let store = w.store
            let filter = ClipboardFilter(query: sample.query)
            let first = try XCTUnwrap(sample.events.first)
            func copy(_ index: Int, event: Scenario.Event) throws -> LibraryItem {
                try store.addClipboard(LibraryItem(kind: .clipboard, text: sample.query + String(index)),
                                       event: UsageEvent(action: .copy, app: event.app, url: event.url))
            }
            let originals = try (0..<sample.count).map { try copy($0, event: first) }
            _ = try store.save(LibraryItem(kind: .note, text: sample.query + " note"))
            _ = try store.addClipboard(LibraryItem(kind: .clipboard, text: "other"))
            let pending = try store.clipboardClear(.matches, filter: filter)
            XCTAssertEqual(pending.ids.count, sample.count)
            let original = originals[sample.repeatIndex]
            for event in sample.events.dropFirst() {
                let updated = try copy(sample.repeatIndex, event: event)
                XCTAssertEqual(updated.id, original.id)
                XCTAssertEqual(updated.created, original.created)
                XCTAssertEqual(try store.clipboardIDs().first, original.id)
                XCTAssertEqual(updated.recentCopy?.app, event.app)
                XCTAssertEqual(updated.recentCopy?.url, event.url)
            }
            XCTAssertEqual(sample.beforeRefresh, "conflict")
            XCTAssertThrowsError(try store.clearClipboard(pending)) { error in
                guard case LibraryError.conflict = error else { return XCTFail("Wrong failure: \(error)") }
            }
            let current = try store.clipboardClear(.matches, filter: filter)
            XCTAssertEqual(current.ids, pending.ids)
            try store.clearClipboard(current)
            XCTAssertEqual(try store.items().map(\.text).sorted(), sample.remainingAfterRefresh.sorted())
        }
    }
}
