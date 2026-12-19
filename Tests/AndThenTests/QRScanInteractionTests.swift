import AppKit
import SwiftUI
import XCTest
@testable import AndThen

private actor DelayedScanReader: CaptureImageReading {
    private var pending: CheckedContinuation<[CaptureQR], Never>?
    var waiting: Bool { pending != nil }

    func recognizeText(_ prepared: RecognitionInput) async throws -> String { "" }

    func detectQR(_ prepared: RecognitionInput) async throws -> [CaptureQR] {
        await withCheckedContinuation { pending = $0 }
    }

    func complete() {
        pending?.resume(returning: [CaptureQR(payload: "已过期", bounds: .zero)])
        pending = nil
    }
}

final class QRScanInteractionTests: XCTestCase {
    private let top = CGRect(x: 0.02, y: 0.03, width: 0.28, height: 0.36)
    private let bottom = CGRect(x: 0.55, y: 0.6, width: 0.33, height: 0.33)
    private let link = "https://example.com/a?b=1%26c&d=2#section"

    private func scene() throws -> CaptureDocument {
        let context = try CaptureBitmap.context(CGSize(width: 320, height: 200))
        context.setFillColor(CGColor(gray: 0, alpha: 1))
        context.fill(CGRect(x: 0, y: 0, width: 320, height: 200))
        let data = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        return CaptureDocument(original: data, composite: data)
    }

    private func pair() throws -> CaptureDocument {
        let context = try CaptureBitmap.context(CGSize(width: 680, height: 560))
        context.interpolationQuality = .none
        context.setFillColor(CGColor(red: 0.78, green: 0.88, blue: 0.90, alpha: 1))
        context.fill(CGRect(x: 0, y: 0, width: 680, height: 560))
        let first = try CaptureBitmap.image(QRArtwork(text: link, side: 240).png)
        let second = try CaptureBitmap.image(QRArtwork(text: "海岸🌊", side: 240).png)
        context.draw(first, in: CGRect(x: 30, y: 290, width: 240, height: 240))
        context.draw(second, in: CGRect(x: 405, y: 25, width: 240, height: 240))
        let data = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        return CaptureDocument(original: data, composite: data)
    }

    func testActualVisionPairMapsFromUpperLeftToLowerRight() async throws {
        let response = try await QRScanRequest(pair()).load(with: VisionImageReader())
        XCTAssertEqual(response.codes.map(\.payload), [link, "海岸🌊"])
        let image = try XCTUnwrap(response.image)
        let layout = QRPreviewLayout(pixels: image.captureSize, available: CGSize(width: 330, height: 140))
        let first = try XCTUnwrap(response.codes.first.flatMap { layout.box($0.bounds) })
        let last = try XCTUnwrap(response.codes.last.flatMap { layout.box($0.bounds) })
        XCTAssertEqual(first.midX, 80 + 150 / 4.0, accuracy: 2)
        XCTAssertEqual(first.midY, 150 / 4.0, accuracy: 2)
        XCTAssertEqual(last.midX, 80 + 525 / 4.0, accuracy: 2)
        XCTAssertEqual(last.midY, 415 / 4.0, accuracy: 2)
    }

    @MainActor func testLateUncancelledReadCannotReplaceNewSelectionOrReviveOldActions() async throws {
        let reader = DelayedScanReader()
        let old = QRScanRequest(try scene())
        let session = QRScanSession()
        let pending = Task { await session.read(old, with: reader) }
        for _ in 0..<250 where !(await reader.waiting) { try await Task.sleep(for: .milliseconds(4)) }
        let waiting = await reader.waiting
        guard waiting else { pending.cancel(); await reader.complete(); return XCTFail("旧任务没有进入识别阶段") }
        let fresh = QRScanRequest(try scene(), supplied: [
            CaptureQR(payload: link, bounds: top), CaptureQR(payload: "海岸🌊\n第二天", bounds: bottom)
        ])
        await session.read(fresh, with: reader)
        session.select(1, for: fresh)
        await reader.complete()
        await pending.value
        session.select(0, for: old)
        session.select(5, for: fresh)
        XCTAssertNil(session.text(for: old, at: 0))
        XCTAssertNil(session.text(for: fresh, at: 0))
        XCTAssertEqual(session.text(for: fresh, at: 1), "海岸🌊\n第二天")
        session.clear()
        XCTAssertNil(session.text(for: fresh, at: 1))
        XCTAssertEqual(session.index, 0)
    }

