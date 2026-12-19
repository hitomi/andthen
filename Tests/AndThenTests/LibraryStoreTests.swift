import XCTest
@testable import AndThen

final class LibraryStoreTests: XCTestCase {
    private var root: URL!

    override func setUpWithError() throws {
        root = FileManager.default.temporaryDirectory.appendingPathComponent("AndThenTests-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try FileManager.default.removeItem(at: root)
    }

    private func store(target: Int64 = 4_294_967_296) throws -> LibraryStore {
        try LibraryStore(root: root.appendingPathComponent("Live"), volumeTargetBytes: target)
    }

    func testLiteralSearchRecheckPagingAndRebuild() throws {
        let library = try store()
        let exact = try library.save(LibraryItem(kind: .capture, title: "登录", text: "C++ ＡＰＩ_Key 50%_ {{text}}",
                                                  ocr: "用户登录超时", searchTerms: ["可见文字"]))
        _ = try library.save(LibraryItem(kind: .note, title: "登录", text: "超时", comment: "登录，录超，超时"))
        for query in ["登录超时", "C++", "api_key", "50%_", "{{text}}", "可见文字"] {
            XCTAssertEqual(try library.items(query: query, limit: 1).map(\.id), [exact.id])
        }
        XCTAssertEqual(try library.items(query: "录超").count, 2)
        XCTAssertEqual(try library.items(query: "录").count, 2)
        XCTAssertEqual(try library.items(query: "录", limit: 1, offset: 1).first?.id, exact.id)
        try library.rebuildSearchIndex()
        XCTAssertEqual(try library.items(query: "登录超时").map(\.id), [exact.id])
        var edit = exact
        edit.version += 1
        edit.ocr = nil
        edit.searchTerms = []
        try library.save(edit)
        XCTAssertFalse(try library.updateOCR(id: edit.id, version: exact.version, text: "用户登录超时"))
        XCTAssertTrue(try library.items(query: "登录超时").isEmpty)
        XCTAssertTrue(try library.items(query: "可见文字").isEmpty)
        XCTAssertTrue(try library.updateOCR(id: edit.id, version: edit.version, text: "当前可见"))
        XCTAssertEqual(try library.items(query: "当前可见").first?.id, edit.id)
        try library.delete(id: edit.id)
        XCTAssertTrue(try library.items(query: "当前可见").isEmpty)
    }

    func testUsageEventsDedupeAndReopen() throws {
        let library = try store()
        let date = Date(timeIntervalSince1970: 1_800_000_000)
        let first = LibraryItem(kind: .clipboard, text: "A", created: date, source: "Safari", tags: ["参考"])
        let earlier = UsageEvent(action: .copy, date: date, app: "Safari", format: "rtf", payload: Data([1, 2]))
        let a = try library.addClipboard(first, event: earlier)
        _ = try library.addClipboard(LibraryItem(kind: .clipboard, text: "B", created: date.addingTimeInterval(3)))
        let later = UsageEvent(action: .copy, date: date.addingTimeInterval(6), app: "Notes")
        let again = try library.addClipboard(LibraryItem(kind: .clipboard, text: "A", source: "Notes"), event: later)
        XCTAssertEqual(again.id, a.id)
        XCTAssertEqual(again.source, "Safari")
        XCTAssertEqual(again.created, date)
        XCTAssertEqual(again.tags, ["参考"])
        XCTAssertEqual(again.events.map(\.id), [later.id, earlier.id])
        _ = try library.addClipboard(first, event: earlier)
        let paste = UsageEvent(action: .paste, date: date.addingTimeInterval(10), app: "Mail")
        _ = try library.recordUsage(id: a.id, event: paste)
        let reopened = try store()
        let clips = try reopened.items(kind: .clipboard)
        XCTAssertEqual(clips.map(\.text), ["A", "B"])
        XCTAssertEqual(clips.first?.events.map(\.id), [paste.id, later.id, earlier.id])
        XCTAssertEqual(clips.first?.events.last?.payload, earlier.payload)
        XCTAssertEqual(clips.first?.lastUsed, paste.date)
        XCTAssertEqual(try reopened.items(kind: .clipboard, creationOrder: true).map(\.text), ["B", "A"])
        let metadata = try reopened.usageMetadata(id: a.id)
        XCTAssertTrue(try XCTUnwrap(reopened.item(id: a.id, withEvents: false)).events.isEmpty)
        XCTAssertEqual(metadata.map(\.id), [paste.id, later.id, earlier.id])
        XCTAssertTrue(metadata.allSatisfy { $0.payload == nil })
        try library.delete(id: a.id)
        XCTAssertEqual(try library.db.scalar("SELECT count(*) FROM formats"), 0)
        XCTAssertThrowsError(try library.recordUsage(id: a.id, event: paste))
    }

    func testClipboardBytesAndFileOrderAreDistinct() throws {
        let library = try store()
        for text in ["é", "e\u{301}", "/tmp/A", "a\u{0}b"] {
            try library.addClipboard(LibraryItem(kind: .clipboard, text: text))
        }
        for paths in [["/tmp/A", "/tmp/B"], ["/tmp/B", "/tmp/A"], ["/tmp/A"]] {
            try library.addClipboard(LibraryItem(kind: .clipboard, text: "/tmp/A", filePaths: paths))
        }
        XCTAssertEqual(try library.items(kind: .clipboard).count, 7)
        XCTAssertEqual(try library.items(query: "é").count, 2)
        XCTAssertEqual(try library.items(query: "\u{0}").count, 1)
    }

    func testIndependentNamespacesAndAtomicFailure() throws {
        let library = try store()
        try library.setValue(Data(), namespace: "A", key: "k")
        try library.setValue(Data([3]), namespace: "B", key: "k")
        XCTAssertEqual(try library.value(namespace: "A", key: "k"), Data())
        try library.setValue(nil, namespace: "A", key: "k")
        XCTAssertTrue(try library.values(namespace: "A").isEmpty)
        XCTAssertEqual(try library.values(namespace: "B")["k"], Data([3]))
        XCTAssertThrowsError(try library.save(LibraryItem(kind: .capture, text: "不存在的图片", imageID: "bad")))
        XCTAssertEqual(try library.items().count, 0)
    }

    func testDeduplicationSharingAndIncrementalReclamation() throws {
        let library = try store()
        let bytes = Data(repeating: 0x80, count: 524_288)
        let first = try library.saveWithImages(LibraryItem(kind: .capture), image: bytes, original: bytes)
        let hash = try XCTUnwrap(first.imageID)
        let second = try library.saveWithImages(LibraryItem(kind: .clipboard), image: bytes)
        let volume = try XCTUnwrap(library.volumes().first)
        XCTAssertTrue(try library.deletionSummary(ids: [first.id]).contains("保留所有副本"))
        XCTAssertTrue(try library.deletionSummary(ids: [first.id, second.id]).contains("1 份原件"))
        XCTAssertEqual(volume.count, 1)
        try library.delete(id: first.id)
        XCTAssertEqual(try library.purgePending(volumeID: volume.id), 0)
        XCTAssertEqual(try library.image(id: hash), bytes)
        try library.delete(id: second.id)
        XCTAssertEqual(try library.purgePending(volumeID: volume.id), 1)
        XCTAssertNil(try library.image(id: hash))
        let free = try XCTUnwrap(library.volumes().first)
        XCTAssertGreaterThan(free.reusableBytes, 0)
        XCTAssertGreaterThan(try library.compactVolume(id: volume.id), 0)
        XCTAssertEqual(try library.volumes().first?.reusableBytes, 0)
    }

    func testOfflineNewCopyPendingDeletionAndNewReference() throws {
        let library = try store()
        let bytes = Data(repeating: 21, count: 8192)
        let item = try library.saveWithImages(LibraryItem(kind: .clipboard, ocr: "离线文字"), image: bytes)
        let digest = try XCTUnwrap(item.imageID)
        let sealed = try XCTUnwrap(library.sealVolume())
        let path = try library.moveVolume(id: sealed.id, to: root.appendingPathComponent("Disk"))
        let renamed = root.appendingPathComponent("renamed.sqlite")
        try FileManager.default.moveItem(at: path, to: renamed)
        XCTAssertNil(try library.image(id: digest))
        XCTAssertEqual(try library.items(query: "线文").first?.id, item.id)
        let next = try library.saveWithImages(LibraryItem(kind: .clipboard), image: bytes)
        XCTAssertEqual(item.id, next.id)
        XCTAssertEqual(try library.volumeNumbers(imageID: digest).count, 2)
        try library.delete(id: next.id)
        XCTAssertThrowsError(try library.purgePending(volumeID: sealed.id))
        try library.attachVolume(at: renamed)
        XCTAssertEqual(try library.volumes().first?.pendingDeletionCount, 1)
        let ref = try library.save(LibraryItem(kind: .conversation, attachments: [digest]))
        XCTAssertEqual(try library.purgePending(volumeID: sealed.id), 0)
        try library.delete(id: ref.id)
        XCTAssertEqual(try library.purgePending(volumeID: sealed.id), 1)
        XCTAssertGreaterThan(try XCTUnwrap(library.volumes().first?.version), sealed.version)
        try library.verifyVolume(id: sealed.id)
    }

    func testFullAndCatalogOnlyRestoreIsolation() throws {
        let library = try store()
        let bytes = Data(repeating: 91, count: 32_768)
        let stored = try library.saveWithImages(LibraryItem(kind: .clipboard, ocr: "桥梁"), image: bytes)
        let id = try XCTUnwrap(stored.imageID)
        let full = try library.backup(to: root.appendingPathComponent("Full"), includeImages: true)
        let snapshot = try library.backup(to: root.appendingPathComponent("Catalog"), includeImages: false)
        let catalog = try LibraryStore.restore(from: snapshot, to: root.appendingPathComponent("CatalogRestored"))
        XCTAssertEqual(try catalog.items(query: "桥").first?.events.count, 1)
        XCTAssertNil(try catalog.image(id: id))
        XCTAssertThrowsError(try LibraryStore.restore(from: snapshot, to: library.root))
        let originalVolume = try XCTUnwrap(library.volumes().first)
        let disconnected = root.appendingPathComponent("disconnected")
        try FileManager.default.moveItem(at: originalVolume.file, to: disconnected)
        XCTAssertFalse(try XCTUnwrap(library.volumes().first).online)
        let restored = try LibraryStore.restore(from: full, to: root.appendingPathComponent("FullRestored"))
        XCTAssertEqual(try restored.image(id: id), bytes)
        XCTAssertNil(try library.image(id: id))
        try library.attachVolume(at: disconnected)
        let catalogVolume = try catalog.attachVolume(at: disconnected, copyToLibrary: true)
        XCTAssertNotEqual(catalogVolume.file, disconnected)
        XCTAssertEqual(try catalog.image(id: id), bytes)
        let copy = try XCTUnwrap(restored.volumes().first)
        try restored.delete(id: stored.id)
        try restored.purgePending(volumeID: copy.id)
        XCTAssertNil(try restored.image(id: id))
        XCTAssertEqual(try library.image(id: id), bytes)
        let twice = try LibraryStore.restore(from: full, to: root.appendingPathComponent("Twice"))
        XCTAssertEqual(try twice.image(id: id), bytes)
    }

    func testFailedTransferKeepsSourceThenRetryOpensStandaloneVolume() throws {
        let library = try store()
        let images = try (1...48).map { try library.putImage(Data([UInt8($0)])) }
        let volume = try XCTUnwrap(library.sealVolume())
        let directory = root.appendingPathComponent("External")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let collision = directory.appendingPathComponent(volume.name)
        try Data("无关文件".utf8).write(to: collision)
        XCTAssertThrowsError(try library.moveVolume(id: volume.id, to: directory))
        XCTAssertEqual(try LibraryDigest.file(volume.file), volume.checksum)
        XCTAssertEqual(try String(contentsOf: collision, encoding: .utf8), "无关文件")
        try FileManager.default.removeItem(at: collision)
        let moved = try library.moveVolume(id: volume.id, to: directory)
        let adapter = SQLiteImageVolume()
        try adapter.verify(moved, volume: volume.id)
        for (i, id) in images.enumerated() {
            XCTAssertEqual(try adapter.read(moved, volume: volume.id, imageID: id), Data([UInt8(i + 1)]))
        }
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: directory.path), [volume.name])
    }

    func testOversizedAndMultiChunkImagesStayWhole() throws {
        let library = try store(target: 48 * 1024)
        let a = try library.putImage(Data(repeating: 1, count: 18_000))
        _ = try library.putImage(Data(repeating: 2, count: 18_000))
        let bytes = Data(repeating: 3, count: 4_300_000)
        let b = try library.putImage(bytes)
        XCTAssertEqual(try library.image(id: b), bytes)
        XCTAssertEqual(try library.volumeNumbers(imageID: a).count, 1)
        XCTAssertEqual(try library.volumeNumbers(imageID: b).count, 1)
        XCTAssertEqual(try library.volumes().last?.sealed, true)
        XCTAssertEqual(try library.volumes().last?.count, 1)
    }

    func testMaskMergingClearsStaleOCR() throws {
        let library = try store()
        library.mergeMasks = { ($0 ?? Data()) + ($1 ?? Data()) }
        let bytes = Data([7])
        let first = try library.saveWithImages(LibraryItem(kind: .clipboard, markup: Data([1]), ocr: "旧文字"), image: bytes)
        let next = try library.saveWithImages(LibraryItem(kind: .clipboard, markup: Data([2])), image: bytes)
        XCTAssertEqual(first.id, next.id)
        XCTAssertEqual(next.markup, Data([1, 2]))
        XCTAssertNil(next.ocr)
        XCTAssertTrue(try library.items(query: "旧文字").isEmpty)
    }
}

