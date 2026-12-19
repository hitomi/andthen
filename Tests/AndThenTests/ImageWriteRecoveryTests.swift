import CoreGraphics
import XCTest

@testable import AndThen

private func syntheticImage(_ gray: CGFloat) throws -> Data {
    let size = CGSize(width: 68, height: 40)
    let context = try CaptureBitmap.context(size)
    context.setFillColor(CGColor(gray: gray, alpha: 1))
    context.fill(CGRect(origin: .zero, size: size))
    return try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
}

final class ImageWriteRecoveryTests: XCTestCase {
    private var root: URL!
    override func setUp() {
        root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    }
    override func tearDownWithError() throws {
        try FileManager.default.removeItem(at: root)
    }

    // Abort the last catalog transaction after all image volumes are durable.
    private func stopBeforeCommit(_ store: LibraryStore) throws {
        try store.db.run(
            """
            CREATE TEMP TRIGGER interrupt BEFORE DELETE ON pending_writes
            BEGIN SELECT RAISE(ABORT, 'simulated catalog failure'); END
            """)
    }

    func testTwoCommittedImagesReplayExactlyOnceWithBothOriginalsReadable() throws {
        let final = try syntheticImage(0.3)
        let base = try syntheticImage(0.8)
        let item = LibraryItem(kind: .capture, title: "中断时的可编辑截图")
        do {
            let store = try LibraryStore(root: root)
            try stopBeforeCommit(store)
            XCTAssertThrowsError(try store.saveWithImages(item, image: final, original: base))
            XCTAssertNil(try store.item(id: item.id))
            XCTAssertEqual(try store.db.scalar("SELECT count(*) FROM pending_writes"), 1)
            XCTAssertEqual(try store.db.scalar("SELECT count(*) FROM locations"), 2)
        }
        for _ in 0..<2 {
            let store = try LibraryStore(root: root)
            XCTAssertTrue(store.recoveryIssues.isEmpty)
            XCTAssertEqual(try store.items().map(\.id), [item.id])
            let doc = try XCTUnwrap(store.item(id: item.id)).document(in: store)
            XCTAssertEqual(doc.original, base)
            XCTAssertEqual(doc.composite, final)
            XCTAssertEqual(try store.db.scalar("SELECT count(*) FROM pending_writes"), 0)
        }
    }

    func testCorruptIntentKeyOrMissingImageCannotRegisterOrRepeatClipboardEvents() throws {
        let store = try LibraryStore(root: root)
        let imageID = try store.putImage(syntheticImage(0.6))
        let duplicate = LibraryItem(kind: .clipboard, imageID: imageID)
        let incomplete = LibraryItem(kind: .capture, title: "没有图片引用")
        let valid = LibraryItem(kind: .capture, imageID: imageID)
        for item in [duplicate, incomplete, valid] {
            let key = item.id == duplicate.id ? UUID() : item.id
            try store.db.run(
                "INSERT INTO pending_writes VALUES (?,?)",
                [
                    .text(key.uuidString), .blob(try PropertyListEncoder().encode(["item": item])),
                ])
        }
        for _ in 0..<2 {
            let reopened = try LibraryStore(root: root)
            XCTAssertEqual(try reopened.items().map(\.id), [valid.id])
            XCTAssertNil(try reopened.item(id: duplicate.id))
            XCTAssertFalse(reopened.recoveryIssues.isEmpty)
        }
    }

    func testOfflineReferencedOriginalCannotBecomeACompleteNewRecord() throws {
        let store = try LibraryStore(root: root)
        let base = try syntheticImage(0.7)
        let id = try store.putImage(base)
        let volume = try XCTUnwrap(store.sealVolume())
        let offline = root.appendingPathComponent("offline")
        try FileManager.default.moveItem(at: volume.file, to: offline)
        let item = LibraryItem(kind: .capture, originalID: id)
        let image = try syntheticImage(0.4)
        XCTAssertThrowsError(try store.saveWithImages(item, image: image))
        XCTAssertNil(try store.item(id: item.id))
        try FileManager.default.moveItem(at: offline, to: volume.file)
        let saved = try store.saveWithImages(item, image: image)
        XCTAssertEqual(try saved.document(in: store).original, base)
    }

    func testInterruptedEditPreservesNewerInspectorChangesDuringRecovery() throws {
        let store = try LibraryStore(root: root)
        var edited = try store.saveWithImages(LibraryItem(kind: .capture), image: syntheticImage(0.2))
        edited.version += 1
        let new = try syntheticImage(0.7)
        try stopBeforeCommit(store)
        XCTAssertThrowsError(try store.saveWithImages(edited, image: new))
        try store.updateDetails(id: edited.id) { item in
            item.favorite = true
            item.tags = ["重启前"]
            item.comment = "不要覆盖"
        }
        let reopened = try LibraryStore(root: root)
        let saved = try XCTUnwrap(reopened.item(id: edited.id))
        XCTAssertEqual(saved.imageID, LibraryDigest.hash(new))
        XCTAssertTrue(saved.favorite)
        XCTAssertEqual(saved.tags, ["重启前"])
        XCTAssertEqual(saved.comment, "不要覆盖")
    }

