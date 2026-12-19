import XCTest
@testable import AndThen

/// Inject filesystem changes after receipt verification without relying on timer races.
private final class ArchiveFaultAdapter: ImageVolumeAdapter {
    let base = SQLiteImageVolume()
    var afterInventory: ((URL) throws -> Void)?
    func create(_ file: URL, id: UUID, target: Int64) throws { try base.create(file, id: id, target: target) }
    func inspect(_ file: URL, recovering: Bool) throws -> ImageVolumeHeader {
        try base.inspect(file, recovering: recovering)
    }
    func estimatedBytes(for count: Int64) -> Int64 { base.estimatedBytes(for: count) }
    func append(_ file: URL, volume: UUID, operation: UUID, imageID: String, bytes: Data) throws -> ImageWriteReceipt {
        try base.append(file, volume: volume, operation: operation, imageID: imageID, bytes: bytes)
    }
    func read(_ file: URL, volume: UUID, imageID: String) throws -> Data? {
        try base.read(file, volume: volume, imageID: imageID)
    }
    func contents(_ file: URL) throws -> [ImageWriteReceipt] {
        let records = try base.contents(file)
        try afterInventory?(file)
        return records
    }
    func seal(_ file: URL, volume: UUID, version: Int) throws {
        try base.seal(file, volume: volume, version: version)
    }
    func maintain(_ file: URL, volume: UUID, version: Int, removing: [String], compact: Bool) throws {
        try base.maintain(file, volume: volume, version: version, removing: removing, compact: compact)
    }
    func verify(_ file: URL, volume: UUID) throws { try base.verify(file, volume: volume) }
}

