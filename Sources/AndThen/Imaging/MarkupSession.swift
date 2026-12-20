import Combine
import CoreGraphics
import Foundation

/// One editable image, independent of its host, input method and display scale.
/// Full pixels stay local. Each frozen revision carries its own visible layers.
@MainActor final class MarkupSession {
    @Published private(set) var revision = 0
    private(set) var base: CGImage
    private var fullImage: CGImage
    private var original: Data?
    private var reusablePNG = true
    private let documentID: UUID
    var editOrigin: CaptureEditRevision?
    var captureSource: CaptureDocument.Source = .frontmost
    private(set) var markup: CaptureMarkup
    private var cached: CGImage?
    private var past = [CaptureMarkup](), future = [CaptureMarkup]()
    private var frameEdit: (key: PartialKeyPath<CaptureBeauty>, revision: Int, time: TimeInterval)?
    private var styleOrigin: [CaptureMark]?
    private var wheelEdit: (id: UUID, revision: Int, time: TimeInterval)?

    var editingStyle: Bool { styleOrigin != nil }
    var canUndo: Bool { !past.isEmpty }
    var canRedo: Bool { !future.isEmpty }
    var hasMasks: Bool { !markup.masks(size: base.captureSize).isEmpty }
    var visibleMasks: [CGRect] { visibleMarkup(markup).masks(size: base.captureSize) }
    var beauty: CaptureBeauty? { markup.beauty }
    var frameStyle: CaptureBeauty? { markup.frameStyle }
    var outputSize: CGSize { frameStyle?.outputSize(for: base.captureSize) ?? base.captureSize }

    func setFrameStyle(_ style: CaptureBeauty?, adjusting key: PartialKeyPath<CaptureBeauty>?) throws {
        if let style { _ = try style.layout(for: base.captureSize) }
        endStyle()
        let time = ProcessInfo.processInfo.systemUptime
        let continuing = frameEdit.map { $0.key == key && $0.revision == revision && time - $0.time < 0.5 } == true
        if !continuing { past.append(markup) }
        future.removeAll()
        if let style { markup.beauty = style }
        markup.framedSourceSize = style == nil ? nil : base.captureSize
        let restored = continuing && past.last == markup
        if restored { past.removeLast() }
        revision += 1
        frameEdit = restored ? nil : key.map { ($0, revision, time) }
    }

    init(document: CaptureDocument) throws {
        let decoded = try CaptureBitmap.decode(document.original)
        let layers = try CaptureMarkup.decode(document.markup)
        fullImage = decoded.image
        base = try layers.crop?.apply(to: decoded.image) ?? decoded.image
        documentID = document.id
        captureSource = document.source
        if document.editOrigin?.id == document.id { editOrigin = document.editOrigin }
        original = document.original
        // Imports keep their exact original bytes. Exports must always be a single,
        // upright PNG, even when the final edit removes the last annotation.
        reusablePNG = decoded.reusablePNG
        markup = layers
        if let size = markup.framedSourceSize, size != base.captureSize { throw CaptureError.invalidImage }
    }

    init(image: CGImage) {
        fullImage = image
        base = image
        documentID = UUID()
        markup = CaptureMarkup()
    }

    // Keep displaced objects in memory for a subsequent crop expansion or undo.
    // The persisted document and the visible composite must share the same layers.
    func visibleMarkup(_ input: CaptureMarkup) -> CaptureMarkup {
        let frame = CGRect(origin: .zero, size: base.captureSize)
        var result = input
        result.marks = input.marks.filter { $0.reaches(frame) }
        let unit = CGRect(x: 0, y: 0, width: 1, height: 1)
        result.sealedMasks = input.sealedMasks.map { $0.intersection(unit) }.filter { !$0.isEmpty }
        return result
    }

