import XCTest
import SQLite3
@testable import AndThen

private struct ScanSearch: LibrarySearchAdapter {
    let writer = AdjacentScalarIndex()
    func install(in db: LibrarySQLite) throws { try writer.install(in: db) }
    func setFields(_ fields: [String]?, id: Int64, in db: LibrarySQLite) throws {
        try writer.setFields(fields, id: id, in: db)
    }
    func rebuild(in db: LibrarySQLite) throws { try writer.rebuild(in: db) }
    func predicate(_ query: String, parameters: inout [SQLValue]) -> String {
        guard !query.isEmpty else { return "" }
        let needle = query.folding(options: [.caseInsensitive, .widthInsensitive], locale: Locale(identifier: "en_US_POSIX"))
        parameters.append(.blob(Data(needle.precomposedStringWithCanonicalMapping.utf8)))
        return "AND r.rowid IN(SELECT id FROM searchable WHERE instr(fields,?)>0)"
    }
}

final class LibraryRetentionTests: XCTestCase {
    private var root: URL!
    override func setUpWithError() throws {
        root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    }
    override func tearDownWithError() throws { try FileManager.default.removeItem(at: root) }

    func testMultiYearRetentionAndFullCatalog() throws {
        let start = Date(timeIntervalSince1970: 1_540_000_000)
        let bytes = Data(repeating: 7, count: 1024)
        do {
            let library = try LibraryStore(root: root)
            try library.save(LibraryItem(kind: .note, text: "早期笔记", created: start))
            try library.save(LibraryItem(kind: .recording, text: "早期录屏.mov", created: start))
            for i in 0...200 {
                let date = start.addingTimeInterval(Double(i) * 864_000)
                try library.saveWithImages(LibraryItem(kind: .capture, title: "截图\(i)", created: date), image: bytes)
                try library.save(LibraryItem(kind: .conversation, title: "会话\(i)", created: date, lastUsed: date))
                try library.addClipboard(LibraryItem(kind: .clipboard, text: "复制\(i)", created: date))
            }
            try library.save(LibraryItem(kind: .note, text: "今天"))
            let pages = try library.db.scalar("PRAGMA page_count")
            try library.db.run("PRAGMA max_page_count=\(pages)")
            XCTAssertThrowsError(try library.save(LibraryItem(kind: .note, metadata: Data(repeating: 1, count: 1_000_000)))) {
                guard case LibraryError.sqlite(let code, _) = $0 else { return XCTFail($0.localizedDescription) }
                XCTAssertEqual(code & 0xff, SQLITE_FULL)
                XCTAssertTrue($0.localizedDescription.contains("存储空间不足"))
            }
        }
        let reopened = try LibraryStore(root: root)
        for kind: ItemKind in [.capture, .clipboard, .conversation] {
            let records = try reopened.items(kind: kind)
            XCTAssertEqual(records.count, 201)
            XCTAssertEqual(records.last?.created, start)
        }
        XCTAssertEqual(try reopened.items(query: "早期").count, 2)
        XCTAssertEqual(try reopened.items(kind: .note).count, 2)
        XCTAssertEqual(try reopened.image(id: LibraryDigest.hash(bytes)), bytes)
    }

    func testImageReuseAndEventWriteFootprint() throws {
        let store = try LibraryStore(root: root)
        let data = Data(repeating: 93, count: 128 * 1024)
        let first = try store.saveWithImages(LibraryItem(kind: .clipboard, ocr: "山顶"), image: data)
        let volume = try XCTUnwrap(store.volumes().first)
        let digest = try LibraryDigest.file(volume.file)
        let stamp = try volume.file.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate
        let screenshot = try store.saveWithImages(LibraryItem(kind: .capture, markup: Data([4, 5])), image: data, original: data)
        try store.db.run("PRAGMA wal_checkpoint(TRUNCATE)")
        func sizes() throws -> [Int] {
            try ["AndThen.sqlite", "AndThen.sqlite-wal", volume.name].map {
                try root.appendingPathComponent($0).resourceValues(forKeys: [.fileSizeKey]).fileSize ?? 0
            }
        }
        let before = try sizes()
        let index = try store.db.rows("SELECT block FROM search_fts_data ORDER BY id") { $0.data(0) }
        for _ in 1...9 {
            let next = try store.saveWithImages(LibraryItem(kind: .clipboard), image: data)
            XCTAssertEqual(first.id, next.id)
        }
        for _ in 1...5 { try store.recordUsage(id: first.id, event: UsageEvent(action: .paste)) }
        let history = try store.usageMetadata(id: first.id)
        XCTAssertEqual(history.filter { $0.action == .copy }.count, 10)
        XCTAssertEqual(history.filter { $0.action == .paste }.count, 5)
        XCTAssertEqual(try store.db.rows("SELECT block FROM search_fts_data ORDER BY id") { $0.data(0) }, index)
        XCTAssertEqual(try LibraryDigest.file(volume.file), digest)
        XCTAssertEqual(try volume.file.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate, stamp)
        XCTAssertEqual(try store.volumes().first?.count, 1)
        let after = try sizes()
        print("LibraryRetention footprint in bytes [catalog, WAL, images] \(before) → \(after), FTS blocks \(index.reduce(0) { $0 + $1.count }) bytes")
        try store.delete(id: first.id)
        XCTAssertEqual(try store.purgePending(volumeID: volume.id), 0)
        XCTAssertEqual(try store.item(id: screenshot.id)?.markup, Data([4, 5]))
        XCTAssertEqual(try store.image(id: XCTUnwrap(screenshot.originalID)), data)
    }

    func testReplacingSearchPredicateKeepsTextEventsAndOrder() throws {
        let queries = ["中", "中文!a", "文!Ａ", "https://example.com/", "文中", "不存在"]
        let store = try LibraryStore(root: root)
        let a = try store.addClipboard(LibraryItem(kind: .clipboard, text: "中文！Ａ https://example.com/"))
        try store.addClipboard(LibraryItem(kind: .clipboard, text: "中文!a 中文"))
        try store.recordUsage(id: a.id, event: UsageEvent(action: .paste))
        let image = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "中文！Ａ"), image: Data([1]))
        let baseline = try queries.map { try store.items(query: $0).map(\.id) }
        let replacement = try LibraryStore(root: root, searchAdapter: ScanSearch())
        try replacement.rebuildSearchIndex()
        XCTAssertEqual(try queries.map { try replacement.items(query: $0).map(\.id) }, baseline)
        XCTAssertEqual(try replacement.items(kind: .clipboard).first?.id, a.id)
        XCTAssertEqual(try replacement.usageMetadata(id: a.id).count, 2)
        XCTAssertEqual(try replacement.item(id: image.id)?.ocr, image.ocr)
        XCTAssertEqual(try replacement.image(id: XCTUnwrap(image.imageID)), Data([1]))
    }
}
