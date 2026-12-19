import CoreGraphics
import ImageIO
import XCTest
@testable import AndThen

final class PinProfileInputTests: XCTestCase {
    private let printer = URL(fileURLWithPath: "/System/Library/ColorSync/Profiles/Generic CMYK Profile.icc")

    private func makeImage(_ data: [UInt8], space: CGColorSpace, width: Int) throws -> CGImage {
        try XCTUnwrap(CGImage(width: width, height: 1, bitsPerComponent: 8, bitsPerPixel: data.count * 8 / width,
                              bytesPerRow: data.count, space: space,
                              bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.none.rawValue),
                              provider: XCTUnwrap(CGDataProvider(data: Data(data) as CFData)),
                              decode: nil, shouldInterpolate: false, intent: .relativeColorimetric))
    }

    private func verify(_ source: CGImage, colors: [[UInt8]], in space: CGColorSpace, target: URL) throws {
        let profile = try XCTUnwrap(CGColorSpace(iccData: Data(contentsOf: target) as CFData))
        let settings = PinSampling(effect: .proof, profile: target)
        let preview = try PinPreview(image: source, document: CaptureDocument(original: Data(), composite: Data()),
                                     settings: settings, sampling: true, adapter: PinColorSync())
        XCTAssertNil(preview.fallback)
        XCTAssertEqual(preview.sourceSpace, space)
        let samples = try XCTUnwrap(preview.raster)
        let display = try PinRaster(image: preview.display, masks: [])
        var errors = [Int]()
        for (index, patch) in colors.enumerated() {
            let color = try XCTUnwrap(CGColor(colorSpace: space, components: patch.map { CGFloat($0) / 255 } + [1]))
            let output = try XCTUnwrap(color.converted(to: profile, intent: .relativeColorimetric, options: nil))
            let paper = try XCTUnwrap(output.converted(to: CaptureBitmap.sRGB, intent: .absoluteColorimetric, options: nil))
            let expected = try XCTUnwrap(paper.components).prefix(3).map { Int(($0 * 255).rounded()) }
            let actual = try XCTUnwrap(samples.color(at: PinSample(x: index, y: 0)))
            XCTAssertEqual(actual, display.color(at: PinSample(x: index, y: 0)))
            errors += zip(expected, actual.bytes).map { abs($0 - $1) }
        }
        XCTAssertEqual(errors.count, colors.count * 3)
        XCTAssertLessThanOrEqual(try XCTUnwrap(errors.max()), 2, target.lastPathComponent)
    }

    func testWideGamutIndexedImageMatchesDirectColorProof() throws {
        let space = try XCTUnwrap(CGColorSpace(name: CGColorSpace.displayP3))
        let colors: [[UInt8]] = [[0, 255, 0], [255, 0, 0], [255, 122, 0], [255, 0, 255], [0, 255, 255], [119, 29, 233]]
        let indexed = try XCTUnwrap(CGColorSpace(indexedBaseSpace: space, last: colors.count - 1, colorTable: colors.flatMap { $0 }))
        let image = try makeImage(colors.indices.map { UInt8($0) }, space: indexed, width: colors.count)
        try verify(image, colors: colors, in: space, target: printer)
    }

    func testCMYKPrintSourceMatchesDirectColorProof() throws {
        let space = try XCTUnwrap(CGColorSpace(iccData: Data(contentsOf: printer) as CFData))
        let colors: [[UInt8]] = [[255, 0, 0, 0], [0, 255, 0, 0], [0, 0, 255, 0], [255, 0, 255, 0],
                                 [0, 255, 255, 0], [0, 0, 0, 255], [255, 123, 0, 16], [0, 0, 0, 0]]
        let image = try makeImage(colors.flatMap { $0 }, space: space, width: colors.count)
        let data = NSMutableData()
        let destination = try XCTUnwrap(CGImageDestinationCreateWithData(data, "public.tiff" as CFString, 1, nil))
        CGImageDestinationAddImage(destination, image, nil)
        XCTAssertTrue(CGImageDestinationFinalize(destination))
        let decoded = try CaptureBitmap.image(data as Data)
        try verify(decoded, colors: colors, in: space, target: printer)
        for name in ["AdobeRGB1998.icc", "Generic Gray Gamma 2.2 Profile.icc"] {
            try verify(decoded, colors: colors, in: space, target: printer.deletingLastPathComponent().appendingPathComponent(name))
        }
    }
}
