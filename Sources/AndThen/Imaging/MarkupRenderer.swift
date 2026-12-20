import CoreGraphics
import CoreImage
import CoreText
import Foundation
import struct SwiftUI.RoundedRectangle

enum MarkupRenderer {
    private static let filters = CIContext(options: [.cacheIntermediates: false])
    private static func numberInk(on color: CaptureColor) -> CGColor {
        // Pick the higher-contrast neutral using linear sRGB luminance.
        func linear(_ c: CGFloat) -> CGFloat {
            c <= 0.04045 ? c / 12.92 : pow((c + 0.055) / 1.055, 2.4)
        }
        let luminance = 0.2126 * linear(color.red) + 0.7152 * linear(color.green) + 0.0722 * linear(color.blue)
        return CGColor(gray: luminance > 0.179 ? 0 : 1, alpha: 1)
    }
    static func render(_ original: CGImage, _ markup: CaptureMarkup) throws -> CGImage {
        let size = original.captureSize
        let context = try CaptureBitmap.context(size, space: original.colorSpace)
        context.draw(original, in: CGRect(origin: .zero, size: size))
        let masks = markup.masks(size: size)
        // A magnifier always samples the base with *all* exclusions applied, including later marks.
        var sample = original
        if !masks.isEmpty && markup.marks.contains(where: { $0.tool == .lens }) {
            context.setFillColor(CGColor(gray: 0.16, alpha: 1))
            masks.forEach { context.fill($0) }
            guard let masked = context.makeImage() else { throw CaptureError.invalidImage }
            sample = masked
            // The neutral exclusions belong only to the lens. Restore the base
            // before drawing the actual marks and their chosen mask colours.
            context.setBlendMode(.copy)
            context.draw(original, in: CGRect(origin: .zero, size: size))
            context.setBlendMode(.normal)
        }
        for mark in markup.marks where !mark.tool.isMask { try draw(mark, in: context, source: sample) }
        let solids = markup.marks.filter { $0.tool == .mask }
        let effects = markup.marks.filter { $0.tool == .blur || $0.tool == .mosaic }
        if !effects.isEmpty {
            // Each filter samples the current composite and can spread pixels
            // beyond a solid mask's boundary. Redact *before* it reads them.
            for mark in solids { try draw(mark, in: context, source: original) }
            for mark in effects { try draw(mark, in: context, source: original) }
        }
        // Keep the redaction solid even where a filter softened its edges.
        for mark in solids { try draw(mark, in: context, source: original) }
        guard let image = context.makeImage() else { throw CaptureError.invalidImage }
        return image
    }

    // Each new mark already has a random UUID. Reuse it across live drawing,
    // undo, archive reload and export so the sampling pattern never flickers.
    private static func obscured(_ input: CIImage, mark: CaptureMark) -> CIImage {
        let block = max(2, mark.style.strength.rounded())
        let id = mark.id.uuid
        let center = CIVector(x: floor(CGFloat(id.0) * block / 256), y: floor(CGFloat(id.1) * block / 256))

        // A small two-channel tile supplies independent horizontal and vertical
        // offsets. Its cost stays bounded even when the mark spans a full screen.
        var seed = withUnsafeBytes(of: id) { $0.reduce(UInt32(0)) { ($0 &* 16_777_619) ^ UInt32($1) } }
        let side = 64
        var bytes = Data(count: side * side * 2)
        for index in bytes.indices {
            seed = seed &* 1_664_525 &+ 1_013_904_223
            bytes[index] = UInt8(seed >> 24)
        }
        let displacement = CIImage(bitmapData: bytes, bytesPerRow: side * 2,
                                   size: CGSize(width: side, height: side), format: .RG8, colorSpace: nil)
            .applyingFilter("CIAffineTile")
            .transformed(by: CGAffineTransform(scaleX: block, y: block))

        // Clamp samples to the selected pixels. Discard detail before smoothing
        // so blur is not a Gaussian computed directly from the original text.
        let blocks = input.clampedToExtent()
            .applyingFilter("CIDisplacementDistortion", parameters: [
                "inputDisplacementImage": displacement, kCIInputScaleKey: block * 1.5
            ])
            .applyingFilter("CIPixellate", parameters: [kCIInputScaleKey: block, kCIInputCenterKey: center])
            .cropped(to: input.extent)
        guard mark.tool == .blur else { return blocks }
        return blocks.clampedToExtent().applyingGaussianBlur(sigma: block)
    }