final class LibraryArchiveFaultTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private let bytes = Data(repeating: 0x37, count: 24_000)
    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    func testVerifyingSealedVolumeLetsOtherCapturesCommitAndBlocksItsOwnPurge() throws {
        let adapter = ArchiveFaultAdapter()
        let store = try LibraryStore(root: root, volumeAdapter: adapter)
        let item = try store.saveWithImages(.init(kind: .capture), image: bytes)
        let volume = try XCTUnwrap(store.sealVolume())
        try store.delete(id: item.id)
        let started = DispatchSemaphore(value: 0), resume = DispatchSemaphore(value: 0)
        let done = expectation(description: "sealed verification")
        adapter.afterInventory = { file in
            guard file == volume.file else { return }
            started.signal()
            guard resume.wait(timeout: .now() + 3) == .success else {
                throw LibraryError.conflict("核验封存卷期间主库仍然被锁定。")
            }
        }
        DispatchQueue.global().async {
            defer { done.fulfill() }
            do { try store.verifyVolume(id: volume.id) }
            catch { XCTFail(error.localizedDescription) }
        }
        XCTAssertEqual(started.wait(timeout: .now() + 3), .success)
        let next = try store.saveWithImages(.init(kind: .capture), image: Data([16]))
        XCTAssertEqual(try store.volumeNumbers(imageID: XCTUnwrap(next.imageID)), [2])
        XCTAssertThrowsError(try store.purgePending(volumeID: volume.id))
        resume.signal()
        wait(for: [done], timeout: 5)
        adapter.afterInventory = nil
        XCTAssertEqual(try store.purgePending(volumeID: volume.id), 1)
    }

    func testSameSizeTargetDamageAtConfirmationCannotRemoveWorkingVolume() throws {
        let adapter = ArchiveFaultAdapter()
        let store = try LibraryStore(root: root, volumeAdapter: adapter)
        let item = try store.saveWithImages(LibraryItem(kind: .capture), image: bytes)
        let volume = try XCTUnwrap(store.sealVolume())
        let disk = root.appendingPathComponent("disk")
        let target = try store.copyVolume(id: volume.id, to: disk)
        var changed = false
        adapter.afterInventory = { file in
            guard file == target else { return }
            let writer = try FileHandle(forWritingTo: file)
            try writer.write(contentsOf: Data("broken".utf8))
            try writer.close()
            changed = true
        }
        XCTAssertThrowsError(try store.moveVolume(id: volume.id, to: disk, confirmed: volume))
        XCTAssertTrue(changed)
        XCTAssertEqual(try store.volumes().first?.file, volume.file)
        XCTAssertEqual(try LibraryDigest.file(volume.file), volume.checksum)
        XCTAssertEqual(try store.image(id: XCTUnwrap(item.imageID)), bytes)
    }

    func testFullBackupDoesNotPublishIfStagedCatalogChangesDuringCopy() throws {
        let adapter = ArchiveFaultAdapter()
        let store = try LibraryStore(root: root, volumeAdapter: adapter)
        _ = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "水岸"), image: bytes)
        let destination = root.appendingPathComponent("backup")
        var changed = false
        adapter.afterInventory = { file in
            guard file.pathExtension == "partial", !changed else { return }
            let files = try FileManager.default.contentsOfDirectory(at: destination, includingPropertiesForKeys: nil)
            let staging = try XCTUnwrap(files.first { $0.pathExtension == "sqlite" && $0.lastPathComponent.hasPrefix(".AndThen-") })
            let db = try LibrarySQLite(staging, kind: .catalog, preparingSnapshot: true)
            try db.run("DELETE FROM records")
            try db.run("PRAGMA journal_mode=DELETE")
            changed = true
        }
        XCTAssertThrowsError(try store.backup(to: destination, includeImages: true))
        XCTAssertTrue(changed)
        XCTAssertFalse(FileManager.default.fileExists(atPath: destination.appendingPathComponent("AndThen.sqlite").path))
        XCTAssertEqual(try store.items(query: "水岸").count, 1)
    }

    func testFullBackupRejectsReferencesWithoutAnyRegisteredLocation() throws {
        let store = try LibraryStore(root: root)
        _ = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "青桔"), image: bytes)
        let volume = try XCTUnwrap(store.sealVolume())
        try store.db.run("DELETE FROM locations")
        try store.db.run("DELETE FROM volumes")
        let destination = root.appendingPathComponent("backup")
        XCTAssertThrowsError(try store.backup(to: destination, includeImages: true))
        XCTAssertFalse(FileManager.default.fileExists(atPath: destination.appendingPathComponent("AndThen.sqlite").path))
        XCTAssertEqual(try LibraryDigest.file(volume.file), volume.checksum)
        XCTAssertEqual(try store.items(query: "青桔").count, 1)
    }

    func testFullBackupDoesNotPublishAfterAnEarlierVerifiedCopyDisappears() throws {
        let adapter = ArchiveFaultAdapter()
        let store = try LibraryStore(root: root, volumeAdapter: adapter)
        let item = try store.saveWithImages(LibraryItem(kind: .capture), image: bytes)
        let first = try XCTUnwrap(store.sealVolume())
        _ = try store.saveWithImages(LibraryItem(kind: .capture), image: Data([4, 7]))
        let second = try XCTUnwrap(store.sealVolume())
        let destination = root.appendingPathComponent("backup")
        let firstCopy = destination.appendingPathComponent(first.name)
        var changed = false
        adapter.afterInventory = { file in
            guard file.pathExtension == "partial", FileManager.default.fileExists(atPath: firstCopy.path) else { return }
            try FileManager.default.removeItem(at: firstCopy)
            changed = true
        }
        XCTAssertThrowsError(try store.backup(to: destination, includeImages: true))
        XCTAssertTrue(changed)
        XCTAssertFalse(FileManager.default.fileExists(atPath: destination.appendingPathComponent("AndThen.sqlite").path))
        XCTAssertEqual(try LibraryDigest.file(first.file), first.checksum)
        XCTAssertEqual(try LibraryDigest.file(second.file), second.checksum)
        adapter.afterInventory = nil
        let backup = try store.backup(to: destination, includeImages: true)
        let restored = try LibraryStore.restore(from: backup, to: root.appendingPathComponent("new"))
        XCTAssertEqual(try restored.volumes().filter(\.online).count, 2)
        XCTAssertEqual(try restored.image(id: XCTUnwrap(item.imageID)), bytes)
    }

    func testReconnectAfterCatalogRegistrationFailsReusesOnlyVerifiedLocalCopy() throws {
        let store = try LibraryStore(root: root)
        let item = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "可查文字"), image: bytes)
        let source = try XCTUnwrap(store.volumes().first)
        let snapshot = try store.backup(to: root.appendingPathComponent("catalog"), includeImages: false)
        let savedHash = try LibraryDigest.file(source.file)
        let destination = root.appendingPathComponent("new")
        do {
            let restored = try LibraryStore.restore(from: snapshot, to: destination)
            try restored.db.run("""
                CREATE TEMP TRIGGER simulate_registration_failure BEFORE UPDATE OF sealed ON volumes
                BEGIN SELECT RAISE(ABORT, '模拟写入失败'); END
                """)
            XCTAssertThrowsError(try restored.attachVolume(at: source.file))
            XCTAssertEqual(try restored.items(query: "可查").first?.id, item.id)
            XCTAssertNil(try restored.image(id: XCTUnwrap(item.imageID)))
        }
        let reopened = try LibraryStore(root: destination)
        let linked = try reopened.attachVolume(at: source.file)
        XCTAssertTrue(linked.online && linked.sealed && !linked.externalSource)
        XCTAssertNotEqual(linked.file, source.file)
        XCTAssertEqual(try reopened.image(id: XCTUnwrap(item.imageID)), bytes)
        XCTAssertEqual(try LibraryDigest.file(source.file), savedHash)
    }

    func testReconnectRejectsSameIDAndCountWithWrongInventoryWithoutOverwriting() throws {
        let store = try LibraryStore(root: root)
        let item = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "可查文字"), image: bytes)
        let source = try XCTUnwrap(store.volumes().first)
        let snapshot = try store.backup(to: root.appendingPathComponent("catalog"), includeImages: false)
        let savedHash = try LibraryDigest.file(source.file)
        let destination = root.appendingPathComponent("new")
        let restored = try LibraryStore.restore(from: snapshot, to: destination)
        let wrong = destination.appendingPathComponent(source.name)
        let other = Data(repeating: 0x72, count: bytes.count)
        let adapter = SQLiteImageVolume()
        try adapter.create(wrong, id: source.id, target: source.targetBytes)
        _ = try adapter.append(wrong, volume: source.id, operation: UUID(), imageID: LibraryDigest.hash(other), bytes: other)
        let status = try adapter.inspect(wrong, recovering: false)
        try adapter.seal(wrong, volume: source.id, version: status.version)
        let wrongHash = try LibraryDigest.file(wrong)
        XCTAssertThrowsError(try restored.attachVolume(at: source.file))
        XCTAssertThrowsError(try restored.attachVolume(at: wrong))
        XCTAssertEqual(try LibraryDigest.file(wrong), wrongHash)
        XCTAssertEqual(try LibraryDigest.file(source.file), savedHash)
        XCTAssertNil(try restored.image(id: XCTUnwrap(item.imageID)))
        XCTAssertEqual(try restored.items(query: "可查").first?.id, item.id)
    }

    func testReopeningAnExistingCatalogCannotCreateAnEmptyReplacement() throws {
        let destination = root.appendingPathComponent("disconnected")
        XCTAssertThrowsError(try LibraryStore(root: destination, requireExisting: true))
        XCTAssertFalse(FileManager.default.fileExists(atPath: root.path))
        try FileManager.default.createDirectory(at: destination, withIntermediateDirectories: true)
        XCTAssertThrowsError(try LibraryStore(root: destination, requireExisting: true))
        XCTAssertTrue(try FileManager.default.contentsOfDirectory(atPath: destination.path).isEmpty)
    }

    func testPreviouslySelectedDestinationIsNeverRecreatedAfterDisconnect() throws {
        let store = try LibraryStore(root: root)
        _ = try store.saveWithImages(LibraryItem(kind: .capture), image: bytes)
        let volume = try XCTUnwrap(store.sealVolume())
        let snapshot = try store.backup(to: root.appendingPathComponent("catalog"), includeImages: false)
        let disk = root.appendingPathComponent("removed")
        let directory = disk.appendingPathComponent("archive")
        XCTAssertThrowsError(try store.copyVolume(id: volume.id, to: disk, existingDirectory: true))
        XCTAssertThrowsError(try store.backup(to: directory, includeImages: true, existingParent: true))
        XCTAssertThrowsError(try LibraryStore.restore(from: snapshot, to: directory, existingParent: true))
        XCTAssertFalse(FileManager.default.fileExists(atPath: disk.path))
        XCTAssertEqual(try LibraryDigest.file(volume.file), volume.checksum)
    }

    func testUnmarkedCatalogCannotBeMistakenForAFullBackup() throws {
        let store = try LibraryStore(root: root)
        _ = try store.saveWithImages(LibraryItem(kind: .capture), image: bytes)
        let backup = try store.backup(to: root.appendingPathComponent("backup"), includeImages: false)
        do {
            let db = try LibrarySQLite(backup, kind: .catalog, preparingSnapshot: true)
            try db.run("DELETE FROM properties WHERE name='snapshot-kind'")
        }
        let destination = root.appendingPathComponent("restored")
        XCTAssertThrowsError(try LibraryStore.restore(from: backup, to: destination))
        XCTAssertFalse(FileManager.default.fileExists(atPath: destination.path))
    }

    func testOldDestinationJournalsCannotBeAppliedToPublishedCopies() throws {
        let store = try LibraryStore(root: root)
        _ = try store.saveWithImages(LibraryItem(kind: .capture), image: bytes)
        let volume = try XCTUnwrap(store.sealVolume())
        let disk = root.appendingPathComponent("disk")
        try FileManager.default.createDirectory(at: disk, withIntermediateDirectories: true)
        let journal = disk.appendingPathComponent(volume.name + "-journal")
        let wal = disk.appendingPathComponent("AndThen.sqlite-wal")
        try bytes.write(to: journal)
        try bytes.write(to: wal)
        XCTAssertThrowsError(try store.moveVolume(id: volume.id, to: disk))
        XCTAssertThrowsError(try store.backup(to: disk, includeImages: false))
        XCTAssertFalse(FileManager.default.fileExists(atPath: disk.appendingPathComponent(volume.name).path))
        XCTAssertFalse(FileManager.default.fileExists(atPath: disk.appendingPathComponent("AndThen.sqlite").path))
        XCTAssertEqual(try Data(contentsOf: journal), bytes)
        XCTAssertEqual(try Data(contentsOf: wal), bytes)
        XCTAssertEqual(try LibraryDigest.file(volume.file), volume.checksum)
    }

    func testReconnectedOlderAndNewerActiveVolumesAreBothBackedUp() throws {
        let store = try LibraryStore(root: root)
        let first = try store.saveWithImages(LibraryItem(kind: .capture), image: bytes)
        let original = try XCTUnwrap(store.volumes().first)
        let offline = root.appendingPathComponent("offline")
        try FileManager.default.moveItem(at: original.file, to: offline)
        let second = try store.saveWithImages(LibraryItem(kind: .capture), image: Data([42]))
        try FileManager.default.moveItem(at: offline, to: original.file)
        XCTAssertEqual(try store.volumes().filter { !$0.sealed }.count, 2)
        let backup = try store.backup(to: root.appendingPathComponent("backup"), includeImages: true)
        let restored = try LibraryStore.restore(from: backup, to: root.appendingPathComponent("restore"))
        XCTAssertEqual(try restored.volumes().filter { $0.sealed && $0.online }.count, 2)
        XCTAssertEqual(try restored.image(id: XCTUnwrap(first.imageID)), bytes)
        XCTAssertEqual(try restored.image(id: XCTUnwrap(second.imageID)), Data([42]))
    }

    func testRestorePreservesSourceSnapshotAndItsDirectory() throws {
        let store = try LibraryStore(root: root)
        _ = try store.saveWithImages(LibraryItem(kind: .capture), image: bytes)
        let folder = root.appendingPathComponent("backup")
        let backup = try store.backup(to: folder, includeImages: true)
        // A previous SQLite utility checkpointed the file but left its WAL mode set.
        do {
            let db = try LibrarySQLite(backup, kind: .catalog, preparingSnapshot: true)
            try db.run("PRAGMA wal_checkpoint(TRUNCATE)")
        }
        let names = try FileManager.default.contentsOfDirectory(atPath: folder.path).sorted()
        let hash = try LibraryDigest.file(backup)
        let result = try LibraryStore.restore(from: backup, to: root.appendingPathComponent("restore"))
        XCTAssertEqual(try result.items().count, 1)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: folder.path).sorted(), names)
        XCTAssertEqual(try LibraryDigest.file(backup), hash)
    }
}

