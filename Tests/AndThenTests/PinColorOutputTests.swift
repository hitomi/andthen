import CoreGraphics
import XCTest
@testable import AndThen

final class PinColorOutputTests: XCTestCase {
    private func fixture(space: CGColorSpace = CaptureBitmap.sRGB) throws -> CGImage {
        let values: [UInt8] = [255, 128, 64, 17, 2, 1, 0]
        return try row(values.flatMap { [UInt8(49), 113, 192, $0] }, space: space)
    }

    private func row(_ bytes: [UInt8], space: CGColorSpace = CaptureBitmap.sRGB) throws -> CGImage {
        let data = Data(bytes)
        return try XCTUnwrap(CGImage(width: bytes.count / 4, height: 1, bitsPerComponent: 8, bitsPerPixel: 32,
            bytesPerRow: data.count, space: space, bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue),
            provider: XCTUnwrap(CGDataProvider(data: data as CFData)), decode: nil, shouldInterpolate: false,
            intent: .defaultIntent))
    }

    private func profile() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".icc")
        addTeardownBlock { try? FileManager.default.removeItem(at: url) }
        try (XCTUnwrap(CaptureBitmap.sRGB.copyICCData()) as Data).write(to: url)
        return url
    }

    func testStraightAlphaPNGRetainsRGBAcrossOpacityAndPreviewEffects() throws {
        let profile = try profile()
        let space = try XCTUnwrap(CGColorSpace(name: CGColorSpace.displayP3))
        for source in [CaptureBitmap.sRGB, space] {
            let data = try CaptureBitmap.png(fixture(space: source))
            let document = CaptureDocument(original: data, composite: data)
            let image = try CaptureBitmap.image(data)
            for effect in [PinEffect.original, .gray, .proof] {
                let settings = PinSampling(effect: effect, profile: profile)
                let preview = try PinPreview(image: image, document: document, settings: settings,
                                             sampling: true, adapter: PinColorSync())
                XCTAssertNil(preview.fallback)
                let raster = try XCTUnwrap(preview.raster)
                let expected = try XCTUnwrap(raster.color(at: .init(x: 0, y: 0)))
                let actual = (0..<7).compactMap { raster.color(at: .init(x: $0, y: 0))?.hex }
                XCTAssertEqual(actual, Array(repeating: expected.hex, count: 6), "\(source.name as String? ?? "") \(effect)")
                XCTAssertNil(raster.color(at: .init(x: 6, y: 0)))
                XCTAssertEqual(raster.palette().map(\.hex), [expected.hex])
            }
        }
    }

    func testOpaquePreviewMustNotInventColorsInTransparentOrMaskedAreas() throws {
        struct OpaqueFilter: PinColorAdapter {
            func preview(_ source: CGImage, settings: PinSampling) throws -> CGImage {
                let context = try CaptureBitmap.context(source.captureSize)
                context.setFillColor(CGColor(srgbRed: 1, green: 0, blue: 0, alpha: 1))
                context.fill(CGRect(origin: .zero, size: source.captureSize))
                return try XCTUnwrap(context.makeImage())
            }
        }
        let source = try fixture()
        let masks = CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 0.5, height: 1)])
        let raster = try OpaqueFilter().raster(source, settings: .init(effect: .gray), markup: masks.encoded())
        XCTAssertNil(raster.color(at: .init(x: 1, y: 0)))
        XCTAssertEqual(raster.color(at: .init(x: 4, y: 0))?.hex, "#FF0000")
        XCTAssertNil(raster.color(at: .init(x: 6, y: 0)))
        XCTAssertTrue(raster.palette(in: CGRect(x: 6, y: 0, width: 1, height: 1)).isEmpty)
    }

    func testUntaggedRGBUsesTheSameSRGBFallbackForDisplayProofAndReading() throws {
        let source = try fixture(space: CGColorSpaceCreateDeviceRGB())
        let data = try CaptureBitmap.png(source)
        let document = CaptureDocument(original: data, composite: data)
        let target = try profile()
        for effect in [PinEffect.original, .proof] {
            let preview = try PinPreview(image: source, document: document, settings: .init(effect: effect, profile: target),
                                         sampling: true, adapter: PinColorSync())
            XCTAssertNil(preview.fallback)
            XCTAssertNil(preview.sourceSpace)
            XCTAssertEqual(preview.display.colorSpace, CaptureBitmap.sRGB)
            XCTAssertEqual(preview.raster?.palette().map(\.hex), ["#3171C0"])
        }
        XCTAssertEqual(source.colorSpace, CGColorSpaceCreateDeviceRGB())
    }

    func testManualAndAutomaticExportsIgnoreAnnotationsHiddenPixelsAndOldMaskedPoints() throws {
        let original = try row([
            255, 0, 0, 255,    0, 255, 0, 80,   0, 0, 255, 128,    0, 0, 255, 1,
            0, 0, 255, 255,    0, 255, 0, 2,    255, 0, 0, 0,      255, 255, 0, 255
        ])
        let marked = try row(Array(repeating: [UInt8(255), 0, 0, 255], count: 8).flatMap { $0 })
        let masks = CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 0.125, height: 1)])
        let doc = try CaptureDocument(original: CaptureBitmap.png(original), composite: CaptureBitmap.png(marked),
                                      markup: masks.encoded())
        let preview = try PinPreview(image: marked, document: doc, settings: .init(), sampling: true,
                                     adapter: PinColorSync())
        XCTAssertEqual(CaptureBitmap.pixel(preview.display, x: 4, yFromTop: 0)?.hex, "#FF0000")
        let raster = try XCTUnwrap(preview.raster)
        let manual = [5, 0, 4, 7, 6, 1].compactMap { raster.color(at: .init(x: $0, y: 0)) }
        let automatic = raster.palette()
        XCTAssertEqual(manual.map(\.hex), ["#00FF00", "#0000FF", "#FFFF00", "#00FF00"])
        XCTAssertEqual(automatic.map(\.hex), ["#0000FF", "#00FF00", "#FFFF00"])
        for colors in [manual, automatic] {
            let png = try CaptureBitmap.image(PinPaletteImage.render(colors, includeHex: true))
            let swatches = colors.indices.compactMap { CaptureBitmap.pixel(png, x: $0 * 160 + 80, yFromTop: 80) }
            XCTAssertEqual(swatches.map(\.hex), colors.map(\.hex))
        }
    }

    func testLabelledAndUnlabelledPalettePNGMatchEveryHEXAcrossRows() throws {
        let colors = (0..<209).map { i in
            CaptureColor(red: (CGFloat(i) + 0.5) / 255, green: 0.63, blue: CGFloat(i % 64) / 63)
        }
        for labelled in [true, false] {
            let data = try PinPaletteImage.render(colors, includeHex: labelled)
            let image = try CaptureBitmap.image(data)
            let results = colors.indices.compactMap {
                CaptureBitmap.pixel(image, x: 40 + $0 % 15 * 80, yFromTop: 40 + $0 / 15 * (labelled ? 112 : 80))?.hex
            }
            XCTAssertEqual(results, colors.map(\.hex))
        }
    }
}
