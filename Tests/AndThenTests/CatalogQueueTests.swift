import CoreGraphics
import XCTest

@testable import AndThen
@testable import struct AndThen.LibraryItem

private actor SuspendedReader: CaptureImageReading {
    private var open = false
    private var waiters: [CheckedContinuation<Void, Never>] = []
    private(set) var masks: [Int] = []
    private(set) var peak = 0
    private var active = 0

    func recognizeText(_ prepared: RecognitionInput) async throws -> String {
        active += 1
        defer { active -= 1 }
        peak = max(peak, active)
        masks.append(prepared.masks.count)
        if !open { await withCheckedContinuation { waiters.append($0) } }
        return prepared.masks.isEmpty ? "海岸 Cafe\u{301}" : "遮挡后"
    }

    func resume() {
        open = true
        waiters.forEach { $0.resume() }
        waiters.removeAll()
    }

    func detectQR(_ prepared: RecognitionInput) async throws -> [CaptureQR] { [] }
}

@MainActor final class CatalogQueueTests: XCTestCase {
    private func setup() throws -> (LibraryStore, SuspendedReader, Data) {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        let reader = SuspendedReader()
        addTeardownBlock {
            await reader.resume()
            try? FileManager.default.removeItem(at: folder)
        }
        let ctx = try CaptureBitmap.context(CGSize(width: 128, height: 64))
        ctx.setFillColor(CGColor(gray: 1, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: 128, height: 64))
        return try (LibraryStore(root: folder), reader, CaptureBitmap.png(XCTUnwrap(ctx.makeImage())))
    }

    private func wait(_ complete: () async throws -> Bool) async throws {
        for _ in 0..<400 {
            if try await complete() { return }
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("等待 OCR 完成超时")
    }

    func testBurstRechecksDeletedAndMaskedRecordsBeforeReadingAndSharesQueuedRequests() async throws {
        let (store, reader, data) = try setup()
        let catalog = ImageCatalog(store: store, reader: reader)
        var rows = [LibraryItem]()
        for _ in 0..<12 {
            let row = try await catalog.save(CaptureDocument(original: data, composite: data))
            rows.append(row)
        }
        try await wait { await reader.masks.count >= 2 }
        XCTAssertEqual(try store.items().count, 12)
        XCTAssertEqual(catalog.saving, 0)
        XCTAssertEqual(catalog.recognitionStatus(for: rows[0]), .recognizing)
        XCTAssertEqual(catalog.recognitionStatus(for: rows[11]), .queued)
        var results = [Result<String, Error>]()
        for row in rows { catalog.recognize(row) { results.append($0) } }
        try store.delete(id: rows[10].id)
        var edited = rows[11]
        edited.version += 1
        edited.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 0.5, height: 1)]).encoded()
        try store.save(edited)
        catalog.recognize(edited) { results.append($0) }
        await reader.resume()
        try await wait { results.count == 13 }
        let masks = await reader.masks
        let peak = await reader.peak
        print("OCR burst: peak", peak, "reads", masks.count)
        XCTAssertEqual(peak, 2)
        XCTAssertEqual(masks.count, 11)
        XCTAssertEqual(masks.filter { $0 == 1 }.count, 1)
        XCTAssertEqual(results.compactMap { try? $0.get() }.count, 11)
        XCTAssertEqual(try store.items(query: "海岸").count, 10)
        XCTAssertEqual(try store.items(query: "遮挡后").map(\.id), [edited.id])
        XCTAssertNil(try store.item(id: rows[10].id))
    }

    func testClosingCatalogSettlesEveryQueuedCallbackWithoutStartingMoreReaders() async throws {
        let (store, reader, data) = try setup()
        var catalog: ImageCatalog? = ImageCatalog(store: store, reader: reader)
        var cancelled = 0
        for index in 0..<8 {
            let row = try store.saveWithImages(LibraryItem(kind: index == 7 ? .clipboard : .capture), image: data)
            catalog?.recognize(row) { result in
                if case .failure(is CancellationError) = result { cancelled += 1 }
            }
        }
        try await wait { await reader.masks.count >= 2 }
        catalog = nil
        await reader.resume()
        try await wait { cancelled == 8 }
        let count = await reader.masks.count
        XCTAssertEqual(count, 2)
        XCTAssertTrue(try store.items(query: "海岸").isEmpty)
    }

    func testForcedRecognitionKeepsReturnedUnicodeBytesForSubsequentActions() async throws {
        let (store, reader, data) = try setup()
        let catalog = ImageCatalog(store: store, reader: reader)
        let row = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "海岸 Café"), image: data)
        await reader.resume()
        var output: Result<String, Error>?
        catalog.recognize(row, force: true) { output = $0 }
        try await wait { output != nil }
        let text = try XCTUnwrap(output).get()
        XCTAssertTrue(try XCTUnwrap(store.item(id: row.id)?.ocr).utf8.elementsEqual(text.utf8))
        XCTAssertNoThrow(try LibraryPictureRequest(row).checkRevision(in: store, ocr: text))
        let revision = store.recordRevision
        output = nil
        catalog.recognize(row, force: true) { output = $0 }
        try await wait { output != nil }
        XCTAssertEqual(store.recordRevision, revision)
    }

    func testFailedReaderDoesNotMarkChangedMasksAsFailed() async throws {
        let (store, reader, _) = try setup()
        let catalog = ImageCatalog(store: store, reader: reader)
        let old = try store.saveWithImages(LibraryItem(kind: .capture), image: Data([0, 1, 2]))
        catalog.recognize(old)
        try await wait { catalog.recognitionStatus(for: old) != .recognizing }
        guard case .failed = catalog.recognitionStatus(for: old) else {
            return XCTFail("无法解码的原件应报告失败")
        }
        var updated = old
        updated.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 1, height: 1)]).encoded()
        try store.save(updated)
        XCTAssertEqual(catalog.recognitionStatus(for: updated), .pending)
    }

    func testShutdownSettlesCallbacksOnceEvenIfACallbackRetries() async throws {
        let (store, reader, data) = try setup()
        let catalog = ImageCatalog(store: store, reader: reader)
        var cancelled = 0
        for _ in 0..<6 {
            let row = try store.saveWithImages(LibraryItem(kind: .capture), image: data)
            catalog.recognize(row) { result in
                guard case .failure(is CancellationError) = result else { return XCTFail() }
                cancelled += 1
                catalog.recognize(row, force: true) { result in
                    guard case .failure(is CancellationError) = result else { return XCTFail() }
                    cancelled += 1
                }
            }
        }
        try await wait { await reader.masks.count == 2 }
        catalog.shutdown()
        catalog.shutdown()
        await reader.resume()
        XCTAssertEqual(cancelled, 12)
        let count = await reader.masks.count
        XCTAssertEqual(count, 2)
    }
}
