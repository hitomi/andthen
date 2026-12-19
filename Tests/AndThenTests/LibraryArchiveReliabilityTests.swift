import XCTest
@testable import AndThen

final class LibraryArchiveReliabilityTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private let bytes = Data([48, 77, 22, 31, 44])

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    func testMigrationCannotAdoptAnIndependentBackupAsLiveStorage() throws {
        let store = try LibraryStore(root: root)
        let item = try store.saveWithImages(LibraryItem(kind: .capture), image: bytes)
        let destination = root.appendingPathComponent("backup")
        let snapshot = try store.backup(to: destination, includeImages: true)
        let volume = try XCTUnwrap(store.volumes().first)
        XCTAssertThrowsError(try store.copyVolume(id: volume.id, to: destination))
        XCTAssertThrowsError(try store.moveVolume(id: volume.id, to: destination, confirmed: volume))
        XCTAssertEqual(try store.volumes().first?.file, volume.file)
        XCTAssertTrue(FileManager.default.fileExists(atPath: volume.file.path))
        try store.delete(id: item.id)
        XCTAssertEqual(try store.purgePending(volumeID: volume.id), 1)
        let restored = try LibraryStore.restore(from: snapshot, to: root.appendingPathComponent("restored"))
        XCTAssertEqual(try restored.image(id: XCTUnwrap(item.imageID)), bytes)
    }

    func testHardLinkedCopyCannotModifyAnotherLibraryDuringPurge() throws {
        let store = try LibraryStore(root: root)
        let item = try store.saveWithImages(LibraryItem(kind: .capture), image: bytes)
        let snapshot = try store.backup(to: root.appendingPathComponent("backup"), includeImages: true)
        let volume = try XCTUnwrap(store.volumes().first)
        let linked = root.appendingPathComponent("linked")
        try FileManager.default.linkItem(at: volume.file, to: linked)
        try store.delete(id: item.id)
        XCTAssertThrowsError(try store.purgePending(volumeID: volume.id))
        XCTAssertEqual(try LibraryDigest.file(linked), volume.checksum)
        try FileManager.default.removeItem(at: linked)
        XCTAssertEqual(try store.purgePending(volumeID: volume.id), 1)
        let restored = try LibraryStore.restore(from: snapshot, to: root.appendingPathComponent("restored"))
        XCTAssertEqual(try restored.image(id: XCTUnwrap(item.imageID)), bytes)
    }

    func testSealedBackupMissingItsCatalogChecksumRemainsOffline() throws {
        let store = try LibraryStore(root: root)
        let item = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "可检索"), image: bytes)
        let snapshot = try store.backup(to: root.appendingPathComponent("backup"), includeImages: true)
        do {
            let db = try LibrarySQLite(snapshot, kind: .catalog, preparingSnapshot: true)
            try db.run("UPDATE volumes SET checksum=NULL")
        }
        let restored = try LibraryStore.restore(from: snapshot, to: root.appendingPathComponent("restored"))
        XCTAssertFalse(try XCTUnwrap(restored.volumes().first).online)
        XCTAssertNil(try restored.image(id: XCTUnwrap(item.imageID)))
        XCTAssertEqual(try restored.items(query: "可检索").first?.id, item.id)
        XCTAssertFalse(restored.recoveryIssues.isEmpty)
    }

    func testIncomingImageDoesNotAppendToSharedActiveVolume() throws {
        let store = try LibraryStore(root: root)
        _ = try store.saveWithImages(LibraryItem(kind: .capture), image: bytes)
        let first = try XCTUnwrap(store.volumes().first)
        let oldCopy = root.appendingPathComponent("other-copy")
        try FileManager.default.linkItem(at: first.file, to: oldCopy)
        let before = try LibraryDigest.file(oldCopy)
        let next = try store.saveWithImages(LibraryItem(kind: .capture), image: Data([97]))
        XCTAssertEqual(try LibraryDigest.file(oldCopy), before)
        XCTAssertEqual(try store.volumeNumbers(imageID: XCTUnwrap(next.imageID)), [2])
        XCTAssertFalse(store.recoveryIssues.isEmpty)
    }

    func testCatalogSnapshotReconnectsImageCommittedImmediatelyBeforeInterruption() throws {
        let store = try LibraryStore(root: root)
        let saved = try store.saveWithImages(LibraryItem(kind: .capture), image: bytes)
        let volume = try XCTUnwrap(store.volumes().first)
        let more = Data([12, 13, 11])
        let digest = LibraryDigest.hash(more)
        let pending = LibraryItem(kind: .clipboard, imageID: digest)
        let operation = UUID()
        // Simulate a process stopping after the volume commit, before locations was updated.
        try store.db.run("INSERT INTO pending_writes VALUES(?,?)", [
            .text(pending.id.uuidString), .blob(try PropertyListEncoder().encode(["item": pending]))
        ])
        try store.db.run("INSERT INTO operations VALUES(?,?,'append',?,?)", [
            .text(volume.id.uuidString), .text(operation.uuidString), .text(digest), .integer(Int64(more.count))
        ])
        _ = try store.volumeAdapter.append(
            volume.file, volume: volume.id, operation: operation, imageID: digest, bytes: more)
        let snapshot = try store.backup(to: root.appendingPathComponent("backup"), includeImages: false)
        let restored = try LibraryStore.restore(from: snapshot, to: root.appendingPathComponent("restored"))
        let before = try LibraryDigest.file(volume.file)
        let linked = try restored.attachVolume(at: volume.file)
        XCTAssertEqual(linked.count, 2)
        XCTAssertEqual(try LibraryDigest.file(volume.file), before)
        let reopened = try LibraryStore(root: restored.root)
        XCTAssertEqual(try reopened.image(id: XCTUnwrap(saved.imageID)), bytes)
        XCTAssertEqual(try reopened.image(id: digest), more)
        XCTAssertEqual(try reopened.item(id: pending.id)?.events.count, 1)
        XCTAssertTrue(reopened.recoveryIssues.isEmpty)
    }
}
