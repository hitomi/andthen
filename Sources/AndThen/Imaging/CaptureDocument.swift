import CoreGraphics
import CoreText
import Foundation
import ImageIO
import UniformTypeIdentifiers

/// An independent edit. screenRect is in global AppKit points. Only the crop, never the desktop, leaves the editor.
struct CaptureDocument: Codable, Sendable {
    var id: UUID = UUID()
    var original: Data
    var composite: Data
    var markup: Data? = nil
    var screenRect: CGRect? = nil

    // Keep attribution in the editor, never in a clipboard or pin payload.
    // A window without an identifiable owner must not inherit the frontmost app.
    enum Source: Sendable {
        case frontmost
        case application(String?)
        case window(String?)
    }
    var source: Source = .frontmost

    // Only a live history editor writes back to an existing record. A pin,
    // restored copy or independently saved screenshot owns its own history.
    var editOrigin: CaptureEditRevision?
    var receipt: CaptureSaveReceipt?
    private enum CodingKeys: CodingKey {
        case id, original, composite, markup, screenRect
    }
}

@MainActor final class CaptureSaveReceipt {
    var saved: CaptureEditRevision?
}

/// OCR, notes and usage may change while the editor is open.
struct CaptureEditRevision: Equatable, Sendable {
    let id: UUID
    let version: Int
    let source: String?
    let imageID: String?
    let originalID: String?
    let markup: Data?

    init(_ item: LibraryItem) {
        id = item.id
        version = item.version
        source = item.source
        imageID = item.imageID
        originalID = item.originalID
        markup = item.markup
    }
}

enum CaptureAction: Equatable {
    case save, copy, windowCopy, pin, ai, export, retryCopy
}

enum CaptureError: LocalizedError, Equatable {
    case copyFailed, invalidImage, invalidSelection, unsupportedMarkup, screenUnavailable,
        unreadableQR,
        tooLarge, pinsUnavailable, windowUnavailable
    var errorDescription: String? {
        switch self {
        case .copyFailed: return String(localized: "已保存，复制失败。")
        case .invalidImage: return String(localized: "无法读取或生成图像，请检查原件。")
        case .invalidSelection: return String(localized: "请在可用屏幕上框选区域。")
        case .unsupportedMarkup: return String(localized: "标注版本不受支持或数据已损坏，保留原件，未覆盖任何标注。")
        case .screenUnavailable: return String(localized: "显示器暂不可用或布局已改变，请重新取景。")
        case .windowUnavailable: return String(localized: "原窗口已关闭或不可用，请重新选择。")
        case .pinsUnavailable: return String(localized: "贴窗已变化或暂时无法排除，请重新截图。")
        case .unreadableQR: return String(localized: "识别到二维码，但无法读取文字内容。")
        case .tooLarge: return String(localized: "图像过大，请缩小选区或画布尺寸。")
        }
    }
}

enum CaptureBitmap {
    static let sRGB = CGColorSpace(name: CGColorSpace.sRGB)!