    static func label(
        _ text: String, at p: CGPoint, font: CGFloat, color: CGColor, center: Bool, in c: CGContext
    ) {
        let type = CTFontCreateWithName("HelveticaNeue-Medium" as CFString, font, nil)
        // Align the anchor once. Core Text owns glyph spacing, centering and
        // baselines. Rounding each line independently distorts small text.
        let device = c.convertToDeviceSpace(p)
        let anchor = c.convertToUserSpace(CGPoint(x: device.x.rounded(), y: device.y.rounded()))
        var y = anchor.y - (center ? font * 0.35 : font)
        for string in text.components(separatedBy: "\n") {
            let line = CTLineCreateWithAttributedString(
                NSAttributedString(
                    string: string,
                    attributes: [
                        NSAttributedString.Key(kCTFontAttributeName as String): type,
                        NSAttributedString.Key(kCTForegroundColorAttributeName as String): color,
                    ]))
            let width = CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil))
            c.textMatrix = .identity
            c.textPosition = CGPoint(x: anchor.x - (center ? width / 2 : 0), y: y)
            CTLineDraw(line, c)
            y -= font * 1.25
        }
    }

    static func draw(_ mark: CaptureMark, in c: CGContext, source: CGImage) throws {
        c.saveGState()
        defer { c.restoreGState() }
        let style = mark.style
        let box = mark.bounds
        let a = mark.start
        let b = mark.end
        let width = max(0.5, style.width)
        c.setStrokeColor(style.color.color)
        c.setFillColor(style.color.color)
        c.setLineWidth(width)
        c.setLineCap(.round)
        c.setLineJoin(.round)
        if style.dashed { c.setLineDash(phase: 0, lengths: [width * 3, width * 2.5]) }
        switch mark.tool {
        case .select: break
        case .rectangle: c.stroke(box)
        case .oval: c.strokeEllipse(in: box)
        case .pen:
            c.move(to: a)
            for point in mark.points { c.addLine(to: point) }
            c.addLine(to: b)
            c.strokePath()
        case .line, .arrow, .measure:
            c.move(to: a)
            c.addLine(to: b)
            c.strokePath()
            c.setLineDash(phase: 0, lengths: [])
            func head(_ tip: CGPoint, _ tail: CGPoint) {
                let angle = atan2(tail.y - tip.y, tail.x - tip.x)
                let length = min(hypot(tip.y - tail.y, tip.x - tail.x) * 0.45, width * 5)
                for theta in [angle - 0.48, angle + 0.48] {
                    c.move(to: tip)
                    c.addLine(to: CGPoint(x: tip.x + cos(theta) * length, y: tip.y + sin(theta) * length))
                }
                c.strokePath()
            }
            if mark.tool != .line { head(b, a) }
            if mark.tool == .measure || (mark.tool == .arrow && style.doubleArrow) { head(a, b) }
            if mark.tool == .measure {
                let size = style.fontSize
                let measurement = mark.measurementLabel
                c.setShadow(offset: .zero, blur: width, color: CGColor(gray: 0, alpha: 0.7))
                label(
                    measurement.text, at: measurement.center, font: size,
                    color: style.color.color, center: true, in: c)
            }
        case .text:
            c.setShadow(offset: .zero, blur: width, color: CGColor(gray: 0, alpha: 0.45))
            label(mark.text, at: a, font: style.fontSize, color: style.color.color, center: false, in: c)
        case .number:
            let radius = style.fontSize * 0.83
            c.fillEllipse(
                in: CGRect(x: a.x - radius, y: a.y - radius, width: radius * 2, height: radius * 2))
            label(
                mark.text, at: a, font: style.fontSize * min(1, 2.1 / CGFloat(max(1, mark.text.count))),
                color: numberInk(on: style.color), center: true, in: c)
        case .mask: c.fill(box.integral)
        case .mosaic, .blur:
            let clip = box.integral.intersection(CGRect(origin: .zero, size: source.captureSize))
            guard !clip.isEmpty else { return }
            guard let bitmap = c.makeImage() else { throw CaptureError.invalidImage }
            let input = CIImage(cgImage: bitmap).cropped(to: clip)
            let filtered = obscured(input, mark: mark)
            guard let part = filters.createCGImage(filtered, from: clip) else {
                throw CaptureError.invalidImage
            }
            c.setBlendMode(.copy)
            c.draw(part, in: clip)
        case .spotlight:
            c.addRect(CGRect(origin: .zero, size: source.captureSize))
            c.addRect(box)
            c.setFillColor(CGColor(gray: 0, alpha: style.opacity))
            c.fillPath(using: .evenOdd)
        case .lens:
            let radius = style.strength * 5
            let scale = style.magnification
            c.strokeEllipse(
                in: CGRect(
                    x: a.x - radius / scale, y: a.y - radius / scale, width: radius * 2 / scale,
                    height: radius * 2 / scale))
            c.move(to: a)
            c.addLine(to: b)
            c.strokePath()
            let circle = CGRect(x: b.x - radius, y: b.y - radius, width: radius * 2, height: radius * 2)
            c.strokeEllipse(in: circle)
            c.addEllipse(in: circle)
            c.clip()
            c.setFillColor(CGColor(gray: 0.2, alpha: 1))
            c.fill(circle)
            c.translateBy(x: b.x - a.x * scale, y: b.y - a.y * scale)
            c.scaleBy(x: scale, y: scale)
            c.drawRaster(source, in: CGRect(origin: .zero, size: source.captureSize))
        case .watermark:
            guard let data = mark.watermark else { throw CaptureError.invalidImage }
            c.setAlpha(style.opacity)
            c.drawRaster(try CaptureBitmap.image(data), in: box)
        }
    }
}

