import CoreGraphics
import XCTest
@testable import AndThen

final class PinProofReferenceTests: XCTestCase {
    // Display P3 primaries, neutral steps and a mix of warm and cool swatches.
    private let codes: [UInt32] = [
        0xffffff, 0xcccccc, 0x999999, 0x666666, 0x333333, 0x000000,
        0xff0000, 0x00ff00, 0x0000ff, 0x00ffff, 0xff00ff, 0xffff00,
        0xfbb473, 0x396f8f, 0xabced2, 0x40342e, 0xe3ae56, 0x31536d,
        0x6e3566, 0x507e45, 0x4482bd, 0xf1e4cb, 0xc56039, 0x120a28,
    ]
    private let profiles = URL(fileURLWithPath: "/System/Library/ColorSync/Profiles")

    private func components(_ value: UInt32) -> [UInt8] {
        [16, 8, 0].map { UInt8(truncatingIfNeeded: value >> $0) }
    }

    private func chart() throws -> Data {
        let bytes = codes.flatMap(components)
        let image = try XCTUnwrap(CGImage(width: 6, height: 4, bitsPerComponent: 8, bitsPerPixel: 24,
            bytesPerRow: 18, space: XCTUnwrap(CGColorSpace(name: CGColorSpace.displayP3)),
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.none.rawValue),
            provider: XCTUnwrap(CGDataProvider(data: Data(bytes) as CFData)), decode: nil,
            shouldInterpolate: false, intent: .relativeColorimetric))
        return try CaptureBitmap.png(image)
    }

    private func convert(_ file: URL, profile: URL, intent: String, into output: URL) throws {
        let task = Process()
        task.executableURL = URL(fileURLWithPath: "/usr/bin/sips")
        task.arguments = ["--matchToWithIntent", profile.path, intent, "--setProperty", "format", "tiff",
                          file.path, "--out", output.path]
        task.standardOutput = FileHandle.nullDevice
        try task.run()
        task.waitUntilExit()
        XCTAssertEqual(task.terminationStatus, 0)
    }

    // Compare the single-pass image transform to two separate per-colour
    // conversions. The second must use absolute intent to simulate paper white.
    func testProofMatchesExplicitPaperWhiteAndDeviceConversion() throws {
        let data = try chart()
        let document = CaptureDocument(original: data, composite: data)
        let image = try CaptureBitmap.image(data)
        let p3 = try XCTUnwrap(CGColorSpace(name: CGColorSpace.displayP3))
        XCTAssertEqual(image.colorSpace?.name as String?, CGColorSpace.displayP3 as String)
        for name in ["Generic CMYK Profile", "AdobeRGB1998", "Generic Gray Gamma 2.2 Profile"] {
            let profile = profiles.appendingPathComponent(name + ".icc")
            let target = try XCTUnwrap(CGColorSpace(iccData: Data(contentsOf: profile) as CFData))
            let settings = PinSampling(effect: .proof, profile: profile)
            let preview = try PinPreview(image: image, document: document, settings: settings,
                                         sampling: true, adapter: PinColorSync())
            XCTAssertNil(preview.fallback)
            let samples = try XCTUnwrap(preview.raster)
            let display = try PinRaster(image: preview.display, masks: [])
            var deltas = [Int]()
            for (index, code) in codes.enumerated() {
                let position = PinSample(x: index % 6, y: index / 6)
                let source = try XCTUnwrap(CGColor(colorSpace: p3, components: components(code).map { CGFloat($0) / 255 } + [1]))
                let device = try XCTUnwrap(source.converted(to: target, intent: .relativeColorimetric, options: nil))
                let result = try XCTUnwrap(device.converted(to: CaptureBitmap.sRGB, intent: .absoluteColorimetric, options: nil))
                let expected = try XCTUnwrap(result.components).prefix(3).map { Int(($0 * 255).rounded()) }
                let actual = try XCTUnwrap(samples.color(at: position))
                XCTAssertEqual(display.color(at: position), actual)
                if target.model == .cmyk && code == 0xffffff {
                    let relative = try XCTUnwrap(device.converted(to: CaptureBitmap.sRGB, intent: .relativeColorimetric, options: nil))
                    XCTAssertNotEqual(result.components, relative.components)
                }
                deltas += zip(expected, actual.bytes).map { abs($0 - $1) }
            }
            let largest = try XCTUnwrap(deltas.max())
            print("ICC reference [\(name)] max=\(largest) sum=\(deltas.reduce(0, +)) count=\(deltas.count)")
            XCTAssertEqual(deltas.count, 72)
            XCTAssertLessThanOrEqual(largest, 2, name)
        }
    }

    // On the tested OS, sips returns the same CMYK white for relative
    // and absolute intent. Compare the device separation before that step.
    func testDeviceValuesAgainstSystemTIFFConversion() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? FileManager.default.removeItem(at: root) }
        let source = root.appendingPathComponent("P3.png")
        let data = try chart()
        try data.write(to: source)
        let image = try CaptureBitmap.image(data)
        for name in ["Generic CMYK Profile", "AdobeRGB1998", "Generic Gray Gamma 2.2 Profile"] {
            let profile = profiles.appendingPathComponent(name + ".icc")
            let device = root.appendingPathComponent(name + ".tiff")
            let result = root.appendingPathComponent(name + "-reference.tiff")
            try convert(source, profile: profile, intent: "relative", into: device)
            let settings = PinSampling(effect: .proof, profile: profile)
            let proof = try PinColorSync().raster(image, settings: settings, markup: nil)
            let reference: (PinSample) throws -> [Int]
            if name == "Generic CMYK Profile" {
                let deviceImage = try CaptureBitmap.image(Data(contentsOf: device))
                let space = try XCTUnwrap(deviceImage.colorSpace)
                let raw = try XCTUnwrap(deviceImage.dataProvider?.data) as Data
                let stride = deviceImage.bytesPerRow
                guard space.model == .cmyk, deviceImage.width == 6, deviceImage.height == 4,
                      deviceImage.bitsPerPixel == 32, deviceImage.bitsPerComponent == 8,
                      stride >= 24, raw.count >= 3 * stride + 24 else {
                    return XCTFail("系统转换结果不是预期的 6 × 4 CMYK 色卡")
                }
                reference = { position in
                    let offset = position.y * stride + position.x * 4
                    let values = raw[offset..<(offset + 4)].map { CGFloat($0) / 255 } + [1]
                    let patch = try XCTUnwrap(CGColor(colorSpace: space, components: values))
                    let rgb = try XCTUnwrap(patch.converted(to: CaptureBitmap.sRGB, intent: .absoluteColorimetric, options: nil))
                    return try XCTUnwrap(rgb.components).prefix(3).map { Int(($0 * 255).rounded()) }
                }
            } else {
                try convert(device, profile: profiles.appendingPathComponent("sRGB Profile.icc"),
                            intent: "absolute", into: result)
                let raster = try PinRaster(image: CaptureBitmap.image(Data(contentsOf: result)), masks: [])
                reference = { try XCTUnwrap(raster.color(at: $0)).bytes }
            }
            var deltas = [Int]()
            for index in codes.indices {
                let position = PinSample(x: index % 6, y: index / 6)
                let expected = try reference(position)
                let actual = try XCTUnwrap(proof.color(at: position))
                deltas += zip(expected, actual.bytes).map { abs($0 - $1) }
            }
            let largest = try XCTUnwrap(deltas.max())
            print("ICC TIFF [\(name)] max=\(largest) sum=\(deltas.reduce(0, +)) count=\(deltas.count)")
            XCTAssertEqual(deltas.count, 72)
            XCTAssertLessThanOrEqual(largest, 2, name)
        }
    }
}