private struct ProbedVolume: ImageVolumeAdapter {
    enum Failure { case beforeCreate, afterCreate, afterAppend, offline, full, afterMaintenance }
    let base = SQLiteImageVolume()
    var failure: Failure?
    var pauseCopy: (() throws -> Void)?
    var onInspect: (() -> Void)?
    func create(_ file: URL, id: UUID, target: Int64) throws {
        if failure == .beforeCreate { throw LibraryError.sqlite(13, "新卷创建前磁盘已满") }
        try base.create(file, id: id, target: target)
        if failure == .afterCreate { throw LibraryError.invalid("卷文件已就绪，主库尚未登记") }
    }
    func inspect(_ file: URL, recovering: Bool) throws -> ImageVolumeHeader {
        onInspect?()
        return try base.inspect(file, recovering: recovering)
    }
    func estimatedBytes(for count: Int64) -> Int64 { base.estimatedBytes(for: count) }
    func append(_ file: URL, volume: UUID, operation: UUID, imageID: String, bytes: Data) throws -> ImageWriteReceipt {
        if failure == .offline { throw LibraryError.offline(file.lastPathComponent) }
        if failure == .full { throw LibraryError.sqlite(13, "模拟图片卷写满") }
        let receipt = try base.append(file, volume: volume, operation: operation, imageID: imageID, bytes: bytes)
        if failure == .afterAppend { throw LibraryError.invalid("模拟已写入图片、未登记主库时中断") }
        return receipt
    }
    func read(_ file: URL, volume: UUID, imageID: String) throws -> Data? { try base.read(file, volume: volume, imageID: imageID) }
    func contents(_ file: URL) throws -> [ImageWriteReceipt] { try base.contents(file) }
    func seal(_ file: URL, volume: UUID, version: Int) throws { try base.seal(file, volume: volume, version: version) }
    func maintain(_ file: URL, volume: UUID, version: Int, removing: [String], compact: Bool) throws {
        try base.maintain(file, volume: volume, version: version, removing: removing, compact: compact)
        if failure == .afterMaintenance { throw LibraryError.invalid("模拟维护中断") }
    }
    func verify(_ file: URL, volume: UUID) throws {
        if file.pathExtension == "partial" { try pauseCopy?() }
        try base.verify(file, volume: volume)
    }
}