    // ImageIO can identify a truncated header and even synthesize a partial
    // frame. Never overwrite a pasteboard or export a "complete" PNG from it.
    private static let pngEnd: [UInt8] = [0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130]
    static func readableType(of data: Data) -> UTType? {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil),
            let identifier = CGImageSourceGetType(source), let type = UTType(identifier as String),
            type != .png || data.suffix(pngEnd.count).elementsEqual(pngEnd),
            CGImageSourceGetCount(source) > 0, CGImageSourceGetStatus(source) == .statusComplete,
            CGImageSourceCreateImageAtIndex(source, 0, [kCGImageSourceShouldCache: false] as CFDictionary) != nil,
            CGImageSourceGetStatusAtIndex(source, 0) == .statusComplete
        else { return nil }
        return type
    }

    static func image(_ data: Data) throws -> CGImage {
        try decode(data).image
    }

    static func decode(_ data: Data) throws -> (image: CGImage, reusablePNG: Bool) {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else {
            throw CaptureError.invalidImage
        }
        let metadata = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any]
        if let orientation = metadata?[kCGImagePropertyOrientation] as? Int,
            (2...8).contains(orientation),
            let w = metadata?[kCGImagePropertyPixelWidth] as? Int,
            let h = metadata?[kCGImagePropertyPixelHeight] as? Int
        {
            let options: [CFString: Any] = [
                kCGImageSourceCreateThumbnailFromImageAlways: true,
                kCGImageSourceCreateThumbnailWithTransform: true,
                kCGImageSourceThumbnailMaxPixelSize: max(w, h),
            ]
            guard let oriented = CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
            else {
                throw CaptureError.invalidImage
            }
            return (oriented, false)
        }
        guard let image = CGImageSourceCreateImageAtIndex(source, 0, nil) else {
            throw CaptureError.invalidImage
        }
        let reusable =
            CGImageSourceGetType(source) as String? == UTType.png.identifier
            && CGImageSourceGetCount(source) == 1
            && (metadata?[kCGImagePropertyOrientation] as? Int ?? 1) == 1
        return (image, reusable)
    }

    static func png(_ image: CGImage) throws -> Data {
        let output = NSMutableData()
        guard
            let dest = CGImageDestinationCreateWithData(output, UTType.png.identifier as CFString, 1, nil)
        else { throw CaptureError.invalidImage }
        CGImageDestinationAddImage(dest, image, nil)
        guard CGImageDestinationFinalize(dest) else { throw CaptureError.invalidImage }
        return output as Data
    }

    static func validateSize(_ size: CGSize) throws {
        guard size.width.isFinite, size.height.isFinite, size.width >= 1, size.height >= 1,
            size.width <= 32768, size.height <= 32768, size.width * size.height <= 96_000_000
        else { throw CaptureError.tooLarge }
    }

    static func context(_ size: CGSize, space: CGColorSpace? = nil) throws -> CGContext {
        try validateSize(size)
        let colorSpace = space?.model == .rgb ? space! : sRGB
        guard
            let context = CGContext(
                data: nil, width: Int(size.width.rounded()), height: Int(size.height.rounded()),
                bitsPerComponent: 8, bytesPerRow: 0, space: colorSpace,
                bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
        else { throw CaptureError.invalidImage }
        context.clear(CGRect(origin: .zero, size: size))
        return context
    }

    /// Sample a single pixel in sRGB without a display profile or interpolation.
    static func pixel(_ image: CGImage, x: Int, yFromTop: Int) -> CaptureColor? {
        guard x >= 0, yFromTop >= 0, x < image.width, yFromTop < image.height,
            let pixel = image.cropping(to: CGRect(x: x, y: yFromTop, width: 1, height: 1)),
            let context = try? context(CGSize(width: 1, height: 1)), let data = context.data
        else { return nil }
        context.draw(pixel, in: CGRect(x: 0, y: 0, width: 1, height: 1))
        let bytes = data.assumingMemoryBound(to: UInt8.self)
        guard bytes[3] > 0 else { return nil }
        return CaptureColor(
            red: CGFloat(bytes[0]) / CGFloat(bytes[3]), green: CGFloat(bytes[1]) / CGFloat(bytes[3]),
            blue: CGFloat(bytes[2]) / CGFloat(bytes[3]))
    }
}

// Keep layout in points until the destination display is known. Round
// the extent independently so a pan cannot grow or shrink an image.
extension CGRect {
    func alignedToPixels(scale: CGFloat) -> CGRect {
        guard !isEmpty, scale > 0 else { return self }
        return CGRect(x: (minX * scale).rounded() / scale, y: (minY * scale).rounded() / scale,
                      width: max(1, (width * scale).rounded()) / scale,
                      height: max(1, (height * scale).rounded()) / scale)
    }
}

extension CGContext {
    // Axis-aligned views can have a fractional origin in their parent window.
    // Round in device space, including the full view-to-backing transform.
    func pixelAlignedFrame(_ rect: CGRect) -> CGRect {
        convertToUserSpace(convertToDeviceSpace(rect).alignedToPixels(scale: 1))
    }