extension LibraryArchiveFaultTests {
    func testReconnectSealedVolumeAllowsSearchAndIndependentIngest() throws {
        let adapter = ArchiveFaultAdapter()
        let store = try LibraryStore(root: root, volumeAdapter: adapter)
        let old = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "归档样本"), image: bytes)
        let volume = try XCTUnwrap(store.sealVolume())
        let selected = root.appendingPathComponent("归档卷.sqlite")
        try FileManager.default.moveItem(at: volume.file, to: selected)
        let checking = DispatchSemaphore(value: 0), resume = DispatchSemaphore(value: 0)
        let finished = expectation(description: "接回完成")
        let writing = DispatchSemaphore(value: 0)
        adapter.afterInventory = { file in
            guard file == selected else { return }
            checking.signal()
            guard resume.wait(timeout: .now() + 8) == .success else { throw LibraryError.damaged("校验超时") }
        }
        DispatchQueue.global().async {
            defer { finished.fulfill() }
            do { try store.attachVolume(at: selected) }
            catch { XCTFail(error.localizedDescription) }
        }
        XCTAssertEqual(checking.wait(timeout: .now() + 3), .success)
        DispatchQueue.global().async {
            defer { writing.signal() }
            do {
                let ids = try store.items(query: "归档样本").map(\.id)
                XCTAssertEqual(ids, [old.id])
                let fresh = try store.saveWithImages(LibraryItem(kind: .capture), image: Data([12, 13]))
                XCTAssertEqual(try store.volumeNumbers(imageID: XCTUnwrap(fresh.imageID)), [2])
            } catch { XCTFail(error.localizedDescription) }
        }
        let parallel = writing.wait(timeout: .now() + 2) == .success
        XCTAssertTrue(parallel, "接回封存卷期间，主库检索和另一卷写入应能完成。")
        if parallel {
            XCTAssertTrue(store.locked { store.reservedVolumes.contains(volume.id) })
            XCTAssertThrowsError(try store.verifyVolume(id: volume.id))
        }
        resume.signal()
        if !parallel { XCTAssertEqual(writing.wait(timeout: .now() + 3), .success) }
        wait(for: [finished], timeout: 4)
        adapter.afterInventory = nil
        XCTAssertEqual(try store.image(id: XCTUnwrap(old.imageID)), bytes)
        XCTAssertTrue(store.locked { store.reservedVolumes.isEmpty })
    }

    func testReconnectRejectsIdenticalReplacementDuringVerification() throws {
        let adapter = ArchiveFaultAdapter()
        let store = try LibraryStore(root: root, volumeAdapter: adapter)
        let item = try store.saveWithImages(.init(kind: .capture), image: bytes)
        let volume = try XCTUnwrap(store.sealVolume())
        let selected = root.appendingPathComponent("候选卷.sqlite")
        let saved = root.appendingPathComponent("移走的卷.sqlite")
        try FileManager.default.copyItem(at: volume.file, to: selected)
        adapter.afterInventory = { file in
            guard file == selected else { return }
            try FileManager.default.moveItem(at: selected, to: saved)
            try FileManager.default.copyItem(at: saved, to: selected)
        }
        XCTAssertThrowsError(try store.attachVolume(at: selected))
        XCTAssertEqual(try store.volumes().first?.file, volume.file)
        XCTAssertTrue(store.locked { store.reservedVolumes.isEmpty })
        adapter.afterInventory = nil
        let linked = try store.attachVolume(at: saved)
        XCTAssertEqual(linked.file, saved)
        XCTAssertEqual(try store.image(id: XCTUnwrap(item.imageID)), bytes)
    }
}

