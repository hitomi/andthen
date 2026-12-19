import AppKit
import SwiftUI
import XCTest

@testable import AndThen

final class QRPresentationTests: XCTestCase {
    private let coast = "https://example.com/coast?day=3&mode=walk"
    private let second = "海岸线 🌊\n第 3 天"

    private func pair() throws -> CaptureDocument {
        let bitmap = try CaptureBitmap.context(CGSize(width: 920, height: 420))
        bitmap.setFillColor(CGColor(red: 0.86, green: 0.91, blue: 0.93, alpha: 1))
        bitmap.fill(CGRect(x: 0, y: 0, width: 920, height: 420))
        bitmap.interpolationQuality = .none
        for (index, text) in [coast, second].enumerated() {
            let image = try CaptureBitmap.image(QRArtwork(text: text, side: 360).png)
            bitmap.draw(image, in: CGRect(x: 50 + index * 460, y: 30, width: 360, height: 360))
        }
        let png = try CaptureBitmap.png(XCTUnwrap(bitmap.makeImage()))
        return CaptureDocument(original: png, composite: png)
    }

    func testInvalidInputAndByteChangesInvalidateReadyImage() throws {
        let previous = try QRArtwork(text: "é", side: 512)
        XCTAssertNotEqual(previous.request, QRRequest(text: "e\u{301}", side: 512))
        XCTAssertNotEqual(previous.request, QRRequest(text: "é", side: 256))
        for text in ["", " \r\n", String(repeating: "长", count: 778)] {
            XCTAssertFalse(QRRequest(text: text, side: 512).valid)
            XCTAssertThrowsError(try QRArtwork(text: text, side: 512))
        }
        XCTAssertTrue(QRRequest(text: coast, side: 512).valid)
    }

    func testOutputIsPlainGrayscaleWithQuietZoneAndRoundTrips() async throws {
        let value = second + "\n" + coast
        for side in [256, 512, 1024, 2048] {
            let code = try QRArtwork(text: value, side: side)
            XCTAssertEqual(code.document.composite, code.png)
            XCTAssertEqual(code.document.original, code.png)
            XCTAssertNil(code.document.markup)
            let image = try CaptureBitmap.image(code.png)
            XCTAssertEqual(image.colorSpace?.model, .monochrome)
            XCTAssertEqual(image.bitsPerPixel, 8)
            XCTAssertEqual(image.width, side)
            XCTAssertEqual(image.height, side)
            let bytes = try XCTUnwrap(image.dataProvider?.data) as Data
            let stride = image.bytesPerRow
            guard stride >= side, bytes.count >= stride * side else {
                return XCTFail("二维码像素数据不完整")
            }
            var black = 0
            var gray = 0
            var margin = side
            for y in 0..<side {
                for x in 0..<side {
                    switch bytes[y * stride + x] {
                    case 255: break
                    case 0:
                        black += 1
                        margin = min(margin, x, y, side - 1 - x, side - 1 - y)
                    default: gray += 1
                    }
                }
            }
            XCTAssertEqual(gray, 0)
            XCTAssertGreaterThan(black, 100)
            XCTAssertGreaterThanOrEqual(margin, side / 16)
            let decoded = try await VisionImageReader().detectQR(code.document)
            XCTAssertEqual(decoded.map(\.payload), [value])
        }
    }

    func testScanRechecksSuppliedResultsAgainstMaskAndRejectsUnknownBounds() async throws {
        var doc = try pair()
        let reader = VisionImageReader()
        let original = QRScanRequest(doc)
        let scan = try await original.load(with: reader)
        XCTAssertEqual(scan.codes.sorted { $0.bounds.midX < $1.bounds.midX }.map(\.payload), [coast, second])
        XCTAssertNotNil(scan.image)
        let codes = scan.codes + [CaptureQR(payload: "unknown", bounds: .zero)]
        doc.markup = try CaptureMarkup(marks: [
            CaptureMark(tool: .mask, start: CGPoint(x: 200, y: 190), end: CGPoint(x: 220, y: 220))
        ]).encoded()
        XCTAssertNotEqual(original, QRScanRequest(doc))
        let masked = try await QRScanRequest(doc, supplied: codes).load(with: reader)
        XCTAssertEqual(masked.codes.map(\.payload), [second])
        doc.composite = Data()
        let unavailable = try await QRScanRequest(doc, supplied: codes).load(with: reader)
        XCTAssertTrue(unavailable.codes.isEmpty)
        XCTAssertNil(unavailable.image)
        XCTAssertNotNil(unavailable.warning)
    }