    func drawRaster(_ image: CGImage, in rect: CGRect, preservingSamples: Bool = false) {
        guard !rect.isEmpty else { return }
        let frame = pixelAlignedFrame(rect)
        let pixels = convertToDeviceSpace(frame)
        let original = interpolationQuality
        let shrinking = pixels.width.rounded() < CGFloat(image.width) || pixels.height.rounded() < CGFloat(image.height)
        interpolationQuality = shrinking && !preservingSamples ? .high : .none
        draw(image, in: frame)
        interpolationQuality = original
    }
}

extension CGImage {
    var captureSize: CGSize { CGSize(width: width, height: height) }
}

struct CaptureColor: Codable, Hashable, Sendable {
    var red: CGFloat
    var green: CGFloat
    var blue: CGFloat
    fileprivate var isFinite: Bool { red.isFinite && green.isFinite && blue.isFinite }
    static let scarlet = CaptureColor(red: 1, green: 0.22, blue: 0.19)
    var color: CGColor {
        CGColor(colorSpace: CaptureBitmap.sRGB, components: [red, green, blue, 1])!
    }
    var bytes: [Int] { [red, green, blue].map { Int((max(0, min(1, $0)) * 255).rounded()) } }
    var hex: String { "#" + bytes.map { String(format: "%02X", $0) }.joined() }
}

// The raw values are also the original binary plist identifiers.
enum CaptureTool: String, Codable, CaseIterable, Identifiable, Sendable {
    var label: String { L10n.text(rawValue) }
    case select = "选择"
    case pen = "画笔"
    case rectangle = "矩形"
    case oval = "椭圆"
    case arrow = "箭头"
    case line = "直线"
    case text = "文字"
    case number = "序号"
    case mosaic = "马赛克"
    case blur = "模糊"
    case mask = "实色遮挡"
    case spotlight = "聚光灯"
    case lens = "局部放大镜"
    case measure = "尺寸标注"
    case watermark = "图片水印"
    var id: String { rawValue }
    var isMask: Bool { self == .mosaic || self == .mask || self == .blur }
    var symbol: String? {
        switch self {
        case .select: return "cursorarrow"
        case .pen: return "pencil.and.scribble"
        case .rectangle: return "rectangle"
        case .oval: return "oval"
        case .arrow: return "line.diagonal.arrow"
        case .line: return "line.diagonal"
        case .text: return nil
        case .number: return "1.circle"
        case .mosaic: return "squareshape.split.3x3"
        case .blur: return "drop"
        case .mask: return "rectangle.fill"
        case .spotlight: return "light.max"
        case .lens: return "plus.magnifyingglass"
        case .measure: return "ruler"
        case .watermark: return "photo.badge.plus"
        }
    }
}

struct CaptureStyle: Codable, Equatable, Sendable {
    var color: CaptureColor = .scarlet
    var width: CGFloat = 4
    var fontSize: CGFloat = 30
    var strength: CGFloat = 14
    var magnification: CGFloat = 2
    var opacity: CGFloat = 0.55
    var dashed = false
    var doubleArrow = false
}

/// All geometry in bottom-left, unscaled original image pixels.
struct CaptureMark: Codable, Equatable, Identifiable, Sendable {
    var id = UUID()
    var tool: CaptureTool
    var start: CGPoint
    var end: CGPoint
    var points: [CGPoint] = []
    var text = ""
    var style = CaptureStyle()
    var watermark: Data? = nil

    // Temporary geometry for the live desktop only. Never encode screen
    // coordinates or an earlier crop in a saved screenshot.
    struct MaskOrigin: Equatable, Sendable {
        let selection: CGRect
        let start, end: CGPoint
    }
    var maskOrigin: MaskOrigin?
    private enum CodingKeys: String, CodingKey {
        case id, tool, start, end, points, text, style, watermark
    }

    // Archives can be incomplete or corrupted. Reject unsafe geometry before feeding
    // Core Graphics, Core Image, or the integer conversion in the measurement label.
    fileprivate var isValid: Bool {
        func valid(_ p: CGPoint) -> Bool { abs(p.x) <= 1_000_000 && abs(p.y) <= 1_000_000 }
        return valid(start) && valid(end) && points.allSatisfy(valid)
            && style.color.isFinite && (0...1).contains(style.opacity)
            && [style.width, style.fontSize, style.strength].allSatisfy { $0 > 0 && $0 <= 4096 }
            && (1...64).contains(style.magnification)
            && (tool != .watermark || watermark != nil)
    }