extension LibraryArchiveFaultTests {
    func testEarlySealReservesOnlySelectedVolumeAndKeepsOriginalsReadable() throws {
        let adapter = ArchiveFaultAdapter()
        let store = try LibraryStore(root: root, volumeAdapter: adapter)
        let original = try store.saveWithImages(.init(kind: .capture), image: bytes)
        let digest = try XCTUnwrap(original.imageID)
        let current = try XCTUnwrap(store.volumes().first)
        let checking = DispatchSemaphore(value: 0), resume = DispatchSemaphore(value: 0)
        let ingested = DispatchSemaphore(value: 0)
        let done = expectation(description: "封卷完成")
        adapter.afterInventory = { file in
            guard file == current.file else { return }
            checking.signal()
            guard resume.wait(timeout: .now() + 8) == .success else { throw LibraryError.damaged("校验超时") }
        }
        DispatchQueue.global().async {
            defer { done.fulfill() }
            do { try store.sealVolume(id: current.id) }
            catch { XCTFail(error.localizedDescription) }
        }
        XCTAssertEqual(checking.wait(timeout: .now() + 3), .success)
        DispatchQueue.global().async { [bytes] in
            defer { ingested.signal() }
            do {
                XCTAssertEqual(try store.image(id: digest), bytes)
                let copy = try store.saveWithImages(.init(kind: .clipboard), image: bytes)
                XCTAssertEqual(try store.volumeNumbers(imageID: XCTUnwrap(copy.imageID)), [1])
                let new = try store.saveWithImages(.init(kind: .capture), image: Data([23, 24]))
                XCTAssertEqual(try store.volumeNumbers(imageID: XCTUnwrap(new.imageID)), [2])
            } catch { XCTFail(error.localizedDescription) }
        }
        let parallel = ingested.wait(timeout: .now() + 2) == .success
        XCTAssertTrue(parallel, "手动封卷校验期间，读图、去重和写入其他卷应可完成。")
        if parallel {
            XCTAssertThrowsError(try store.copyVolume(id: current.id, to: root.appendingPathComponent("copy")))
            XCTAssertThrowsError(try store.sealVolume(id: current.id))
            XCTAssertThrowsError(try store.attachVolume(at: current.file))
            try store.recoverPendingWrites()
            XCTAssertEqual(try store.locked { try store.db.scalar("SELECT count(*) FROM operations") }, 1)
        }
        resume.signal()
        if !parallel { XCTAssertEqual(ingested.wait(timeout: .now() + 3), .success) }
        wait(for: [done], timeout: 4)
        adapter.afterInventory = nil
        let volumes = try store.volumes()
        XCTAssertEqual(volumes.map(\.sealed), [true, false])
        XCTAssertEqual(volumes.map(\.count), [1, 1])
        XCTAssertTrue(store.locked { store.reservedVolumes.isEmpty })
        XCTAssertEqual(try store.db.scalar("SELECT count(*) FROM operations"), 0)
        try store.verifyVolume(id: current.id)
    }
}