extension LibraryStoreTests {
    func testInterruptedVolumeCreationAllowsRetryAndIndependentBackup() throws {
        let folder = root.appendingPathComponent("Live")
        let item = LibraryItem(kind: .capture, ocr: "旧港登船处")
        let image = Data(repeating: 29, count: 512)
        do {
            let live = try LibraryStore(root: folder, volumeAdapter: ProbedVolume(failure: .beforeCreate))
            XCTAssertThrowsError(try live.saveWithImages(item, image: image))
            XCTAssertTrue(try live.items().isEmpty)
        }
        let reopened = try store()
        XCTAssertEqual(try reopened.db.scalar("SELECT count(*) FROM operations"), 0)
        XCTAssertEqual(try reopened.db.scalar("SELECT count(*) FROM pending_writes"), 1)
        XCTAssertTrue(try reopened.items().isEmpty)
        XCTAssertThrowsError(try reopened.backup(to: root.appendingPathComponent("Missing"), includeImages: true))
        let saved = try reopened.saveWithImages(item, image: image)
        try reopened.recoverPendingWrites()
        XCTAssertTrue(reopened.recoveryIssues.isEmpty)
        XCTAssertEqual(try reopened.volumes().count, 1)
        let snapshot = try reopened.backup(to: root.appendingPathComponent("Complete"), includeImages: true)
        let restored = try LibraryStore.restore(from: snapshot, to: root.appendingPathComponent("Copy"))
        XCTAssertEqual(try restored.items(query: "登船").map(\.id), [item.id])
        XCTAssertEqual(try restored.image(id: XCTUnwrap(saved.imageID)), image)
    }