    var bounds: CGRect {
        points.reduce(
            CGRect(x: start.x, y: start.y, width: end.x - start.x, height: end.y - start.y).standardized
        ) {
            $0.union(CGRect(origin: $1, size: .zero))
        }
    }

    var hasHandles: Bool { ![.text, .number, .pen].contains(tool) }

    var measurementLabel: (text: String, center: CGPoint, bounds: CGRect) {
        let size = style.fontSize
        let distance = Int(hypot(start.x - end.x, start.y - end.y).rounded())
        let string = "\(distance) px"
        let center = CGPoint(x: bounds.midX, y: bounds.midY + size * 0.75)
        let font = CTFontCreateWithName("HelveticaNeue-Medium" as CFString, size, nil)
        let line = CTLineCreateWithAttributedString(
            NSAttributedString(
                string: string, attributes: [NSAttributedString.Key(kCTFontAttributeName as String): font]))
        let width = CGFloat(CTLineGetTypographicBounds(line, nil, nil, nil))
        return (
            string, center,
            CGRect(
                x: center.x - width / 2, y: center.y - size / 2,
                width: width, height: size)
        )
    }

    /// Bounds of the painted label. Text anchors alone have zero area and cannot
    /// be used for hit testing or to decide whether a string is safe to index.
    var contentBounds: CGRect {
        switch tool {
        case .text:
            let size = style.fontSize
            let font = CTFontCreateWithName("HelveticaNeue-Medium" as CFString, size, nil)
            var y = start.y - size
            var rect = CGRect.null
            for string in text.components(separatedBy: "\n") {
                let line = CTLineCreateWithAttributedString(
                    NSAttributedString(
                        string: string,
                        attributes: [NSAttributedString.Key(kCTFontAttributeName as String): font]))
                var ascent: CGFloat = 0
                var descent: CGFloat = 0
                let width = CGFloat(CTLineGetTypographicBounds(line, &ascent, &descent, nil))
                let typographic = CGRect(x: 0, y: -descent, width: width, height: ascent + descent)
                let glyphs = CTLineGetBoundsWithOptions(line, [.useGlyphPathBounds])
                rect = rect.union(typographic.union(glyphs).offsetBy(dx: start.x, dy: y))
                y -= size * 1.25
            }
            return rect.integral.insetBy(dx: -1, dy: -1)
        case .number:
            let radius = style.fontSize * 0.9
            return CGRect(x: start.x - radius, y: start.y - radius, width: radius * 2, height: radius * 2)
        default: return bounds
        }
    }

    /// Conservative paint extents. A horizontal stroke has zero geometric height,
    /// and the source and destination circles of a loupe can reach into the crop.
    func reaches(_ frame: CGRect) -> Bool {
        let width = max(0.5, style.width)
        let expansion: CGFloat
        switch tool {
        case .mask, .blur, .mosaic: return !bounds.integral.intersection(frame).isEmpty
        case .spotlight, .watermark, .number: return !contentBounds.intersection(frame).isEmpty
        case .lens: expansion = style.strength * 5 + width
        case .measure: expansion = max(width * 6, style.fontSize * 6)
        case .arrow: expansion = width * 6
        case .text: expansion = width * 2
        default: expansion = width
        }
        return !contentBounds.insetBy(dx: -expansion, dy: -expansion).intersection(frame).isEmpty
    }

    mutating func transform(scale: CGFloat = 1, offset: CGPoint) {
        func map(_ p: CGPoint) -> CGPoint {
            CGPoint(x: p.x * scale + offset.x, y: p.y * scale + offset.y)
        }
        start = map(start)
        end = map(end)
        points = points.map(map)
        style.width *= scale
        style.fontSize *= scale
        style.strength *= scale
    }