extension LibraryArchiveFaultTests {
    func testReopeningCatalogIndexesPendingDeletesByVolumeWithoutChangingHistory() throws {
        let volume: LibraryVolume
        let keeperID: UUID, keptDigest: String
        let removedDigest: String
        do {
            let store = try LibraryStore(root: root)
            let keeper = try store.saveWithImages(.init(kind: .capture, ocr: "保留"), image: bytes)
            let removed = try store.saveWithImages(.init(kind: .capture), image: Data([43]))
            keeperID = keeper.id
            keptDigest = try XCTUnwrap(keeper.imageID)
            removedDigest = try XCTUnwrap(removed.imageID)
            volume = try XCTUnwrap(store.sealVolume())
            try store.delete(id: removed.id)
            try store.db.run("DROP INDEX IF EXISTS pending_by_volume")
        }
        let reopened = try LibraryStore(root: root, requireExisting: true)
        let plan = try reopened.db.rows("""
            EXPLAIN QUERY PLAN SELECT v.id,
            (SELECT count(*) FROM pending_deletion WHERE volume=v.id) FROM volumes v
            """) { $0.string(3) }
        XCTAssertTrue(plan.contains { $0.contains("pending_by_volume") }, "\(plan)")
        XCTAssertEqual(try reopened.volumes().first?.pendingDeletionCount, 1)
        XCTAssertEqual(try reopened.pendingDeletionIDs(volumeID: volume.id), [removedDigest])
        XCTAssertEqual(try reopened.items(query: "保留").map(\.id), [keeperID])
        XCTAssertEqual(try LibraryDigest.file(volume.file), volume.checksum)
        XCTAssertEqual(try reopened.purgePending(volumeID: volume.id), 1)
        XCTAssertEqual(try reopened.volumes().first?.pendingDeletionCount, 0)
        XCTAssertEqual(try reopened.image(id: keptDigest), bytes)
    }