    // Freeze just the crop, never the NSView or the full desktop. The user can
    // keep editing while a previous OCR request is being encoded.
    private struct Frame: Sendable {
        let id: UUID
        let editOrigin: CaptureEditRevision?
        let captureSource: CaptureDocument.Source
        let base: CGImage
        let fullImage: CGImage
        let original: Data?
        let reusablePNG: Bool
        let visible: CaptureMarkup
        let editable: CaptureMarkup
        let cached: CGImage?

        func annotatedImage() throws -> CGImage {
            try cached ?? (visible.marks.isEmpty ? base : MarkupRenderer.render(base, visible))
        }

        func encode() throws -> CaptureDocument {
            let source = try original ?? CaptureBitmap.png(fullImage)
            let rendered = try annotatedImage()
            let composite: Data
            if let style = visible.frameStyle {
                composite = try CaptureBitmap.png(style.render(rendered))
            } else {
                composite = reusablePNG && visible.crop == nil && visible.marks.isEmpty ? source : try CaptureBitmap.png(rendered)
            }
            var doc = CaptureDocument(id: id, original: source, composite: composite, markup: try editable.encoded())
            doc.editOrigin = editOrigin
            doc.source = captureSource
            return doc
        }

        // Automatic detection must not encode the full original or flatten
        // the editable document into PNG just to decode it for Vision.
        @concurrent func recognitionInput() async throws -> RecognitionInput {
            try Task.checkCancellation()
            let rendered = try annotatedImage()
            try Task.checkCancellation()
            return try RecognitionInput(image: visible.frameStyle?.render(rendered) ?? rendered, markup: editable)
        }

        @concurrent func encodeInBackground() async throws -> CaptureDocument {
            try Task.checkCancellation()
            return try encode()
        }
    }

    private var frozenFrame: Frame {
        let visible = visibleMarkup(markup)
        return Frame(id: documentID, editOrigin: editOrigin, captureSource: captureSource,
                     base: base, fullImage: fullImage, original: original, reusablePNG: reusablePNG,
                     visible: visible, editable: markup.crop == nil ? visible : markup, cached: cached)
    }

    func snapshot() throws -> CaptureDocument {
        let doc = try frozenFrame.encode()
        original = doc.original
        return doc
    }

    func recognitionInput() async throws -> RecognitionInput {
        let version = revision
        let input = try await frozenFrame.recognitionInput()
        try Task.checkCancellation()
        guard version == revision, !editingStyle else { throw CancellationError() }
        return input
    }

    func encodedSnapshot() async throws -> CaptureDocument {
        let version = revision
        let doc = try await frozenFrame.encodeInBackground()
        try Task.checkCancellation()
        guard version == revision, !editingStyle else { throw CancellationError() }
        original = doc.original
        return doc
    }

    var cropRect: CGRect { markup.crop?.rect ?? CGRect(origin: .zero, size: fullImage.captureSize) }

    private func layers(for rect: CGRect) -> CaptureMarkup {
        let origin = cropRect.origin
        let offset = CGPoint(x: origin.x - rect.minX, y: origin.y - rect.minY)
        // Discard displaced marks from the frozen desktop before preserving
        // layers outside a reversible editor crop.
        var next = markup.crop == nil ? visibleMarkup(markup) : markup
        for index in next.marks.indices {
            next.marks[index].transform(offset: offset)
        }
        next.crop = rect.size == fullImage.captureSize ? nil : CaptureCrop(originalSize: fullImage.captureSize, rect: rect)
        next.version = next.crop == nil ? 1 : 2
        if next.framedSourceSize != nil { next.framedSourceSize = rect.size }
        return next
    }

    func cropPreview() throws -> CGImage {
        if markup.crop == nil { return try rendered() }
        let full = layers(for: CGRect(origin: .zero, size: fullImage.captureSize))
        return full.marks.isEmpty ? fullImage : try MarkupRenderer.render(fullImage, full)
    }

    func applyCrop(_ rect: CGRect) throws {
        guard !editingStyle, rect != cropRect else { return }
        try CaptureCrop(originalSize: fullImage.captureSize, rect: rect).validate()
        _ = try frameStyle?.layout(for: rect.size)
        let next = layers(for: rect)
        let image = try next.crop?.apply(to: fullImage) ?? fullImage
        past.append(markup)
        future.removeAll()
        base = image
        markup = next
        changed()
    }