    func testCreatedEmptyVolumeKeepsItsIdentityAcrossRecovery() throws {
        let folder = root.appendingPathComponent("Live")
        let writer = try LibraryStore(root: folder, volumeAdapter: ProbedVolume(failure: .afterCreate))
        XCTAssertThrowsError(try writer.putImage(Data([3])))
        let reserved = try XCTUnwrap(writer.volumes().first)
        let retry = try store()
        XCTAssertTrue(retry.recoveryIssues.isEmpty)
        let digest = try retry.putImage(Data([3]))
        XCTAssertEqual(try retry.volumes().map(\.id), [reserved.id])
        XCTAssertEqual(try retry.image(id: digest), Data([3]))
    }

    func testMissingVolumeReservationInSnapshotCanStillRecoverPendingCapture() throws {
        let folder = root.appendingPathComponent("Live")
        let writer = try LibraryStore(root: folder, volumeAdapter: ProbedVolume(failure: .beforeCreate))
        let capture = LibraryItem(kind: .capture, ocr: "海港")
        let bytes = Data([19])
        XCTAssertThrowsError(try writer.saveWithImages(capture, image: bytes))
        let snapshot = try writer.backup(to: root.appendingPathComponent("Catalog"), includeImages: false)
        let restored = try LibraryStore.restore(from: snapshot, to: root.appendingPathComponent("Restored"))
        XCTAssertEqual(try restored.db.scalar("SELECT count(*) FROM operations"), 0)
        XCTAssertEqual(try restored.db.scalar("SELECT count(*) FROM properties WHERE name LIKE 'restore-source:%'"), 0)
        XCTAssertTrue(try restored.items().isEmpty)
        _ = try restored.putImage(bytes)
        try restored.recoverPendingWrites()
        try restored.recoverPendingWrites()
        XCTAssertEqual(try restored.items(query: "海港").map(\.id), [capture.id])
        XCTAssertTrue(restored.recoveryIssues.isEmpty)
        XCTAssertNoThrow(try restored.backup(to: root.appendingPathComponent("Full"), includeImages: true))
        XCTAssertEqual(try writer.db.scalar("SELECT count(*) FROM operations"), 1)
        XCTAssertTrue(try writer.items().isEmpty)
    }