    func testReconnectionAndSealAreBoundToTheConfirmedVolume() throws {
        let store = try LibraryStore(root: root)
        _ = try store.putImage(bytes)
        let original = try XCTUnwrap(store.volumes().first)
        _ = try store.putImage(Data([48]))
        XCTAssertThrowsError(try store.sealVolume(id: original.id, confirmed: original))
        let active = try XCTUnwrap(store.volumes().first)
        let first = try store.sealVolume(id: active.id, confirmed: active)
        _ = try store.putImage(Data([77]))
        let second = try XCTUnwrap(store.sealVolume())
        let choice = try StorageSelection(second.file, directory: false)
        XCTAssertThrowsError(try store.attachVolume(choice, copyToLibrary: false, confirmed: first))
        XCTAssertEqual(try store.volumes(), [first, second])
        let moved = root.appendingPathComponent("移走的原件")
        try FileManager.default.moveItem(at: second.file, to: moved)
        try FileManager.default.copyItem(at: moved, to: second.file)
        XCTAssertThrowsError(try store.attachVolume(choice, copyToLibrary: false, confirmed: second))
        XCTAssertTrue(store.locked { store.reservedVolumes.isEmpty })
    }
}

extension LibraryArchiveFaultTests {
    func testIncompatibleVolumeKeepsItsCatalogAndOtherVolumesUsable() throws {
        let store = try LibraryStore(root: root)
        let older = try store.saveWithImages(.init(kind: .capture, ocr: "归档收据"), image: bytes)
        let first = try XCTUnwrap(store.sealVolume())
        let second = try store.saveWithImages(.init(kind: .capture), image: Data([88, 77]))
        _ = try store.sealVolume()
        let copy = try store.copyVolume(id: first.id, to: root.appendingPathComponent("兼容的独立副本"))
        do {
            let db = try LibrarySQLite(first.file, kind: .volume)
            try db.run("PRAGMA user_version=99")
        }
        let before = try LibraryDigest.file(first.file)
        let reopened = try LibraryStore(root: root, requireExisting: true)
        let summary = try StorageSummary.read(reopened)
        XCTAssertEqual(summary.missing.map(\.id), [first.id])
        XCTAssertTrue(summary.missing.first?.issue?.contains("不兼容") == true)
        XCTAssertFalse(summary.canBackUpFully)
        XCTAssertEqual(try reopened.items(query: "归档收据").map(\.id), [older.id])
        let digest = try XCTUnwrap(older.imageID)
        XCTAssertThrowsError(try reopened.image(id: digest)) { error in
            guard case LibraryError.incompatible = error else { return XCTFail("\(error)") }
        }
        XCTAssertThrowsError(try reopened.attachVolume(at: first.file))
        XCTAssertThrowsError(try reopened.verifyVolume(id: first.id))
        XCTAssertEqual(try reopened.image(id: XCTUnwrap(second.imageID)), Data([88, 77]))
        try reopened.save(LibraryItem(kind: .note, text: "继续使用"))
        let duplicate = try reopened.saveWithImages(.init(kind: .capture), image: bytes)
        XCTAssertEqual(duplicate.imageID, digest)
        XCTAssertEqual(try reopened.volumeNumbers(imageID: digest), [1, 3])
        XCTAssertEqual(try reopened.image(id: digest), bytes)
        XCTAssertTrue(try reopened.attachVolume(at: copy).online)
        XCTAssertTrue(try StorageSummary.read(reopened).missing.isEmpty)
        XCTAssertEqual(try reopened.items(kind: .capture).count, 3)
        XCTAssertEqual(try LibraryDigest.file(first.file), before)
    }
}

