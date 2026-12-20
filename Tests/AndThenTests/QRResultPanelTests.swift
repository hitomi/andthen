import AppKit
import SwiftUI
import XCTest

@testable import AndThen

final class QRResultPanelTests: XCTestCase {
    private let region = CGRect(x: 0.025, y: 0.12, width: 0.1, height: 0.24)
    private let link = "https://coast.invalid:8443/a%20b?wave=1%26name#day"

    private func image() throws -> CaptureDocument {
        let context = try CaptureBitmap.context(CGSize(width: 480, height: 200))
        context.setFillColor(CGColor(gray: 0.87, alpha: 1))
        context.fill(CGRect(x: 0, y: 0, width: 480, height: 200))
        let data = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        return CaptureDocument(original: data, composite: data)
    }

    @MainActor func testAmbiguousPortsAndMalformedHostsArePlainTextOnly() {
        for invalid in [
            "https://coast.invalid:/welcome", "http://coast.invalid:99999999999999999999999999",
            "https://[foo]/", "http://./", "https://c..invalid/#fragment", "http://invalid:0",
            link + "\0hidden", "javascript:alert(1)", "file:///etc",
            "https://coast.invalid\nhttps://other.invalid",
        ] {
            XCTAssertNil(QRScanSession.browserURL(invalid), invalid)
        }
        for permitted in [link, "https://[::1]:8443/abc", "http://localhost:65535", "https://c.invalid/#a:b"] {
            XCTAssertEqual(QRScanSession.browserURL(permitted)?.absoluteString, permitted)
        }
    }

    func testEmbeddedNULStaysExactAndMaskedBinaryDoesNotRevealWarning() async throws {
        let input = try image()
        let blob = CaptureQR(payload: link + "\0hidden", bounds: region)
        let scanned = try await QRScanRequest(input, supplied: [blob]).load(with: VisionImageReader())
        XCTAssertNil(scanned.warning)
        XCTAssertEqual(scanned.codes.map { Array($0.payload.utf8) }, [Array(blob.payload.utf8)])
        let visible = CaptureQR(payload: "海\te\u{301}\r\n", bounds: .zero)
        let pair = try await QRScanRequest(input, supplied: [blob, visible]).load(with: VisionImageReader())
        XCTAssertEqual(
            pair.codes.map { Array($0.payload.utf8) }, [Array(blob.payload.utf8), Array(visible.payload.utf8)])
        var masked = input
        masked.markup = try CaptureMarkup(sealedMasks: [region]).encoded()
        let hidden = try await QRScanRequest(masked, supplied: [CaptureQR(payload: "", bounds: region)])
            .load(with: VisionImageReader())
        XCTAssertNil(hidden.warning)
        XCTAssertTrue(hidden.codes.isEmpty)
    }
    @MainActor func testExpiredPanelCannotSelectZoomOrForwardPayloadAndUnlocatedResultResetsZoom() async throws {
        let exact = "海岸\0e\u{301}\r\n"
        let codes = [CaptureQR(payload: exact, bounds: region), CaptureQR(payload: link, bounds: .zero)]
        let key = QRScanRequest(try image(), supplied: codes)
        let session = QRScanSession()
        await session.read(key, with: VisionImageReader())
        let stale = { false }
        session.select(1, for: key, canAct: stale)
        XCTAssertEqual(session.index, 0)
        session.toggleZoom(for: key, at: 0, canAct: stale)
        XCTAssertFalse(session.zoomed)
        XCTAssertNil(session.text(for: key, at: 0, canAct: stale))
        let allowed = { true }
        let content = try XCTUnwrap(session.text(for: key, at: 0, canAct: allowed))
        XCTAssertEqual(Array(content.utf8), Array(exact.utf8))
        XCTAssertEqual(QRScanSession.preview(content), "海岸␀e\u{301}\r\n")
        session.toggleZoom(for: key, at: 0, canAct: allowed)
        XCTAssertTrue(session.zoomed)
        session.move(.right, for: key, canAct: stale)
        session.move(.left, for: key, canAct: allowed)
        session.move(.down, for: key, canAct: allowed)
        XCTAssertEqual(session.index, 0)
        session.move(.right, for: key, canAct: allowed)
        session.move(.right, for: key, canAct: allowed)
        XCTAssertEqual(session.index, 1)
        XCTAssertFalse(session.zoomed)
        XCTAssertNil(session.text(for: key, at: 0, canAct: allowed))
        XCTAssertNil(session.text(for: key, at: 1, canAct: stale))
        XCTAssertEqual(session.text(for: key, at: 1, canAct: allowed), link)
        XCTAssertNil(
            session.text(for: key, at: 1) {
                session.clear()
                return true
            })
    }