    func corrected() -> CaptureMark? {
        guard tool == .pen, points.count >= 4 else { return nil }
        let length = zip(points, points.dropFirst()).reduce(CGFloat.zero) {
            $0 + hypot($1.0.x - $1.1.x, $1.0.y - $1.1.y)
        }
        guard length >= 22 else { return nil }
        var copy = self
        copy.points = []
        let distance = hypot(start.x - end.x, start.y - end.y)
        if distance / length > 0.93 {
            copy.tool = .line
            return copy
        }
        let box = bounds
        guard distance / length < 0.18, box.width > 5, box.height > 5 else { return nil }
        var square: CGFloat = 0
        var oval: CGFloat = 0
        for point in points {
            let x = abs(point.x - box.midX) * 2 / box.width
            let y = abs(point.y - box.midY) * 2 / box.height
            square += abs(1 - max(x, y))
            oval += abs(1 - hypot(x, y))
        }
        guard min(square, oval) / CGFloat(points.count) < 0.16 else { return nil }
        copy.tool = square < oval ? .rectangle : .oval
        copy.start = box.origin
        copy.end = CGPoint(x: box.maxX, y: box.maxY)
        return copy
    }
}

struct CaptureBeauty: Codable, Equatable, Sendable {
    static let aspectRatios = [(1, 1), (4, 3), (16, 9), (9, 16)]
    var background = CaptureColor(red: 0.92, green: 0.94, blue: 0.96)
    var gradient = true
    var second = CaptureColor(red: 0.65, green: 0.74, blue: 0.83)
    var radius: CGFloat = 18
    var padding: CGFloat = 64
    var shadow: CGFloat = 17
    var ratio: CGFloat = 0
    // Missing in older documents and presets, which keep their original edges.
    enum EdgeStyle: String, Codable, Sendable { case window }
    var edgeStyle: EdgeStyle? = .window

    var isValid: Bool {
        background.isFinite && second.isFinite && (ratio == 0 || (0.01...100).contains(ratio))
            && [radius, padding, shadow].allSatisfy { (0...32768).contains($0) }
    }

    /// The image remains at native resolution. Render, preview and exported
    /// exclusions must round an odd pixel of padding to the same side.
    func layout(for image: CGSize) throws -> (size: CGSize, source: CGRect) {
        guard isValid else { throw CaptureError.unsupportedMarkup }
        let size = outputSize(for: image)
        try CaptureBitmap.validateSize(size)
        let source = CGRect(x: ((size.width - image.width) / 2).rounded(),
                            y: ((size.height - image.height) / 2).rounded(),
                            width: image.width, height: image.height)
        return (size, source)
    }
}

/// Bottom-left pixel coordinates within the original selection, never the desktop.
struct CaptureCrop: Codable, Equatable, Sendable {
    let originalSize: CGSize
    let rect: CGRect

    func validate() throws {
        try CaptureBitmap.validateSize(originalSize)
        guard originalSize.width.rounded() == originalSize.width, originalSize.height.rounded() == originalSize.height,
              rect.size.width >= 1, rect.size.height >= 1, rect == rect.integral,
              CGRect(origin: .zero, size: originalSize).contains(rect)
        else { throw CaptureError.unsupportedMarkup }
    }

    func apply(to image: CGImage) throws -> CGImage {
        try validate()
        let region = CGRect(x: rect.minX, y: originalSize.height - rect.maxY, width: rect.width, height: rect.height)
        guard image.captureSize == originalSize, let result = image.cropping(to: region),
              result.captureSize == rect.size else { throw CaptureError.invalidImage }
        return result
    }
}

struct CaptureMarkup: Codable, Equatable, Sendable {
    var version = 1
    var marks: [CaptureMark] = []
    var beauty: CaptureBeauty?
    /// Only new, framed composites set this. Older documents kept an export
    /// preset in beauty but displayed an unframed composite.
    var framedSourceSize: CGSize?
    var crop: CaptureCrop?

    var frameStyle: CaptureBeauty? { framedSourceSize == nil ? nil : beauty }
    /// Top-left, normalized rectangles inherited from an already flattened image.
    var sealedMasks: [CGRect] = []

    func encoded() throws -> Data? {
        if marks.isEmpty && beauty == nil && crop == nil && sealedMasks.isEmpty { return nil }
        let encoder = PropertyListEncoder()
        encoder.outputFormat = .binary
        return try encoder.encode(self)
    }

