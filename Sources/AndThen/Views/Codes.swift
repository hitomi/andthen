import AppKit
import CoreImage
import CoreImage.CIFilterBuiltins
import SwiftUI
import UniformTypeIdentifiers

struct QRRequest: Equatable, Sendable {
    static let byteLimit = 2331
    var text: String
    var side: Int

    // String equality is canonically equivalent. A QR code must preserve the
    // bytes of the exact input, even when composed and decomposed text look alike.
    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.side == rhs.side && lhs.text.utf8.elementsEqual(rhs.text.utf8)
    }

    var tooLong: Bool { text.utf8.prefix(Self.byteLimit + 1).count > Self.byteLimit }
    var empty: Bool { text.allSatisfy(\.isWhitespace) }
    var valid: Bool { !tooLong && !empty && (128...4096).contains(side) }
}

struct QRArtwork: Equatable, Sendable {
    private static let renderer = CIContext(options: [.cacheIntermediates: false])
    let png: Data
    let preview: CGImage
    let symbol: CGImage
    let request: QRRequest
    var size: Int { request.side }
    var source: String { request.text }
    var document: CaptureDocument { CaptureDocument(original: png, composite: png) }
    static func == (lhs: Self, rhs: Self) -> Bool { lhs.request == rhs.request && lhs.png == rhs.png }

    init(text: String, side: Int) throws {
        let input = QRRequest(text: text, side: side)
        guard !input.tooLong else { throw CaptureError.tooLarge }
        guard !input.empty else { throw InputFailure.noSelection }
        guard (128...4096).contains(side) else { throw CaptureError.tooLarge }
        try Task.checkCancellation()
        let generator = CIFilter.qrCodeGenerator()
        generator.message = Data(text.utf8)
        generator.correctionLevel = "M"
        guard let output = generator.outputImage,
            let modules = Self.renderer.createCGImage(output, from: output.extent)
        else { throw CaptureError.tooLarge }
        try Task.checkCancellation()
        // Core Image normally adds one white module per side. Keep the
        // actual 21 + 4n symbol for independent display and export sizing.
        let border = modules.width % 4 == 3 ? 1 : 0
        let count = modules.width - 2 * border
        guard modules.height == modules.width, (21...177).contains(count), count % 4 == 1,
              let symbol = modules.cropping(to: CGRect(x: border, y: border, width: count, height: count))
        else { throw CaptureError.invalidImage }
        self.symbol = symbol
        let scale = side / (count + 8)
        guard scale > 0 else { throw CaptureError.tooLarge }
        let width = count * scale
        let margin = (side - width) / 2
        // An opaque grayscale plane is sufficient for a black-on-white code.
        guard
            let context = CGContext(
                data: nil, width: side, height: side, bitsPerComponent: 8,
                bytesPerRow: 0, space: CGColorSpaceCreateDeviceGray(),
                bitmapInfo: CGImageAlphaInfo.none.rawValue)
        else {
            throw CaptureError.invalidImage
        }
        context.interpolationQuality = .none
        context.setShouldAntialias(false)
        context.setFillColor(CGColor(gray: 1, alpha: 1))
        context.fill(CGRect(x: 0, y: 0, width: side, height: side))
        context.draw(symbol, in: CGRect(x: margin, y: margin, width: width, height: width))
        guard let result = context.makeImage() else { throw CaptureError.invalidImage }
        try Task.checkCancellation()
        preview = result
        // Rows within a module are identical. A fixed PNG Up filter avoids
        // probing every predictor on every row of the 2048 px editing path.
        let bytes = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(bytes, UTType.png.identifier as CFString, 1, nil)
        else { throw CaptureError.invalidImage }
        CGImageDestinationAddImage(destination, result, [
            kCGImagePropertyPNGDictionary: [kCGImagePropertyPNGCompressionFilter: IMAGEIO_PNG_FILTER_UP]
        ] as CFDictionary)
        guard CGImageDestinationFinalize(destination) else { throw CaptureError.invalidImage }
        try Task.checkCancellation()
        png = bytes as Data
        request = input
    }
}

/// The preview is a separate raster target. Shrinking the exported canvas
/// can erase entire modules at 1x, especially for 256 px version 40 codes.
struct QRGenerationLayout {
    let side: CGFloat
    let center: CGPoint
    let symbolSide: CGFloat
    let symbolCenter: CGFloat

