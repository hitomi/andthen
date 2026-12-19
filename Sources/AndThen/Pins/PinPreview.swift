import CoreGraphics
import Foundation

/// A preview and its unannotated, masked sample buffer are published together.
/// No NSWindow or observable session state is accessed from the conversion job.
struct PinPreview: Sendable {
    let display: CGImage
    let raster: PinRaster?
    let thumbnail: CGImage?
    let sourceSpace: CGColorSpace?
    let fallback: String?

    init(image: CGImage, document: CaptureDocument, settings: PinSampling, sampling: Bool,
         adapter: any PinColorAdapter, editSource: (base: CGImage, masks: [CGRect])? = nil) throws {
        let base: CGImage
        if sampling, let editSource { base = editSource.base }
        else if sampling, document.original != document.composite {
            let original = try CaptureBitmap.image(document.original)
            let layers = try CaptureMarkup.decode(document.markup)
            let cropped = try layers.crop?.apply(to: original) ?? original
            base = try layers.frameStyle?.render(cropped) ?? cropped
        }
        else { base = image }
        guard image.width == base.width, image.height == base.height else { throw CaptureError.invalidImage }

        // Either conversion may fail if a profile disappears while proofing.
        // A partial result would label original pixels as proofed or vice versa.
        let outputs: (display: CGImage, pixels: CGImage)
        do {
            let filtered = try adapter.preview(image, settings: settings)
            try Task.checkCancellation()
            let samples: CGImage
            if !sampling || settings.original { samples = base }
            else if base !== image { samples = try adapter.preview(base, settings: settings) }
            else { samples = filtered }
            outputs = (filtered, samples)
            fallback = nil
        } catch is CancellationError {
            throw CancellationError()
        } catch {
            guard settings.effect != .original else { throw error }
            outputs = (PinColorSync.originalPreview(image), base)
            fallback = error.localizedDescription
        }
        guard outputs.display.width == image.width, outputs.display.height == image.height else {
            throw CaptureError.invalidImage
        }
        display = outputs.display
        if sampling {
            try Task.checkCancellation()
            let space = base.colorSpace?.baseColorSpace ?? base.colorSpace
            sourceSpace = space == CGColorSpaceCreateDeviceRGB() ? nil : space
            let masks = try editSource?.masks ?? CaptureMarkup.decode(document.markup).masks(size: base.captureSize)
            raster = try PinRaster(image: outputs.pixels, masks: masks, source: base,
                                   preservesAlpha: adapter.preservesAlpha)
            try Task.checkCancellation()
            thumbnail = Self.thumbnail(display)
        } else {
            sourceSpace = nil
            raster = nil
            thumbnail = nil
        }
    }

    private static func thumbnail(_ image: CGImage) -> CGImage? {
        guard let context = try? CaptureBitmap.context(CGSize(width: 80, height: 76)) else { return nil }
        let scale = max(80 / CGFloat(image.width), 76 / CGFloat(image.height))
        let size = CGSize(width: CGFloat(image.width) * scale, height: CGFloat(image.height) * scale)
        context.interpolationQuality = .medium
        context.draw(image, in: CGRect(x: (80 - size.width) / 2, y: (76 - size.height) / 2,
                                      width: size.width, height: size.height))
        return context.makeImage()
    }
}
