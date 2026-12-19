import AppKit
import SwiftUI
import XCTest
@testable import AndThen

enum QRRoundTrip {
    static let exportSizes = [256, 512, 1024, 2048]
    // Exercise the smallest modules of every full-capacity code at every size.
    // For short byte-encoding cases, one size suffices for the default run.
    static let shortSizes = ProcessInfo.processInfo.environment["ANDTHEN_TEST_QR_MATRIX"] == "1" ? exportSizes : [512]

    static func check(_ text: String, sizes: [Int], file: StaticString = #filePath, line: UInt = #line) async throws {
        for size in sizes {
            let sample = "\(size) px, \(text.utf8.count) bytes, \(text.prefix(6).debugDescription)"
            let art = try QRArtwork(text: text, side: size)
            let image = try CaptureBitmap.image(art.png)
            XCTAssertEqual(image.width, size, sample, file: file, line: line)
            XCTAssertEqual(image.height, size, sample, file: file, line: line)
            let results = try await VisionImageReader().detectQR(art.document)
            XCTAssertEqual(results.count, 1, sample, file: file, line: line)
            XCTAssertTrue(results.first?.payload.utf8.elementsEqual(text.utf8) == true, sample, file: file, line: line)
        }
    }
}

final class QRCodeOutputTests: XCTestCase {
    private let dense = String(repeating: "🌊", count: 582) + "ABC"

    func testMixedScriptsAndVersionFortyRoundTripAtEveryExportSize() async throws {
        XCTAssertEqual(dense.utf8.count, QRRequest.byteLimit)
        try await QRRoundTrip.check(dense, sizes: QRRoundTrip.exportSizes)
        for text in ["https://example.invalid/海岸?tag=e\u{301}&id=01%20A#🌊", "אבג हिन्दी 日本語\r\n--“海” 👨‍👩‍👧‍👦"] {
            try await QRRoundTrip.check(text, sizes: QRRoundTrip.shortSizes)
        }
    }

    func testLiteralBOMAndInteriorNULSurviveByteModeRoundTrip() async throws {
        let long = "\u{FEFF}" + String(repeating: "山", count: 775) + "\u{0}ab"
        XCTAssertEqual(long.utf8.count, QRRequest.byteLimit)
        try await QRRoundTrip.check(long, sizes: QRRoundTrip.exportSizes)
        for text in ["\u{FEFF}海岸", "a\u{0}b"] {
            try await QRRoundTrip.check(text, sizes: QRRoundTrip.shortSizes)
        }
    }

    func testCancelledArtworkSkipsRendering() async throws {
        let operation = Task.detached {
            withUnsafeCurrentTask { $0?.cancel() }
            return try QRArtwork(text: "海岸", side: 2048)
        }
        do {
            _ = try await operation.value
            XCTFail("取消后不应继续生成图片")
        } catch is CancellationError {}
    }

    func testMinimumHeightContainsAllFortyVersionsOnWholePixels() {
        let container = CGSize(width: 378, height: 202)
        for scale: CGFloat in [1, 2] {
            for modules in stride(from: 21, through: 177, by: 4) {
                let layout = QRGenerationLayout(container: container, scale: scale, modules: modules)
                let pitch = layout.symbolSide * scale / CGFloat(modules)
                XCTAssertGreaterThanOrEqual(pitch, scale)
                XCTAssertEqual(pitch, pitch.rounded())
                let margin = (layout.symbolCenter - layout.symbolSide / 2) * scale
                XCTAssertGreaterThanOrEqual(margin, 4 * pitch + 3 * scale)
                for (center, bounds) in [(layout.center.x, container.width), (layout.center.y, container.height)] {
                    XCTAssertEqual(center, bounds / 2, accuracy: 0.5 / scale)
                    let edge = center - layout.side / 2
                    XCTAssertGreaterThanOrEqual(edge, 0)
                    XCTAssertLessThanOrEqual(edge + layout.side, bounds)
                    let origin = edge * scale + margin
                    XCTAssertEqual(origin, origin.rounded())
                }
            }
        }
    }

