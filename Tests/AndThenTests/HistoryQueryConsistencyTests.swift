import XCTest
@testable import AndThen

final class HistoryQueryConsistencyTests: XCTestCase {
    @MainActor private final class Board: PasteboardAccess {
        let count = 0
        let denied = true
        let sourceMarker: String? = nil
        func read() throws -> PasteContent { XCTFail(); throw InputFailure.clipboard }
        func write(_ content: PasteContent) throws { XCTFail() }
    }

    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    func testPastedChineseQueryMatchesOneFieldInAllHistoryViews() throws {
        let store = try LibraryStore(root: root)
        let raw = "登录超时 C++ ５０％＿  {{text}}"
        let row = try store.addClipboard(.init(kind: .clipboard, text: raw, favorite: true))
        let split = try store.addClipboard(.init(kind: .clipboard, title: "登录超时", text: "C++ 50%_  {{text}}"))
        let compressed = try store.addClipboard(.init(kind: .clipboard, text: "登录超时 C++ 50%_ {{text}}"))
        let copied = "\u{3000}\t登录超时 c++ 50%_  {{text}}\r\n"
        for pass in 0..<2 {
            if pass == 1 { try store.rebuildSearchIndex() }
            XCTAssertEqual(try store.clipboardIDs(query: copied), [row.id])
            XCTAssertEqual(try store.clipboardIDs(query: copied, history: true), [row.id])
            XCTAssertEqual(try store.matchingIDs(kind: .clipboard, query: copied), [row.id])
            for section in [LibrarySection.all, .clipboard, .favorites] {
                let filter = LibraryFilter(query: copied)
                let page = try filter.read(store, section: section, count: 1, through: nil)
                XCTAssertEqual(page.items.map(\.id), [row.id])
                XCTAssertEqual(filter.query, copied)
            }
            XCTAssertEqual(try store.items(kind: .clipboard, query: copied, limit: 1).first?.text, raw)
            let all = Set([row.id, split.id, compressed.id])
            XCTAssertEqual(Set(try store.clipboardIDs(query: "\t\u{3000}\n", limit: 3)), all)
            XCTAssertEqual(Set(try store.matchingIDs(kind: .clipboard, query: "\t\u{3000}\n")), all)
        }
    }

    func testWhitespaceAroundQueryPreservesTheExactDatedCopyAndTimeline() throws {
        let store = try LibraryStore(root: root)
        let day = try XCTUnwrap(Calendar.current.date(from: DateComponents(year: 2026, month: 1, day: 1)))
        let first = UsageEvent(action: .copy, date: day - 1, app: "编辑器")
        let second = UsageEvent(action: .copy, date: day, app: "浏览器")
        let text = "用户登录超时，重试"
        let original = try store.addClipboard(.init(kind: .clipboard, text: text, created: first.date), event: first)
        try store.appendClipboard(.init(kind: .clipboard, text: text, created: day), event: second)
        let paste = UsageEvent(action: .paste, date: day + 5, app: "编辑器")
        try store.appendUsage(id: original.id, event: paste)
        let query = "\n录超\u{3000}"
        XCTAssertEqual(try store.clipboardIDs(query: query), [original.id])
        var filter = LibraryFilter(query: query, source: "编辑器", byDate: true, start: day, end: day)
        XCTAssertTrue(try filter.read(store, section: .clipboard, count: 1, through: nil).items.isEmpty)
        filter.source = "浏览器"
        let hit = try filter.read(store, section: .clipboard, count: 1, through: nil)
        XCTAssertEqual(hit.items.first?.recentCopy?.id, second.id)
        XCTAssertEqual(try store.usageMetadata(id: original.id).map(\.id), [paste.id, second.id, first.id])
    }

    @MainActor func testUnsentDraftDoesNotJoinTitleAndBodyOrLoseOriginalQuery() async throws {
        let suite = UUID().uuidString
        let prefs = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { prefs.removePersistentDomain(forName: suite) }
        let workspace = Workspace(store: try LibraryStore(root: root), prefs: Preferences(prefs),
                                  board: Board(), trial: true)
        defer { workspace.shutdown() }
        let session = workspace.ai.makeSession(AIInput(text: "登录超时 C++ ５０％＿"))
        workspace.ai.activateDraft(session.id)
        let model = workspace.library
        model.navigate(.conversations)
        for _ in 0..<200 where model.loading { try await Task.sleep(for: .milliseconds(5)) }
        XCTAssertFalse(model.loading)
        let raw = "\u{3000}超时 c++ 50%_\n"
        model.state.filter.query = raw
        XCTAssertEqual(model.drafts.map(\.id), [session.id])
        XCTAssertEqual(model.state.filter.query, raw)
        model.state.filter.query = session.title + " 登录"
        XCTAssertTrue(model.drafts.isEmpty)
        model.state.filter.query = "\t\r\n"
        XCTAssertEqual(model.drafts.map(\.id), [session.id])
        XCTAssertTrue(try model.store.items(kind: .conversation).isEmpty)
    }
}