extension LibraryArchiveFaultTests {
    func testBackupReaderKeepsOriginalWALViewUntilCatalogCopyFinishes() throws {
        let store = try LibraryStore(root: root)
        let first = try store.addClipboard(.init(kind: .clipboard, text: "江南"))
        let reader = try store.locked { try store.db.snapshotReader() }
        _ = try store.addClipboard(.init(kind: .clipboard, text: "江南"))
        _ = try store.addClipboard(.init(kind: .clipboard, text: "雨"))
        let snapshot = root.appendingPathComponent("frozen.sqlite")
        try reader.snapshot(to: snapshot)
        try reader.run("ROLLBACK")
        let copy = try LibrarySQLite(snapshot, kind: .catalog, readOnly: true)
        try copy.checkIntegrity()
        XCTAssertEqual(try copy.rows("SELECT id FROM records") { try $0.uuid(0) }, [first.id])
        XCTAssertEqual(try copy.scalar("SELECT count(*) FROM events"), 1)
        XCTAssertEqual(try store.items().count, 2)
        XCTAssertEqual(try store.item(id: first.id)?.events.count, 2)
    }

    func testBackupCannotFollowAnUnrelatedCatalogAtTheSamePath() throws {
        let active = root.appendingPathComponent("active")
        let store = try LibraryStore(root: active)
        _ = try store.addClipboard(.init(kind: .clipboard, text: "原库"))
        let saved = root.appendingPathComponent("saved")
        try FileManager.default.moveItem(at: active, to: saved)
        let other = try LibraryStore(root: active)
        _ = try other.addClipboard(.init(kind: .clipboard, text: "另一资料库"))
        let destination = root.appendingPathComponent("backup")
        XCTAssertThrowsError(try store.backup(to: destination, includeImages: false))
        XCTAssertTrue(try FileManager.default.contentsOfDirectory(atPath: destination.path).isEmpty)
        XCTAssertEqual(try other.items().map(\.text), ["另一资料库"])
    }

