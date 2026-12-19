import CoreGraphics
import XCTest

@testable import AndThen

// Build the sample buffer independently of window and preview state.
extension PinColorAdapter {
    func raster(_ source: CGImage, settings: PinSampling, markup: Data?) throws -> PinRaster {
        try Task.checkCancellation()
        let masks = try CaptureMarkup.decode(markup).masks(size: source.captureSize)
        let pixels = settings.original ? source : try preview(source, settings: settings)
        return try PinRaster(image: pixels, masks: masks, source: source, preservesAlpha: preservesAlpha)
    }
}

final class PinRasterTests: XCTestCase {
    private let adapter = PinColorSync()
    private let profiles = URL(fileURLWithPath: "/System/Library/ColorSync/Profiles")
    private let red = CaptureColor(red: 1, green: 0, blue: 0)
    private let blue = CaptureColor(red: 0, green: 0, blue: 1)

    private func image(width: Int, height: Int, space: CGColorSpace? = nil, paint: (CGContext) -> Void) throws
        -> CGImage
    {
        let context = try CaptureBitmap.context(CGSize(width: width, height: height), space: space)
        paint(context)
        return try XCTUnwrap(context.makeImage())
    }

    func testPaletteRetainsDominantAndThinStripesRegardlessOfGridPhase() throws {
        let stripe = try image(width: 600, height: 400) { ctx in
            ctx.setFillColor(red.color)
            ctx.fill(CGRect(x: 0, y: 0, width: 600, height: 400))
            ctx.setFillColor(blue.color)
            for column in stride(from: 0, to: 600, by: 3) {
                ctx.fill(CGRect(x: column, y: 0, width: 1, height: 400))
            }
        }
        let raster = try PinRaster(image: stripe, masks: [])
        for start in 0..<3 {
            let area = CGRect(x: start, y: 0, width: 594, height: 400)
            XCTAssertEqual(raster.palette(in: area).map(\.hex), [red.hex, blue.hex])
            XCTAssertEqual(raster.palette(in: area, limit: 1).first?.bytes[0] ?? 0, 170, accuracy: 4)
        }
    }

    func testOneVisiblePixelInsideTransparentCropIsStillRetrievable() throws {
        let sparse = try image(width: 990, height: 667) { ctx in
            ctx.setFillColor(blue.color)
            ctx.fill(CGRect(x: 91, y: 98, width: 1, height: 1))
        }
        let raster = try PinRaster(image: sparse, masks: [])
        XCTAssertEqual(raster.color(at: PinSample(x: 91, y: 568))?.hex, blue.hex)
        XCTAssertEqual(raster.palette(in: CGRect(x: 10, y: 10, width: 960, height: 650)).map(\.hex), [blue.hex])
        XCTAssertTrue(raster.palette(in: CGRect(x: 0, y: 0, width: 400, height: 300)).isEmpty)
    }

