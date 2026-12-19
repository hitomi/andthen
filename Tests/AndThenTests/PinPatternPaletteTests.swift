import CoreGraphics
import XCTest

@testable import AndThen

final class PinPatternPaletteTests: XCTestCase {
    // Same artwork, once as two solid halves and once as a woven pattern.
    // Blue leads by one pixel. Green occurs only once, in the top row.
    private func artwork(woven: Bool, width: Int = 512, height: Int = 512) throws -> CGImage {
        var data = Data(count: width * height * 4)
        data.withUnsafeMutableBytes { bytes in
            let pixels = bytes.bindMemory(to: UInt32.self)
            for y in 0..<height {
                let alpha = UInt32(1 + y % 255) << 24
                for x in 0..<width {
                    let red = woven ? (x + y) % 2 == 0 : y < height / 2
                    pixels[y * width + x] = (alpha | (red ? 0xff : 0xff0000)).littleEndian
                }
            }
            pixels[0] = UInt32(0xff00ff00).littleEndian
        }
        return try XCTUnwrap(CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32,
            bytesPerRow: width * 4, space: CaptureBitmap.sRGB,
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue),
            provider: XCTUnwrap(CGDataProvider(data: data as CFData)), decode: nil,
            shouldInterpolate: false, intent: .defaultIntent))
    }

    func testOnePixelAccentAndMajorityAreIndependentOfPatternAndOpacity() throws {
        for woven in [false, true] {
            let image = try artwork(woven: woven)
            let raster = try PinRaster(image: image, masks: [])
            let expected = ["#0000FF", "#FF0000", "#00FF00"]
            XCTAssertEqual(raster.palette().map(\.hex), expected)
            XCTAssertEqual(raster.palette(in: CGRect(x: 0, y: 0, width: 390, height: 512)).map(\.hex), expected)
            let masked = try PinRaster(image: image, masks: [CGRect(x: 0, y: 511, width: 1, height: 1)])
            XCTAssertEqual(masked.palette().map(\.hex), Array(expected.prefix(2)))
        }
    }

    func testPatternedPaletteAtScreenResolutionAndExport() throws {
        let image = try artwork(woven: true, width: 3840, height: 2160)
        let raster = try PinRaster(image: image, masks: [])
        let start = ContinuousClock.now
        let colors = raster.palette()
        print("4K pattern palette", start.duration(to: .now))
        let png = try CaptureBitmap.image(PinPaletteImage.render(colors, includeHex: false))
        let swatches = (0..<3).map { CaptureBitmap.pixel(png, x: (2 * $0 + 1) * png.width / 6, yFromTop: 8)?.hex }
        XCTAssertEqual(swatches, ["#0000FF", "#FF0000", "#00FF00"])
    }

    func testColorsSharingACounterKeepTheirExactWeights() throws {
        let ctx = try CaptureBitmap.context(CGSize(width: 259, height: 128))
        // RGB 0 and 233 use the same slot in the run cache. Repeated
        // evictions must retain the extra black stripe and every red one.
        ctx.setFillColor(CaptureColor(red: 0, green: 0, blue: 0).color)
        ctx.fill(CGRect(x: 0, y: 0, width: 259, height: 128))
        ctx.setFillColor(CaptureColor(red: 233.0 / 255, green: 0, blue: 0).color)
        for x in stride(from: 1, to: 259, by: 2) {
            ctx.fill(CGRect(x: x, y: 0, width: 1, height: 128))
        }
        let raster = try PinRaster(image: XCTUnwrap(ctx.makeImage()), masks: [])
        XCTAssertEqual(raster.palette().map(\.hex), ["#000000", "#E90000"])
        let crop = CGRect(x: 1, y: 0, width: 257, height: 128)
        XCTAssertEqual(raster.palette(in: crop).map(\.hex), ["#E90000", "#000000"])
        XCTAssertEqual(raster.palette(limit: 1).first?.bytes[0], 116)
    }
}