    static func decode(_ data: Data?) throws -> Self {
        guard let data else { return Self() }
        guard let value = try? PropertyListDecoder().decode(Self.self, from: data),
            value.version == (value.crop == nil ? 1 : 2),
            value.marks.allSatisfy(\.isValid), value.beauty?.isValid != false,
            value.sealedMasks.allSatisfy({
                // Allow floating-point noise from bottom-left / top-left conversion.
                !$0.isEmpty && $0.minX >= -1e-9 && $0.maxX <= 1 + 1e-9
                    && $0.minY >= -1e-9 && $0.maxY <= 1 + 1e-9
            })
        else { throw CaptureError.unsupportedMarkup }
        try value.crop?.validate()
        if let source = value.framedSourceSize {
            try CaptureBitmap.validateSize(source)
            guard (value.crop?.rect.size ?? source) == source,
                  let style = value.beauty, source.width.rounded() == source.width,
                  source.height.rounded() == source.height else { throw CaptureError.unsupportedMarkup }
            _ = try style.layout(for: source)
        }
        return value
    }

    // Marks are crop-local. Inherited exclusions stay normalized to the entire
    // original so expanding a saved crop cannot discard a prior exclusion.
    private func projectedMasks(size: CGSize, recognition: Bool) -> [CGRect] {
        let source = framedSourceSize ?? crop?.rect.size ?? size
        var rects = sourceMasks(size: source)
        if rects.isEmpty { return [] }
        if recognition {
            let frame = CGRect(origin: .zero, size: source)
            let redactions = rects
            for mark in marks where mark.tool == .text || mark.tool == .number {
                let bounds = mark.contentBounds.integral.intersection(frame)
                if !bounds.isEmpty, redactions.contains(where: { $0.intersects(bounds) }) {
                    rects.append(bounds)
                }
            }
        }
        guard size != source else { return rects }
        guard let layout = try? frameStyle?.layout(for: source), layout.size == size else {
            return [CGRect(origin: .zero, size: size)]
        }
        return rects.map { $0.offsetBy(dx: layout.source.minX, dy: layout.source.minY) }
    }

    func masks(size: CGSize) -> [CGRect] {
        projectedMasks(size: size, recognition: false)
    }

    private func sourceMasks(size: CGSize) -> [CGRect] {
        let frame = CGRect(origin: .zero, size: size)
        let original = crop?.originalSize ?? size
        let offset = crop?.rect.origin ?? .zero
        let rects =
            marks.filter { $0.tool.isMask }.map(\.bounds)
            + sealedMasks.map {
                CGRect(
                    x: $0.minX * original.width - offset.x, y: (1 - $0.maxY) * original.height - offset.y,
                    width: $0.width * original.width, height: $0.height * original.height)
            }
        return rects.map { $0.integral.intersection(frame) }.filter { !$0.isEmpty }
    }

    /// OCR can split a partly covered label into several readable fragments.
    /// Preserve the complete exclusion before a flattened copy loses the label.
    func recognitionMasks(size: CGSize) -> [CGRect] {
        projectedMasks(size: size, recognition: true)
    }
}

extension CaptureDocument {
    /// For a copied composite pass only these rectangles, never editable marks or original pixels.
    func flattenedMarkup() throws -> Data? {
        let editor = try CaptureMarkup.decode(markup)
        guard !editor.marks.isEmpty || editor.frameStyle != nil || editor.crop != nil else {
            return try CaptureMarkup(sealedMasks: editor.sealedMasks).encoded()
        }
        let size = try CaptureBitmap.image(composite).captureSize
        if let crop = editor.crop, (editor.framedSourceSize ?? size) != crop.rect.size {
            throw CaptureError.invalidImage
        }
        if let source = editor.framedSourceSize {
            guard try editor.frameStyle?.layout(for: source).size == size else { throw CaptureError.invalidImage }
        }
        let areas = editor.recognitionMasks(size: size).map { zone in
            CGRect(x: zone.minX / size.width, y: (size.height - zone.maxY) / size.height,
                   width: zone.width / size.width, height: zone.height / size.height)
        }
        return try CaptureMarkup(sealedMasks: areas).encoded()
    }
}