    func testInvalidPreviewGeometryCannotMisalignRedactions() throws {
        struct ResizingFilter: PinColorAdapter {
            func preview(_ source: CGImage, settings: PinSampling) throws -> CGImage {
                try XCTUnwrap(source.cropping(to: CGRect(x: 0, y: 0, width: 2, height: 2)))
            }
        }
        let source = try image(width: 4, height: 4) { ctx in
            ctx.setFillColor(blue.color)
            ctx.fill(CGRect(x: 0, y: 0, width: 4, height: 4))
        }
        let markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 1, height: 0.5)]).encoded()
        XCTAssertThrowsError(try ResizingFilter().raster(source, settings: PinSampling(), markup: markup))
        let raw = try ResizingFilter().raster(source, settings: PinSampling(original: true), markup: markup)
        XCTAssertNil(raw.color(at: PinSample(x: 1, y: 0)))
        XCTAssertEqual(raw.color(at: PinSample(x: 1, y: 3))?.hex, blue.hex)
    }

    func testPointSelectionUsesClosestCircleAndPreservesSelectedTie() throws {
        let raster = try PinRaster(image: image(width: 40, height: 20) { _ in }, masks: [])
        let bounds = CGRect(x: -1990, y: -303, width: 40, height: 20)
        let points = [PinSample(x: 5, y: 8), PinSample(x: 12, y: 8)]
        var sampling = PinSampling(points: points, selected: 0)
        let p = raster.point(points[0], in: bounds)
        let hit = try XCTUnwrap(raster.marker(at: p, in: bounds, sampling: sampling))
        XCTAssertEqual(hit.index, 0)
        XCTAssertEqual(hit.offset, .zero)
        sampling.points.append(points[0])
        XCTAssertEqual(raster.marker(at: p, in: bounds, sampling: sampling)?.index, 0)
        sampling.visible = false
        XCTAssertNil(raster.marker(at: p, in: bounds, sampling: sampling))
    }

    func testNarrowBoundsAndDegenerateArea() throws {
        let raster = try PinRaster(
            image: image(width: 4, height: 5) { ctx in
                ctx.setFillColor(red.color)
                ctx.fill(CGRect(x: 0, y: 0, width: 4, height: 5))
            }, masks: [])
        let bounds = CGRect(x: -10, y: -2, width: 0.8, height: 0.6)
        let point = PinSample(x: 3, y: 4)
        XCTAssertEqual(raster.pixel(at: raster.point(point, in: bounds), in: bounds), point)
        XCTAssertTrue(raster.palette(in: CGRect(x: 0.3, y: 0.3, width: 0, height: 0.1)).isEmpty)
        XCTAssertTrue(raster.palette(limit: 0).isEmpty)
        XCTAssertTrue(raster.palette(in: CGRect(x: CGFloat.nan, y: 0, width: 2, height: 2)).isEmpty)
        XCTAssertEqual(
            raster.pixel(at: CGPoint(x: CGFloat.infinity, y: CGFloat.nan), in: bounds), PinSample(x: 3, y: 0))
    }

    func testGrayAndProofRespectAlphaAndSamplingSource() throws {
        let source = try image(width: 3, height: 2) { ctx in
            ctx.setFillColor(CGColor(colorSpace: CaptureBitmap.sRGB, components: [1, 0, 0, 0.5])!)
            ctx.fill(CGRect(x: 0, y: 0, width: 2, height: 2))
        }
        let point = PinSample(x: 0, y: 1)
        let original = try CaptureBitmap.png(source)
        for effect in [PinEffect.gray, .proof] {
            let settings = PinSampling(
                effect: effect, profile: profiles.appendingPathComponent("Generic CMYK Profile.icc"))
            let preview = try adapter.raster(source, settings: settings, markup: nil)
            let pixel = try XCTUnwrap(preview.color(at: point))
            XCTAssertNotEqual(pixel.hex, red.hex)
            if effect == .gray {
                XCTAssertEqual(pixel.bytes[0], pixel.bytes[1], accuracy: 1)
                XCTAssertEqual(pixel.bytes[0], pixel.bytes[2], accuracy: 1)
            }
            XCTAssertNil(preview.color(at: PinSample(x: 2, y: 1)))
            XCTAssertEqual(preview.palette().map(\.hex), [pixel.hex])
            var raw = settings
            raw.original = true
            let raster = try adapter.raster(source, settings: raw, markup: nil)
            XCTAssertEqual(raster.color(at: point)?.hex, red.hex)
            XCTAssertEqual(raster.palette().map(\.hex), [red.hex])
        }
        XCTAssertEqual(try CaptureBitmap.png(source), original)
    }

    func testNonDeviceProfilesAreRejectedAsProofingTargets() throws {
        let source = try image(width: 2, height: 2) { _ in }
        for name in ["Generic Lab Profile.icc", "Generic XYZ Profile.icc"] {
            let target = profiles.appendingPathComponent(name)
            XCTAssertThrowsError(
                try adapter.preview(source, settings: PinSampling(effect: .proof, profile: target)))
        }
    }

    func testProfileListCachesOnlyDiscoveryAndRechecksRemovedTargets() throws {
        let fm = FileManager.default
        let root = fm.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try fm.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? fm.removeItem(at: root) }
        let list = PinProfileList(folders: [root])
        let target = root.appendingPathComponent("纸张.icm")
        try fm.copyItem(at: profiles.appendingPathComponent("Generic CMYK Profile.icc"), to: target)
        try fm.copyItem(
            at: profiles.appendingPathComponent("Generic Lab Profile.icc"),
            to: root.appendingPathComponent("Lab.icc"))
        try Data([0, 1, 2]).write(to: root.appendingPathComponent("坏文件.icc"))
        let now = ContinuousClock.now
        XCTAssertEqual(list.profiles(at: now).map(\.lastPathComponent), ["纸张.icm"])
        let source = try image(width: 4, height: 4) { _ in }
        let settings = PinSampling(effect: .proof, profile: target)
        XCTAssertNoThrow(try adapter.preview(source, settings: settings))
        try fm.removeItem(at: target)
        XCTAssertEqual(list.profiles(at: now.advanced(by: .seconds(1))).count, 1)
        XCTAssertThrowsError(try adapter.preview(source, settings: settings))
        XCTAssertTrue(list.profiles(at: now.advanced(by: .seconds(31))).isEmpty)
    }

    func testDeviceRGBUsesSRGBAsFallbackWithoutChangingSource() throws {
        let device = CGColorSpaceCreateDeviceRGB()
        let source = try image(width: 4, height: 4, space: device) { ctx in
            ctx.setFillColor(CGColor(colorSpace: device, components: [1, 0, 0, 1])!)
            ctx.fill(CGRect(x: 0, y: 0, width: 4, height: 4))
        }
        let raster = try adapter.raster(source, settings: PinSampling(), markup: nil)
        XCTAssertEqual(raster.color(at: PinSample(x: 0, y: 0))?.hex, red.hex)
        XCTAssertEqual(source.colorSpace, device)
    }

    func testChangingProofTargetLeavesOriginalAndOtherPreviewUnchanged() throws {
        let source = try image(width: 8, height: 8) { ctx in
            ctx.setFillColor(red.color)
            ctx.fill(CGRect(x: 0, y: 0, width: 8, height: 8))
        }
        let original = try CaptureBitmap.png(source)
        let first = PinSampling(
            effect: .proof, profile: profiles.appendingPathComponent("Generic CMYK Profile.icc"))
        let second = PinSampling(effect: .proof, profile: profiles.appendingPathComponent("sRGB Profile.icc"))
        let printRaster = try adapter.raster(source, settings: first, markup: nil)
        let ink = printRaster.palette()
        XCTAssertEqual(ink.count, 1)
        let displayRaster = try adapter.raster(source, settings: second, markup: nil)
        XCTAssertNotEqual(ink, displayRaster.palette())
        XCTAssertEqual(ink, printRaster.palette())
        XCTAssertEqual(try CaptureBitmap.png(source), original)
    }

    func testWideGamutPixelsConvertToSRGBBeforeSamplingAndExport() throws {
        let p3 = try XCTUnwrap(CGColorSpace(name: CGColorSpace.displayP3))
        let source = try image(width: 32, height: 18, space: p3) { ctx in
            ctx.setFillColor(CGColor(colorSpace: p3, components: [0.78, 0.33, 0.29, 1])!)
            ctx.fill(CGRect(x: 0, y: 0, width: 32, height: 18))
        }
        let raster = try adapter.raster(source, settings: PinSampling(), markup: nil)
        let sample = try XCTUnwrap(raster.color(at: PinSample(x: 0, y: 0)))
        XCTAssertEqual(sample.hex, CaptureBitmap.pixel(source, x: 0, yFromTop: 0)?.hex)
        XCTAssertNotEqual(sample.bytes, [199, 84, 74])
        XCTAssertEqual(raster.palette().map(\.hex), [sample.hex])
        let rendered = try PinPaletteImage.render(raster.palette(), includeHex: false)
        let exported = try CaptureBitmap.image(rendered)
        XCTAssertEqual(CaptureBitmap.pixel(exported, x: 8, yFromTop: 8)?.hex, sample.hex)
        XCTAssertEqual(source.colorSpace?.name as String?, CGColorSpace.displayP3 as String)
    }

    func testLargePaletteRepeatabilityAndCost() throws {
        let ctx = try CaptureBitmap.context(CGSize(width: 3840, height: 2160))
        let data = try XCTUnwrap(ctx.data).assumingMemoryBound(to: UInt32.self)
        var value: UInt32 = 1875
        for y in 0..<2160 {
            for x in 0..<3840 {
                value = value &* 1_664_525 &+ 1_013_904_223
                data[y * ctx.bytesPerRow / 4 + x] = (value >> 8) | 0xff00_0000
            }
        }
        let raster = try PinRaster(image: XCTUnwrap(ctx.makeImage()), masks: [])
        let start = ContinuousClock.now
        let colors = raster.palette().map(\.hex)
        print("PinRaster 3840x2160 palette", start.duration(to: .now))
        XCTAssertEqual(colors.count, 6)
        XCTAssertEqual(colors, raster.palette().map(\.hex))
    }
}
