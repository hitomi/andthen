import Foundation
import XCTest

@testable import AndThen

final class LibrarySearchPagingTests: XCTestCase {
    private var profile: Bool { ProcessInfo.processInfo.environment["ANDTHEN_SEARCH_PROFILE"] == "1" }

    private func temporary(_ test: (LibraryStore) throws -> Void) throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(
            "AndThen-search-" + UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        try test(LibraryStore(root: root))
    }

    private func elapsed(_ label: String, repeatCount: Int, _ work: () throws -> Void) rethrows {
        let start = ContinuousClock.now
        for _ in 0..<repeatCount { try work() }
        if profile { print("SearchPaging \(label) x\(repeatCount) \(start.duration(to: .now))") }
    }

    func testImageSectionSkipsTextBodiesAndKeepsOfflinePictures() throws {
        try temporary { store in
            let oldest = try store.saveWithImages(LibraryItem(kind: .capture, title: "冬日海面"), image: Data([1]))
            let count = profile ? 2400 : 115
            var note = LibraryItem(kind: .note)
            for i in 0..<count {
                note = try store.save(LibraryItem(kind: .note, text: "冬日 \(i)"))
            }
            let newest = try store.saveWithImages(LibraryItem(kind: .clipboard, ocr: "冬日码头"), image: Data([2]))
            // AI attachments have image references but do not constitute standalone gallery images.
            try store.save(LibraryItem(kind: .conversation, text: "冬日", attachments: [try XCTUnwrap(oldest.imageID)]))
            let volume = try XCTUnwrap(store.volumes().first)
            try FileManager.default.moveItem(at: volume.file, to: store.root.appendingPathComponent("离线"))
            let filter = LibraryFilter(query: "冬日")
            try elapsed("image gallery", repeatCount: profile ? 10 : 1) {
                let images = try filter.read(store, section: .images, count: 100, through: nil)
                XCTAssertEqual(images.items.map(\.id), [newest.id, oldest.id])
                XCTAssertEqual(images.missing.count, 2)
                XCTAssertFalse(images.more || images.hasNewer)
            }
            let attached = try LibraryFilter(online: 2).read(store, section: .all, count: 100, through: nil)
            XCTAssertEqual(attached.items.map(\.kind), [.conversation, .clipboard, .capture])
            // A damaged unrelated text record must not block an image-only query.
            try store.db.run("UPDATE records SET body=? WHERE id=?", [.blob(Data([0])), .text(note.id.uuidString)])
            XCTAssertThrowsError(try store.item(id: note.id))
            let images = try filter.read(store, section: .images, count: 100, through: nil)
            XCTAssertEqual(images.items.map(\.id), [newest.id, oldest.id])
        }
    }

    func testChinesePagingIgnoresFalsePairsAndKeepsTieOrder() throws {
        try temporary { store in
            let count = profile ? 2400 : 160
            let date = Date(timeIntervalSince1970: 1_780_000_000)
            var exact = [UUID]()
            var stars = [UUID]()
            for i in 0..<count {
                let text = i.isMultiple(of: 3) ? "登录，录超，超时" : "用户登录超时"
                let stamp = date.addingTimeInterval(TimeInterval(i / 5))
                let row = LibraryItem(
                    kind: .clipboard, text: "\(i) \(text) ＡＰＩ_Key {{text}}",
                    created: stamp, lastUsed: stamp, favorite: i.isMultiple(of: 4))
                _ = try store.addClipboard(row)
                if !i.isMultiple(of: 3) {
                    exact.append(row.id)
                    if row.favorite { stars.append(row.id) }
                }
            }
            exact.reverse()
            stars.reverse()
            if profile { print("SearchPaging fixture \(count) records") }
            let size = 80
            try elapsed("pages", repeatCount: 2) {
                var paged = [UUID]()
                for offset in stride(from: 0, to: exact.count, by: size) {
                    let page = try store.items(
                        kind: .clipboard, query: "登录超时", limit: size,
                        offset: offset, withEvents: false, creationOrder: true)
                    paged.append(contentsOf: page.map(\.id))
                }
                XCTAssertEqual(paged, exact)
            }
            try elapsed("snapshot", repeatCount: 2) {
                let ids = try store.matchingIDs(kind: .clipboard, query: "登录超时", creationOrder: true)
                XCTAssertEqual(ids, exact)
                var paged = [UUID]()
                for offset in stride(from: 0, to: ids.count, by: size) {
                    let page = try store.items(ids: ids[offset...].prefix(size))
                    paged.append(contentsOf: page.map(\.id))
                }
                XCTAssertEqual(paged, exact)
            }
            try elapsed("IDs", repeatCount: 10) {
                XCTAssertEqual(try store.matchingIDs().count, count)
            }
            try elapsed("quick", repeatCount: 40) {
                XCTAssertEqual(try store.clipboardIDs(limit: 5).count, 5)
            }
            try elapsed("cross", repeatCount: 12) {
                XCTAssertEqual(try store.clipboardIDs(query: " 录超 ", limit: 5).count, 5)
            }
            XCTAssertEqual(try store.clipboardIDs(query: " 登录超时 ", category: .favorites, history: true), stars)
            XCTAssertEqual(try store.clipboardIDs(query: "录超").count, count)
            XCTAssertEqual(try store.clipboardIDs(query: "录").count, count)
            XCTAssertEqual(try store.clipboardIDs(query: "api_key {{text}}").count, count)
            let frozen = try store.matchingIDs(kind: .clipboard, query: "登录超时")
            let head = try store.items(ids: frozen.prefix(size))
            let later = try XCTUnwrap(frozen.last)
            try store.appendUsage(id: later, event: UsageEvent(action: .paste))
            let deleted = frozen[size]
            try store.delete(id: deleted)
            let replacement = LibraryItem(kind: .clipboard, text: "用户登录超时 最新")
            try store.appendClipboard(replacement, event: UsageEvent(action: .copy))
            let tail = try store.items(ids: frozen.dropFirst(size))
            XCTAssertEqual((head + tail).map(\.id), frozen.filter { $0 != deleted })
            XCTAssertFalse((head + tail).contains { $0.id == replacement.id })
        }
    }

