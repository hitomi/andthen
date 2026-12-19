import CoreGraphics
import XCTest

@testable import AndThen

final class VisionRecognitionTests: XCTestCase {
    private let reader = VisionImageReader()
    private let black = CGColor(gray: 0, alpha: 1)
    private let white = CGColor(gray: 1, alpha: 1)

    private func document(_ size: CGSize, transparent: Bool = false, paint: (CGContext) throws -> Void) throws
        -> CaptureDocument
    {
        let ctx = try CaptureBitmap.context(size)
        ctx.setShouldAntialias(false)
        ctx.interpolationQuality = .none
        if !transparent {
            ctx.setFillColor(white)
            ctx.fill(CGRect(origin: .zero, size: size))
        }
        try paint(ctx)
        let data = try CaptureBitmap.png(XCTUnwrap(ctx.makeImage()))
        return CaptureDocument(original: data, composite: data)
    }

    private func codes(mirrored: Bool = false) throws -> CaptureDocument {
        try document(CGSize(width: 1360, height: 820)) { ctx in
            if mirrored {
                ctx.translateBy(x: 1360, y: 0)
                ctx.scaleBy(x: -1, y: 1)
            }
            for (x, y, side, text) in [
                (60, 410, 390, "海岸线 🌊\n第 3 天"),
                (970, 480, 290, "https://example.invalid/?x=1&city=上海"),
                (430, 40, 310, "South 0042"),
            ] {
                let code = try CaptureBitmap.image(QRArtwork(text: text, side: side).png)
                ctx.saveGState()
                ctx.translateBy(x: CGFloat(x + side / 2), y: CGFloat(y + side / 2))
                if y == 40 { ctx.rotate(by: .pi / 2) }
                ctx.draw(code, in: CGRect(x: -side / 2, y: -side / 2, width: side, height: side))
                ctx.restoreGState()
            }
        }
    }