    init(container: CGSize, scale: CGFloat, modules: Int) {
        let suggested = min(container.height * 0.82, container.width * 0.64)
        // Leave the four-module quiet zone inside the card's curved corners.
        let corners = 2 * ceil(3 * scale)
        let cells = CGFloat(modules + 8)
        let pixels = max((suggested * scale).rounded(), cells * max(1, floor(scale)) + corners)
        side = pixels / scale
        let extent = CGFloat(modules) * floor((pixels - corners) / cells)
        symbolSide = extent / scale
        symbolCenter = (floor((pixels - extent) / 2) + extent / 2) / scale
        func aligned(_ point: CGFloat) -> CGFloat {
            ((point * scale - pixels / 2).rounded() + pixels / 2) / scale
        }
        center = CGPoint(x: aligned(container.width * 0.5), y: aligned(container.height * 0.5))
    }
}

/// Serialize large encodes and drop superseded work before allocating the next canvas.
private actor QRRenderer {
    static let shared = QRRenderer()
    func render(_ input: QRRequest) throws -> QRArtwork {
        try Task.checkCancellation()
        return try QRArtwork(text: input.text, side: input.side)
    }
}

@MainActor enum ImageExport {
    static func destination(name: String) throws -> URL {
        let dialog = NSSavePanel()
        dialog.allowedContentTypes = [.png]
        dialog.nameFieldStringValue = name + ".png"
        dialog.canCreateDirectories = true
        guard dialog.runModal() == .OK, let url = dialog.url else { throw CancellationError() }
        return url
    }

    static func png(_ bytes: Data, name: String) throws {
        try bytes.write(to: destination(name: name), options: .atomic)
    }

    @concurrent static func writePNG(_ bytes: Data, to url: URL) async throws {
        try bytes.write(to: url, options: .atomic)
    }
}

@MainActor @Observable final class QRGeneration {
    // Restoring identical bytes can reuse a preview, but must not authorize a
    // command from before the edit, size change or input-method composition.
    private(set) var revision = 0
    var input: QRRequest { didSet { if oldValue != input { revision &+= 1 } } }
    var composing = false { didSet { if oldValue != composing { revision &+= 1 } } }
    private var artwork: QRArtwork?
    private var failure: QRRequest?

    init(text: String) { input = QRRequest(text: text, side: 512) }

    // Read this again when invoking an action. The previous image can still
    // exist between a native edit and SwiftUI cancelling its rendering task.
    var current: QRArtwork? { !composing && artwork?.request == input ? artwork : nil }
    var failed: Bool { !composing && failure == input }
    var target: QRRequest? { !composing && input.valid ? input : nil }

    func update() async {
        guard let request = target else {
            artwork = nil
            failure = nil
            return
        }
        guard current == nil else { return }
        artwork = nil
        failure = nil
        do {
            try await Task.sleep(for: .milliseconds(90))
            let fresh = try await QRRenderer.shared.render(request)
            try Task.checkCancellation()
            if target == request { artwork = fresh }
        } catch {
            if !Task.isCancelled && target == request { failure = request }
        }
    }
}

private struct QRActionStyle: ButtonStyle {
    @Environment(\.isEnabled) private var enabled
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    var primary = false

    func makeBody(configuration: Configuration) -> some View {
        let accented = primary && enabled
        configuration.label
            .font(.body.weight(.medium)).labelStyle(.titleAndIcon)
            .floatingPress(configuration.isPressed, reduceMotion: reduceMotion)
            .padding(.horizontal, 14).frame(height: 32)
            .contentShape(Capsule())
            .foregroundStyle(accented ? Color.white : .primary)
            // Tint the action inside the glass. A tinted Glass effect can
            // leave the entire QR preview empty when cached by AppKit.
            .background { if accented { Capsule().fill(.tint.opacity(0.84)) } }
            .floatingGlass(radius: 16, interactive: enabled)
            .opacity(enabled ? 1 : 0.45)
    }
}

struct GenerateCodeView: View {
    @Bindable var model: QRGeneration
    @Environment(\.displayScale) private var displayScale
    enum Action { case pin, save, copy }

    let output: (CaptureDocument, Bool) -> Void
    var isCurrent: (QRGeneration) -> Bool = { _ in true }
    let message: (String) -> Void
    @FocusState private var typing: Bool

