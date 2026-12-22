import Accelerate
import AppKit
import CAndThenDesktop
import ColorSync
import CoreGraphics
import Foundation

private extension ATPinBytes {
    func borrow<T>(_ body: (Data) throws -> T) rethrows -> T {
        guard let data, len > 0 else { return try body(Data()) }
        return try body(Data(bytesNoCopy: UnsafeMutableRawPointer(mutating: data), count: len, deallocator: .none))
    }
}

@MainActor enum PictureCodec {
    static func install() {
        andthen_pin_decoder_bind(ATPinDecoder(convert: { source, mode, profile, context, done in
            autoreleasepool {
                guard let source else { return }
                let image = Unmanaged<CGImage>.fromOpaque(source).takeUnretainedValue()
                let effect: PinEffect
                switch mode {
                case 0: effect = .original
                case 1: effect = .gray
                case 2: effect = .proof
                default: return
                }
                try? profile.borrow { icc in
                    try PinColorSync().withRGBA(image, effect: effect, profile: icc) { stride, buffer in
                        done?(context, UInt32(image.width), UInt32(image.height), stride, buffer)
                    }
                }
            }
        }))
    }
}

private enum PinEffect { case original, gray, proof }
private enum PinColorError: Error { case profile }

/// A PNG can store its RGB channels independently of coverage. Converting it
/// through 8-bit premultiplied RGBA would reduce a 1/255 opaque pixel to just
/// one bit per channel. Keep straight alpha throughout conversion and sampling.
private final class PinPixels {
    let buffer: vImage_Buffer
    private let format: vImage_CGImageFormat

    init(_ image: CGImage, space: CGColorSpace = CaptureBitmap.sRGB, empty: Bool = false) throws {
        try CaptureBitmap.validateSize(image.captureSize)
        let bits = (space.numberOfComponents + 1) * 8
        guard let format = vImage_CGImageFormat(bitsPerComponent: 8, bitsPerPixel: bits, colorSpace: space,
            bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue)) else { throw CaptureError.invalidImage }
        self.format = format
        buffer = try empty ? vImage_Buffer(size: image.captureSize, bitsPerPixel: UInt32(bits))
                           : vImage_Buffer(cgImage: image, format: format)
    }

    deinit { buffer.free() }

    func image() throws -> CGImage {
        try Task.checkCancellation()
        return try buffer.createCGImage(format: format)
    }
}

/// The proofing sequence runs from the image profile through the target device
/// and back to sRGB. AppKit handles the final conversion to the active display.
private struct PinColorSync {

    // The same interpretation applies if a preview conversion fails.
    static func originalPreview(_ image: CGImage) -> CGImage {
        guard image.colorSpace == CGColorSpaceCreateDeviceRGB() else { return image }
        return image.copy(colorSpace: CaptureBitmap.sRGB) ?? image
    }

    private func preview(_ source: CGImage, effect: PinEffect, profile: Data) throws -> CGImage {
        try Task.checkCancellation()
        switch effect {
        case .original:
            // Untagged RGB channels are interpreted as sRGB, without
            // changing the editable image or assigning a device profile.
            return Self.originalPreview(source)
        case .gray:
            guard let gray = CGColorSpace(name: CGColorSpace.genericGrayGamma2_2)
            else { throw CaptureError.invalidImage }
            return try PinPixels(source, space: gray).image()
        case .proof:
            return try proof(source, profile: profile)
        }
    }

    // vImage aligns rows. Lend them directly so a large pin needs no
    // intermediate Data allocation for its sRGB presentation.
    func withRGBA(_ image: CGImage, effect: PinEffect, profile: Data,
                  _ body: (Int, ATPinBytes) -> Void) throws {
        let output = try preview(image, effect: effect, profile: profile)
        let pixels = try PinPixels(output)
        withExtendedLifetime(pixels) {
            let rowBytes = pixels.buffer.rowBytes
            let buffer = pixels.buffer.data.assumingMemoryBound(to: UInt8.self)
            body(rowBytes, ATPinBytes(data: buffer, len: rowBytes * image.height))
        }
    }

    private func proof(_ image: CGImage, profile target: Data) throws -> CGImage {
        guard let targetICC = ColorSyncProfileCreate(target as CFData, nil)?.takeRetainedValue()
        else { throw PinColorError.profile }
        try Task.checkCancellation()
        // Expand indexed pixels in their palette's own space. Clipping a P3
        // palette or a CMYK separation to sRGB first changes the print proof.
        let embedded = image.colorSpace?.baseColorSpace ?? image.colorSpace
        let space: CGColorSpace
        if let embedded, (embedded.model == .rgb && embedded != CGColorSpaceCreateDeviceRGB())
            || (embedded.model == .cmyk && embedded != CGColorSpaceCreateDeviceCMYK()) {
            space = embedded
        } else { space = CaptureBitmap.sRGB }
        guard let sourceData = space.copyICCData(), let resultData = CaptureBitmap.sRGB.copyICCData(),
              let sourceICC = ColorSyncProfileCreate(sourceData, nil)?.takeRetainedValue(),
              let resultICC = ColorSyncProfileCreate(resultData, nil)?.takeRetainedValue()
        else { throw PinColorError.profile }

        func stage(_ icc: ColorSyncProfile, _ tag: Unmanaged<CFString>, _ intent: Unmanaged<CFString>) -> NSDictionary {
            [
                kColorSyncProfile.takeUnretainedValue() as String: icc,
                kColorSyncTransformTag.takeUnretainedValue() as String: tag.takeUnretainedValue(),
                kColorSyncRenderingIntent.takeUnretainedValue() as String: intent.takeUnretainedValue()
            ]
        }
        let separation = [
            stage(sourceICC, kColorSyncTransformDeviceToPCS, kColorSyncRenderingIntentRelative),
            stage(targetICC, kColorSyncTransformPCSToDevice, kColorSyncRenderingIntentRelative)
        ]
        let simulation = [
            stage(targetICC, kColorSyncTransformDeviceToPCS, kColorSyncRenderingIntentAbsolute),
            stage(resultICC, kColorSyncTransformPCSToDevice, kColorSyncRenderingIntentAbsolute)
        ]
        func convert(_ stages: [NSDictionary], from input: PinPixels, to output: PinPixels) throws {
            try Task.checkCancellation()
            let layout = kColorSyncAlphaLast.rawValue
            defer { withExtendedLifetime((input, output)) {} }
            guard let transform = ColorSyncTransformCreate(stages as CFArray, nil)?.takeRetainedValue(),
                  ColorSyncTransformConvert(transform, image.width, image.height,
                                            output.buffer.data, kColorSync8BitInteger, layout, output.buffer.rowBytes,
                                            input.buffer.data, kColorSync8BitInteger, layout, input.buffer.rowBytes, nil)
            else { throw PinColorError.profile }
        }
        let output = try PinPixels(image, empty: true)
        let input = try PinPixels(image, space: space)
        if space.model == .cmyk, let gray = CGColorSpace(iccData: target as CFData), gray.model == .monochrome {
            // ColorSync can return success but produce black for every patch
            // when it fuses a CMYK → gray → RGB transform. Keep both intents.
            let device = try PinPixels(image, space: gray, empty: true)
            try convert(separation, from: input, to: device)
            try convert(simulation, from: device, to: output)
        } else {
            try convert(separation + simulation, from: input, to: output)
        }
        return try output.image()
    }
}
