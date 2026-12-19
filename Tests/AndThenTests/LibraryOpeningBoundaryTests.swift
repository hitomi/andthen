import Foundation
import XCTest

@testable import AndThen

final class LibraryOpeningBoundaryTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) {
            try FileManager.default.removeItem(at: root)
        }
    }

    func testNewVolumeCapacityStaysWithEachCatalogAcrossRestartAndRestore() throws {
        let dailyURL = root.appendingPathComponent("日常")
        let trialURL = root.appendingPathComponent("试用")
        let initial: Int64 = 2 << 30
        let daily = try LibraryStore(root: dailyURL, volumeTargetBytes: initial)
        try daily.putImage(Data([1]))
        let trial = try LibraryStore(root: trialURL)
        try trial.setVolumeTargetBytes(8 << 30)
        XCTAssertEqual(daily.volumeTargetBytes, initial)
        XCTAssertEqual(try LibraryStore(root: trialURL, requireExisting: true).volumeTargetBytes, 8 << 30)
        try daily.setVolumeTargetBytes(16 << 30)
        _ = try daily.sealVolume()
        try daily.putImage(Data([2]))
        XCTAssertEqual(try daily.volumes().map(\.targetBytes), [initial, 16 << 30])
        let reopened = try LibraryStore(root: dailyURL, volumeTargetBytes: initial, requireExisting: true)
        XCTAssertEqual(reopened.volumeTargetBytes, 16 << 30)
        let backup = try reopened.backup(to: root.appendingPathComponent("备份"), includeImages: false)
        let restored = try LibraryStore.restore(from: backup, to: root.appendingPathComponent("恢复"))
        XCTAssertEqual(restored.volumeTargetBytes, 16 << 30)
        XCTAssertEqual(trial.volumeTargetBytes, 8 << 30)
    }

    func testIncompatibleCatalogRetainsItsOriginalJournalModeAndBytes() throws {
        let file = root.appendingPathComponent("AndThen.sqlite")
        do {
            let library = try LibraryStore(root: root)
            try library.save(.init(kind: .note, text: "保持旧资料"))
            try library.db.run("UPDATE properties SET value='AndThen-99' WHERE name='format'")
            try library.db.run("PRAGMA journal_mode=DELETE")
        }
        let original = try Data(contentsOf: file)
        XCTAssertThrowsError(try LibraryStore(root: root, requireExisting: true)) { error in
            guard case LibraryError.incompatible = error else { return XCTFail("\(error)") }
        }
        XCTAssertTrue(try Data(contentsOf: file) == original)
    }

    func testRejectedCapacityUpdateLeavesCurrentAndReopenedCatalogUnchanged() throws {
        let library = try LibraryStore(root: root)
        try library.setVolumeTargetBytes(2 << 30)
        try library.db.run("PRAGMA query_only=ON")
        XCTAssertThrowsError(try library.setVolumeTargetBytes(8 << 30))
        XCTAssertEqual(library.volumeTargetBytes, 2 << 30)
        XCTAssertEqual(try LibraryStore(root: root, requireExisting: true).volumeTargetBytes, 2 << 30)
    }

    func testMalformedCapacityDoesNotBlockAccessToOtherwiseValidCatalog() throws {
        let library = try LibraryStore(root: root)
        let note = try library.save(.init(kind: .note, text: "墨蓝"))
        try library.db.run("INSERT INTO properties VALUES('volumeBytes','-1')")
        let reopened = try LibraryStore(root: root, requireExisting: true)
        XCTAssertEqual(try reopened.items(query: "墨蓝").map(\.id), [note.id])
        XCTAssertEqual(reopened.volumeTargetBytes, 4 << 30)
        XCTAssertTrue(reopened.recoveryIssues.contains { $0.contains("容量") })
        try reopened.setVolumeTargetBytes(8 << 30)
        let repaired = try LibraryStore(root: root, requireExisting: true)
        XCTAssertEqual(repaired.volumeTargetBytes, 8 << 30)
        XCTAssertTrue(repaired.recoveryIssues.isEmpty)
    }

    func testIncompatibleSnapshotDoesNotPublishAnUnusableRestoredCatalog() throws {
        let library = try LibraryStore(root: root)
        let backup = try library.backup(to: root.appendingPathComponent("备份"), includeImages: false)
        do {
            let copy = try LibrarySQLite(backup, kind: .catalog, preparingSnapshot: true)
            try copy.run("UPDATE properties SET value='AndThen-99' WHERE name='format'")
            try copy.run("PRAGMA journal_mode=DELETE")
        }
        let bytes = try Data(contentsOf: backup)
        let destination = root.appendingPathComponent("还原")
        XCTAssertThrowsError(try LibraryStore.restore(from: backup, to: destination)) { error in
            guard case LibraryError.incompatible = error else { return XCTFail("\(error)") }
        }
        XCTAssertFalse(FileManager.default.fileExists(atPath: destination.path))
        XCTAssertTrue(try Data(contentsOf: backup) == bytes)
    }

    func testUnavailableArchivePathIsNotReportedAsMissingDisk() throws {
        let library = try LibraryStore(root: root)
        let item = try library.saveWithImages(.init(kind: .capture, ocr: "资料仍可查"), image: Data([7]))
        let volume = try XCTUnwrap(library.sealVolume())
        let folder = root.appendingPathComponent("归档", isDirectory: true)
        try library.moveVolume(id: volume.id, to: folder)
        let detached = root.appendingPathComponent("断开")
        try FileManager.default.moveItem(at: folder, to: detached)
        let reopened = try LibraryStore(root: root, requireExisting: true)
        let digest = try XCTUnwrap(item.imageID)
        XCTAssertNil(try reopened.image(id: digest))
        XCTAssertEqual(try reopened.volumes().first?.issue, "离线")
        let obstructed = root.appendingPathComponent("归档")
        try Data("路径已被占用".utf8).write(to: obstructed)
        XCTAssertThrowsError(try reopened.image(id: digest))
        XCTAssertNotEqual(try reopened.volumes().first?.issue, "离线")
        XCTAssertEqual(try reopened.items(query: "仍可查").map(\.id), [item.id])
        try FileManager.default.removeItem(at: obstructed)
        try FileManager.default.moveItem(at: detached, to: folder)
        XCTAssertEqual(try reopened.image(id: digest), Data([7]))
    }
}