    init(text: String, output: @escaping (CaptureDocument, Bool) -> Void,
         message: @escaping (String) -> Void) {
        model = QRGeneration(text: text)
        self.output = output
        self.message = message
    }

    private var request: QRRequest { model.input }
    private var current: QRArtwork? { model.current }

    func delivery(_ action: Action) -> () -> Void {
        let revision = model.revision
        return { deliver(action, revision: revision) }
    }

    func deliver(_ action: Action, revision: Int? = nil,
                 choose: @MainActor () throws -> URL = { try ImageExport.destination(name: "二维码") }) {
        let expected = revision ?? model.revision
        func active() -> Bool { isCurrent(model) && model.revision == expected }
        guard active(), let image = current else { return }
        switch action {
        case .copy, .pin:
            output(image.document, action == .pin)
        case .save:
            do {
                let url = try choose()
                // NSSavePanel runs its own event loop. The editor may have
                // closed, been replaced, or changed during that interval.
                guard active(), current?.request == image.request else { return }
                try image.png.write(to: url, options: .atomic)
            } catch is CancellationError {
                return
            } catch {
                if active() { message(error.localizedDescription) }
            }
        }
    }

    private var preview: some View {
        GeometryReader { geo in
            let layout = QRGenerationLayout(container: geo.size, scale: displayScale, modules: current?.symbol.width ?? 0)
            ZStack {
                if let current {
                    RoundedRectangle(cornerRadius: 9, style: .continuous).fill(.white)
                    Canvas { context, size in
                        context.withCGContext { drawing in
                            drawing.interpolationQuality = .none
                            drawing.setShouldAntialias(false)
                            drawing.translateBy(x: 0, y: size.height)
                            drawing.scaleBy(x: 1, y: -1)
                            drawing.draw(current.symbol, in: CGRect(origin: .zero, size: size))
                        }
                    }
                    .frame(width: layout.symbolSide, height: layout.symbolSide)
                    .position(x: layout.symbolCenter, y: layout.symbolCenter)
                    .accessibilityLabel("二维码预览")
                } else if model.composing {
                    Image(systemName: "qrcode").font(.system(size: 42, weight: .light))
                        .foregroundStyle(.secondary).accessibilityLabel("等待确认输入")
                } else if !request.valid || model.failed {
                    VStack(spacing: 11) {
                        Image(systemName: request.tooLong ? "exclamationmark.triangle" : "qrcode")
                            .font(.system(size: 42, weight: .light))
                        Text(request.tooLong ? "请缩短内容" : model.failed ? "无法生成二维码" : "输入文字或网址")
                            .font(.callout).multilineTextAlignment(.center)
                    }.foregroundStyle(.secondary).padding(8)
                } else {
                    ProgressView().controlSize(.small)
                }
            }
            .frame(width: layout.side, height: layout.side)
            .position(layout.center)
        }.frame(minHeight: 202, idealHeight: 300, maxHeight: 410).clipped()
    }

    private var editor: some View {
        HStack(alignment: .top, spacing: 6) {
            Image(systemName: request.tooLong || SafeLink.url(request.text) == nil ? "text.alignleft" : "link")
                .foregroundStyle(.secondary).frame(width: 18, height: 20)
            ZStack(alignment: .topLeading) {
                if request.text.isEmpty && !model.composing {
                    Text("输入文字或网址").foregroundStyle(.tertiary).padding(.leading, 5).padding(.top, 1)
                }
                VerbatimTextArea(text: $model.input.text, label: "二维码内容",
                                 inset: .zero, composing: $model.composing)
                    .focused($typing)
            }
            if !request.text.isEmpty && !model.composing {
                Button {
                    model.input.text = ""
                    typing = true
                } label: {
                    Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary).frame(
                        width: 20, height: 20)
                }.buttonStyle(.plain).help("清空内容").accessibilityLabel("清空内容")
            }
        }.font(.body).padding(10).frame(minHeight: 62, idealHeight: 78, maxHeight: 94)
            .background(.background, in: RoundedRectangle(cornerRadius: 11))
            .overlay(
                RoundedRectangle(cornerRadius: 11)
                    .strokeBorder(
                        typing ? Color.accentColor.opacity(0.8) : .primary.opacity(0.14),
                        lineWidth: typing ? 1.5 : 1))
    }

    var body: some View {
        VStack(spacing: 0) {
            preview
            VStack(spacing: 12) {
                editor
                HStack {
                    if request.tooLong {
                        Text("最多 2331 字节").foregroundStyle(.orange)
                    } else if model.failed {
                        Text("请尝试其他尺寸或修改内容").foregroundStyle(.orange)
                    } else {
                        Text("输出尺寸").foregroundStyle(.secondary)
                    }
                    Spacer()
                    Picker("输出尺寸", selection: $model.input.side) {
                        ForEach([256, 512, 1024, 2048], id: \.self) { side in
                            Text(verbatim: "\(side) px").tag(side)
                        }
                    }.labelsHidden().fixedSize().frame(minWidth: 92)
                }
                Divider()
                GlassEffectContainer(spacing: 8) {
                    HStack(spacing: 12) {
                        Button("贴屏", systemImage: "pin", action: delivery(.pin))
                            .buttonStyle(QRActionStyle()).help("把二维码贴在屏幕上")
                        Spacer(minLength: 0)
                        Button("另存…", action: delivery(.save))
                            .buttonStyle(QRActionStyle()).keyboardShortcut("s")
                        Button("复制图片", action: delivery(.copy))
                            .buttonStyle(QRActionStyle(primary: true)).keyboardShortcut(.return, modifiers: .command)
                            .help("复制二维码图片 ⌘↩")
                    }.controlSize(.large).disabled(current == nil)
                }
            }.padding(.horizontal, 18).padding(.vertical, 16)
        }
        .background(Color(nsColor: .windowBackgroundColor))
        .onAppear { typing = true }
        .task(id: model.target) { await model.update() }
    }
}

