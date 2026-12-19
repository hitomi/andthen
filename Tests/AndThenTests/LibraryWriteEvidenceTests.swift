import Darwin
import Foundation
import os
import XCTest

@testable import AndThen

final class LibraryWriteEvidenceTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) {
            try FileManager.default.removeItem(at: root)
        }
    }

    // Kernel accounting for this process only, including any concurrent test
    // harness work. Neither this nor page deltas describe writes to flash.
    private func writtenBytes() throws -> UInt64 {
        var usage = rusage_info_v2()
        let status = withUnsafeMutablePointer(to: &usage) {
            $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) {
                proc_pid_rusage(getpid(), RUSAGE_INFO_V2, $0)
            }
        }
        guard status == 0 else { throw NSError(domain: NSPOSIXErrorDomain, code: Int(errno)) }
        return usage.ri_diskio_byteswritten
    }

    private func pageNames(_ db: LibrarySQLite) throws -> [Int: String] {
        let pages = try db.rows("SELECT pageno,name FROM dbstat") { (Int($0.integer(0)), $0.string(1)) }
        return Dictionary(uniqueKeysWithValues: pages)
    }

    // Start at an empty WAL and inspect its frames before checkpointing.
    // Repeated frames for a page are counted separately, not collapsed by ID.
    @discardableResult
    private func measure(_ label: String, store: LibraryStore, volume: URL, work: () throws -> Void) throws -> Set<String> {
        try store.db.run("PRAGMA wal_checkpoint(TRUNCATE)")
        let catalog = store.db.url
        let page = Int(try store.db.scalar("PRAGMA page_size"))
        let original = try Data(contentsOf: volume)
        let oldNames = try pageNames(store.db)
        // DELETE journals vanish at commit. Sample the file while it exists.
        // A short-lived peak may escape observation, so report a lower bound.
        let journal = volume.path + "-journal"
        let peak = OSAllocatedUnfairLock(initialState: Int64(0))
        let sampler = DispatchSource.makeTimerSource(queue: .global(qos: .utility))
        sampler.setEventHandler {
            var info = stat()
            if lstat(journal, &info) == 0 {
                let bytes = info.st_size
                peak.withLock { $0 = max($0, bytes) }
            }
        }
        sampler.schedule(deadline: .now(), repeating: .microseconds(250))
        sampler.resume()
        let before = try writtenBytes()
        do {
            defer { sampler.cancel() }
            try work()
        }
        let after = try writtenBytes()
        let journalBytes = peak.withLock { $0 }
        let latest = try Data(contentsOf: volume)
        let wal = try Data(contentsOf: URL(fileURLWithPath: catalog.path + "-wal"))
        let names = try pageNames(store.db)
        var changes = [String: Int]()
        if !wal.isEmpty {
            XCTAssertEqual((wal.count - 32) % (page + 24), 0)
            for offset in stride(from: 32, to: wal.count, by: page + 24) {
                let id = wal[offset..<(offset + 4)].reduce(0) { ($0 << 8) | Int($1) }
                changes[names[id] ?? oldNames[id] ?? "free", default: 0] += 1
            }
        }
        var changedBytes = 0
        for start in stride(from: 0, to: min(original.count, latest.count), by: page) {
            let end = start + page
            if original[start..<end] != latest[start..<end] { changedBytes += page }
        }
        let pages = changes.sorted { $0.key < $1.key }.map { "\($0.key)=\($0.value)" }.joined(separator: " ")
        print("V9 \(label) process=\(after - before) wal=\(wal.count) journalSample=\(journalBytes) "
              + "imageChanged=\(changedBytes)/\(original.count) sizeDelta=\(latest.count - original.count) page=\(page) \(pages)")
        return Set(changes.keys)
    }

    func testCopyAndQuickPasteWriteOnlyEventsAndRank() throws {
        let store = try LibraryStore(root: root)
        let image = Data(repeating: 0x5a, count: 128 * 1024)
        let start = Date(timeIntervalSince1970: 1_700_000_000)
        let item = try store.saveWithImages(.init(kind: .clipboard, created: start, lastUsed: start, ocr: "远山"), image: image)
        let volume = try XCTUnwrap(store.volumes().first)
        let stamp = try volume.file.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate
        let digest = try LibraryDigest.file(volume.file)
        let allowed = Set(["events", "sqlite_autoindex_events_1", "event_order", "ranking", "recently_used"])
        let touched = try measure("copy9+paste5", store: store, volume: volume.file) {
            for offset in 1...9 {
                let event = UsageEvent(action: .copy, date: start.addingTimeInterval(Double(offset)), format: "图片")
                let stored = try store.saveWithImages(.init(kind: .clipboard), image: image, event: event)
                XCTAssertEqual(stored.id, item.id)
            }
            for offset in 10...14 {
                let event = UsageEvent(action: .paste, date: start.addingTimeInterval(Double(offset)), format: "图片")
                try store.appendUsage(id: item.id, event: event)
            }
        }
        XCTAssertEqual(touched, allowed)
        let reused = try measure("reuse", store: store, volume: volume.file) {
            XCTAssertEqual(try store.putImage(image), item.imageID)
        }
        XCTAssertTrue(reused.isEmpty)
        XCTAssertEqual(try LibraryDigest.file(volume.file), digest)
        XCTAssertEqual(try volume.file.resourceValues(forKeys: [.contentModificationDateKey]).contentModificationDate, stamp)
        let reopened = try LibraryStore(root: root, requireExisting: true)
        let history = try XCTUnwrap(reopened.items(query: "远山").first)
        XCTAssertEqual(history.events.filter { $0.action == .copy }.count, 10)
        XCTAssertEqual(history.events.filter { $0.action == .paste }.count, 5)
        XCTAssertEqual(history.lastUsed, start.addingTimeInterval(14))
    }

    func testConfirmedBatchPurgeRetainsUnrelatedOriginals() throws {
        let store = try LibraryStore(root: root)
        let keep = Data(repeating: 0x6c, count: 8 << 20)
        let item = try store.saveWithImages(.init(kind: .capture), image: keep)
        let ids = try (1...16).map { index in
            try store.saveWithImages(.init(kind: .capture), image: Data(repeating: UInt8(index), count: 256 << 10)).id
        }
        let volume = try XCTUnwrap(store.volumes().first)
        try store.delete(ids: ids)
        let pending = try store.pendingDeletionIDs(volumeID: volume.id)
        XCTAssertEqual(pending.count, ids.count)
        let touched = try measure("purge16", store: store, volume: volume.file) {
            XCTAssertEqual(try store.purgePending(volumeID: volume.id, confirmed: pending), ids.count)
        }
        XCTAssertFalse(touched.contains(where: { $0.hasPrefix("search") }))
        let after = try XCTUnwrap(store.volumes().first)
        XCTAssertEqual(after.count, 1)
        XCTAssertEqual(after.version, volume.version + 1)
        XCTAssertGreaterThan(after.reusableBytes, 0)
        XCTAssertEqual(try store.image(id: XCTUnwrap(item.imageID)), keep)
        try store.verifyVolume(id: after.id)
        let idle = try measure("purgeAgain", store: store, volume: volume.file) {
            XCTAssertEqual(try store.purgePending(volumeID: volume.id), 0)
        }
        XCTAssertTrue(idle.isEmpty)
        try measure("compact", store: store, volume: volume.file) {
            XCTAssertGreaterThan(try store.compactVolume(id: after.id), 0)
        }
        XCTAssertEqual(try store.image(id: XCTUnwrap(item.imageID)), keep)
    }
}