    func testCleanupProtectsPendingAttachmentsAndFailsClosedOnDecodeError() throws {
        let store = try LibraryStore(root: root)
        let attachment = try store.saveWithImages(LibraryItem(kind: .capture), image: syntheticImage(0.2))
        let digest = try XCTUnwrap(attachment.imageID)
        let volume = try XCTUnwrap(store.volumes().first)
        try store.delete(id: attachment.id)
        let pending = LibraryItem(kind: .capture, attachments: [digest])
        let photo = try syntheticImage(0.4)
        let original = try syntheticImage(0.9)
        try stopBeforeCommit(store)
        XCTAssertThrowsError(try store.saveWithImages(pending, image: photo, original: original))
        XCTAssertEqual(
            try store.pendingImageIDs(), [digest, LibraryDigest.hash(photo), LibraryDigest.hash(original)])
        XCTAssertThrowsError(try store.purgePending(volumeID: volume.id))
        XCTAssertNotNil(try store.image(id: digest))
        try store.db.run("UPDATE pending_writes SET intent=?", [.blob(Data([12]))])
        XCTAssertThrowsError(try store.pendingImageIDs())
        XCTAssertThrowsError(try store.purgePending(volumeID: volume.id))
        XCTAssertNotNil(try store.image(id: digest))
    }

    func testInterruptedClipboardRestoresEventIdentityAndPayloadOnce() throws {
        let store = try LibraryStore(root: root)
        let event = UsageEvent(action: .copy, app: "测试", payload: Data([42]))
        let item = LibraryItem(kind: .clipboard)
        try stopBeforeCommit(store)
        XCTAssertThrowsError(try store.saveWithImages(item, image: syntheticImage(0.4), event: event))
        for _ in 0..<2 {
            let restored = try LibraryStore(root: root)
            XCTAssertEqual(try restored.item(id: item.id)?.events.map(\.id), [event.id])
            XCTAssertEqual(try restored.item(id: item.id)?.events.first?.payload, event.payload)
            XCTAssertTrue(try restored.pendingImageIDs().isEmpty)
        }
    }
}

private actor CatalogReader: CaptureImageReading {
    private(set) var calls = 0
    private(set) var maskCount = 0
    private var paused = true
    var shouldFail = false
    var empty = false
    func failOnce() { shouldFail = true }
    func returnNoText() { empty = true }
    func resume() { paused = false }
    func recognizeText(_ prepared: RecognitionInput) async throws -> String {
        calls += 1
        maskCount = prepared.masks.count
        let index = calls
        while paused { try await Task.sleep(for: .milliseconds(2)) }
        if shouldFail {
            shouldFail = false
            throw CaptureError.invalidImage
        }
        return empty ? "" : "识别 \(index)"
    }
    func detectQR(_ prepared: RecognitionInput) async throws -> [CaptureQR] { [] }
}