/// Only the rendered image and current exclusions participate in scanning. Never
/// consult the original, a lower resolution thumbnail, or a later clipboard value.
struct QRScanRequest: Equatable, Sendable {
    let id: UUID
    let pixels: Data
    let markup: Data?
    let supplied: [CaptureQR]?
    let attempt: Int

    init(_ doc: CaptureDocument, supplied: [CaptureQR]? = nil, attempt: Int = 0) {
        id = doc.id
        pixels = doc.composite
        markup = doc.markup
        // A retry must consult the reader, not replay a failed preflight.
        self.supplied = attempt == 0 ? supplied : nil
        self.attempt = attempt
    }

    static func == (lhs: Self, rhs: Self) -> Bool {
        guard lhs.id == rhs.id, lhs.attempt == rhs.attempt, lhs.markup == rhs.markup, lhs.pixels == rhs.pixels,
              lhs.supplied?.count == rhs.supplied?.count else { return false }
        guard let a = lhs.supplied, let b = rhs.supplied else { return true }
        // Swift String equality treats composed and decomposed characters as
        // equivalent. The payload must retain the original UTF-8 representation.
        return zip(a, b).allSatisfy {
            $0.payload.utf8.elementsEqual($1.payload.utf8)
                && QRPreviewLayout.validBox($0.bounds) == QRPreviewLayout.validBox($1.bounds)
        }
    }

    private static func visible(_ code: CaptureQR, input: RecognitionInput) -> Bool {
        guard let box = QRPreviewLayout.validBox(code.bounds) else { return input.masks.isEmpty }
        let vision = CGRect(x: box.minX, y: 1 - box.maxY, width: box.width, height: box.height)
        if !input.masks.isEmpty && !CGRect(x: 0, y: 0, width: 1, height: 1).contains(vision) { return false }
        return input.permits(vision)
    }

    func load(with reader: any CaptureImageReading) async throws -> QRScanResult {
        try Task.checkCancellation()
        guard !pixels.isEmpty else {
            return QRScanResult(request: self, warning: "原图不可用，请连接图片卷后重新打开。")
        }
        var image: CGImage?
        do {
            let input = try RecognitionInput(CaptureDocument(original: pixels, composite: pixels, markup: markup))
            try Task.checkCancellation()
            image = try previewImage(input.image)
            let candidates: [CaptureQR]
            if let supplied {
                candidates = supplied
            } else {
                try Task.checkCancellation()
                candidates = try await reader.detectQR(input)
            }
            try Task.checkCancellation()
            // Even a warning would disclose a code hidden by a mask.
            let visible = candidates.filter { Self.visible($0, input: input) }
            let codes = visible.filter { !$0.payload.isEmpty }
            if codes.isEmpty, !visible.isEmpty { throw CaptureError.unreadableQR }
            return QRScanResult(request: self, image: image, codes: codes)
        } catch {
            try Task.checkCancellation()
            return QRScanResult(request: self, image: image, warning: error.localizedDescription)
        }
    }