    func testLateReaderCannotPublishAfterCancellation() async throws {
        let request = QRScanRequest(try pair())
        let reader = DeferredQRReader()
        let job = Task { try await request.load(with: reader) }
        for _ in 0..<300 where !(await reader.started) { try await Task.sleep(for: .milliseconds(2)) }
        let started = await reader.started
        XCTAssertTrue(started)
        job.cancel()
        await reader.finish()
        do {
            _ = try await job.value
            XCTFail("过期识别任务不能返回内容")
        } catch is CancellationError {}
    }

    func testMarkersTrackAspectFitAndOnlyHTTPLinksAreOffered() {
        let layout = QRPreviewLayout(
            pixels: CGSize(width: 600, height: 1200), available: CGSize(width: 480, height: 300))
        XCTAssertEqual(layout.image, CGRect(x: 165, y: 0, width: 150, height: 300))
        XCTAssertEqual(
            layout.box(CGRect(x: 0.1, y: 0.2, width: 0.4, height: 0.2)),
            CGRect(x: 180, y: 60, width: 60, height: 60))
        XCTAssertNil(layout.box(.zero))
        XCTAssertNil(layout.box(CGRect(x: 2, y: 2, width: 0.2, height: 0.1)))
        XCTAssertEqual(SafeLink.url(coast)?.absoluteString, coast)
        for unsafe in [
            "javascript:alert(1)", "https://example.com\nnext", "file:///tmp/demo", "https://a:b@example.com",
        ] {
            XCTAssertNil(SafeLink.url(unsafe))
        }
    }

    @MainActor private func snapshot<V: View>(_ content: V, _ name: String, size: CGSize, dark: Bool = false)
        async throws
    {
        let window = ToolPanel()
        defer {
            window.contentView = nil
            window.close()
        }
        window.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        let view = NSHostingView(rootView: content.background(Color(nsColor: .windowBackgroundColor)))
        window.contentView = view
        window.setContentSize(size)
        view.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(330))
        view.layoutSubtreeIfNeeded()
        XCTAssertFalse(window.isVisible)
        XCTAssertLessThanOrEqual(view.bounds.width, size.width + 1)
        XCTAssertLessThanOrEqual(view.bounds.height, size.height + 1)
        try saveSnapshot(view, name: name)
    }

    @MainActor func testOffscreenGenerateAndScanDoNotTriggerOutput() async throws {
        _ = NSApplication.shared
        for source in [coast, ""] {
            let view = GenerateCodeView(
                text: source, output: { _, _ in XCTFail("预览触发输出") },
                message: { _ in XCTFail("预览触发通知") })
            try await snapshot(
                view, source.isEmpty ? "qr-empty" : "qr-create",
                size: CGSize(width: 378, height: 550), dark: source.isEmpty)
        }
        let scene = try pair()
        let detected = try await VisionImageReader().detectQR(scene)
        let panel = ScanCodeView(doc: scene, reader: VisionImageReader(), results: detected) { _, _ in
            XCTFail("识别结果不应自动触发操作")
        }
        try await snapshot(panel, "qr-scan", size: CGSize(width: 425, height: 380))
        try await snapshot(panel, "qr-scan-dark", size: CGSize(width: 560, height: 565), dark: true)
    }
}

private actor DeferredQRReader: CaptureImageReading {
    private var continuation: CheckedContinuation<[CaptureQR], Never>?
    var started: Bool { continuation != nil }
    func recognizeText(_ prepared: RecognitionInput) async throws -> String { "" }
    func detectQR(_ prepared: RecognitionInput) async throws -> [CaptureQR] {
        try Task.checkCancellation()
        return await withCheckedContinuation { continuation = $0 }
    }
    func finish() {
        continuation?.resume(returning: [CaptureQR(payload: "late", bounds: .zero)])
        continuation = nil
    }
}