    func testPreviewUsesMaskedPixelsAndCannotRevealPartialOrUnlocatedCode() async throws {
        var source = try scene()
        source.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 0.05, height: 0.07)]).encoded()
        let request = QRScanRequest(source, supplied: [
            CaptureQR(payload: "隐藏", bounds: top), CaptureQR(payload: "保留", bounds: bottom),
            CaptureQR(payload: "缺位置", bounds: .zero),
            CaptureQR(payload: "非法", bounds: CGRect(x: CGFloat.nan, y: 0, width: 1, height: 0.1)),
            CaptureQR(payload: "负宽", bounds: CGRect(x: 0.8, y: 0.7, width: -0.1, height: 0.1))
        ])
        XCTAssertEqual(request, request)
        let output = try await request.load(with: VisionImageReader())
        XCTAssertEqual(output.codes.map(\.payload), ["保留"])
        let preview = try XCTUnwrap(output.image)
        XCTAssertEqual(CaptureBitmap.pixel(preview, x: 2, yFromTop: 2)?.hex, "#FFFFFF")
        XCTAssertEqual(CaptureBitmap.pixel(preview, x: 2, yFromTop: 190)?.hex, "#000000")
    }

    func testEmptyUnknownAndOfflineResultsStayDistinctAndRespectPayloadBytes() async throws {
        var source = try scene()
        let empty = QRScanRequest(source, supplied: [])
        let binary = QRScanRequest(source, supplied: [CaptureQR(payload: "", bounds: top)])
        let blank = try await empty.load(with: VisionImageReader())
        XCTAssertNil(blank.warning)
        XCTAssertTrue(blank.codes.isEmpty)
        XCTAssertNotNil(blank.image)
        let unreadable = try await binary.load(with: VisionImageReader())
        XCTAssertEqual(unreadable.warning, CaptureError.unreadableQR.localizedDescription)
        XCTAssertNotNil(unreadable.image)
        XCTAssertNil(QRScanRequest(source, supplied: binary.supplied, attempt: 1).supplied)
        let nfc = QRScanRequest(source, supplied: [CaptureQR(payload: "é", bounds: top)])
        let nfd = QRScanRequest(source, supplied: [CaptureQR(payload: "e\u{301}", bounds: top)])
        XCTAssertNotEqual(nfc, nfd)
        source.composite = Data()
        let missing = try await QRScanRequest(source, supplied: nfc.supplied).load(with: VisionImageReader())
        XCTAssertTrue(missing.warning?.contains("原图不可用") == true)
        XCTAssertNil(missing.image)
        XCTAssertTrue(missing.codes.isEmpty)
    }

    func testMarkerPlacementPreservesTopLeftOrientationAndAvoidsCollision() throws {
        let area = CGSize(width: 190, height: 105)
        let map = QRPreviewLayout(pixels: CGSize(width: 100, height: 100), available: area)
        let a = try XCTUnwrap(map.box(top))
        let b = try XCTUnwrap(map.box(bottom))
        XCTAssertLessThan(a.maxY, b.minY)
        XCTAssertEqual(a.minX, 42.5 + 105 * top.minX, accuracy: 0.001)
        let labels = map.badges([CaptureQR(payload: "1", bounds: top), CaptureQR(payload: "2", bounds: bottom),
                                 CaptureQR(payload: "3", bounds: bottom), CaptureQR(payload: "4", bounds: .zero)])
        XCTAssertEqual(labels.count, 3)
        XCTAssertNil(labels[3])
        for (index, point) in labels {
            XCTAssertTrue(CGRect(origin: .zero, size: area).insetBy(dx: 15, dy: 15).contains(point))
            let badge = CGRect(x: point.x - 15, y: point.y - 15, width: 30, height: 30)
            XCTAssertFalse(a.intersects(badge) || b.intersects(badge))
            for (other, next) in labels where index != other {
                XCTAssertGreaterThanOrEqual(hypot(point.x - next.x, point.y - next.y), 32)
            }
        }
        XCTAssertNil(map.box(CGRect(x: CGFloat.nan, y: 0, width: 1, height: 1)))
    }

    @MainActor func testBrowserActionRejectsNonWebTargetsDisguisedHostsAndCredentials() {
        XCTAssertEqual(QRScanSession.browserURL(link)?.absoluteString, link)
        XCTAssertNotNil(QRScanSession.browserURL("http://example.com:8080/path?q=%25"))
        for text in ["file:///tmp/test", "javascript:alert(1)", "ssh://example.com", "http://example.com:65536/",
                     "https://name@example.com", "https://name:pass@example.com", "https://example.com\nnext",
                     "https://exam%70le.com", "https://a.com\\@b.com"] {
            XCTAssertNil(QRScanSession.browserURL(text), text)
        }
    }

    @MainActor func testSmallWindowLongPayloadDarkLightAndFailureDoNotOpenOrOutput() async throws {
        _ = NSApplication.shared
        let panel = ToolPanel()
        defer { panel.contentViewController = nil; panel.close() }
        let largeText = link + String(repeating: "1234567890abcdef", count: 142)
        let pair = [CaptureQR(payload: largeText, bounds: top), CaptureQR(payload: "海岸🌊\nDay 2", bounds: bottom)]
        let binary = [CaptureQR(payload: "", bounds: top)]
        let scene = try scene()
        let real = try self.pair()
        let vision = try await VisionImageReader().detectQR(real)
        for (name, codes) in [("real", vision), ("long", pair), ("dark", pair), ("binary", binary), ("none", []), ("offline", pair)] {
            var doc = name == "real" ? real : scene
            if name == "offline" { doc.composite = Data() }
            panel.appearance = NSAppearance(named: name == "dark" ? .darkAqua : .aqua)
            let view = ScanCodeView(doc: doc, reader: VisionImageReader(), results: codes) { _, _ in
                XCTFail("预览不得触发操作")
            }
            .environment(\.openURL, OpenURLAction { _ in XCTFail("未点按钮不得打开网址"); return .discarded })
            .background(Color(nsColor: .windowBackgroundColor))
            let controller = NSHostingController(rootView: view)
            controller.sizingOptions = []
            let size = name == "dark" ? CGSize(width: 350, height: 305) : CGSize(width: 425, height: 380)
            panel.contentViewController = controller
            panel.setContentSize(size)
            controller.view.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(110))
            controller.view.layoutSubtreeIfNeeded()
            let fitting = controller.sizeThatFits(in: size)
            XCTAssertFalse(panel.isVisible)
            XCTAssertLessThanOrEqual(fitting.width, size.width + 1, name)
            XCTAssertLessThanOrEqual(fitting.height, size.height + 1, name)
            try saveSnapshot(controller.view, name: "scan-" + name)
        }
    }
}