    /// Build the preview from the exact oriented, redacted buffer given to
    /// the reader. Decoding the composite again could reveal covered pixels.
    private func previewImage(_ image: CGImage) throws -> CGImage {
        let longest = max(image.width, image.height)
        guard longest > 1536 else { return image }
        let scale = 1536 / CGFloat(longest)
        let size = CGSize(width: max(1, (CGFloat(image.width) * scale).rounded()),
                          height: max(1, (CGFloat(image.height) * scale).rounded()))
        let context = try CaptureBitmap.context(size, space: image.colorSpace)
        context.interpolationQuality = .high
        context.draw(image, in: CGRect(origin: .zero, size: size))
        guard let preview = context.makeImage() else { throw CaptureError.invalidImage }
        return preview
    }
}

struct QRScanResult: Sendable {
    let request: QRScanRequest
    var image: CGImage?
    var codes: [CaptureQR] = []
    var warning: String?
}

@MainActor final class QRScanSession: ObservableObject {
    @Published private(set) var response: QRScanResult?
    @Published private(set) var index = 0
    @Published private(set) var zoomed = false
    private var generation = UUID()

    func clear() {
        generation = UUID()
        response = nil
        index = 0
        zoomed = false
    }

    func read(_ key: QRScanRequest, with reader: any CaptureImageReading, isCurrent: () -> Bool = { true }) async {
        // A task from a dismissed panel can start after the replacement has
        // already published its codes. It must not clear that response.
        let opening = generation
        guard !Task.isCancelled, isCurrent(), opening == generation else { return }
        clear()
        let ticket = generation
        // The source check can itself dismiss the window and clear this
        // session. Revalidate the read after the callback returns.
        guard let next = try? await key.load(with: reader), ticket == generation,
              isCurrent(), !Task.isCancelled, ticket == generation else { return }
        response = next
    }

    func select(_ candidate: Int, for key: QRScanRequest, canAct: () -> Bool = { true }) {
        guard canAct(), let response, response.request == key, response.codes.indices.contains(candidate) else { return }
        if QRPreviewLayout.visibleBox(response.codes[candidate].bounds) == nil { zoomed = false }
        index = candidate
    }

    func move(_ direction: MoveCommandDirection, for key: QRScanRequest, canAct: () -> Bool) {
        guard direction == .left || direction == .right else { return }
        select(index + (direction == .left ? -1 : 1), for: key, canAct: canAct)
    }

    func toggleZoom(for key: QRScanRequest, at position: Int, canAct: () -> Bool) {
        guard text(for: key, at: position, canAct: canAct) != nil, let response,
              QRPreviewLayout.visibleBox(response.codes[position].bounds) != nil else { return }
        zoomed.toggle()
    }

    func text(for key: QRScanRequest, at position: Int, canAct: () -> Bool = { true }) -> String? {
        guard canAct(), let response, response.request == key, index == position, response.codes.indices.contains(position)
        else { return nil }
        return response.codes[position].payload
    }

    static func preview(_ text: String) -> String {
        text.replacingOccurrences(of: "\0", with: "␀")
    }

    static func browserURL(_ text: String) -> URL? {
        SafeLink.url(text)
    }
}

struct QRPreviewLayout {
    let image: CGRect
    private let area: CGRect

    init(pixels: CGSize, available: CGSize, focus: CGRect? = nil) {
        guard pixels.width > 0, pixels.height > 0, available.width > 0, available.height > 0,
              [pixels.width, pixels.height, available.width, available.height].allSatisfy(\.isFinite) else {
            image = .zero
            area = .zero
            return
        }
        area = CGRect(origin: .zero, size: available)
        let fit = min(available.width / pixels.width, available.height / pixels.height)
        let target = focus.flatMap(Self.visibleBox)
        var scale = fit
        if let target {
            let detail = min(available.width / (pixels.width * target.width),
                             available.height / (pixels.height * target.height))
            scale = max(fit, min(fit * 12, detail * 0.8))
        }
        let size = CGSize(width: pixels.width * scale, height: pixels.height * scale)
        func offset(_ span: CGFloat, _ length: CGFloat, _ center: CGFloat) -> CGFloat {
            guard length > span else { return (span - length) / 2 }
            return min(0, max(span - length, span / 2 - length * center))
        }
        image = CGRect(
            x: offset(available.width, size.width, target?.midX ?? 0.5),
            y: offset(available.height, size.height, target?.midY ?? 0.5),
            width: size.width, height: size.height)
    }

