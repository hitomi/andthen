import XCTest
@testable import AndThen

final class VolumeIntentTests: XCTestCase {
    private func library() throws -> LibraryStore {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try? FileManager.default.removeItem(at: root) }
        return try LibraryStore(root: root)
    }

    private func interrupt(_ store: LibraryStore, action: String, volume: LibraryVolume,
                           digest: String? = nil) throws {
        try store.db.run("INSERT INTO operations VALUES(?,?,?,?,?)", [
            .text(volume.id.uuidString), .text(UUID().uuidString), .text(action),
            SQLValue(digest), digest == nil ? .null : .integer(1)
        ])
    }

    func testInterruptedAppendCannotAdoptAnUnrelatedSameCountInventory() throws {
        let store = try library()
        let first = try store.putImage(Data([1]))
        let volume = try XCTUnwrap(store.volumes().first)
        try interrupt(store, action: "append", volume: volume, digest: LibraryDigest.hash(Data([2])))
        let db = try LibrarySQLite(volume.file, kind: .volume)
        try db.run("DELETE FROM images WHERE digest=?", [.text(first)])
        _ = try SQLiteImageVolume().append(volume.file, volume: volume.id, operation: UUID(),
                                           imageID: LibraryDigest.hash(Data([3])), bytes: Data([3]))
        try store.recoverVolumes()
        XCTAssertFalse(store.recoveryIssues.isEmpty)
        XCTAssertEqual(try store.db.scalar("SELECT count(*) FROM operations"), 1)
        XCTAssertEqual(try store.volumeNumbers(imageID: first), [1])
    }

    func testCompactionCannotAuthorizeDeletingAnUnreferencedImage() throws {
        let store = try library()
        let item = try store.saveWithImages(.init(kind: .capture), image: Data([6]))
        let volume = try XCTUnwrap(store.volumes().first)
        try store.delete(id: item.id)
        try interrupt(store, action: "compact", volume: volume)
        try SQLiteImageVolume().maintain(volume.file, volume: volume.id, version: volume.version,
                                         removing: [try XCTUnwrap(item.imageID)], compact: true)
        try store.recoverVolumes()
        XCTAssertFalse(store.recoveryIssues.isEmpty)
        XCTAssertEqual(try store.db.scalar("SELECT count(*) FROM operations"), 1)
        XCTAssertEqual(try store.catalogVolume(volume.id).pendingDeletionCount, 1)
    }

    func testPurgeRecoveryAfterAnIdenticalImageWasSavedElsewhere() throws {
        let store = try library()
        let data = Data([7])
        let item = try store.saveWithImages(.init(kind: .capture), image: data)
        let volume = try XCTUnwrap(store.volumes().first)
        try store.delete(id: item.id)
        try store.db.run("""
            CREATE TEMP TRIGGER simulate_crash BEFORE UPDATE ON volumes
            BEGIN SELECT RAISE(ABORT, 'interrupted catalog commit'); END
            """)
        XCTAssertThrowsError(try store.purgePending(volumeID: volume.id))
        try store.db.run("DROP TRIGGER simulate_crash")
        let newItem = try store.saveWithImages(.init(kind: .capture), image: data)
        let digest = try XCTUnwrap(newItem.imageID)
        XCTAssertEqual(try store.catalogVolume(volume.id).pendingDeletionCount, 0)
        let reopened = try LibraryStore(root: store.root)
        XCTAssertEqual(reopened.recoveryIssues, [])
        XCTAssertEqual(try reopened.volumeNumbers(imageID: digest), [2])
        XCTAssertEqual(try reopened.image(id: digest), data)
        try reopened.verifyVolume(id: volume.id)
    }

    func testUncommittedPurgeNeverDeletesOnRetry() throws {
        let store = try library()
        let item = try store.saveWithImages(.init(kind: .capture), image: Data([4]))
        let volume = try XCTUnwrap(store.volumes().first)
        try store.delete(id: item.id)
        try interrupt(store, action: "purge", volume: volume)
        try store.recoverVolumes()
        XCTAssertEqual(try store.db.scalar("SELECT count(*) FROM operations"), 0)
        XCTAssertEqual(try store.catalogVolume(volume.id).pendingDeletionCount, 1)
        XCTAssertEqual(try store.image(id: XCTUnwrap(item.imageID)), Data([4]))
    }

    func testPendingEditableOriginalBlocksPurgeUntilReferenceIsRegistered() throws {
        let store = try library()
        let saved = try store.saveWithImages(.init(kind: .capture), image: Data([5]))
        let volume = try XCTUnwrap(store.volumes().first)
        let digest = try XCTUnwrap(saved.imageID)
        try store.delete(id: saved.id)
        let edited = LibraryItem(kind: .capture, imageID: LibraryDigest.hash(Data([9])), originalID: digest)
        try store.db.run("INSERT INTO pending_writes VALUES(?,?)", [
            .text(edited.id.uuidString), .blob(try PropertyListEncoder().encode(["item": edited]))
        ])
        XCTAssertThrowsError(try store.purgePending(volumeID: volume.id, confirmed: [digest]))
        XCTAssertEqual(try store.image(id: digest), Data([5]))
        try store.putImage(Data([9]))
        try store.recoverPendingWrites()
        XCTAssertEqual(try store.item(id: edited.id)?.originalID, digest)
        XCTAssertEqual(try store.purgePending(volumeID: volume.id), 0)
    }

    func testDamagedIntentDoesNotBlockCatalogOrRecoveryOfAnotherVolume() throws {
        let store = try library()
        let saved = try store.saveWithImages(.init(kind: .capture, ocr: "保留文字"), image: Data([2]))
        let first = try XCTUnwrap(store.sealVolume())
        try interrupt(store, action: "compact", volume: first)
        try store.db.run("UPDATE operations SET id='invalid'")
        try store.putImage(Data([3]))
        let second = try XCTUnwrap(store.volumes().last)
        try interrupt(store, action: "seal", volume: second)
        try SQLiteImageVolume().seal(second.file, volume: second.id, version: second.version)
        let reopened = try LibraryStore(root: store.root)
        XCTAssertEqual(try reopened.item(id: saved.id)?.ocr, "保留文字")
        XCTAssertEqual(try reopened.db.scalar("SELECT count(*) FROM operations"), 1)
        XCTAssertFalse(reopened.recoveryIssues.isEmpty)
        XCTAssertTrue(try reopened.catalogVolume(second.id).sealed)
        try reopened.verifyVolume(id: second.id)
    }

    func testDuplicateVerificationChecksTheFinalChunkWithoutRewritingOriginal() throws {
        let store = try library()
        let large = Data(repeating: 8, count: 4 * 1024 * 1024 + 17)
        let digest = try store.putImage(large)
        let volume = try XCTUnwrap(store.volumes().first)
        let before = try LibraryDigest.file(volume.file)
        XCTAssertEqual(try store.putImage(large), digest)
        XCTAssertEqual(try LibraryDigest.file(volume.file), before)
        let db = try LibrarySQLite(volume.file, kind: .volume)
        try db.run("UPDATE chunks SET bytes=zeroblob(17) WHERE part=1")
        XCTAssertThrowsError(try store.verifyImageCopy(id: digest, receivingOriginal: false))
        XCTAssertEqual(try store.putImage(large), digest)
        XCTAssertEqual(try store.volumeNumbers(imageID: digest), [1, 2])
        XCTAssertEqual(try store.image(id: digest), large)
    }

    func testVolumeVerificationRejectsUnlistedDataAndInvalidManifest() throws {
        let store = try library()
        try store.putImage(Data([9]))
        let volume = try XCTUnwrap(store.volumes().first)
        let db = try LibrarySQLite(volume.file, kind: .volume)
        try db.run("PRAGMA foreign_keys=OFF")
        try db.run("INSERT INTO chunks VALUES('orphan',0,X'37')")
        XCTAssertThrowsError(try store.verifyVolume(id: volume.id))
        try db.run("DELETE FROM chunks WHERE digest='orphan'")
        try db.run("UPDATE manifest SET target=target+1")
        XCTAssertFalse(try store.catalogVolume(volume.id).online)
        XCTAssertThrowsError(try store.verifyVolume(id: volume.id))
    }

    func testRepeatedVerificationOfMultiChunkOriginal() throws {
        let store = try library()
        let original = Data(repeating: 81, count: 12 * 1024 * 1024 + 1)
        let id = try store.putImage(original)
        let started = ContinuousClock.now
        for _ in 0..<8 {
            XCTAssertTrue(try store.verifyImageCopy(id: id, receivingOriginal: true))
        }
        print("Volume verification 8 × 12 MiB + final byte: \(started.duration(to: .now))")
        XCTAssertEqual(try store.image(id: id), original)
        XCTAssertEqual(try store.volumes().first?.count, 1)
    }
}