    func testDirectHitBeatsPaddedNeighborsAndZoomKeepsEdgesInsideViewport() throws {
        let pixels = CGSize(width: 480, height: 200)
        let area = CGSize(width: 240, height: 140)
        let codes = [
            CaptureQR(payload: "1", bounds: region),
            CaptureQR(payload: "2", bounds: region.offsetBy(dx: 0.105, dy: 0)),
            CaptureQR(payload: "3", bounds: CGRect(x: 0.9, y: 0.76, width: 0.1, height: 0.24)),
            CaptureQR(payload: "4", bounds: .zero),
        ]
        let map = QRPreviewLayout(pixels: pixels, available: area)
        let first = try XCTUnwrap(map.box(region))
        let second = try XCTUnwrap(map.box(codes[1].bounds))
        let edge = CGPoint(x: first.maxX - 0.25, y: first.midY)
        XCTAssertTrue(second.insetBy(dx: -2.5, dy: -2.5).contains(edge))
        XCTAssertEqual(map.hit(edge, in: codes), 0)
        XCTAssertEqual(map.hit(CGPoint(x: second.minX + 0.25, y: second.midY), in: codes), 1)
        XCTAssertNil(map.hit(.zero, in: codes))
        for (i, code) in codes.prefix(3).enumerated() {
            let detail = QRPreviewLayout(pixels: pixels, available: area, focus: code.bounds)
            let box = try XCTUnwrap(detail.box(code.bounds))
            XCTAssertGreaterThan(box.width, first.width)
            XCTAssertTrue(CGRect(origin: .zero, size: area).insetBy(dx: -0.01, dy: -0.01).contains(box))
            XCTAssertEqual(detail.hit(CGPoint(x: box.midX, y: box.midY), in: codes), i)
            XCTAssertNil(detail.hit(CGPoint(x: -1, y: box.midY), in: codes))
            XCTAssertNil(detail.badges(codes)[i == 2 ? 0 : 2])
        }
        XCTAssertEqual(QRPreviewLayout(pixels: pixels, available: area, focus: .zero).image, map.image)
    }

    @MainActor func testLongPayloadScrollsToEndAndZoomedPreviewDoesNotTriggerOutput() async throws {
        _ = NSApplication.shared
        let panel = ToolPanel()
        defer {
            panel.contentViewController = nil
            panel.close()
        }
        @MainActor func render<V: View>(_ view: V, _ name: String) async throws -> NSView {
            let controller = NSHostingController(rootView: view.background(Color(nsColor: .windowBackgroundColor)))
            controller.sizingOptions = []
            panel.contentViewController = controller
            let size = CGSize(width: 425, height: 380)
            panel.setContentSize(size)
            for _ in 0..<4 {
                controller.view.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(30))
            }
            let fitting = controller.sizeThatFits(in: size)
            XCTAssertLessThanOrEqual(fitting.width, size.width + 1)
            XCTAssertLessThanOrEqual(fitting.height, size.height + 1)
            XCTAssertFalse(panel.isVisible)
            try saveSnapshot(controller.view, name: "qr-result-" + name)
            return controller.view
        }
        @MainActor func scrollView(_ view: NSView) -> NSScrollView? {
            if let scroll = view as? NSScrollView { return scroll }
            for child in view.subviews {
                if let scroll = scrollView(child) { return scroll }
            }
            return nil
        }
        let doc = try image()
        for (name, payload) in [
            ("address", link + String(repeating: "A", count: 2200)),
            ("text", "海岸\0" + String(repeating: "涛声、夕阳、海鸥与风。", count: 58)),
        ] {
            let pair = [CaptureQR(payload: payload, bounds: region), CaptureQR(payload: "海鸥", bounds: .zero)]
            let view = ScanCodeView(
                request: QRScanRequest(doc, supplied: pair), reader: VisionImageReader(),
                canAct: {
                    XCTFail("查看不可触发来源操作")
                    return false
                }
            ) { _, _ in XCTFail("预览不可输出") }
            .environment(
                \.openURL,
                OpenURLAction { _ in
                    XCTFail("预览不可访问网址")
                    return .discarded
                })
            let root = try await render(view, name)
            let scroll = try XCTUnwrap(scrollView(root))
            let document = try XCTUnwrap(scroll.documentView)
            XCTAssertLessThanOrEqual(document.frame.width, scroll.contentSize.width + 1)
            let bottom = document.frame.height - scroll.contentSize.height
            XCTAssertGreaterThan(bottom, 100)
            scroll.contentView.scroll(to: CGPoint(x: 0, y: bottom))
            scroll.reflectScrolledClipView(scroll.contentView)
            XCTAssertEqual(scroll.documentVisibleRect.maxY, document.frame.height, accuracy: 1)
        }
        let scene = try CaptureBitmap.context(CGSize(width: 480, height: 200))
        scene.setFillColor(CGColor(gray: 0.9, alpha: 1))
        scene.fill(CGRect(x: 0, y: 0, width: 480, height: 200))
        scene.interpolationQuality = .none
        let image = try CaptureBitmap.image(QRArtwork(text: link, side: 256).png)
        scene.draw(image, in: CGRect(x: 12, y: 128, width: 48, height: 48))
        let preview = ScanPreview(
            image: try XCTUnwrap(scene.makeImage()),
            codes: [CaptureQR(payload: link, bounds: region), CaptureQR(payload: "海岸", bounds: .zero)],
            index: 0, zoomed: true
        ) { _ in XCTFail("未操作时不可切换二维码") }
        _ = try await render(preview, "zoom")
    }
}