    static func validBox(_ bounds: CGRect) -> CGRect? {
        guard !bounds.isInfinite, bounds.size.width > 0, bounds.size.height > 0,
              bounds.minX.isFinite, bounds.maxX.isFinite, bounds.minY.isFinite, bounds.maxY.isFinite else { return nil }
        return bounds
    }

    static func visibleBox(_ bounds: CGRect) -> CGRect? {
        guard let bounds = validBox(bounds) else { return nil }
        let clipped = bounds.intersection(CGRect(x: 0, y: 0, width: 1, height: 1))
        return clipped.isEmpty ? nil : clipped
    }

    func box(_ bounds: CGRect) -> CGRect? {
        guard let clipped = Self.visibleBox(bounds), !image.isEmpty else { return nil }
        let rect = CGRect(
            x: image.minX + clipped.minX * image.width, y: image.minY + clipped.minY * image.height,
            width: clipped.width * image.width, height: clipped.height * image.height)
        return rect.intersects(area) ? rect : nil
    }

    /// Give a direct hit priority over a neighboring code's enlarged touch area.
    func hit(_ point: CGPoint, in codes: [CaptureQR]) -> Int? {
        guard area.contains(point) else { return nil }
        var nearest: Int?
        var distance = CGFloat.infinity
        for (i, code) in codes.enumerated() {
            guard let rect = box(code.bounds) else { continue }
            if rect.contains(point) { return i }
            let dx = max(0, max(rect.minX - point.x, point.x - rect.maxX))
            let dy = max(0, max(rect.minY - point.y, point.y - rect.maxY))
            let gap = hypot(dx, dy)
            if gap <= 8, gap < distance {
                nearest = i
                distance = gap
            }
        }
        return nearest
    }

    /// Prefer the edge of each code, keeping its center visible. Crowded
    /// previews retain the numbered selector even if a badge cannot fit.
    func badges(_ codes: [CaptureQR]) -> [Int: CGPoint] {
        guard codes.count > 1, area.width >= 32, area.height >= 32 else { return [:] }
        var locations = [Int: CGPoint]()
        let frames = codes.map { box($0.bounds) }
        let safe = area.insetBy(dx: 16, dy: 16)
        for (i, frame) in frames.enumerated() {
            guard let rect = frame else { continue }
            let choices = [
                CGPoint(x: rect.minX - 19, y: rect.midY), CGPoint(x: rect.maxX + 19, y: rect.midY),
                CGPoint(x: rect.midX, y: rect.minY - 19), CGPoint(x: rect.midX, y: rect.maxY + 19),
            ]
            let location = choices.first { point in
                safe.contains(point)
                    && !locations.values.contains { hypot(point.x - $0.x, point.y - $0.y) < 32 }
                    && !frames.contains { $0?.insetBy(dx: -16, dy: -16).contains(point) == true }
            }
            if let location { locations[i] = location }
        }
        return locations
    }
}

struct ScanPreview: View {
    let image: CGImage
    let codes: [CaptureQR]
    let index: Int
    let zoomed: Bool
    let select: (Int) -> Void
    @FocusState private var focused: Bool