    func testChangedCatalogDuringSealFailsAndReleasesBackupReservations() throws {
        let adapter = ArchiveFaultAdapter()
        let store = try LibraryStore(root: root, volumeAdapter: adapter)
        let item = try store.saveWithImages(.init(kind: .capture, ocr: "可找回"), image: bytes)
        let source = try XCTUnwrap(store.volumes().first)
        let destination = root.appendingPathComponent("backup")
        var changed = false
        adapter.afterInventory = { file in
            guard file == source.file else { return }
            let files = try FileManager.default.contentsOfDirectory(at: destination, includingPropertiesForKeys: nil)
            let staged = try XCTUnwrap(files.first { $0.pathExtension == "sqlite" })
            let db = try LibrarySQLite(staged, kind: .catalog, preparingSnapshot: true)
            try db.run("DELETE FROM records")
            try db.run("PRAGMA journal_mode=DELETE")
            changed = true
        }
        XCTAssertThrowsError(try store.backup(to: destination, includeImages: true))
        XCTAssertTrue(changed)
        XCTAssertTrue(try FileManager.default.contentsOfDirectory(atPath: destination.path).isEmpty)
        XCTAssertTrue(store.locked { store.reservedVolumes.isEmpty })
        adapter.afterInventory = nil
        let retry = try store.backup(to: destination, includeImages: true)
        let restored = try LibraryStore.restore(from: retry, to: root.appendingPathComponent("restore"))
        XCTAssertEqual(try restored.items(query: "找回").map(\.id), [item.id])
        XCTAssertEqual(try restored.image(id: XCTUnwrap(item.imageID)), bytes)
    }

    func testFullBackupSealingAllowsNewCapturesWithoutMovingTheSnapshotBoundary() throws {
        let adapter = ArchiveFaultAdapter()
        let store = try LibraryStore(root: root, volumeAdapter: adapter)
        let first = try store.saveWithImages(.init(kind: .capture, ocr: "断桥残雪"), image: bytes)
        let volume = try XCTUnwrap(store.volumes().first)
        let backup = root.appendingPathComponent("backup")
        let checking = DispatchSemaphore(value: 0), resume = DispatchSemaphore(value: 0)
        let done = expectation(description: "完成独立备份")
        adapter.afterInventory = { file in
            guard file == volume.file else { return }
            checking.signal()
            guard resume.wait(timeout: .now() + 5) == .success else {
                throw LibraryError.conflict("等待新截图超时")
            }
        }
        DispatchQueue.global().async {
            defer { done.fulfill() }
            do { try store.backup(to: backup, includeImages: true) }
            catch { XCTFail("备份失败：\(error)") }
        }
        XCTAssertEqual(checking.wait(timeout: .now() + 3), .success)
        do {
            defer { resume.signal() }
            let available = try store.tryLocked {
                XCTAssertEqual(try store.items(query: "断桥").map(\.id), [first.id])
                XCTAssertEqual(try store.image(id: XCTUnwrap(first.imageID)), bytes)
                let next = try store.saveWithImages(.init(kind: .capture, ocr: "新图"), image: Data([3, 7]))
                XCTAssertEqual(try store.volumeNumbers(imageID: XCTUnwrap(next.imageID)), [2])
                try store.delete(id: first.id)
                XCTAssertThrowsError(try store.purgePending(volumeID: volume.id))
            }
            XCTAssertTrue(available, "扫描卷内原件期间主库不应被整卷校验锁定")
        }
        wait(for: [done], timeout: 5)
        adapter.afterInventory = nil
        XCTAssertTrue(store.locked { store.reservedVolumes.isEmpty })
        XCTAssertEqual(try store.items().map(\.ocr), ["新图"])
        let recovered = try LibraryStore.restore(from: backup.appendingPathComponent("AndThen.sqlite"),
                                                 to: root.appendingPathComponent("recovered"))
        XCTAssertEqual(try recovered.items().map(\.id), [first.id])
        XCTAssertEqual(try recovered.image(id: XCTUnwrap(first.imageID)), bytes)
        XCTAssertEqual(try recovered.volumes().map(\.sealed), [true])
        XCTAssertEqual(try recovered.db.scalar("SELECT count(*) FROM operations"), 0)
        XCTAssertTrue(recovered.recoveryIssues.isEmpty)
    }
}
