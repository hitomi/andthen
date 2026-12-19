import AppKit
import XCTest
@testable import AndThen

@MainActor private final class SearchOnlyBoard: PasteboardAccess {
    let count = 0
    let denied = true
    let sourceMarker: String? = nil
    func read() throws -> PasteContent { XCTFail("检索不能读取剪贴板"); return PasteContent() }
    func write(_ content: PasteContent) throws { XCTFail("检索不能写入剪贴板") }
}

final class SearchIntegrityTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    func testReopenAfterLosingBothSearchCachesRestoresShortAndLongFieldsOffline() throws {
        let long = String(repeating: "附录", count: 44_000) + "尾部{{image}}\0💡"
        var shotID = UUID(), clipID = UUID()
        let event = UsageEvent(action: .copy, app: "浏览器", payload: Data([11, 12]))
        do {
            let store = try LibraryStore(root: root)
            let shot = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "用户登录超时", tags: ["模板"]),
                                                image: Data([12, 14]))
            shotID = shot.id
            clipID = try store.addClipboard(LibraryItem(kind: .clipboard, text: long), event: event).id
            _ = try store.save(LibraryItem(kind: .note, text: "登录，录超，超时"))
            _ = try store.save(LibraryItem(kind: .note, title: "登录", text: "超时"))
            let original = try XCTUnwrap(store.sealVolume())
            try FileManager.default.moveItem(at: original.file, to: root.appendingPathComponent("unplugged"))
            try store.db.run("DROP TABLE search_fts")
            try store.db.run("DELETE FROM searchable")
        }
        let reopened = try LibraryStore(root: root, requireExisting: true)
        XCTAssertEqual(try reopened.matchingIDs(query: "登录超时"), [shotID])
        XCTAssertEqual(try reopened.matchingIDs(query: "模板"), [shotID])
        XCTAssertEqual(try reopened.clipboardIDs(query: "部{{image}}\0💡"), [clipID])
        XCTAssertEqual(try reopened.item(id: clipID)?.text, long)
        XCTAssertEqual(try reopened.copyEvent(id: clipID, eventID: event.id)?.payload, event.payload)
        XCTAssertFalse(try XCTUnwrap(reopened.volumes().first).online)
        XCTAssertEqual(try reopened.item(id: shotID)?.ocr, "用户登录超时")
    }

    func testManualRebuildRecreatesMissingFieldCacheAndItsPartialIndex() throws {
        let store = try LibraryStore(root: root)
        let item = try store.addClipboard(LibraryItem(kind: .clipboard, text: "C++ 50%_ {{text}}"))
        try store.db.run("DROP TABLE searchable")
        try store.rebuildSearchIndex()
        for term in ["C++", "％＿", "0%_", "{{text}}"] {
            XCTAssertEqual(try store.clipboardIDs(query: term), [item.id])
        }
        XCTAssertEqual(try store.db.scalar("SELECT count(*) FROM sqlite_master WHERE name='large_documents'"), 1)
    }

    func testChangedAdapterRebuildsFromRecordsAndAFailedRebuildRollsBack() throws {
        let store = try LibraryStore(root: root)
        let row = try store.save(LibraryItem(kind: .note, text: "原始登录超时", comment: "备注"))
        try store.db.run("UPDATE searchable SET fields=?,long_document=1", [.blob(Data("旧索引".utf8))])
        try store.db.run("UPDATE properties SET value='prior-adapter' WHERE name='search'")
        let reopened = try LibraryStore(root: root, requireExisting: true)
        XCTAssertEqual(try reopened.matchingIDs(query: "录超"), [row.id])
        XCTAssertTrue(try reopened.matchingIDs(query: "旧索引").isEmpty)
        try reopened.db.run("""
            CREATE TEMP TRIGGER reject_reindex BEFORE INSERT ON searchable
            BEGIN SELECT RAISE(ABORT, '模拟索引写入失败'); END
            """)
        XCTAssertThrowsError(try reopened.rebuildSearchIndex())
        XCTAssertEqual(try reopened.matchingIDs(query: "备注"), [row.id])
        XCTAssertEqual(try reopened.item(id: row.id)?.text, row.text)
    }

    func testMissingLongDocumentIndexIsRepairedWithoutRewritingHealthySearchFields() throws {
        let store = try LibraryStore(root: root)
        let row = try store.save(LibraryItem(kind: .note, text: String(repeating: "文", count: 90_000) + "附记"))
        try store.db.run("""
            CREATE TRIGGER prevent_retokenizing BEFORE INSERT ON searchable
            BEGIN SELECT RAISE(ABORT, '不应重写现有索引正文'); END
            """)
        try store.db.run("DROP INDEX large_documents")
        let repaired = try LibraryStore(root: root, requireExisting: true)
        XCTAssertEqual(try repaired.db.scalar("SELECT count(*) FROM sqlite_master WHERE name='large_documents'"), 1)
        let normal = try LibraryStore(root: root, requireExisting: true)
        XCTAssertEqual(try normal.matchingIDs(query: "文附记"), [row.id])
    }

    func testRepeatedPairsAndLongQuerySuffixAreVerifiedBeforePaging() throws {
        let store = try LibraryStore(root: root)
        let prefix = String(repeating: "中文字", count: 27)
        let term = prefix + "这边\0{{text}}＋％＿"
        let hit = try store.save(LibraryItem(kind: .note, text: term))
        _ = try store.save(LibraryItem(kind: .note, text: prefix + "那边\0{{text}}＋％＿"))
        _ = try store.save(LibraryItem(kind: .note, title: prefix, text: "这边\0{{text}}＋％＿"))
        XCTAssertEqual(try store.items(query: prefix + "这边\0{{text}}+%_", limit: 1).first?.id, hit.id)
        XCTAssertEqual(try store.matchingIDs(query: term), [hit.id])
        let duplicate = try store.addClipboard(LibraryItem(kind: .clipboard, text: "用户登录超时"))
        _ = try store.addClipboard(LibraryItem(kind: .clipboard, text: "登录，录超，超时"))
        for query in ["登", "登录", "录超"] {
            XCTAssertEqual(try store.clipboardIDs(query: query).count, 2)
        }
        XCTAssertEqual(try store.clipboardIDs(query: "登录超时"), [duplicate.id])
    }

    func testClipboardSearchHonorsTheSameLimitInEveryMode() throws {
        let store = try LibraryStore(root: root)
        _ = try store.addClipboard(LibraryItem(kind: .clipboard, text: "中文", favorite: true))
        for history in [true, false] {
            for query in ["", "  文  "] {
                for category in ["全部", "收藏", "文本"] {
                    XCTAssertTrue(try store.clipboardIDs(query: query, category: category, history: history, limit: -1).isEmpty)
                }
            }
        }
    }

    func testDateAndSourceReferToTheSameCopyEvenAtMidnightAndAfterReindexing() throws {
        let store = try LibraryStore(root: root)
        let midnight = Calendar.current.startOfDay(for: Date(timeIntervalSince1970: 1_765_000_000))
        let prior = midnight.addingTimeInterval(-1)
        let browser = UsageEvent(action: .copy, date: prior, app: "旧浏览器", url: "https://example.org/")
        let editor = UsageEvent(action: .copy, date: midnight, app: "Editor 工具")
        let text = "链接{{text}}"
        let original = try store.addClipboard(LibraryItem(kind: .clipboard, text: text, created: prior,
                                                         source: browser.app), event: browser)
        _ = try store.addClipboard(LibraryItem(kind: .clipboard, text: text, created: midnight), event: editor)
        try store.appendUsage(id: original.id, event: UsageEvent(action: .paste, date: midnight, app: browser.app))
        for _ in 0..<2 {
            var filter = LibraryFilter(query: "{{text}}", source: "editor", byDate: true, start: prior, end: prior)
            func events() throws -> [UUID] {
                try filter.read(store, section: .clipboard, count: 1, through: original.id).items.compactMap(\.recentCopy?.id)
            }
            XCTAssertTrue(try events().isEmpty)
            filter.source = "浏览器"
            XCTAssertEqual(try events(), [browser.id])
            filter.start = midnight
            filter.end = midnight
            XCTAssertTrue(try events().isEmpty)
            filter.source = "EDITOR"
            XCTAssertEqual(try events(), [editor.id])
            XCTAssertEqual(try store.usageMetadata(id: original.id).count, 3)
            try store.rebuildSearchIndex()
        }
    }

    func testSourceSearchWalksEqualStampPagesAndSkipsUnrelatedDates() throws {
        let store = try LibraryStore(root: root)
        let date = Calendar.current.startOfDay(for: Date(timeIntervalSince1970: 1_790_000_000))
        let old = UsageEvent(action: .copy, date: date.addingTimeInterval(-1), app: "其他")
        let target = UsageEvent(action: .copy, date: date, app: "编辑器 ÉDITEUR", payload: Data([5]))
        let row = try store.addClipboard(LibraryItem(kind: .clipboard, text: "时间线"), event: old)
        try store.appendUsage(id: row.id, event: target)
        for _ in 0..<112 {
            try store.appendUsage(id: row.id, event: UsageEvent(action: .copy, date: date, app: "浏览器"))
        }
        // A broken old event makes eager full-history decoding fail. A query
        // for this day must use the stamp index and not decode that event.
        try store.db.run("UPDATE events SET body=? WHERE id=?",
                         [.blob(Data(#"{"action":"copy"}"#.utf8)), .text(old.id.uuidString)])
        XCTAssertThrowsError(try store.usageMetadata(id: row.id))
        let filter = LibraryFilter(source: "éditeur", byDate: true, start: date, end: date)
        let result = try filter.read(store, section: .clipboard, count: 1, through: nil)
        XCTAssertEqual(result.items.first?.events.map(\.id), [target.id])
        XCTAssertNil(result.items.first?.recentCopy?.payload)
        XCTAssertEqual(try store.copyEvent(id: row.id, eventID: target.id)?.payload, target.payload)
    }

    @MainActor func testOpeningFilteredHistoryPreservesSpecificCopyAndTheEntireTimeline() throws {
        _ = NSApplication.shared
        let suite = "SearchIntegrity.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let store = try LibraryStore(root: root)
        let engine = ClipboardEngine(store: store, board: SearchOnlyBoard())
        let input = InputCoordinator(engine: engine, prefs: Preferences(defaults),
                                     keys: ShortcutRegistry(defaults: defaults), notice: MessageBar())
        defer { input.close() }
        let time = Date(timeIntervalSince1970: 1_760_000_000)
        let first = UsageEvent(action: .copy, date: time, app: "浏览器", payload: Data([1]))
        let latest = UsageEvent(action: .copy, date: time.addingTimeInterval(1), app: "编辑器", payload: Data([2]))
        let paste = UsageEvent(action: .paste, date: time.addingTimeInterval(2), app: "访达")
        let original = try store.addClipboard(LibraryItem(kind: .clipboard, text: "同一正文"), event: first)
        try store.appendUsage(id: original.id, event: latest)
        try store.appendUsage(id: original.id, event: paste)
        let filtered = try LibraryFilter(source: "浏览器").read(store, section: .clipboard, count: 1, through: nil)
        let row = try XCTUnwrap(filtered.items.first)
        XCTAssertEqual(row.events.map(\.id), [first.id])
        XCTAssertNil(row.recentCopy?.payload)
        input.prepareHistory(row.id, copyEventID: row.recentCopy?.id)
        let selected = try XCTUnwrap(input.active)
        XCTAssertEqual(selected.events.map(\.id), [paste.id, latest.id, first.id])
        XCTAssertEqual(input.event(selected)?.payload, first.payload)
        input.eventIDs[row.id] = latest.id
        XCTAssertEqual(input.event(try XCTUnwrap(input.active))?.payload, latest.payload)
        input.close()
        input.prepareHistory(row.id)
        XCTAssertEqual(input.event(try XCTUnwrap(input.active))?.id, latest.id)
        XCTAssertEqual(try store.usageMetadata(id: row.id).count, 3)
    }
}