    var body: some View {
        GeometryReader { geo in
            let focus = zoomed && codes.indices.contains(index) ? codes[index].bounds : nil
            let layout = QRPreviewLayout(pixels: image.captureSize, available: geo.size, focus: focus)
            let badges = layout.badges(codes)
            Canvas { context, _ in
                context.withCGContext { drawing in
                    drawing.interpolationQuality = zoomed ? .none : .high
                    drawing.translateBy(x: layout.image.minX, y: layout.image.maxY)
                    drawing.scaleBy(x: 1, y: -1)
                    drawing.draw(image, in: CGRect(origin: .zero, size: layout.image.size))
                }
            }
            ForEach(codes.indices, id: \.self) { i in
                if let rect = layout.box(codes[i].bounds) {
                    RoundedRectangle(cornerRadius: 6)
                        .stroke(.white.opacity(i == index ? 0.94 : 0.5), lineWidth: i == index ? 4 : 2)
                        .overlay {
                            if i == index {
                                RoundedRectangle(cornerRadius: 6).stroke(Color.accentColor, lineWidth: 2)
                            }
                        }
                        .frame(width: rect.width + 5, height: rect.height + 5)
                        .position(x: rect.midX, y: rect.midY)
                        .accessibilityHidden(true)
                }
            }
            Color.clear.contentShape(Rectangle()).onTapGesture { point in
                if let i = layout.hit(point, in: codes) {
                    select(i)
                    focused = true
                }
            }
            GlassEffectContainer(spacing: 2) {
                ZStack(alignment: .topLeading) {
                    ForEach(codes.indices, id: \.self) { i in
                        if let point = badges[i] {
                            Button {
                                select(i)
                                focused = true
                            } label: {
                                Text(verbatim: String(i + 1))
                                    .font(.body.weight(.semibold).monospacedDigit())
                                    .lineLimit(1).minimumScaleFactor(0.65)
                                    .foregroundStyle(.white)
                                    .frame(width: 30, height: 30)
                                    .background(i == index ? Color.accentColor : .black.opacity(0.62), in: Circle())
                                    .contentShape(Circle())
                            }
                            .buttonStyle(.plain)
                            .floatingGlass(radius: 15)
                            .overlay(Circle().strokeBorder(.white.opacity(0.6)).allowsHitTesting(false))
                            .position(point)
                            .help("查看第 \(i + 1) 个二维码").accessibilityLabel("二维码 \(i + 1)")
                            .accessibilityAddTraits(i == index ? .isSelected : [])
                        }
                    }
                }.frame(width: geo.size.width, height: geo.size.height)
            }
        }
        .clipped().contentShape(Rectangle())
        .padding(10).frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(.quaternary.opacity(0.5), in: RoundedRectangle(cornerRadius: 16))
        .panelKeyboardFocus($focused, enabled: codes.count > 1)
        .onAppear { focused = codes.count > 1 }
        .accessibilityLabel("二维码预览")
        .accessibilityHint(codes.count > 1 ? "用左右方向键切换二维码" : "")
    }
}

struct ScanCodeView: View {
    let doc: CaptureDocument
    let reader: any CaptureImageReading
    let results: [CaptureQR]?
    var input: InputCoordinator?
    var isCurrent: () -> Bool = { true }
    var canAct: () -> Bool = { true }
    let action: (ContentAction, String) -> Void
    @StateObject private var session = QRScanSession()
    @State private var attempt = 0
    @Environment(\.openURL) private var openURL

    private func controls(_ codes: [CaptureQR], selected: Int, key: QRScanRequest) -> some View {
        HStack(spacing: 5) {
            Button("上一个二维码", systemImage: "chevron.left") { session.move(.left, for: key, canAct: canAct) }
                .labelStyle(.iconOnly).disabled(selected == 0).help("上一个二维码（←）")
            Menu {
                ForEach(codes.indices, id: \.self) { i in
                    Button { session.select(i, for: key, canAct: canAct) } label: {
                        let preview = QRScanSession.preview(String(codes[i].payload.prefix(28)))
                        let title = "\(i + 1)  " + preview.split(whereSeparator: { $0.isWhitespace }).joined(separator: " ")
                        if i == selected { Label(title, systemImage: "checkmark") }
                        else { Text(verbatim: title) }
                    }
                }
            } label: {
                Text("\(selected + 1) / \(codes.count)").font(.callout.monospacedDigit())
            }
            .fixedSize().menuStyle(.borderlessButton)
            .accessibilityLabel("选择二维码，当前第 \(selected + 1) 个，共 \(codes.count) 个")
            Button("下一个二维码", systemImage: "chevron.right") { session.move(.right, for: key, canAct: canAct) }
                .labelStyle(.iconOnly).disabled(selected == codes.count - 1).help("下一个二维码（→）")
        }.controlSize(.small)
    }

    private func tool(_ title: String, _ symbol: String, _ choice: ContentAction, key: QRScanRequest, at selected: Int) -> some View {
        Button {
            if let value = session.text(for: key, at: selected, canAct: canAct) { action(choice, value) }
        } label: {
            Image(systemName: symbol).font(.system(size: 17)).foregroundStyle(.primary)
                .frame(width: 30, height: 30).contentShape(Circle())
        }.buttonStyle(.plain).help(title).accessibilityLabel(title)
    }