    func testNewVolumeCannotAdoptOrEraseOldJournal() throws {
        for suffix in ["-journal", "-shm", "-wal"] {
            let folder = root.appendingPathComponent("Live" + suffix)
            let library = try LibraryStore(root: folder)
            let file = folder.appendingPathComponent("Images-0001.sqlite")
            let log = URL(fileURLWithPath: file.path + suffix)
            try Data([73, 41]).write(to: log)
            XCTAssertThrowsError(try library.putImage(Data([1])))
            XCTAssertEqual(try Data(contentsOf: log), Data([73, 41]))
            XCTAssertFalse(FileManager.default.fileExists(atPath: file.path))
            XCTAssertEqual(try library.db.scalar("SELECT count(*) FROM operations"), 0)
        }
    }

    func testMissingVolumeReservationDoesNotHideConflictsOrExistingLocations() throws {
        let folder = root.appendingPathComponent("Live")
        let live = try LibraryStore(root: folder, volumeAdapter: ProbedVolume(failure: .beforeCreate))
        XCTAssertThrowsError(try live.putImage(Data([1])))
        let empty = try XCTUnwrap(live.volumes().first)
        let journal = URL(fileURLWithPath: empty.file.path + "-journal")
        try Data([19]).write(to: journal)
        try live.recoverPendingWrites()
        XCTAssertFalse(live.recoveryIssues.isEmpty)
        XCTAssertEqual(try Data(contentsOf: journal), Data([19]))
        XCTAssertEqual(try live.volumes().map(\.id), [empty.id])
        try FileManager.default.removeItem(at: journal)
        try live.db.run("INSERT INTO locations VALUES(?,?)", [.text("unexpected"), .text(empty.id.uuidString)])
        try live.recoverPendingWrites()
        XCTAssertFalse(live.recoveryIssues.isEmpty)
        XCTAssertEqual(try live.volumeNumbers(imageID: "unexpected"), [empty.number])
        XCTAssertEqual(try live.db.scalar("SELECT count(*) FROM operations"), 1)
    }

