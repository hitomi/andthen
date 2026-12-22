import AndThenVision
import CAndThenDesktop
import CoreImage
import CoreText
import XCTest

final class VisionDeviceTests: XCTestCase {
    private let device = VisionDevice.ports

    private final class Observations {
        var admitted = false
        var bounds: [ATRect] = []
        var text: [String] = []
        var errors: [String] = []
        var success = false
    }

    // Exercise the same C callbacks as Rust. The rejection must happen
    // before the reader sends text or error-corrected descriptor bytes.
    private func perform(
        _ request: UnsafeMutableRawPointer, pixels: [UInt8], side: Int, admit: Bool
    ) -> Observations {
        let result = Observations()
        result.admitted = admit
        let owner = Unmanaged.passUnretained(result).toOpaque()
        result.success = pixels.withUnsafeBufferPointer { bytes in
            device.perform!(
                request, AndThenMediaBytes(bytes: bytes.baseAddress, length: bytes.count),
                UInt32(side), UInt32(side), owner,
                { raw, bounds in
                    let sink = Unmanaged<Observations>.fromOpaque(raw!).takeUnretainedValue()
                    sink.bounds.append(bounds)
                    return sink.admitted
                },
                { raw, hit in
                    let sink = Unmanaged<Observations>.fromOpaque(raw!).takeUnretainedValue()
                    let text = UnsafeBufferPointer(start: hit.text.bytes, count: hit.text.length)
                    sink.text.append(String(decoding: text, as: UTF8.self))
                },
                { raw, error in
                    let sink = Unmanaged<Observations>.fromOpaque(raw!).takeUnretainedValue()
                    let message = UnsafeBufferPointer(start: error.bytes, count: error.length)
                    sink.errors.append(String(decoding: message, as: UTF8.self))
                })
        }
        return result
    }

    @MainActor private func verify(text: Bool, pixels: [UInt8], side: Int, expected: String) throws {
        let request = try XCTUnwrap(device.create!(text))
        defer { device.release!(request) }
        let denied = perform(request, pixels: pixels, side: side, admit: false)
        XCTAssertTrue(denied.success, denied.errors.joined())
        XCTAssertFalse(denied.bounds.isEmpty)
        XCTAssertEqual(denied.text, [])
        let accepted = perform(request, pixels: pixels, side: side, admit: true)
        XCTAssertTrue(accepted.success, accepted.errors.joined())
        XCTAssertEqual(accepted.text, [expected])
        device.cancel!(request)
    }

    @MainActor func testBarcodeWorksWithOCRDisabledAndOnlyEmitsAdmittedObservations() async throws {
        VisionDevice.languages = nil
        XCTAssertNil(device.create!(true))
        let text = "AndThen Q2"
        let filter = try XCTUnwrap(CIFilter(
            name: "CIQRCodeGenerator", parameters: ["inputMessage": Data(text.utf8)]))
        let image = try XCTUnwrap(filter.outputImage).transformed(by: .init(scaleX: 8, y: 8))
        let side = Int(image.extent.width)
        var pixels = [UInt8](repeating: 255, count: side * side * 4)
        pixels.withUnsafeMutableBytes { buffer in
            CIContext(options: [.useSoftwareRenderer: true]).render(
                image, toBitmap: buffer.baseAddress!, rowBytes: side * 4, bounds: image.extent,
                format: .BGRA8, colorSpace: CGColorSpace(name: CGColorSpace.sRGB))
        }
        try verify(text: false, pixels: pixels, side: side, expected: text)
    }

    @MainActor func testRecognizedTextHonorsAdmissionOnEveryPass() async throws {
        VisionDevice.languages = (true, ["en-US"])
        defer { VisionDevice.languages = nil }
        let text = "ANDTHEN"
        let side = 512
        var pixels = [UInt8](repeating: 255, count: side * side * 4)
        try pixels.withUnsafeMutableBytes { buffer in
            let context = try XCTUnwrap(CGContext(
                data: buffer.baseAddress, width: side, height: side, bitsPerComponent: 8,
                bytesPerRow: side * 4, space: CGColorSpace(name: CGColorSpace.sRGB)!,
                bitmapInfo: CGBitmapInfo.byteOrder32Little.rawValue | CGImageAlphaInfo.premultipliedFirst.rawValue))
            let font = CTFontCreateWithName("Helvetica-Bold" as CFString, 70, nil)
            let title = NSAttributedString(
                string: text, attributes: [NSAttributedString.Key(kCTFontAttributeName as String): font])
            context.textPosition = CGPoint(x: 65, y: 280)
            CTLineDraw(CTLineCreateWithAttributedString(title), context)
        }
        try verify(text: true, pixels: pixels, side: side, expected: text)
    }

    @MainActor func testTruncatedFrameFailsWithoutObservations() async throws {
        let request = try XCTUnwrap(device.create!(false))
        defer { device.release!(request) }
        let result = perform(request, pixels: [0, 0, 0], side: 1, admit: true)
        XCTAssertFalse(result.success)
        XCTAssertEqual(result.errors.count, 1)
        XCTAssertTrue(result.bounds.isEmpty)
        XCTAssertTrue(result.text.isEmpty)
    }
}