    func testRepeatedRichTextHistory() throws {
        try temporary { store in
            let count = profile ? 100 : 12
            let data = Data(repeating: 65, count: 128 * 1024)
            let events = (0..<count).map { i in
                UsageEvent(
                    action: .copy, date: Date(timeIntervalSince1970: TimeInterval(1000 - i)),
                    app: "窗口 \(i)", payload: data)
            }
            let item = LibraryItem(kind: .clipboard, text: "重复正文", events: events)
            _ = try store.save(item)
            try elapsed("hydrate", repeatCount: 10) {
                let restored = try XCTUnwrap(store.item(id: item.id))
                XCTAssertEqual(restored.events.count, count)
                XCTAssertEqual(restored.events.last?.payload, data)
            }
            try elapsed("append", repeatCount: 16) {
                try store.appendUsage(id: item.id, event: UsageEvent(action: .paste))
            }
            XCTAssertEqual(try store.usageMetadata(id: item.id).count, count + 16)
            XCTAssertEqual(try store.db.scalar("SELECT count(*) FROM formats"), 1)
            let replacement = UsageEvent(action: .copy, payload: Data([1, 2, 3]))
            try store.appendClipboard(LibraryItem(kind: .clipboard, text: item.text), event: replacement)
            let merged = try XCTUnwrap(store.item(id: item.id))
            XCTAssertEqual(merged.events.count, count + 17)
            XCTAssertEqual(merged.events.first?.payload, replacement.payload)
            XCTAssertEqual(merged.events.last?.payload, data)
            XCTAssertEqual(try store.db.scalar("SELECT count(*) FROM formats"), 2)
        }
    }
}

extension LibrarySearchPagingTests {
    func testCycleUsesFiveMostRecentAcrossBothPinStates() throws {
        try temporary { store in
            let date = Date(timeIntervalSince1970: 1_780_000_000)
            for i in 0..<16 {
                let time = date.addingTimeInterval(TimeInterval(i / 2))
                let row = LibraryItem(
                    kind: .clipboard, text: "项目 \(i)", created: time,
                    lastUsed: time, pinned: i.isMultiple(of: 3) ? date : nil)
                try store.appendClipboard(row, event: UsageEvent(action: .copy, date: time))
            }
            _ = try store.save(LibraryItem(kind: .note, text: "笔记"))
            let recent = try store.clipboardIDs()
            XCTAssertNotEqual(recent, try store.clipboardIDs(history: true))
            for n in [-1, 0, 1, 5, 15, 100] {
                XCTAssertEqual(try store.clipboardIDs(limit: n), Array(recent.prefix(max(0, n))))
            }
            let id = try XCTUnwrap(recent.last)
            try store.appendUsage(id: id, event: UsageEvent(action: .paste, date: date.addingTimeInterval(99)))
            XCTAssertEqual(try store.clipboardIDs(limit: 5).first, id)
        }
    }

    func testSearchRechecksLongAndShortFieldsBeforeLimiting() throws {
        try temporary { store in
            let tail = "用户登录超时 {{image}}"
            let long = String(repeating: "文", count: 90000)
            let a = try store.save(LibraryItem(kind: .note, text: long + tail))
            let b = try store.save(LibraryItem(kind: .note, text: tail))
            _ = try store.save(LibraryItem(kind: .note, title: "用户登录", text: "超时 {{image}}"))
            _ = try store.save(LibraryItem(kind: .note, text: long + "登录、录超、超时"))
            for query in ["用户登录超时", "登录超时 {{image}}"] {
                XCTAssertEqual(try store.matchingIDs(query: query), [b.id, a.id])
                XCTAssertEqual(try store.items(query: query, limit: 1, offset: 1).first?.id, a.id)
            }
            var edit = a
            edit.text = "新的文字"
            try store.save(edit)
            XCTAssertEqual(try store.matchingIDs(query: "用户登录超时"), [b.id])
            XCTAssertEqual(try store.matchingIDs(query: "的文"), [a.id])
        }
    }
}
