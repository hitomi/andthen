import XCTest

@testable import AndThen

final class ArchiveSafetyTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private let image = Data(repeating: 0x81, count: 128)
    private var folder: URL { root.appendingPathComponent("backup") }
    private var destination: URL { root.appendingPathComponent("restore") }
    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    func testCompleteBackupCannotSilentlySkipAZeroCountVolumeWithRegisteredImages() throws {
        let store = try LibraryStore(root: root)
        _ = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "仍有原件"), image: image)
        let volume = try XCTUnwrap(store.sealVolume())
        try store.db.run("UPDATE volumes SET count=0")
        XCTAssertThrowsError(try store.backup(to: folder, includeImages: true))
        XCTAssertFalse(
            FileManager.default.fileExists(atPath: folder.appendingPathComponent("AndThen.sqlite").path))
        XCTAssertEqual(try LibraryDigest.file(volume.file), volume.checksum)
        let text = try store.backup(to: root.appendingPathComponent("text"), includeImages: false)
        XCTAssertEqual(try StorageSnapshot(text).count, 1)
        let restored = try LibraryStore.restore(from: text, to: destination)
        XCTAssertEqual(try restored.items(query: "仍有原件").count, 1)
        let missing = try XCTUnwrap(restored.volumes().first)
        XCTAssertEqual(missing.count, 1)
        XCTAssertFalse(missing.online)
        XCTAssertTrue(try restored.attachVolume(at: volume.file).online)
        XCTAssertEqual(try restored.image(id: LibraryDigest.hash(image)), image)
        XCTAssertEqual(try store.volumes().first?.count, 0)
    }

    func testFullSnapshotRequiresSealedIndependentImagesEvenWhenActiveFileIsConsistent() throws {
        let store = try LibraryStore(root: root)
        let item = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "海湾"), image: image)
        let active = try XCTUnwrap(store.volumes().first)
        XCTAssertFalse(active.sealed)
        let snapshot = try store.backup(to: folder, includeImages: false)
        // The catalog is internally consistent, but the full-backup claim is false.
        do {
            let db = try LibrarySQLite(snapshot, kind: .catalog, preparingSnapshot: true)
            try db.run("UPDATE properties SET value='full' WHERE name='snapshot-kind'")
        }
        try FileManager.default.copyItem(at: active.file, to: folder.appendingPathComponent(active.name))
        let restored = try LibraryStore.restore(from: snapshot, to: destination)
        XCTAssertNil(try restored.image(id: XCTUnwrap(item.imageID)))
        XCTAssertEqual(try restored.items(query: "海湾").first?.id, item.id)
        XCTAssertFalse(try XCTUnwrap(restored.volumes().first).online)
        XCTAssertFalse(restored.recoveryIssues.isEmpty)
    }

    func testAdjacentJournalMakesOnlyItsVolumeUntrusted() throws {
        let store = try LibraryStore(root: root)
        let first = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "第一张"), image: image)
        let a = try XCTUnwrap(store.sealVolume())
        let other = Data([37, 42, 77])
        let second = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "第二张"), image: other)
        let snapshot = try store.backup(to: folder, includeImages: true)
        let journal = folder.appendingPathComponent(a.name + "-wal")
        try image.write(to: journal)
        var results = [UUID: String]()
        let restored = try LibraryStore.restore(from: snapshot, to: destination) { results[$0.id] = $1 }
        XCTAssertEqual(try restored.items().count, 2)
        XCTAssertNil(try restored.image(id: XCTUnwrap(first.imageID)))
        XCTAssertEqual(try restored.image(id: XCTUnwrap(second.imageID)), other)
        XCTAssertEqual(try restored.volumes().filter(\.online).count, 1)
        XCTAssertTrue(results[a.id]?.contains("未通过") == true)
        XCTAssertEqual(try Data(contentsOf: journal), image)
        XCTAssertEqual(try LibraryDigest.file(folder.appendingPathComponent(a.name)), a.checksum)
    }
}
