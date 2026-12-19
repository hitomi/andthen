import CoreGraphics
import XCTest

@testable import AndThen

private actor DeferredTextReader: CaptureImageReading {
    private var gate: CheckedContinuation<Void, Never>?
    private(set) var cancelledOnReturn: Bool?
    var waiting: Bool { gate != nil }
    private var count = 0
    func recognizeText(_ prepared: RecognitionInput) async throws -> String {
        count += 1
        if count == 1 {
            // Deliberately ignore cancellation until the hardware returns.
            await withCheckedContinuation { gate = $0 }
            cancelledOnReturn = Task.isCancelled
            return "首轮识别结果"
        }
        return "第二轮识别结果"
    }
    func resume() {
        gate?.resume()
        gate = nil
    }
    func detectQR(_ prepared: RecognitionInput) async throws -> [CaptureQR] { [] }
}

@MainActor final class RecognitionLifecycleTests: XCTestCase {
    private func defaults() throws -> UserDefaults {
        let suite = "andthen-recognition-life-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        addTeardownBlock { defaults.removePersistentDomain(forName: suite) }
        return defaults
    }

    private func library() throws -> LibraryStore {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try? FileManager.default.removeItem(at: root) }
        return try LibraryStore(root: root)
    }

    private func sample() throws -> Data {
        let size = CGSize(width: 64, height: 48)
        let context = try CaptureBitmap.context(size)
        context.setFillColor(CGColor(gray: 0.8, alpha: 1))
        context.fill(CGRect(origin: .zero, size: size))
        return try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
    }

    private func waitFor(_ predicate: () async throws -> Bool) async throws {
        for _ in 0..<200 {
            if try await predicate() { return }
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTFail("识别请求未按期完成")
    }

    func testRejectedPreferenceDoesNotBecomeStartupMode() throws {
        let prefs = try defaults()
        let settings = Preferences(prefs) { fast in fast ? ["de-DE"] : ["zh-Hans"] }
        settings.recognition.choose(true)
        XCTAssertFalse(settings.recognition.next.fast)
        XCTAssertEqual(settings.recognition.rejected?.fast, true)
        let reopened = Preferences(prefs) { _ in ["en-US"] }
        XCTAssertEqual(reopened.recognition.current?.fast, false)
    }

    func testSupersededWorkFinishesAllWaitersBeforeReaderReturns() async throws {
        let store = try library()
        let reader = DeferredTextReader()
        addTeardownBlock { await reader.resume() }
        let catalog = ImageCatalog(store: store, reader: reader)
        let row = try store.saveWithImages(LibraryItem(kind: .capture), image: sample())
        var cancelled = 0
        for _ in 0..<2 {
            catalog.recognize(row) { result in
                if case .failure(is CancellationError) = result { cancelled += 1 } else { XCTFail("旧请求被替换，应明确取消") }
            }
        }
        try await waitFor { await reader.waiting }
        var updated: String?
        catalog.recognize(row, force: true) { updated = try? $0.get() }
        try await waitFor { updated != nil }
        XCTAssertEqual(cancelled, 2)
        XCTAssertEqual(updated, "第二轮识别结果")
        await reader.resume()
        try await waitFor { await reader.cancelledOnReturn != nil }
        let interrupted = await reader.cancelledOnReturn
        XCTAssertEqual(interrupted, true)
        XCTAssertEqual(try store.item(id: row.id)?.ocr, updated)
        XCTAssertTrue(try store.items(query: "首轮识别结果").isEmpty)
        XCTAssertEqual(cancelled, 2)
    }

    func testReleasingCatalogCannotOverwriteNextReadersResult() async throws {
        let store = try library()
        let reader = DeferredTextReader()
        addTeardownBlock { await reader.resume() }
        var old: ImageCatalog? = ImageCatalog(store: store, reader: reader)
        let row = try store.saveWithImages(LibraryItem(kind: .capture), image: sample())
        var cancelled = 0
        old?.recognize(row) { if case .failure(is CancellationError) = $0 { cancelled += 1 } }
        try await waitFor { await reader.waiting }
        old = nil
        let active = ImageCatalog(store: store, reader: reader)
        var latest: String?
        active.recognize(row, force: true) { latest = try? $0.get() }
        try await waitFor { latest != nil }
        await reader.resume()
        try await waitFor { await reader.cancelledOnReturn != nil }
        let interrupted = await reader.cancelledOnReturn
        XCTAssertEqual(interrupted, true)
        XCTAssertEqual(cancelled, 1)
        XCTAssertEqual(try store.item(id: row.id)?.ocr, "第二轮识别结果")
        XCTAssertTrue(try store.items(query: "首轮识别结果").isEmpty)
    }

    func testDisabledReaderReportsStartupFailureBeforeDecodingAndCanUseCache() async throws {
        let settings = try RecognitionSettings(defaults: defaults()) { _ in [] }
        let store = try library()
        let catalog = ImageCatalog(store: store, reader: settings.reader)
        let row = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "原有文字"), image: Data([0, 1]))
        var cached: String?
        catalog.recognize(row) { cached = try? $0.get() }
        try await waitFor { cached != nil }
        XCTAssertEqual(cached, "原有文字")
        var error: String?
        catalog.recognize(row, force: true) {
            if case .failure(let reason) = $0 { error = reason.localizedDescription }
        }
        try await waitFor { error != nil }
        XCTAssertTrue(try XCTUnwrap(error).contains("OCR"))
        XCTAssertEqual(try store.item(id: row.id)?.ocr, "原有文字")
    }

    func testStaleMasksCannotSupersedeInFlightProtectedImage() async throws {
        let store = try library()
        let reader = DeferredTextReader()
        addTeardownBlock { await reader.resume() }
        let catalog = ImageCatalog(store: store, reader: reader)
        let stale = try store.saveWithImages(LibraryItem(kind: .capture), image: sample())
        var protected = stale
        protected.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 0.5, height: 1)]).encoded()
        try store.save(protected)
        var result: String?
        catalog.recognize(protected) { result = try? $0.get() }
        try await waitFor { await reader.waiting }
        XCTAssertEqual(catalog.recognitionStatus(for: stale), .pending)
        var rejected = false
        catalog.recognize(stale, force: true) { if case .failure = $0 { rejected = true } }
        try await waitFor { rejected }
        XCTAssertEqual(catalog.recognitionStatus(for: protected), .recognizing)
        await reader.resume()
        try await waitFor { catalog.recognitionStatus(for: protected) != .recognizing }
        XCTAssertEqual(result, "首轮识别结果")
        XCTAssertEqual(try store.item(id: protected.id)?.ocr, "首轮识别结果")
    }
}
