import XCTest
@testable import AndThen

final class LibraryIsolationTests: XCTestCase {
    private var root: URL!
    private let pixels = Data([19, 31, 87, 42])

    func testRebuildRestoresMissingSearchCacheWithoutSourceVolume() throws {
        let store = try LibraryStore(root: root)
        let item = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "资料库检索", tags: ["海边"]), image: pixels)
        let volume = try XCTUnwrap(store.sealVolume())
        try FileManager.default.moveItem(at: volume.file, to: root.appendingPathComponent("unplugged"))
        try store.db.run("DELETE FROM searchable")
        XCTAssertTrue(try store.items(query: "资料").isEmpty)
        try store.rebuildSearchIndex()
        XCTAssertEqual(try store.items(query: "料库检").first?.id, item.id)
        XCTAssertEqual(try store.items(query: "海边").first?.id, item.id)
        XCTAssertNil(try store.image(id: XCTUnwrap(item.imageID)))
    }

    func testDamagedOldCopyDoesNotBlockSavingACompleteOriginal() throws {
        let library = try LibraryStore(root: root)
        let item = try library.saveWithImages(LibraryItem(kind: .clipboard, ocr: "保留"), image: pixels)
        let volume = try XCTUnwrap(library.volumes().first)
        do {
            let file = try LibrarySQLite(volume.file, kind: .volume)
            try file.run("UPDATE chunks SET bytes=?", [.blob(Data([42, 31, 87, 19]))])
        }
        let corruptDigest = try LibraryDigest.file(volume.file)
        let imageID = try XCTUnwrap(item.imageID)
        XCTAssertThrowsError(try library.image(id: imageID))
        let copy = try library.saveWithImages(LibraryItem(kind: .clipboard), image: pixels)
        XCTAssertEqual(copy.id, item.id)
        XCTAssertEqual(copy.ocr, item.ocr)
        XCTAssertEqual(copy.events.count, 2)
        XCTAssertEqual(try library.volumeNumbers(imageID: imageID), [1, 2])
        XCTAssertEqual(try library.image(id: imageID), pixels)
        XCTAssertEqual(try LibraryDigest.file(volume.file), corruptDigest)
    }

    func testIncompatibleCatalogIsNotMigratedOrOverwritten() throws {
        do {
            let live = try LibraryStore(root: root)
            try live.save(LibraryItem(kind: .note, text: "旧版本"))
            try live.db.run("PRAGMA user_version=99")
        }
        let path = root.appendingPathComponent("AndThen.sqlite")
        let digest = try LibraryDigest.file(path)
        XCTAssertThrowsError(try LibraryStore(root: root))
        let another = try LibraryStore(root: root.appendingPathComponent("Fresh"))
        XCTAssertTrue(try another.items().isEmpty)
        XCTAssertEqual(try LibraryDigest.file(path), digest)
    }

    func testDisconnectedDestinationBetweenCopyAndConfirmationDoesNotRemoveSource() throws {
        let library = try LibraryStore(root: root)
        let item = try library.saveWithImages(LibraryItem(kind: .capture), image: pixels)
        let volume = try XCTUnwrap(library.sealVolume())
        let drive = root.appendingPathComponent("Disk")
        let unplugged = root.appendingPathComponent("offline")
        let copy = try library.copyVolume(id: volume.id, to: drive)
        try FileManager.default.moveItem(at: drive, to: unplugged)
        XCTAssertThrowsError(try library.moveVolume(id: volume.id, to: drive, confirmed: volume))
        XCTAssertFalse(FileManager.default.fileExists(atPath: drive.path))
        XCTAssertEqual(try LibraryDigest.file(volume.file), volume.checksum)
        XCTAssertEqual(try library.image(id: XCTUnwrap(item.imageID)), pixels)
        try FileManager.default.moveItem(at: unplugged, to: drive)
        XCTAssertEqual(try library.moveVolume(id: volume.id, to: drive, confirmed: volume), copy)
        XCTAssertFalse(FileManager.default.fileExists(atPath: volume.file.path))
        XCTAssertEqual(try LibraryDigest.file(copy), volume.checksum)
    }

    override func setUpWithError() throws {
        root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    }

    override func tearDownWithError() throws { try FileManager.default.removeItem(at: root) }

    func testCatalogOnlySkipsAdjacentFilesAndCannotBeUsedAsLiveLibrary() throws {
        let library = try LibraryStore(root: root)
        let item = try library.saveWithImages(LibraryItem(kind: .capture, ocr: "海岸"), image: pixels)
        let volume = try XCTUnwrap(library.sealVolume())
        let folder = root.appendingPathComponent("catalog")
        let snapshot = try library.backup(to: folder, includeImages: false)
        let digest = try LibraryDigest.file(snapshot)
        try FileManager.default.copyItem(at: volume.file, to: folder.appendingPathComponent(volume.name))
        XCTAssertThrowsError(try LibraryStore(root: folder))
        XCTAssertEqual(try LibraryDigest.file(snapshot), digest)
        let restored = try LibraryStore.restore(from: snapshot, to: root.appendingPathComponent("reopened"))
        XCTAssertEqual(try restored.items(query: "海岸").first?.id, item.id)
        XCTAssertNil(try restored.image(id: XCTUnwrap(item.imageID)))
        XCTAssertFalse(try XCTUnwrap(restored.volumes().first?.online))
        XCTAssertEqual(try LibraryDigest.file(snapshot), digest)
    }

    func testReconnectedSnapshotSourceStaysReadOnlyUntilCopied() throws {
        let library = try LibraryStore(root: root)
        let item = try library.saveWithImages(LibraryItem(kind: .capture), image: pixels)
        let volume = try XCTUnwrap(library.sealVolume())
        let snapshot = try library.backup(to: root.appendingPathComponent("snapshot"), includeImages: false)
        let destination = root.appendingPathComponent("restored")
        let restored = try LibraryStore.restore(from: snapshot, to: destination)
        let linked = try restored.attachVolume(at: volume.file)
        XCTAssertTrue(linked.externalSource)
        XCTAssertEqual(try restored.image(id: XCTUnwrap(item.imageID)), pixels)
        try restored.delete(id: item.id)
        let reopened = try LibraryStore(root: destination)
        XCTAssertThrowsError(try reopened.purgePending(volumeID: linked.id))
        XCTAssertThrowsError(try reopened.moveVolume(id: linked.id, to: root.appendingPathComponent("archive")))
        let copied = try reopened.attachVolume(at: volume.file, copyToLibrary: true)
        XCTAssertFalse(copied.externalSource)
        XCTAssertNotEqual(copied.file, volume.file)
        XCTAssertEqual(try reopened.purgePending(volumeID: copied.id), 1)
        XCTAssertEqual(try LibraryDigest.file(volume.file), volume.checksum)
        XCTAssertEqual(try library.image(id: XCTUnwrap(item.imageID)), pixels)
    }

    func testSnapshotCanReconnectVolumeAfterLaterImagesAndSeal() throws {
        let library = try LibraryStore(root: root)
        let first = try library.saveWithImages(LibraryItem(kind: .clipboard), image: pixels)
        let snapshot = try library.backup(to: root.appendingPathComponent("snapshot"), includeImages: false)
        let later = try library.saveWithImages(LibraryItem(kind: .capture), image: Data([99]))
        let volume = try XCTUnwrap(library.sealVolume())
        let restored = try LibraryStore.restore(from: snapshot, to: root.appendingPathComponent("restored"))
        let privateCopy = try restored.attachVolume(at: volume.file)
        XCTAssertTrue(privateCopy.sealed)
        XCTAssertFalse(privateCopy.externalSource)
        XCTAssertEqual(privateCopy.count, 1)
        XCTAssertNotEqual(privateCopy.file, volume.file)
        XCTAssertEqual(try restored.image(id: XCTUnwrap(first.imageID)), pixels)
        XCTAssertEqual(try restored.usageMetadata(id: first.id).count, 1)
        XCTAssertNil(try restored.image(id: XCTUnwrap(later.imageID)))
        XCTAssertEqual(try restored.items().count, 1)
        XCTAssertEqual(try LibraryDigest.file(volume.file), volume.checksum)
    }
}
