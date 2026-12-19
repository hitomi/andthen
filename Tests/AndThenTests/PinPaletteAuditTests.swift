import CoreGraphics
import XCTest

@testable import AndThen

final class PinPaletteAuditTests: XCTestCase {
    func testFlatImageCountsNarrowLeadAndSmallAccentBeforeAndAfterMasking() throws {
        let context = try CaptureBitmap.context(CGSize(width: 512, height: 512))
        context.setFillColor(red: 0, green: 0, blue: 1, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: 512, height: 512))
        context.setFillColor(red: 1, green: 0, blue: 0, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: 512, height: 256))
        context.fill(CGRect(x: 0, y: 256, width: 1, height: 1))
        let accent = CGRect(x: 1, y: 511, width: 1, height: 1)
        context.setFillColor(red: 0, green: 1, blue: 0, alpha: 1)
        context.fill(accent)
        let image = try XCTUnwrap(context.makeImage())
        let raster = try PinRaster(image: image, masks: [])
        XCTAssertEqual(raster.palette().map(\.hex), ["#FF0000", "#0000FF", "#00FF00"])
        let masked = try PinRaster(image: image, masks: [accent])
        XCTAssertEqual(masked.palette().map(\.hex), ["#FF0000", "#0000FF"])
    }

    func testNeighboringSwatchesAreNotCollapsedByOneExtraColor() throws {
        let context = try CaptureBitmap.context(CGSize(width: 7, height: 1))
        for x in 0..<7 {
            context.setFillColor(red: CGFloat(x % 3) * 4 / 255, green: CGFloat(x / 3) * 4 / 255, blue: 0, alpha: 1)
            context.fill(CGRect(x: x, y: 0, width: 1, height: 1))
        }
        let raster = try PinRaster(image: XCTUnwrap(context.makeImage()), masks: [])
        let swatches = raster.palette().map(\.hex)
        XCTAssertEqual(Set(swatches).count, 6)
        XCTAssertEqual(swatches, raster.palette().map(\.hex))
    }

    func testLargeCropPaletteMatchesSelectedPixelsAcrossEffectsAndPNG() throws {
        let context = try CaptureBitmap.context(CGSize(width: 3840, height: 2160))
        context.setFillColor(red: 1, green: 0, blue: 0, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: 3840, height: 2160))
        context.setFillColor(red: 0, green: 0, blue: 1, alpha: 1)
        context.fill(CGRect(x: 1693, y: 0, width: 2147, height: 2160))
        let source = try XCTUnwrap(context.makeImage())
        let target = URL(fileURLWithPath: "/System/Library/ColorSync/Profiles/Generic CMYK Profile.icc")
        for effect in [PinEffect.original, .gray, .proof] {
            let settings = PinSampling(effect: effect, profile: target)
            let raster = try PinColorSync().raster(source, settings: settings, markup: nil)
            let red = try XCTUnwrap(raster.color(at: .init(x: 100, y: 3)))
            let blue = try XCTUnwrap(raster.color(at: .init(x: 1700, y: 3)))
            let start = ContinuousClock.now
            let palette = raster.palette(in: CGRect(x: 100, y: 3, width: 3185, height: 2150))
            print("PinRaster 4K crop palette", effect, start.duration(to: .now))
            XCTAssertEqual(palette.map(\.hex), [red.hex, blue.hex])
            XCTAssertEqual(raster.palette().map(\.hex), [blue.hex, red.hex])
            let png = try CaptureBitmap.image(PinPaletteImage.render(palette, includeHex: false))
            XCTAssertEqual(CaptureBitmap.pixel(png, x: 8, yFromTop: 8)?.hex, red.hex)
            XCTAssertEqual(CaptureBitmap.pixel(png, x: png.width - 8, yFromTop: 8)?.hex, blue.hex)
        }
    }

    func testSparseGradientFallsBackToAllVisiblePixels() throws {
        let context = try CaptureBitmap.context(CGSize(width: 1024, height: 1024))
        for x in 0..<256 {
            context.setFillColor(red: CGFloat(x) / 255, green: 0, blue: 1, alpha: 1)
            context.fill(CGRect(x: x, y: 0, width: 1, height: 1))
        }
        let mask = CGRect(x: 128, y: 0, width: 128, height: 1)
        let raster = try PinRaster(image: XCTUnwrap(context.makeImage()), masks: [mask])
        let sparse = raster.palette(limit: 1)
        let strip = raster.palette(in: CGRect(x: 0, y: 1023, width: 256, height: 1), limit: 1)
        XCTAssertEqual(sparse.map(\.hex), strip.map(\.hex))
        let sample = try XCTUnwrap(sparse.first)
        XCTAssertEqual(sample.bytes[0], 64, accuracy: 1)
        XCTAssertEqual(sample.bytes[2], 255)
    }
}