    func testMixedTraditionalSimplifiedEnglishAndMask() async throws {
        var doc = try document(CGSize(width: 1280, height: 510)) { ctx in
            for (index, label) in ["旅行计划 上海", "運輸資料 香港", "BOARDING GATE 42"].enumerated() {
                MarkupRenderer.label(
                    label, at: CGPoint(x: 640, y: 420 - 160 * index), font: 74, color: black, center: true, in: ctx
                )
            }
        }
        let text = try await reader.recognizeText(doc)
        XCTAssertTrue(text.contains("上海"), text)
        XCTAssertTrue(text.contains("香港"), text)
        XCTAssertTrue(text.uppercased().contains("BOARDING"), text)
        XCTAssertTrue(text.contains("42"), text)
        doc.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0.34, width: 1, height: 0.30)]).encoded()
        let visible = try await reader.recognizeText(doc)
        XCTAssertTrue(visible.contains("上海"), visible)
        XCTAssertFalse(visible.contains("香港"), visible)
        XCTAssertTrue(visible.contains("42"), visible)
    }

    func testTextOnTransparentCanvasInBothPolarities() async throws {
        for ink in [black, white, CGColor(colorSpace: CaptureBitmap.sRGB, components: [0.5, 0.5, 0.5, 1])!] {
            let doc = try document(CGSize(width: 960, height: 250), transparent: true) { ctx in
                MarkupRenderer.label(
                    "COAST TICKET", at: CGPoint(x: 480, y: 125), font: 76, color: ink, center: true, in: ctx)
            }
            let text = try await reader.recognizeText(doc)
            XCTAssertTrue(text.uppercased().contains("TICKET"), "ink \(ink), result \(text)")
        }
    }

    func testMultipleRotatedQRAndMirrorPosition() async throws {
        for mirrored in [false, true] {
            let doc = try codes(mirrored: mirrored)
            let found = try await reader.detectQR(doc)
            XCTAssertEqual(found.count, 3)
            for (value, x, y) in [
                ("海岸线 🌊\n第 3 天", 255, 605), ("https://example.invalid/?x=1&city=上海", 1115, 625),
                ("South 0042", 585, 195),
            ] {
                guard let code = found.first(where: { $0.payload == value }) else {
                    XCTFail("遗漏\(value)")
                    continue
                }
                XCTAssertEqual(code.bounds.midX, CGFloat(mirrored ? 1360 - x : x) / 1360, accuracy: 0.015)
                XCTAssertEqual(code.bounds.midY, 1 - CGFloat(y) / 820, accuracy: 0.015)
            }
        }
    }

    func testMaskingOneCornerExcludesOnlyThatQR() async throws {
        for mirrored in [false, true] {
            var doc = try codes(mirrored: mirrored)
            let target = CGRect(
                x: CGFloat(mirrored ? 1360 - 155 : 135) / 1360, y: 100.0 / 820, width: 20.0 / 1360,
                height: 20.0 / 820)
            doc.markup = try CaptureMarkup(sealedMasks: [target]).encoded()
            let found = try await reader.detectQR(doc)
            XCTAssertEqual(Set(found.map(\.payload)), ["https://example.invalid/?x=1&city=上海", "South 0042"])
        }
    }

    func testUnknownOrOutOfRangeBoxesAreRejectedWithRedactions() throws {
        var doc = try document(CGSize(width: 100, height: 100)) { _ in }
        doc.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 0.05, height: 0.05)]).encoded()
        let input = try RecognitionInput(doc)
        for box in [
            CGRect.zero, .infinite, CGRect(x: -0.2, y: 0, width: 0.1, height: 0.2),
            CGRect(x: 0.9, y: 0.4, width: 0.2, height: 0.3), CGRect(x: CGFloat.nan, y: 0, width: 0.3, height: 0.3),
        ] {
            XCTAssertFalse(input.permits(box), "\(box)")
        }
        XCTAssertTrue(input.permits(CGRect(x: 0.1, y: 0.1, width: 0.3, height: 0.3)))
    }

    func testTransparentAndBlankCanvasesReportNoResults() async throws {
        for transparent in [true, false] {
            let doc = try document(CGSize(width: 400, height: 300), transparent: transparent) { _ in }
            let text = try await reader.recognizeText(doc)
            let codes = try await reader.detectQR(doc)
            XCTAssertEqual(text, "")
            XCTAssertTrue(codes.isEmpty)
        }
    }

    func testBlackQRWithTransparentQuietZone() async throws {
        let code = try CaptureBitmap.image(QRArtwork(text: "TRANSPARENT 42", side: 400).png)
        let doc = try document(CGSize(width: 400, height: 400), transparent: true) { ctx in
            ctx.draw(code, in: CGRect(x: 0, y: 0, width: 400, height: 400))
            let bytes = try XCTUnwrap(ctx.data).assumingMemoryBound(to: UInt8.self)
            for y in 0..<400 {
                for x in 0..<400 {
                    let i = y * ctx.bytesPerRow + x * 4
                    if bytes[i] > 127 {
                        bytes[i] = 0
                        bytes[i + 1] = 0
                        bytes[i + 2] = 0
                        bytes[i + 3] = 0
                    }
                }
            }
        }
        let original = try CaptureBitmap.image(doc.composite)
        XCTAssertNil(CaptureBitmap.pixel(original, x: 0, yFromTop: 0))
        let found = try await reader.detectQR(doc)
        XCTAssertEqual(found.map(\.payload), ["TRANSPARENT 42"])
    }

    func testSmallTextAtFullDisplayResolution() async throws {
        let doc = try document(CGSize(width: 3840, height: 2160)) { ctx in
            MarkupRenderer.label(
                "NORTH COAST 2468", at: CGPoint(x: 3460, y: 1780), font: 22, color: black, center: true, in: ctx)
            MarkupRenderer.label(
                "旅行计划 上海", at: CGPoint(x: 470, y: 330), font: 26, color: black, center: true, in: ctx)
        }
        let start = ContinuousClock.now
        let text = try await reader.recognizeText(doc)
        print("Vision 4K OCR", start.duration(to: .now), text.replacingOccurrences(of: "\n", with: " / "))
        XCTAssertTrue(text.uppercased().contains("COAST"), text)
        XCTAssertTrue(text.contains("上海"), text)
    }
}
extension VisionRecognitionTests {
    func testDenseRetryMapsBoundsBackToOriginalAndDoesNotBypassMasks() async throws {
        let text = String(repeating: "a", count: 2331)
        var doc = try QRArtwork(text: text, side: 256).document
        let result = try await reader.detectQR(doc)
        let code = try XCTUnwrap(result.first)
        XCTAssertEqual(code.payload, text)
        XCTAssertEqual(code.bounds.width, 177.0 / 256, accuracy: 0.025)
        XCTAssertEqual(code.bounds.midX, 0.5, accuracy: 0.015)
        XCTAssertEqual(code.bounds.midY, 0.5, accuracy: 0.015)
        doc.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0.175, y: 0.17, width: 0.02, height: 0.02)])
            .encoded()
        let masked = try await reader.detectQR(doc)
        XCTAssertTrue(masked.isEmpty)
    }

    func testFullMaskCoversAllPixelsBeforeVision() async throws {
        var doc = try codes()
        doc.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 1, height: 1)]).encoded()
        let input = try RecognitionInput(doc)
        XCTAssertEqual(CaptureBitmap.pixel(input.image, x: 200, yFromTop: 160)?.hex, "#FFFFFF")
        let text = try await reader.recognizeText(input)
        let codes = try await reader.detectQR(input)
        XCTAssertEqual(text, "")
        XCTAssertTrue(codes.isEmpty)
    }

    func testLateAdapterReturnAfterCancellationIsDiscarded() async throws {
        struct Late: CaptureImageReading {
            func recognizeText(_ prepared: RecognitionInput) async throws -> String {
                withUnsafeCurrentTask { $0?.cancel() }
                return "过期文字"
            }
            func detectQR(_ prepared: RecognitionInput) async throws -> [CaptureQR] {
                withUnsafeCurrentTask { $0?.cancel() }
                return [CaptureQR(payload: "过期内容", bounds: .zero)]
            }
        }
        let doc = try document(CGSize(width: 120, height: 100)) { _ in }
        let ocr = Task { try await Late().recognizeText(doc) }
        do {
            _ = try await ocr.value
            XCTFail("不应返回迟到的文字")
        } catch is CancellationError {}
        let qr = Task { try await Late().detectQR(doc) }
        do {
            _ = try await qr.value
            XCTFail("不应返回迟到的二维码")
        } catch is CancellationError {}
    }
}
