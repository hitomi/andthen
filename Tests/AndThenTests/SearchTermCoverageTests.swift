import Foundation
import XCTest

@testable import AndThen

final class SearchTermCoverageTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    func testLongSharedPrefixStillNarrowsCandidatesBeforeReadingBlobs() throws {
        let store = try LibraryStore(root: root)
        let header = String(repeating: "用户登录超时，重试", count: 7)
        let target = header + "{{image}}%_🌊"
        let match = try store.save(LibraryItem(kind: .note, text: target))
        for index in 1...64 {
            _ = try store.save(LibraryItem(kind: .note, text: header + "{{text}}%_\(index)"))
        }
        // The suffix and prefix are indexed separately, never joined into a
        // synthetic pair across the unsampled middle.
        var parameters = [SQLValue]()
        _ = store.searchAdapter.predicate(target, parameters: &parameters)
        let predicate = try XCTUnwrap(parameters.first)
        let candidates = try store.db.scalar("SELECT count(*) FROM search_fts WHERE search_fts MATCH ?", [predicate])
        XCTAssertEqual(candidates, 1)
        XCTAssertEqual(try store.matchingIDs(query: target), [match.id])
    }

    func testLongRepetitionAndEarlierSuffixDoNotLoseExactMatches() throws {
        let store = try LibraryStore(root: root)
        let body = String(repeating: "文", count: 90_000)
        let term = String(repeating: "文", count: 45_000) + "用户登录超时💡{{image}}"
        let match = try store.save(LibraryItem(kind: .note, text: body + "用户登录超时💡{{image}}"))
        let early = try store.save(LibraryItem(kind: .note, text: "文用户登录超时💡{{image}}：" + term))
        _ = try store.save(LibraryItem(kind: .note, title: body, text: "用户登录超时💡{{image}}"))
        let start = ContinuousClock.now
        XCTAssertEqual(try store.matchingIDs(query: term), [early.id, match.id])
        XCTAssertTrue(try store.matchingIDs(query: term + "失败").isEmpty)
        XCTAssertEqual(try store.matchingIDs(query: body + "用户登录超时💡{{image}}"), [match.id])
        if ProcessInfo.processInfo.environment["ANDTHEN_SEARCH_PROFILE"] == "1" {
            print("RepeatedSearch", start.duration(to: .now))
        }
    }

    func testExactByteThresholdsRespectFieldBoundariesAndUTF8Suffixes() throws {
        let store = try LibraryStore(root: root)
        // A 32-byte suffix starts inside a scalar. The SQLite operation must
        // use byte offsets, including after a zero byte and a decomposed accent.
        let end = String(repeating: "海", count: 12)
        for size in [1023, 1024, 1025, 256 * 1024, 256 * 1024 + 1] {
            let prefix = String(repeating: "q", count: size - end.utf8.count)
            let term = prefix + end
            let first = try store.save(LibraryItem(kind: .note, text: "🍵\0e\u{301}" + term))
            let split = try store.save(LibraryItem(kind: .note, title: prefix, text: end))
            XCTAssertEqual(try store.matchingIDs(query: term), [first.id])
            XCTAssertTrue(try store.matchingIDs(query: prefix + "河" + end).isEmpty)
            try store.delete(id: first.id)
            try store.delete(id: split.id)
        }
    }

    func testCrossYearCopyFilterAndOfflineOCRRemainIdenticalAfterRebuild() throws {
        let store = try LibraryStore(root: root)
        let jan = try XCTUnwrap(Calendar.current.date(from: DateComponents(year: 2026, month: 1, day: 1)))
        let browser = UsageEvent(action: .copy, date: jan.addingTimeInterval(-1), app: "旅行浏览器")
        let editor = UsageEvent(action: .copy, date: jan, app: "编辑器")
        let raw = "C++ ５０％＿\0录超 {{text}}"
        let clip = try store.addClipboard(LibraryItem(kind: .clipboard, text: raw, created: browser.date), event: browser)
        _ = try store.addClipboard(LibraryItem(kind: .clipboard, text: raw, created: jan), event: editor)
        let shot = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "用户登录超时 C++ ５０％＿"),
                                            image: Data([42, 77]))
        let volume = try XCTUnwrap(store.sealVolume())
        try FileManager.default.moveItem(at: volume.file, to: root.appendingPathComponent("offline"))
        for rebuild in [false, true] {
            if rebuild { try store.rebuildSearchIndex() }
            XCTAssertFalse(try XCTUnwrap(store.volumes().first).online)
            XCTAssertEqual(try store.matchingIDs(kind: .capture, query: "录超时 c++ 50%_"), [shot.id])
            XCTAssertEqual(try store.matchingIDs(query: "%_\0录超"), [clip.id])
            for date in [browser.date, editor.date] {
                for source in [browser, editor] {
                    let filter = LibraryFilter(query: "C++", source: try XCTUnwrap(source.app),
                                               byDate: true, start: date, end: date)
                    let hits = try filter.read(store, section: .clipboard, count: 1, through: nil).items
                    XCTAssertEqual(hits.compactMap(\.recentCopy?.id), date == source.date ? [source.id] : [])
                }
            }
            XCTAssertEqual(try store.usageMetadata(id: clip.id).map(\.id), [editor.id, browser.id])
            XCTAssertEqual(try store.item(id: clip.id)?.text.utf8.elementsEqual(raw.utf8), true)
        }
    }
}