    func testPublishedVolumeNeverReplacedByAnotherCreate() throws {
        let directory = root.appendingPathComponent("Volumes")
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let file = directory.appendingPathComponent("Images-0001.sqlite")
        let adapter = SQLiteImageVolume()
        let id = UUID()
        try adapter.create(file, id: id, target: 128_000)
        let original = try Data(contentsOf: file)
        XCTAssertThrowsError(try adapter.create(file, id: UUID(), target: 1))
        XCTAssertEqual(try Data(contentsOf: file), original)
        XCTAssertEqual(try adapter.inspect(file).id, id)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: directory.path), [file.lastPathComponent])
    }

    func testPublishedVolumeAndSnapshotLeaveOnlyPortableFiles() throws {
        let live = try store()
        _ = try live.saveWithImages(.init(kind: .capture), image: Data([9, 7]))
        let folder = root.appendingPathComponent("Backup")
        let snapshot = try live.backup(to: folder, includeImages: true)
        let restored = root.appendingPathComponent("Restored")
        _ = try LibraryStore.restore(from: snapshot, to: restored)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: folder.path).sorted(),
                       ["AndThen.sqlite", "Images-0001.sqlite"])
        for dir in [live.root, restored] {
            let files = try FileManager.default.contentsOfDirectory(atPath: dir.path)
            XCTAssertEqual(files.filter { $0.hasPrefix(".AndThen-") }, [])
        }
    }

    func testGalleryInspectsSharedVolumeOncePerReadAndRefreshesOnReconnect() throws {
        var checks = 0
        let store = try LibraryStore(root: root.appendingPathComponent("Live"),
            volumeAdapter: ProbedVolume(onInspect: { checks += 1 }))
        for index in 0..<64 {
            let bytes = Data(repeating: UInt8(index), count: 128)
            try store.saveWithImages(LibraryItem(kind: .capture), image: bytes, original: bytes)
        }
        let volume = try XCTUnwrap(store.volumes().first)
        let away = root.appendingPathComponent("unmounted")
        for offline in [false, true, false] {
            if offline { try FileManager.default.moveItem(at: volume.file, to: away) }
            checks = 0
            let page = try LibraryFilter().read(store, section: .images, count: 100, through: nil)
            XCTAssertEqual(page.items.count, 64)
            XCTAssertEqual(page.missing.count, offline ? 64 : 0)
            XCTAssertTrue(page.missing.values.allSatisfy { $0 == [volume.number] })
            XCTAssertEqual(checks, 1)
            if offline { try FileManager.default.moveItem(at: away, to: volume.file) }
        }
    }

    func testCrashBetweenImageCommitAndCatalogRegistration() throws {
        let bytes = Data(repeating: 71, count: 321)
        let item = LibraryItem(kind: .clipboard, title: "崩溃恢复")
        do {
            let interrupted = try LibraryStore(root: root.appendingPathComponent("Live"),
                                               volumeAdapter: ProbedVolume(failure: .afterAppend))
            XCTAssertThrowsError(try interrupted.saveWithImages(item, image: bytes))
            XCTAssertNil(try interrupted.item(id: item.id))
        }
        for _ in 0..<2 {
            let library = try store()
            XCTAssertTrue(library.recoveryIssues.isEmpty)
            let match = try XCTUnwrap(library.item(id: item.id))
            XCTAssertEqual(match.events.count, 1)
            XCTAssertEqual(try library.image(id: XCTUnwrap(match.imageID)), bytes)
            XCTAssertEqual(try library.volumes().first?.count, 1)
        }
    }

    func testImageVolumeWriteFailureAllowsTextAndReportsPendingWrite() throws {
        for issue: ProbedVolume.Failure in [.offline, .full] {
            let folder = root.appendingPathComponent(UUID().uuidString)
            let library = try LibraryStore(root: folder, volumeAdapter: ProbedVolume(failure: issue))
            XCTAssertThrowsError(try library.saveWithImages(LibraryItem(kind: .capture, title: "未完成"), image: Data([22])))
            try library.save(LibraryItem(kind: .note, text: "仍可记录"))
            let reopened = try LibraryStore(root: folder)
            XCTAssertTrue(try reopened.items(kind: .capture).isEmpty)
            XCTAssertEqual(try reopened.items(kind: .note).first?.text, "仍可记录")
            XCTAssertFalse(reopened.recoveryIssues.isEmpty)
        }
    }

    func testClearedClipboardDoesNotReappearWhenPendingImageReconnects() throws {
        let library = try store()
        let bytes = Data([44, 82])
        let existing = try library.saveWithImages(LibraryItem(kind: .clipboard), image: bytes)
        let volume = try XCTUnwrap(library.sealVolume())
        let original = root.appendingPathComponent("offline")
        try FileManager.default.moveItem(at: volume.file, to: original)
        let failing = try LibraryStore(root: library.root, volumeAdapter: ProbedVolume(failure: .full))
        XCTAssertThrowsError(try failing.saveWithImages(LibraryItem(kind: .clipboard), image: bytes))
        XCTAssertThrowsError(try failing.backup(to: root.appendingPathComponent("incomplete"), includeImages: true))
        try failing.delete(id: existing.id)
        try failing.attachVolume(at: original)
        XCTAssertTrue(try failing.items(kind: .clipboard).isEmpty)
        XCTAssertTrue(try store().items(kind: .clipboard).isEmpty)
    }

    func testBatchPurgeRecoveryRetainsOtherImagesAndReusesPages() throws {
        let library = try LibraryStore(root: root.appendingPathComponent("Live"),
                                       volumeAdapter: ProbedVolume(failure: .afterMaintenance))
        let images = try (1...4).map { value in
            try library.saveWithImages(LibraryItem(kind: .capture), image: Data(repeating: UInt8(value), count: 131072))
        }
        let volume = try XCTUnwrap(library.volumes().first)
        try library.delete(ids: images.prefix(3).map(\.id))
        XCTAssertThrowsError(try library.purgePending(volumeID: volume.id))
        let reopened = try store()
        let recovered = try XCTUnwrap(reopened.volumes().first)
        XCTAssertEqual(recovered.count, 1)
        XCTAssertEqual(recovered.pendingDeletionCount, 0)
        XCTAssertGreaterThan(recovered.reusableBytes, 0)
        XCTAssertEqual(try reopened.image(id: XCTUnwrap(images[3].imageID)), Data(repeating: 4, count: 131072))
        try reopened.saveWithImages(LibraryItem(kind: .capture), image: Data(repeating: 5, count: 131072))
        let next = try XCTUnwrap(reopened.volumes().first)
        XCTAssertLessThan(next.reusableBytes, recovered.reusableBytes)
        XCTAssertEqual(next.bytes, recovered.bytes)
        XCTAssertGreaterThan(try reopened.compactVolume(id: next.id), 0)
        try reopened.verifyVolume(id: next.id)
    }

    func testIncomingImageDuringFullBackupUsesNewVolumeAndConsistentSnapshot() throws {
        let entered = DispatchSemaphore(value: 0), resume = DispatchSemaphore(value: 0)
        let finished = expectation(description: "backup completes")
        let adapter = ProbedVolume {
            entered.signal()
            guard resume.wait(timeout: .now() + 4) == .success else {
                throw LibraryError.conflict("新截图未能在复制过程中入库")
            }
        }
        let store = try LibraryStore(root: root.appendingPathComponent("Active"), volumeAdapter: adapter)
        let first = try store.saveWithImages(LibraryItem(kind: .capture), image: Data([17]))
        let destination = root.appendingPathComponent("Full")
        DispatchQueue.global().async {
            defer { finished.fulfill() }
            do { try store.backup(to: destination, includeImages: true) }
            catch { XCTFail("备份失败。\(error)") }
        }
        XCTAssertEqual(entered.wait(timeout: .now() + 3), .success)
        let second = try store.saveWithImages(LibraryItem(kind: .capture), image: Data([18]))
        XCTAssertNotEqual(first.imageID, second.imageID)
        try store.delete(id: first.id)
        let volume = try XCTUnwrap(store.volumes().first)
        XCTAssertThrowsError(try store.purgePending(volumeID: volume.id))
        resume.signal()
        wait(for: [finished], timeout: 5)
        XCTAssertEqual(try store.purgePending(volumeID: volume.id), 1)
        XCTAssertEqual(try store.volumes().count, 2)
        let backup = try LibraryStore.restore(from: destination.appendingPathComponent("AndThen.sqlite"),
                                              to: root.appendingPathComponent("Restored"))
        XCTAssertEqual(try backup.items().map(\.id), [first.id])
        XCTAssertEqual(try backup.image(id: XCTUnwrap(first.imageID)), Data([17]))
    }

    func testPartialRestoreExcludesDamagedVolumeButKeepsTextAndVerifiedCopy() throws {
        let library = try store()
        let a = try library.saveWithImages(LibraryItem(kind: .capture, ocr: "旧卷文字"), image: Data([51]))
        let first = try XCTUnwrap(library.sealVolume())
        let b = try library.saveWithImages(LibraryItem(kind: .capture), image: Data([52]))
        let folder = root.appendingPathComponent("backup")
        let snapshot = try library.backup(to: folder, includeImages: true)
        try Data([1, 2, 3]).write(to: folder.appendingPathComponent(first.name))
        var report = [String]()
        let restored = try LibraryStore.restore(from: snapshot, to: root.appendingPathComponent("restored")) {
            _, status in report.append(status)
        }
        XCTAssertEqual(report.count, 2)
        XCTAssertEqual(restored.recoveryIssues.count, 1)
        let reopened = try LibraryStore(root: restored.root)
        XCTAssertTrue(try XCTUnwrap(reopened.volumes().first?.issue).contains("未通过校验"))
        XCTAssertNil(try restored.image(id: XCTUnwrap(a.imageID)))
        XCTAssertEqual(try restored.items(query: "旧卷文字").first?.id, a.id)
        XCTAssertEqual(try restored.image(id: XCTUnwrap(b.imageID)), Data([52]))
    }

    func testWrongCatalogAndVolumeCannotBeSilentlyReplaced() throws {
        let bad = root.appendingPathComponent("AndThen.sqlite")
        let bytes = Data("unrelated sqlite payload".utf8)
        try bytes.write(to: bad)
        XCTAssertThrowsError(try LibraryStore(root: root))
        XCTAssertEqual(try Data(contentsOf: bad), bytes)
        let library = try store()
        let item = try library.saveWithImages(LibraryItem(kind: .capture, ocr: "保留文字"), image: Data([5, 6]))
        let volume = try XCTUnwrap(library.sealVolume())
        try bytes.write(to: volume.file)
        XCTAssertThrowsError(try library.image(id: XCTUnwrap(item.imageID)))
        let reopened = try store()
        XCTAssertEqual(try reopened.items(query: "保留文字").count, 1)
        XCTAssertFalse(try XCTUnwrap(reopened.volumes().first?.online))
        XCTAssertEqual(try Data(contentsOf: volume.file), bytes)
    }
}