    private func result(_ codes: [CaptureQR], key: QRScanRequest, at selected: Int) -> some View {
        let text = codes[selected].payload
        let url = QRScanSession.browserURL(text)
        return VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                if let url {
                    Button {
                        guard let value = session.text(for: key, at: selected, canAct: canAct),
                              let destination = QRScanSession.browserURL(value), destination == url else { return }
                        openURL(destination)
                    } label: {
                        Label("在浏览器打开", systemImage: "arrow.up.forward.square")
                    }.buttonStyle(.link).help(url.absoluteString)
                } else {
                    Label("识别结果", systemImage: "text.alignleft")
                        .font(.callout.weight(.medium)).foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
                if QRPreviewLayout.visibleBox(codes[selected].bounds) != nil {
                    let title = session.zoomed ? "显示整张图片" : "放大所选二维码"
                    Button(title, systemImage: session.zoomed ? "minus.magnifyingglass" : "plus.magnifyingglass") {
                        session.toggleZoom(for: key, at: selected, canAct: canAct)
                    }.controlSize(.small).labelStyle(.iconOnly).help(title)
                }
                if codes.count > 1 { controls(codes, selected: selected, key: key) }
            }
            let content = Text(verbatim: QRScanSession.preview(text)).font(.system(size: 14)).textSelection(.enabled)
                .fixedSize(horizontal: false, vertical: true)
                .frame(maxWidth: .infinity, alignment: .leading)
            ViewThatFits(in: .vertical) {
                content
                ScrollView { content }
            }.id(selected).frame(minHeight: 32, idealHeight: 70, maxHeight: 155, alignment: .top)
            Divider()
            GlassEffectContainer(spacing: 8) {
                HStack(spacing: 8) {
                    HStack(spacing: 3) {
                        tool("贴成文字", "pin", .pin, key: key, at: selected)
                        tool("存笔记", "square.and.pencil", .note, key: key, at: selected)
                        if let input {
                            FollowUpStrip(input: input, text: text) { choice in
                                {
                                    guard let value = session.text(for: key, at: selected, canAct: canAct) else { return }
                                    action(choice, value)
                                }
                            }.layoutPriority(-1)
                        }
                    }.padding(4).floatingGlass(radius: 19)
                    Spacer(minLength: 0)
                    Button("复制原文", systemImage: "doc.on.doc") {
                        if let value = session.text(for: key, at: selected, canAct: canAct) { action(.copy, value) }
                    }.buttonStyle(QRActionStyle(primary: true))
                }
            }
        }
    }

    var body: some View {
        let key = QRScanRequest(doc, supplied: results, attempt: attempt)
        VStack(alignment: .leading, spacing: 14) {
            if let response = session.response, response.request == key {
                if let image = response.image {
                    ScanPreview(image: image, codes: response.codes, index: session.index, zoomed: session.zoomed) {
                        session.select($0, for: key, canAct: canAct)
                    }
                    .onMoveCommand { session.move($0, for: key, canAct: canAct) }
                    .frame(minHeight: 90, idealHeight: 290)
                }
                if response.codes.indices.contains(session.index) {
                    result(response.codes, key: key, at: session.index)
                } else if let warning = response.warning {
                    if response.image == nil {
                        ContentUnavailableView("图片不可用", systemImage: "photo.badge.exclamationmark",
                                               description: Text(verbatim: warning))
                            .frame(maxWidth: .infinity, maxHeight: .infinity)
                    } else {
                        HStack(spacing: 9) {
                            Image(systemName: "exclamationmark.triangle").foregroundStyle(.orange)
                            let explanation = Text(verbatim: warning).textSelection(.enabled)
                                .frame(maxWidth: .infinity, alignment: .leading)
                            ViewThatFits(in: .vertical) {
                                explanation.fixedSize(horizontal: false, vertical: true)
                                ScrollView { explanation }
                            }.frame(maxHeight: 70)
                            Button("重试") {
                                guard canAct() else { return }
                                session.clear()
                                attempt += 1
                            }
                        }.frame(maxWidth: .infinity).padding(.vertical, 6)
                    }
                } else {
                    Label("没有找到可读取的二维码", systemImage: "qrcode.viewfinder")
                        .frame(maxWidth: .infinity).foregroundStyle(.secondary).padding(.vertical, 8)
                }
            } else {
                ProgressView("正在本地识别…").frame(maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .padding(16)
        .task(id: key) { await session.read(key, with: reader, isCurrent: isCurrent) }
        .onDisappear { session.clear() }
    }
}