@MainActor final class CatalogRecognitionTests: XCTestCase {
    private func isolated(_ work: (ImageCatalog, CatalogReader) async throws -> Void) async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let reader = CatalogReader()
        let catalog = ImageCatalog(store: try LibraryStore(root: root), reader: reader)
        do { try await work(catalog, reader) } catch {
            await reader.resume()
            throw error
        }
        await reader.resume()
    }

    private func wait(_ done: () async throws -> Bool) async throws {
        for _ in 0..<200 {
            if try await done() { return }
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("OCR 工作没有在预期时间内结束")
    }

    func testCorruptEditableSourceRejectedBeforeAnyCatalogWrite() async throws {
        try await isolated { catalog, reader in
            await reader.resume()
            let doc = CaptureDocument(original: Data([1, 2]), composite: try syntheticImage(0.4))
            do {
                _ = try await catalog.save(doc)
                XCTFail("损坏的原件不能登记为可编辑截图")
            } catch CaptureError.invalidImage {}
            XCTAssertTrue(try catalog.store.items().isEmpty)
            XCTAssertTrue(try catalog.store.volumes().isEmpty)
            XCTAssertEqual(catalog.saving, 0)
        }
    }

    func testDuplicateSaveAndCopyReuseOneOCRJobAndPreserveRecognizedText() async throws {
        try await isolated { catalog, reader in
            let image = try syntheticImage(0.8)
            let doc = CaptureDocument(original: image, composite: image)
            let first = try await catalog.save(doc)
            try await wait { await reader.calls > 0 }
            catalog.recognize(first)
            var result: String?
            catalog.recognize(first) { result = try? $0.get() }
            await reader.resume()
            try await wait { result != nil }
            XCTAssertEqual(result, "识别 1")
            let before = catalog.store.recordRevision
            let again = try await catalog.save(doc)
            XCTAssertEqual(again.version, first.version)
            XCTAssertEqual(again.ocr, "识别 1")
            XCTAssertEqual(catalog.store.recordRevision, before)
            let count = await reader.calls
            XCTAssertEqual(count, 1)
        }
    }

    func testStaleItemCannotCancelNewOCRorSubmitOutdatedMasks() async throws {
        try await isolated { catalog, reader in
            let first = try syntheticImage(0.4)
            let old = try catalog.store.saveWithImages(LibraryItem(kind: .capture), image: first)
            let markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 0.5, height: 0.5)]).encoded()
            let doc = CaptureDocument(
                id: old.id, original: first, composite: try syntheticImage(0.7), markup: markup)
            let edited = try await catalog.save(doc)
            try await wait { await reader.calls == 1 }
            var rejected = false
            catalog.recognize(old, force: true) { if case .failure = $0 { rejected = true } }
            await reader.resume()
            try await wait { try catalog.store.item(id: edited.id)?.ocr != nil }
            XCTAssertTrue(rejected)
            XCTAssertEqual(try catalog.store.item(id: edited.id)?.ocr, "识别 1")
            let calls = await reader.calls
            XCTAssertEqual(calls, 1)
            let masks = await reader.maskCount
            XCTAssertEqual(masks, 1)
        }
    }

    func testOldImageWithSameVersionCannotOverwriteOCR() async throws {
        try await isolated { catalog, reader in
            let stale = try catalog.store.saveWithImages(LibraryItem(kind: .capture), image: syntheticImage(0.3))
            var rejected = 0
            catalog.recognize(stale) { if case .failure = $0 { rejected += 1 } }
            try await wait { await reader.calls == 1 }
            var current = stale
            current.ocr = "当前图像"
            try catalog.store.saveWithImages(current, image: syntheticImage(0.8))
            await reader.resume()
            try await wait { rejected == 1 }
            catalog.recognize(stale, force: true) { if case .failure = $0 { rejected += 1 } }
            try await wait { rejected == 2 }
            let count = await reader.calls
            XCTAssertEqual(count, 1)
            XCTAssertEqual(try catalog.store.item(id: stale.id)?.ocr, "当前图像")
        }
    }

    func testFailedRecognitionRemainsRetryableAndRemovesPriorIndex() async throws {
        try await isolated { catalog, reader in
            let original = try syntheticImage(0.4)
            let prior = try catalog.store.saveWithImages(LibraryItem(kind: .capture, ocr: "遮挡前"), image: original)
            let doc = CaptureDocument(id: prior.id, original: original, composite: try syntheticImage(0.6))
            await reader.failOnce()
            let changed = try await catalog.save(doc)
            XCTAssertEqual(catalog.recognitionStatus(for: changed), .recognizing)
            var failure: Error?
            catalog.recognize(changed) { if case .failure(let error) = $0 { failure = error } }
            await reader.resume()
            try await wait { failure != nil }
            guard case .failed(let reason) = catalog.recognitionStatus(for: changed) else {
                return XCTFail("失败时应能显示原因并重试")
            }
            XCTAssertFalse(reason.isEmpty)
            XCTAssertEqual(catalog.recognitionStatus(for: prior), .recognized)
            XCTAssertTrue(try catalog.store.items(query: "遮挡前").isEmpty)
            XCTAssertNil(try catalog.store.item(id: prior.id)?.ocr)
            var retry: String?
            catalog.recognize(changed, force: true) { retry = try? $0.get() }
            try await wait { retry != nil }
            XCTAssertEqual(retry, "识别 2")
            XCTAssertEqual(try catalog.store.items(query: "识别 2").map(\.id), [prior.id])
            let current = try XCTUnwrap(catalog.store.item(id: prior.id))
            XCTAssertEqual(catalog.recognitionStatus(for: current), .recognized)
        }
    }

    func testNoTextIsStoredAsCompletedNotPendingOrFailed() async throws {
        try await isolated { catalog, reader in
            let pending = try catalog.store.saveWithImages(LibraryItem(kind: .capture), image: syntheticImage(0.5))
            XCTAssertEqual(catalog.recognitionStatus(for: pending), .pending)
            await reader.returnNoText()
            await reader.resume()
            var result: String?
            catalog.recognize(pending) { result = try? $0.get() }
            try await wait { result != nil }
            XCTAssertEqual(result, "")
            let stored = try XCTUnwrap(catalog.store.item(id: pending.id))
            XCTAssertEqual(catalog.recognitionStatus(for: stored), .empty)
            catalog.recognize(stored)
            XCTAssertEqual(catalog.recognitionStatus(for: stored), .empty)
        }
    }
}
