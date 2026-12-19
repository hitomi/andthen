import XCTest
@testable import AndThen

final class LibraryArchiveReferenceTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private let original = Data(repeating: 0x41, count: 4000)
    private let composite = Data(repeating: 0x42, count: 4000)
    private let attachment = Data(repeating: 0x43, count: 4000)

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    private func damagedIndex() throws -> (LibraryStore, LibraryVolume, UUID) {
        let store = try LibraryStore(root: root.appendingPathComponent("live"))
        let extra = try store.putImage(attachment)
        let item = try store.saveWithImages(.init(kind: .capture, ocr: "岸边", attachments: [extra]),
                                            image: composite, original: original)
        let other = try store.saveWithImages(.init(kind: .capture, attachments: [extra]),
                                             image: composite, original: original)
        let volume = try XCTUnwrap(store.sealVolume())
        // A lost secondary index entry is invisible to SQLite's structural checks.
        try store.db.run("DELETE FROM image_refs WHERE owner=?", [.text(item.id.uuidString)])
        try store.delete(id: other.id)
        try store.db.checkIntegrity()
        XCTAssertEqual(try store.pendingDeletionIDs(volumeID: volume.id).count, 3)
        return (store, volume, item.id)
    }

    func testConfirmedCleanupCannotRemoveLiveOriginalWithMissingOwnerIndex() throws {
        let (store, volume, _) = try damagedIndex()
        let pending = try store.pendingDeletionIDs(volumeID: volume.id)
        XCTAssertThrowsError(try store.purgePending(volumeID: volume.id, confirmed: pending))
        XCTAssertEqual(try LibraryDigest.file(volume.file), volume.checksum)
        for bytes in [original, composite, attachment] {
            XCTAssertEqual(try store.image(id: LibraryDigest.hash(bytes)), bytes)
        }
    }

    func testFullBackupRejectsUnindexedLiveImageEvenAfterLosingItsEntireVolumeDirectory() throws {
        let (store, volume, _) = try damagedIndex()
        try store.db.run("DELETE FROM locations")
        try store.db.run("DELETE FROM volumes")
        try store.db.checkIntegrity()
        let destination = root.appendingPathComponent("full")
        XCTAssertThrowsError(try store.backup(to: destination, includeImages: true))
        XCTAssertFalse(FileManager.default.fileExists(atPath: destination.appendingPathComponent("AndThen.sqlite").path))
        XCTAssertEqual(try LibraryDigest.file(volume.file), volume.checksum)
        let catalog = try store.backup(to: root.appendingPathComponent("catalog"), includeImages: false)
        store.reportIssue("仅属于当前资料库的其他问题")
        let report = try StorageSnapshot(catalog).restore(in: StorageSelection(root, directory: true),
                                                         name: "new", current: store)
        let restored = report.store
        XCTAssertEqual(try restored.items(query: "岸边").count, 1)
        XCTAssertTrue(report.rows.isEmpty)
        let warning = try XCTUnwrap(report.missingLocations)
        XCTAssertTrue(warning.contains("3 张") && warning.contains("卷位置"))
        XCTAssertFalse(warning.contains("其他问题"))
        XCTAssertTrue(restored.recoveryIssues.contains(warning))
    }

    func testMissingOwnerInOneVolumeDoesNotBlockUnrelatedCleanup() throws {
        let (store, archived, _) = try damagedIndex()
        let unrelated = try store.saveWithImages(.init(kind: .capture), image: Data([1, 2, 3]))
        let active = try XCTUnwrap(store.volumes().first { $0.id != archived.id })
        try store.delete(id: unrelated.id)
        XCTAssertEqual(try store.purgePending(volumeID: active.id), 1)
        XCTAssertEqual(try LibraryDigest.file(archived.file), archived.checksum)
    }

    func testConversationAttachmentAndIndependentPreferenceOwnerSurviveRepair() throws {
        let store = try LibraryStore(root: root.appendingPathComponent("live"))
        let image = try store.saveWithImages(.init(kind: .capture), image: attachment)
        let resource = try store.saveWithImages(.init(kind: .capture), image: original)
        let digest = try XCTUnwrap(image.imageID)
        let independent = try XCTUnwrap(resource.imageID)
        let target = AITarget(serviceID: UUID(), service: "测试", url: root, model: AIModel(name: "本地样本"))
        let turn = AITurn(target: target, prompt: AIPrompt(images: [AIImage(id: digest)]),
                          context: [], status: .complete)
        let conversation = AIConversation(id: UUID(), origin: "合成", template: AITemplate(), turns: [turn])
        try store.save(conversation.record(merging: nil))
        try store.setValue(Data([1]), namespace: "fixture", key: "resource", imageIDs: [independent])
        try store.db.run("DELETE FROM image_refs WHERE owner=?", [.text(conversation.id.uuidString)])
        try store.delete(ids: [image.id, resource.id])
        let volume = try XCTUnwrap(store.sealVolume())
        XCTAssertEqual(try store.pendingDeletionIDs(volumeID: volume.id), [digest])
        XCTAssertThrowsError(try StoragePurge(volume, store: store).confirm(store))
        let snapshot = try store.backup(to: root.appendingPathComponent("catalog"), includeImages: false)
        store.reportIssue("仅属于原库的核对提示")
        let report = try StorageSnapshot(snapshot).restore(in: StorageSelection(root, directory: true),
                                                          name: "restored", current: store)
        XCTAssertNil(report.missingLocations)
        let restored = report.store
        try restored.attachVolume(at: volume.file, copyToLibrary: true)
        XCTAssertTrue(try restored.pendingDeletionIDs(volumeID: volume.id).isEmpty)
        let chat = try AIConversation.decode(XCTUnwrap(restored.item(id: conversation.id)))
        XCTAssertEqual(chat.imageIDs, [digest])
        XCTAssertEqual(try restored.image(id: digest), attachment)
        try restored.delete(id: conversation.id)
        XCTAssertEqual(try restored.pendingDeletionIDs(volumeID: volume.id), [digest])
        try restored.setValue(nil, namespace: "fixture", key: "resource")
        XCTAssertEqual(try restored.pendingDeletionIDs(volumeID: volume.id), [digest, independent])
    }

    func testCatalogRestoreRebuildsOriginalCompositeAndAttachmentReferencesOnlyInNewLibrary() throws {
        let (store, volume, itemID) = try damagedIndex()
        let snapshot = try store.backup(to: root.appendingPathComponent("catalog"), includeImages: false)
        let before = try LibraryDigest.file(snapshot)
        let restored = try LibraryStore.restore(from: snapshot, to: root.appendingPathComponent("new"))
        XCTAssertEqual(try restored.items(query: "岸边").first?.id, itemID)
        try restored.attachVolume(at: volume.file, copyToLibrary: true)
        XCTAssertTrue(try restored.pendingDeletionIDs(volumeID: volume.id).isEmpty)
        XCTAssertEqual(try restored.db.scalar("SELECT count(*) FROM pending_deletion"), 0)
        XCTAssertEqual(try restored.db.scalar("SELECT count(*) FROM image_refs WHERE owner=?",
                                              [.text(itemID.uuidString)]), 3)
        XCTAssertEqual(try restored.purgePending(volumeID: volume.id), 0)
        let replacement = try restored.backup(to: root.appendingPathComponent("complete"), includeImages: true)
        let independent = try LibraryStore.restore(from: replacement, to: root.appendingPathComponent("independent"))
        XCTAssertEqual(try store.pendingDeletionIDs(volumeID: volume.id).count, 3)
        XCTAssertEqual(try LibraryDigest.file(snapshot), before)
        XCTAssertEqual(try LibraryDigest.file(volume.file), volume.checksum)
        for bytes in [original, composite, attachment] {
            XCTAssertEqual(try restored.image(id: LibraryDigest.hash(bytes)), bytes)
            XCTAssertEqual(try independent.image(id: LibraryDigest.hash(bytes)), bytes)
        }
    }
}
