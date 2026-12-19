import CoreGraphics
import XCTest

@testable import AndThen

final class PinRasterPrecisionTests: XCTestCase {
    private let profiles = URL(fileURLWithPath: "/System/Library/ColorSync/Profiles")

    private func row16(_ coverages: [UInt16]) throws -> CGImage {
        let words: [UInt16] = coverages.flatMap { [49 * 257, 113 * 257, 192 * 257, $0] }
        return try rgba16(words, width: coverages.count)
    }

    private func rgba16(_ words: [UInt16], width: Int) throws -> CGImage {
        let bytes = words.withUnsafeBytes { Data($0) }
        let flags = CGBitmapInfo.byteOrder16Little.rawValue | CGImageAlphaInfo.last.rawValue
        return try XCTUnwrap(CGImage(
            width: width, height: words.count / (width * 4), bitsPerComponent: 16, bitsPerPixel: 64, bytesPerRow: width * 8,
            space: CaptureBitmap.sRGB, bitmapInfo: CGBitmapInfo(rawValue: flags),
            provider: XCTUnwrap(CGDataProvider(data: bytes as CFData)), decode: nil, shouldInterpolate: false,
            intent: .defaultIntent))
    }

    func testSparseSixteenBitStripsAlignWithBottomLeftMasks() throws {
        let width = 1024, height = 980
        var words = [UInt16](repeating: 0, count: width * height * 4)
        for y in [0, 975, 976, 979] {
            let index = (y * width + 5) * 4
            words[index] = .max
            words[index + 3] = 1
        }
        let image = try rgba16(words, width: width)
        let raster = try PinRaster(image: image, masks: [CGRect(x: 5, y: 3, width: 1, height: 1)])
        let visible = (0..<height).filter { raster.color(at: PinSample(x: 5, y: $0)) != nil }
        XCTAssertEqual(visible, [0, 975, 979])
        XCTAssertEqual(raster.palette().map(\.hex), ["#FF0000"])
    }

    func testSixteenBitCoverageSurvivesPointAndPaletteAcrossEffectsButNotMasks() throws {
        let png = try CaptureBitmap.png(row16([65535, 129, 128, 1, 0, 1, 65535, 0]))
        let source = try CaptureBitmap.image(png)
        XCTAssertEqual(source.bitsPerComponent, 16)
        let masks = try CaptureMarkup(sealedMasks: [CGRect(x: 0.625, y: 0, width: 0.25, height: 1)]).encoded()
        let doc = CaptureDocument(original: png, composite: png, markup: masks)
        for effect in [PinEffect.original, .gray, .proof] {
            let settings = PinSampling(effect: effect, profile: profiles.appendingPathComponent("Generic CMYK Profile.icc"))
            let preview = try PinPreview(image: source, document: doc, settings: settings, sampling: true,
                                         adapter: PinColorSync())
            XCTAssertNil(preview.fallback)
            let raster = try XCTUnwrap(preview.raster)
            let reference = try XCTUnwrap(raster.color(at: .init(x: 0, y: 0))).hex
            let valid = (0..<8).filter { raster.color(at: .init(x: $0, y: 0))?.hex == reference }
            XCTAssertEqual(valid, [0, 1, 2, 3], "\(effect)")
            XCTAssertEqual(raster.palette(in: CGRect(x: 2, y: 0, width: 2, height: 1)).map(\.hex), [reference])
            XCTAssertTrue(raster.palette(in: CGRect(x: 4, y: 0, width: 4, height: 1)).isEmpty)
        }
    }

    func testExactNeighboringSwatchesRetainTheirValuesAndOrder() throws {
        for scale in [1, 100] {
            let size = CGSize(width: 6 * scale, height: scale)
            let context = try CaptureBitmap.context(size)
            for (index, byte) in [50, 53, 50, 56, 53, 50].enumerated() {
                let value = CGFloat(byte) / 255
                context.setFillColor(red: value, green: value, blue: value, alpha: 1)
                context.fill(CGRect(x: index * scale, y: 0, width: scale, height: scale))
            }
            let raster = try PinRaster(image: XCTUnwrap(context.makeImage()), masks: [])
            XCTAssertEqual(raster.palette().map(\.hex), ["#323232", "#353535", "#383838"])
            XCTAssertEqual(raster.palette(limit: 1).first?.hex, "#343434")
        }
    }

    func testOneLevelDitherDoesNotDisplaceOtherSwatches() throws {
        let context = try CaptureBitmap.context(CGSize(width: 7, height: 1))
        for (x, byte) in [50, 51, 54, 50, 54, 51, 54].enumerated() {
            let value = CGFloat(byte) / 255
            context.setFillColor(red: value, green: value, blue: value, alpha: 1)
            context.fill(CGRect(x: x, y: 0, width: 1, height: 1))
        }
        let raster = try PinRaster(image: XCTUnwrap(context.makeImage()), masks: [])
        XCTAssertEqual(raster.palette().map(\.hex), ["#323232", "#363636"])
    }

    func testFailedProofRestoresTheSameSRGBFallbackAsExplicitOriginal() throws {
        let context = try CaptureBitmap.context(CGSize(width: 2, height: 1), space: CGColorSpaceCreateDeviceRGB())
        context.setFillColor(red: 0.16, green: 0.31, blue: 0.53, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: 2, height: 1))
        let image = try XCTUnwrap(context.makeImage())
        let data = try CaptureBitmap.png(image)
        let doc = CaptureDocument(original: data, composite: data)
        let wrongTarget = profiles.appendingPathComponent("Generic Lab Profile.icc")
        let proof = try PinPreview(image: image, document: doc, settings: .init(effect: .proof, profile: wrongTarget),
                                   sampling: true, adapter: PinColorSync())
        XCTAssertNotNil(proof.fallback)
        XCTAssertNil(proof.sourceSpace)
        XCTAssertEqual(proof.display.colorSpace, CaptureBitmap.sRGB)
        XCTAssertEqual(image.colorSpace, CGColorSpaceCreateDeviceRGB())
        let original = try PinPreview(image: image, document: doc, settings: .init(), sampling: true, adapter: PinColorSync())
        XCTAssertEqual(proof.raster?.palette(), original.raster?.palette())
    }
}
