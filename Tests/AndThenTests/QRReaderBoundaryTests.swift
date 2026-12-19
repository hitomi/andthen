import CoreGraphics
import CoreImage
import XCTest

@testable import AndThen

final class QRReaderBoundaryTests: XCTestCase {
    private let reader = VisionImageReader()

    /// "COAST" is a version 1 code. Strip the quiet zone so a one-pixel mask
    /// really covers a finder, rather than a white pixel beside it.
    private func scene(width: Int, height: Int, symbols: [CGRect]) throws -> CaptureDocument {
        let art = try CaptureBitmap.image(QRArtwork(text: "COAST", side: 310).png)
        let origin = try XCTUnwrap((0..<155).first { CaptureBitmap.pixel(art, x: $0, yFromTop: $0)?.hex == "#000000" })
        let side = art.width - 2 * origin
        let code = try XCTUnwrap(art.cropping(to: CGRect(x: origin, y: origin, width: side, height: side)))
        let context = try CaptureBitmap.context(CGSize(width: width, height: height))
        context.setShouldAntialias(false)
        context.interpolationQuality = .none
        context.setFillColor(CGColor(gray: 1, alpha: 1))
        context.fill(CGRect(x: 0, y: 0, width: width, height: height))
        for rect in symbols {
            context.draw(code, in: CGRect(x: rect.minX, y: CGFloat(height) - rect.maxY,
                                          width: rect.width, height: rect.height))
        }
        let data = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        return CaptureDocument(original: data, composite: data)
    }

    func testOnePixelOnFinderCannotBeRecoveredFromRoundedVisionBounds() async throws {
        let mark = CGRect(x: 710, y: 40, width: 210, height: 210)
        var doc = try scene(width: 960, height: 720, symbols: [mark, CGRect(x: 60, y: 200, width: 420, height: 420)])
        let detected = try await reader.detectQR(doc)
        XCTAssertEqual(detected.count, 2)
        XCTAssertEqual(CaptureBitmap.pixel(try CaptureBitmap.image(doc.composite), x: 710, yFromTop: 40)?.hex, "#000000")
        doc.markup = try CaptureMarkup(sealedMasks: [
            CGRect(x: 710.0 / 960, y: 40.0 / 720, width: 1.0 / 960, height: 1.0 / 720)
        ]).encoded()
        let masked = try await reader.detectQR(doc)
        XCTAssertEqual(masked.count, 1)
        XCTAssertLessThan(try XCTUnwrap(masked.first).bounds.midX, 0.5)
        let supplied = try await QRScanRequest(doc, supplied: detected).load(with: reader)
        XCTAssertEqual(supplied.codes.count, 1)
    }

    func testMixedSizesAndSameTextAcross4KSeamsRemainSeparateAndMaskedInPlace() async throws {
        let symbols = [
            CGRect(x: 3790, y: 8, width: 42, height: 42),
            CGRect(x: 1259, y: 1059, width: 42, height: 42),
            CGRect(x: 80, y: 1650, width: 420, height: 420),
        ]
        var doc = try scene(width: 3840, height: 2160, symbols: symbols)
        let found = try await reader.detectQR(doc)
        XCTAssertEqual(found.map(\.payload), ["COAST", "COAST", "COAST"])
        for (result, rect) in zip(found, symbols) {
            XCTAssertEqual(result.bounds.midX * 3840, rect.midX, accuracy: 2)
            XCTAssertEqual(result.bounds.midY * 2160, rect.midY, accuracy: 2)
        }
        doc.markup = try CaptureMarkup(sealedMasks: [
            CGRect(x: 1259.0 / 3840, y: 1059.0 / 2160, width: 1.0 / 3840, height: 1.0 / 2160)
        ]).encoded()
        let masked = try await reader.detectQR(doc)
        XCTAssertEqual(masked.count, 2)
        XCTAssertFalse(masked.contains { $0.bounds.contains(CGPoint(x: 1.0 / 3, y: 0.5)) })
    }

    func testTightCropsStayInsideImage() async throws {
        for size in [21, 189] {
            let doc = try scene(width: size, height: size, symbols: [CGRect(x: 0, y: 0, width: size, height: size)])
            let found = try await reader.detectQR(doc)
            XCTAssertEqual(found.map(\.payload), ["COAST"])
            let box = try XCTUnwrap(found.first).bounds
            XCTAssertTrue(CGRect(x: 0, y: 0, width: 1, height: 1).contains(box))
            XCTAssertGreaterThan(box.width, 0.96)
        }
    }

    func testVisionPreservesSingleScalarAndNumericPayloads() async throws {
        for payload in ["\u{FEFF}", "\u{0}", "00000412"] {
            let doc = try QRArtwork(text: payload, side: 512).document
            let codes = try await reader.detectQR(doc)
            XCTAssertEqual(codes.map { Data($0.payload.utf8) }, [Data(payload.utf8)])
        }
    }

    func testInvalidBinarySuffixNeverBecomesAWebAddress() async throws {
        let bytes = Data("https://example.invalid/".utf8) + Data([0, 0xff, 0xff])
        let generator = try XCTUnwrap(CIFilter(name: "CIQRCodeGenerator", parameters: ["inputMessage": bytes]))
        let qr = try XCTUnwrap(generator.outputImage).transformed(by: CGAffineTransform(scaleX: 8, y: 8))
        let image = try XCTUnwrap(CIContext().createCGImage(qr, from: qr.extent))
        let pixels = try CaptureBitmap.png(image)
        do {
            _ = try await reader.detectQR(CaptureDocument(original: pixels, composite: pixels))
            XCTFail("二进制数据不应返回截断后的网址")
        } catch CaptureError.unreadableQR {}
    }
}
