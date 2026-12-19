import CoreGraphics
import XCTest

@testable import AndThen

final class PinColorFidelityTests: XCTestCase {
    private let printProfile = URL(fileURLWithPath: "/System/Library/ColorSync/Profiles/Generic CMYK Profile.icc")

    private func rgba(_ bytes: [UInt8], width: Int) throws -> CGImage {
        try XCTUnwrap(
            CGImage(
                width: width, height: bytes.count / (4 * width), bitsPerComponent: 8,
                bitsPerPixel: 32, bytesPerRow: width * 4, space: CaptureBitmap.sRGB,
                bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue),
                provider: XCTUnwrap(CGDataProvider(data: Data(bytes) as CFData)),
                decode: nil, shouldInterpolate: false, intent: .defaultIntent))
    }

    func testOpacityGradientKeepsFlatArtworkCountsAndTinyAccentThroughProofing() throws {
        let width = 512
        var pixels = [UInt8](repeating: 0, count: width * width * 4)
        // A logo with two flat inks and a small accent, faded by a diagonal
        // alpha mask. Neither ink changes its actual RGB across the fade.
        for y in 0..<width {
            for x in 0..<width {
                let i = (y * width + x) * 4
                pixels[i + (x < width / 2 ? 0 : 2)] = 255
                pixels[i + 3] = UInt8((x + y) % 255 + 1)
            }
        }
        // Replace one red with green and one blue with red. Red wins by one.
        pixels[0] = 0
        pixels[1] = 255
        let boundary = 4 * (width + width / 2)
        pixels[boundary] = 255
        pixels[boundary + 2] = 0
        let data = try CaptureBitmap.png(rgba(pixels, width: width))
        let source = try CaptureBitmap.image(data)
        let doc = CaptureDocument(original: data, composite: data)
        for effect in [PinEffect.original, .gray, .proof] {
            let settings = PinSampling(effect: effect, profile: printProfile)
            let view = try PinPreview(
                image: source, document: doc, settings: settings,
                sampling: true, adapter: PinColorSync())
            XCTAssertNil(view.fallback)
            let raster = try XCTUnwrap(view.raster)
            let expected = try [128, 384, 0].map { x in
                try XCTUnwrap(raster.color(at: PinSample(x: x, y: 0))).hex
            }
            XCTAssertEqual(Set(expected).count, 3)
            let colors = raster.palette()
            XCTAssertEqual(colors.map(\.hex), expected, "\(effect)")
            let png = try CaptureBitmap.image(PinPaletteImage.render(colors, includeHex: false))
            let swatches = expected.indices.map { i in
                CaptureBitmap.pixel(png, x: (2 * i + 1) * png.width / 6, yFromTop: png.height / 2)?.hex
            }
            XCTAssertEqual(swatches.compactMap { $0 }, expected)
        }
    }

    func testFourFlatDitheredSwatchesDoNotOccupySixPaletteSlots() throws {
        let bytes = [20, 20, 21, 20, 21, 20, 70, 71, 70, 71, 70, 140, 141, 140, 211, 210, 210]
            .flatMap { gray -> [UInt8] in
                let value = UInt8(gray)
                return [value, value, value, 255]
            }
        let raster = try PinRaster(image: rgba(bytes, width: bytes.count / 4), masks: [])
        XCTAssertEqual(raster.palette().map(\.hex), ["#141414", "#464646", "#8C8C8C", "#D2D2D2"])
    }

    func testHiddenRGBDoesNotAlterVisibleFlatSwatchOrdering() throws {
        let side = 512
        var data = [UInt8](repeating: 0, count: side * side * 4)
        for y in 0..<side {
            for x in 0..<side {
                let i = 4 * (y * side + x)
                if y < side / 2 {
                    data[i] = UInt8(truncatingIfNeeded: x)
                    data[i + 1] = UInt8(truncatingIfNeeded: y)
                } else {
                    data[i + 2] = 255
                    data[i + 3] = 255
                }
            }
        }
        let accent = 4 * (side / 2 * side)
        data[accent] = 255
        let image = try rgba(data, width: side)
        let raster = try PinRaster(image: image, masks: [])
        XCTAssertNil(raster.color(at: PinSample(x: 35, y: 21)))
        XCTAssertEqual(raster.palette().map(\.hex), ["#0000FF", "#FF00FF"])
        let mask = CGRect(x: 0, y: side / 2 - 1, width: 1, height: 1)
        XCTAssertEqual(try PinRaster(image: image, masks: [mask]).palette().map(\.hex), ["#0000FF"])
    }

    func testIndexedPNGMatchesEquivalentRGBSamplesAcrossEffects() throws {
        let rgb: [UInt8] = [49, 113, 192, 181, 98, 81]
        let indexed = try XCTUnwrap(CGColorSpace(indexedBaseSpace: CaptureBitmap.sRGB, last: 1, colorTable: rgb))
        let source = try XCTUnwrap(
            CGImage(
                width: 4, height: 1, bitsPerComponent: 8, bitsPerPixel: 8, bytesPerRow: 4,
                space: indexed, bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.none.rawValue),
                provider: XCTUnwrap(CGDataProvider(data: Data([0, 1, 0, 1]) as CFData)),
                decode: nil, shouldInterpolate: false, intent: .defaultIntent))
        let png = try CaptureBitmap.png(source)
        let input = try CaptureBitmap.image(png)
        let reference = try rgba(
            [49, 113, 192, 255, 181, 98, 81, 255, 49, 113, 192, 255, 181, 98, 81, 255], width: 4)
        for effect in [PinEffect.original, .gray, .proof] {
            let settings = PinSampling(effect: effect, profile: printProfile)
            let actual = try PinColorSync().raster(input, settings: settings, markup: nil)
            let expected = try PinColorSync().raster(reference, settings: settings, markup: nil)
            for x in 0..<4 {
                let p = PinSample(x: x, y: 0)
                XCTAssertEqual(actual.color(at: p)?.hex, expected.color(at: p)?.hex, "\(effect)")
            }
            XCTAssertEqual(actual.palette().map(\.hex), expected.palette().map(\.hex))
        }
    }
}