    func reframe(image: CGImage, scale: CGFloat, offset: CGPoint,
                 remapMask: (CaptureMark, inout CaptureMark) -> Void = { _, _ in }) {
        endStyle()
        func transform(_ value: [CaptureMark]) -> [CaptureMark] {
            value.map { old in
                var copy = old
                copy.transform(scale: scale, offset: offset)
                if old.tool.isMask { remapMask(old, &copy) }
                return copy
            }
        }
        if !markup.sealedMasks.isEmpty {
            // These exclusions are stored top-down, whereas the crop offset is bottom-up.
            // Clip only on render/save so widening the crop cannot lose a prior exclusion.
            let sx = base.captureSize.width * scale / image.captureSize.width
            let sy = base.captureSize.height * scale / image.captureSize.height
            markup.sealedMasks = markup.sealedMasks.map { rect in
                CGRect(
                    x: rect.minX * sx + offset.x / image.captureSize.width,
                    y: 1 - (1 - rect.minY) * sy - offset.y / image.captureSize.height,
                    width: rect.width * sx, height: rect.height * sy)
            }
        }
        markup.marks = transform(markup.marks)
        func reframed(_ state: CaptureMarkup) -> CaptureMarkup {
            var result = state
            result.marks = transform(state.marks)
            result.sealedMasks = markup.sealedMasks
            if result.framedSourceSize != nil { result.framedSourceSize = image.captureSize }
            return result
        }
        if markup.framedSourceSize != nil { markup.framedSourceSize = image.captureSize }
        past = past.map(reframed)
        future = future.map(reframed)
        fullImage = image
        base = image
        original = nil
        reusablePNG = true
        changed()
    }

    func rendered() throws -> CGImage {
        if let cached { return cached }
        let visible = visibleMarkup(markup)
        let image = visible.marks.isEmpty ? base : try MarkupRenderer.render(base, visible)
        cached = image
        return image
    }
    private func changed() {
        cached = nil
        revision += 1
    }

    func replaceMarks(_ marks: [CaptureMark]) {
        guard marks != markup.marks else { return }
        if !editingStyle {
            past.append(markup)
            future.removeAll()
        }
        markup.marks = marks
        changed()
    }

    /// Decode the previous crop before touching either stack. A failed
    /// restoration leaves the current image and history intact.
    @discardableResult func restore(redo: Bool) throws -> Bool {
        endStyle()
        guard let value = redo ? future.last : past.last else { return false }
        if value.crop != markup.crop {
            base = try value.crop?.apply(to: fullImage) ?? fullImage
        }
        if redo {
            future.removeLast()
            past.append(markup)
        } else {
            past.removeLast()
            future.append(markup)
        }
        markup = value
        changed()
        return true
    }

    func beginStyle() {
        if styleOrigin == nil { styleOrigin = markup.marks }
    }

    func endStyle() {
        guard let before = styleOrigin else { return }
        styleOrigin = nil
        guard before != markup.marks else { return }
        var previous = markup
        previous.marks = before
        past.append(previous)
        future.removeAll()
    }

    func endWheelAdjustment() { wheelEdit = nil }

    func resizeMark(at target: Int, key: WritableKeyPath<CaptureStyle, CGFloat>, value: CGFloat, time: TimeInterval) {
        let id = markup.marks[target].id
        // Commit each tick immediately. A burst only creates one undo step.
        let continuing = wheelEdit.map {
            $0.id == id && $0.revision == revision && (0...0.4).contains(time - $0.time)
        } ?? false
        if !continuing {
            past.append(markup)
            future.removeAll()
        }
        markup.marks[target].style[keyPath: key] = value
        let restored = continuing && past.last?.marks[target].style[keyPath: key] == value
        if restored { past.removeLast() }
        changed()
        wheelEdit = restored ? nil : (id, revision, time)
    }
}