    @MainActor func testDensePanelResizingKeepsTheDisplayedModulesReadable() async throws {
        _ = NSApplication.shared
        for scale in [1, 2] { try await renderPanel(scale: scale) }
    }

    @MainActor private func renderPanel(scale: Int) async throws {
        let panel = ToolPanel(key: true)
        defer { panel.contentView = nil; panel.close() }
        let content = GenerateCodeView(text: dense, output: { _, _ in XCTFail() }, message: { _ in XCTFail() })
        let model = content.model
        let view = NSHostingView(rootView: content.environment(\.displayScale, CGFloat(scale)))
        panel.contentView = view
        for (size, text) in [(256, dense), (2048, dense), (512, "海岸旅行")] {
            let frame = size == 2048 ? CGSize(width: 410, height: 580) : CGSize(width: 378, height: 550)
            panel.setContentSize(frame)
            model.input = QRRequest(text: text, side: size)
            view.layoutSubtreeIfNeeded()
            try await waitUntil { model.current != nil }
            XCTAssertEqual(model.current?.request.side, size)
            XCTAssertFalse(panel.isVisible)
            view.layoutSubtreeIfNeeded()
            let bitmap = try XCTUnwrap(NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: Int(frame.width) * scale,
                pixelsHigh: Int(frame.height) * scale, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true,
                isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 32))
            bitmap.size = frame
            view.cacheDisplay(in: view.bounds, to: bitmap)
            let data = try XCTUnwrap(bitmap.representation(using: .png, properties: [:]))
            try VisualTest.writePNG(data, name: "dense-\(size)-\(scale)x")
            let codes = try await VisionImageReader().detectQR(CaptureDocument(original: data, composite: data))
            XCTAssertTrue(codes.first?.payload.utf8.elementsEqual(text.utf8) == true, "\(size) px @\(scale)x")
            try measure(bitmap, modules: text == dense ? 177 : 21, scale: scale)
        }
    }

    private func measure(_ bitmap: NSBitmapImageRep, modules: Int, scale: Int) throws {
        let pixels = try XCTUnwrap(bitmap.bitmapData)
        var x0 = Int.max, y0 = Int.max, x1 = 0, y1 = 0
        for y in 0..<300 * scale {
            let row = pixels.advanced(by: y * bitmap.bytesPerRow)
            for x in 0..<bitmap.pixelsWide where row[4 * x + 1] < 20 && row[4 * x + 3] == 255 {
                x0 = min(x0, x); x1 = max(x1, x)
                y0 = min(y0, y); y1 = max(y1, y)
            }
        }
        guard x0 != Int.max else { return XCTFail("未检测到黑色码点") }
        XCTAssertEqual(x0 + x1 + 1, bitmap.pixelsWide, accuracy: 2)
        let pitch = modules == 177 ? scale : 8 * scale
        XCTAssertEqual(x1 - x0 + 1, modules * pitch)
        XCTAssertEqual(y1 - y0 + 1, modules * pitch)
        let distance = 4 * pitch
        guard x0 >= distance, y0 >= distance, x1 + distance < bitmap.pixelsWide,
              y1 + distance < bitmap.pixelsHigh else { return XCTFail("码图越界") }
        var clipped = 0, blurred = 0
        for y in (y0 - distance)...(y1 + distance) {
            for x in (x0 - distance)...(x1 + distance) {
                let value = pixels[bitmap.bytesPerRow * y + x * 4 + 1]
                if x < x0 || x > x1 || y < y0 || y > y1 {
                    if value != 255 { clipped += 1 }
                } else if value != 0 && value != 255 { blurred += 1 }
            }
        }
        XCTAssertEqual(blurred, 0, "码点边界不应插值")
        XCTAssertEqual(clipped, 0, "四边必须保留四个模块宽的白色净空")
    }
}