extension CaptureBeauty {
    func outputSize(for image: CGSize) -> CGSize {
        var w = image.width + padding * 2
        var h = image.height + padding * 2
        if ratio > 0 {
            // Fixed presets use an exact integer multiple, even for odd crops.
            for (x, y) in Self.aspectRatios where ratio == CGFloat(x) / CGFloat(y) {
                let units = ceil(max(w / CGFloat(x), h / CGFloat(y)))
                return CGSize(width: units * CGFloat(x), height: units * CGFloat(y))
            }
            if w / h < ratio { w = h * ratio } else { h = w / ratio }
        }
        return CGSize(width: ceil(w), height: ceil(h))
    }

    func render(_ image: CGImage) throws -> CGImage {
        try draw(image, previewLimit: nil)
    }

    func preview(_ image: CGImage, maxEdge: CGFloat = 960) throws -> CGImage {
        try draw(image, previewLimit: maxEdge)
    }

    private func draw(_ image: CGImage, previewLimit: CGFloat?) throws -> CGImage {
        let (size, rect) = try layout(for: image.captureSize)
        let scale = previewLimit.map { min(1, $0 / max(size.width, size.height)) } ?? 1
        let pixels = CGSize(
            width: max(1, (size.width * scale).rounded()),
            height: max(1, (size.height * scale).rounded()))
        let context = try CaptureBitmap.context(pixels, space: image.colorSpace)
        context.scaleBy(x: pixels.width / size.width, y: pixels.height / size.height)
        drawBackdrop(in: context, size: size, source: rect, scale: scale)
        context.drawRaster(image, in: rect)
        guard let output = context.makeImage() else { throw CaptureError.invalidImage }
        return output
    }

    /// Paint in output pixels, leaving the source clip for either the live
    /// annotation surface or the final raster. The caller owns graphics state.
    func drawBackdrop(in context: CGContext, size: CGSize, source rect: CGRect, scale: CGFloat) {
        if gradient,
            let fill = CGGradient(
                colorsSpace: CaptureBitmap.sRGB, colors: [background.color, second.color] as CFArray,
                locations: [0, 1])
        {
            context.drawLinearGradient(
                fill, start: CGPoint(x: 0, y: size.height), end: CGPoint(x: size.width, y: 0), options: [])
        } else {
            context.setFillColor(background.color)
            context.fill(CGRect(origin: .zero, size: size))
        }
        let r = min(radius, rect.width * 0.5, rect.height * 0.5)
        let windowEdges = edgeStyle == .window
        let path = windowEdges
            ? RoundedRectangle(cornerRadius: r, style: .continuous).path(in: rect).cgPath
            : CGPath(roundedRect: rect, cornerWidth: r, cornerHeight: r, transform: nil)
        if shadow > 0 {
            context.saveGState()
            // Draw only the exterior shadow. Its opaque casting shape must
            // not cover the gradient behind transparent multi-screen gaps.
            context.addRect(CGRect(origin: .zero, size: size))
            context.addPath(path)
            context.clip(using: .evenOdd)
            // A native window has a fine contact edge and a softer shadow below it.
            let drop = windowEdges ? (shadow * 0.4).rounded() : shadow * 0.3
            context.setShadow(
                offset: CGSize(width: 0, height: -drop * scale), blur: shadow * scale,
                color: CGColor(gray: 0, alpha: windowEdges ? 0.22 : 0.4))
            context.setFillColor(background.color)
            context.addPath(path)
            context.fillPath()
            if windowEdges {
                context.setShadow(offset: .zero, blur: 0, color: nil)
                context.setStrokeColor(CGColor(gray: 0, alpha: 0.13))
                context.setLineWidth(2) // The exterior clip keeps just one output pixel.
                context.addPath(path)
                context.strokePath()
            }
            context.restoreGState()
        }
        context.addPath(path)
        context.clip()
    }
}
