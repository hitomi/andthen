import AppKit
import Combine

/// Shared drawing state. A pin embeds this view, while desktop overlays draw clipped portions of it.
@MainActor final class MarkupCanvas: NSView, ObservableObject {
    var preferences: CapturePreferences = .shared
    @Published var tool: CaptureTool = .select {
        didSet {
            if editingText, !finishText() { tool = oldValue; return }
            dismissSizeHint()
            setStyleEditing(false)
            selected = nil
            gesture = nil
            correction = nil
            if tool == .watermark && watermark == nil { chooseWatermark() }
            redraw()
        }
    }
    @Published var style = CaptureStyle()
    @Published var nextNumber = 1
    @Published private(set) var selected: Int?
    @Published private(set) var correction: CaptureTool?
    @Published private(set) var revision = 0
    var onChange: (() -> Void)?
    var onError: ((String) -> Void)?
    var onConfirm: (() -> Void)?
    var onPickColor: (() -> Void)?
    @Published private(set) var textEditor: MarkupTextEditor?
    var editingText: Bool { textEditor != nil }
    private var choosingWatermark = false { didSet { onChange?() } }
    var hasInputFocus: Bool { editingText || choosingWatermark }
    private var textBackdrop: CGImage?
    private(set) var base: CGImage
    private var fullImage: CGImage
    private var original: Data?
    private var reusablePNG = true
    private let documentID: UUID
    var editOrigin: CaptureEditRevision?
    var captureSource: CaptureDocument.Source = .frontmost
    private var markup: CaptureMarkup
    private var cached: CGImage?
    private var past = [CaptureMarkup](), future = [CaptureMarkup]()
    private var frameEdit: (key: PartialKeyPath<CaptureBeauty>, revision: Int, time: TimeInterval)?
    private var watermark: Data?
    private var styleOrigin: [CaptureMark]?
    private var wheelEdit: (id: UUID, revision: Int, time: TimeInterval)?
    private var wheelHint: MarkupWheelHint?
    private var numberPreview: CaptureMark?
    private enum Handle { case start, end }
    private struct Gesture {
        var down: CGPoint
        var mark: CaptureMark
        var index: Int?
        var handle: Handle?
        var preview: CaptureMark
    }
    private var gesture: Gesture?
    var isDraggingMark: Bool { gesture != nil }
    var hasUnfinishedEdit: Bool { isDraggingMark || hasInputFocus || styleOrigin != nil }
    var editableMarks: [CaptureMark] { markup.marks }
    var activeTool: CaptureTool {
        if let textEditor { return textEditor.mark.tool }
        guard let selected, markup.marks.indices.contains(selected) else { return tool }
        return markup.marks[selected].tool
    }
    var canUndo: Bool { !past.isEmpty }
    var canRedo: Bool { !future.isEmpty }
    var hasMasks: Bool { !markup.masks(size: base.captureSize).isEmpty }
    var visibleMasks: [CGRect] { visibleMarkup(markup).masks(size: base.captureSize) }
    var beauty: CaptureBeauty? { markup.beauty }
    var frameStyle: CaptureBeauty? { markup.frameStyle }
    var outputSize: CGSize { frameStyle?.outputSize(for: base.captureSize) ?? base.captureSize }

    func setFrameStyle(_ style: CaptureBeauty?, adjusting key: PartialKeyPath<CaptureBeauty>? = nil) {
        guard frameStyle != style, !isDraggingMark, finishText() else { return }
        if let style {
            do { _ = try style.layout(for: base.captureSize) }
            catch { onError?(error.localizedDescription); return }
        }
        setStyleEditing(false)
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
        redraw()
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
        super.init(frame: CGRect(origin: .zero, size: base.captureSize))
        let highest =
            markup.marks.filter { $0.tool == .number }.compactMap { Int($0.text) }
            .filter { (0...99999).contains($0) }.max() ?? 0
        nextNumber = min(99999, highest + 1)
    }
    init(image: CGImage) {
        fullImage = image
        base = image
        documentID = UUID()
        markup = CaptureMarkup()
        super.init(frame: CGRect(origin: .zero, size: base.captureSize))
    }
    required init?(coder: NSCoder) { nil }
    override var acceptsFirstResponder: Bool { true }

    // Keep displaced objects in memory for a subsequent crop expansion or undo.
    // The persisted document and the visible composite must share the same layers.
    private func visibleMarkup(_ input: CaptureMarkup) -> CaptureMarkup {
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

    func encodedSnapshot() async throws -> CaptureDocument {
        let version = revision
        let doc = try await frozenFrame.encodeInBackground()
        try Task.checkCancellation()
        guard version == revision, !hasUnfinishedEdit else { throw CancellationError() }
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
        guard !hasUnfinishedEdit, rect != cropRect else { return }
        try CaptureCrop(originalSize: fullImage.captureSize, rect: rect).validate()
        _ = try frameStyle?.layout(for: rect.size)
        let next = layers(for: rect)
        let image = try next.crop?.apply(to: fullImage) ?? fullImage
        past.append(markup)
        future.removeAll()
        selected = nil
        base = image
        markup = next
        changed()
    }

    func reframe(image: CGImage, scale: CGFloat, offset: CGPoint,
                 remapMask: (CaptureMark, inout CaptureMark) -> Void = { _, _ in }) {
        dismissSizeHint()
        setStyleEditing(false)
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
        gesture = nil
        changed()
    }

    func rendered() throws -> CGImage {
        if let cached { return cached }
        let visible = visibleMarkup(markup)
        let image = visible.marks.isEmpty ? base : try MarkupRenderer.render(base, visible)
        cached = image
        return image
    }
    private func redraw() {
        needsDisplay = true
        onChange?()
    }
    private func changed() {
        cached = nil
        revision += 1
        correction = markup.marks.last?.corrected()?.tool
        redraw()
    }
    private func apply(_ next: [CaptureMark]) {
        setStyleEditing(false)
        guard next != markup.marks else { return }
        gesture = nil
        past.append(markup)
        future.removeAll()
        markup.marks = next
        changed()
    }
    private func finishInteraction() {
        dismissSizeHint()
        setStyleEditing(false)
        if gesture != nil {
            gesture = nil
            redraw()
        }
    }
    private func restore(_ value: CaptureMarkup) -> Bool {
        if value.crop != markup.crop {
            do { base = try value.crop?.apply(to: fullImage) ?? fullImage }
            catch { onError?(error.localizedDescription); return false }
        }
        selected = nil
        markup = value
        return true
    }
    func undoStep() {
        guard finishText() else { return }
        finishInteraction()
        let current = markup
        guard let value = past.last, restore(value) else { return }
        past.removeLast()
        future.append(current)
        changed()
    }
    func redoStep() {
        guard finishText() else { return }
        finishInteraction()
        let current = markup
        guard let value = future.last, restore(value) else { return }
        future.removeLast()
        past.append(current)
        changed()
    }
    func deleteSelection() {
        guard let selected, markup.marks.indices.contains(selected) else { return }
        var next = markup.marks
        next.remove(at: selected)
        self.selected = nil
        apply(next)
    }
    // A continuous slider drag previews every change, but contributes only one undo step.
    func setStyleEditing(_ editing: Bool) {
        if editing {
            if selected != nil, styleOrigin == nil {
                styleOrigin = markup.marks
                onChange?()
            }
        } else if let before = styleOrigin {
            styleOrigin = nil
            if before != markup.marks {
                var previous = markup
                previous.marks = before
                past.append(previous)
                future.removeAll()
                objectWillChange.send()
            }
            onChange?()
        }
    }
    func applyStyle(_ newValue: CaptureStyle) {
        guard style != newValue else { return }
        gesture = nil
        style = newValue
        if let textEditor { textEditor.applyStyle(newValue); return }
        if let selected, markup.marks.indices.contains(selected) {
            var next = markup.marks
            next[selected].style = newValue
            if styleOrigin == nil {
                apply(next)
            } else {
                markup.marks = next
                changed()
            }
        } else {
            redraw()
        }
    }
    func dismissSizeHint() {
        wheelEdit = nil
        wheelHint?.hide()
        wheelHint = nil
        if numberPreview != nil {
            numberPreview = nil
            redraw()
        }
    }

    @discardableResult func adjustSize(_ event: NSEvent, at point: CGPoint,
                                       pixelsPerPoint: CGFloat, host: NSView) -> Bool {
        guard let steps = MarkupSize.steps(for: event), let size = MarkupSize(activeTool),
              !hasUnfinishedEdit, pixelsPerPoint > 0 else { return false }
        var target = selected
        // A freshly placed number does not require a trip to the select tool.
        if tool == .number, let index = hit(point, scale: pixelsPerPoint),
           markup.marks[index].tool == .number {
            target = index
        }
        let key = size.property
        let old = target.map { markup.marks[$0].style[keyPath: key] } ?? style[keyPath: key]
        let value = size.adjusted(old, steps: steps)
        if style[keyPath: key] != value { style[keyPath: key] = value }
        if let target {
            let hadPreview = numberPreview != nil
            numberPreview = nil
            if value != old {
                let id = markup.marks[target].id
                let time = event.timestamp
                // Commit immediately so Copy/Save also works during a burst.
                // Only the first tick in the burst needs a new undo snapshot.
                let continuing = wheelEdit.map {
                    $0.id == id && $0.revision == revision && (0...0.4).contains(time - $0.time)
                } ?? false
                if !continuing {
                    past.append(markup)
                    future.removeAll()
                }
                markup.marks[target].style[keyPath: key] = value
                // Rolling back to the original size must not leave a no-op undo.
                let restored = continuing && past.last?.marks[target].style[keyPath: key] == value
                if restored { past.removeLast() }
                changed()
                wheelEdit = restored ? nil : (id, revision, time)
            } else if hadPreview {
                redraw()
            }
        } else {
            wheelEdit = nil
            if tool == .number {
                numberPreview = CaptureMark(tool: .number, start: point, end: point, text: String(nextNumber), style: style)
                redraw()
            }
        }
        let hint = wheelHint ?? MarkupWheelHint(rootView: FloatingFeedback(text: ""))
        wheelHint = hint
        let label = size.title + " " + Double(value).formatted(.number.precision(.fractionLength(0...1)))
        let clearance = activeTool == .number ? max(28, value * 0.9 / pixelsPerPoint + 8) : 28
        hint.show(label, in: host, near: host.convert(event.locationInWindow, from: nil),
                  clearance: clearance) { [weak self] in
            self?.dismissSizeHint()
        }
        return true
    }

    func acceptCorrection() {
        guard finishText() else { return }
        guard let corrected = markup.marks.last?.corrected() else { return }
        var next = markup.marks
        next[next.count - 1] = corrected
        apply(next)
    }
    func cancelTool() {
        gesture = nil
        selected = nil
        tool = .select
    }
    func chooseWatermark() {
        let dialog = NSOpenPanel()
        dialog.allowedContentTypes = [.png, .jpeg, .tiff, .heic]
        dialog.allowsMultipleSelection = false
        dialog.level = NSWindow.Level(rawValue: NSWindow.Level.screenSaver.rawValue + 6)
        choosingWatermark = true
        defer { choosingWatermark = false }
        guard dialog.runModal() == .OK, let url = dialog.url else {
            if tool == .watermark, watermark == nil { tool = .select }
            return
        }
        do {
            try setWatermark(CaptureBitmap.image(Data(contentsOf: url)))
        } catch {
            onError?(error.localizedDescription)
            if tool == .watermark, watermark == nil { tool = .select }
        }
    }

    func setWatermark(_ image: CGImage) throws {
        let data = try CaptureBitmap.png(image)
        watermark = data
        guard let selected, activeTool == .watermark else { return }
        var next = markup.marks
        next[selected].watermark = data
        apply(next)
    }

    private func hit(_ p: CGPoint, scale: CGFloat, textOnly: Bool = false) -> Int? {
        // Redactions always paint above ordinary annotations, independent
        // of insertion order. Hidden labels and lens handles must not win.
        if let index = markup.marks.lastIndex(where: { $0.tool == .mask && $0.bounds.integral.contains(p) })
            ?? markup.marks.lastIndex(where: { $0.tool.isMask && $0.bounds.integral.contains(p) })
        {
            return textOnly ? nil : index
        }
        return markup.marks.lastIndex { item in
            if textOnly && item.tool != .text && item.tool != .number { return false }
            let rect = item.contentBounds
            let tolerance = item.style.width / 2 + 5 * scale
            let outer = rect.insetBy(dx: -tolerance, dy: -tolerance)
            if item.tool == .lens {
                let radius = item.style.strength * 5
                if hypot(item.end.x - p.x, item.end.y - p.y) <= radius + tolerance
                    || hypot(item.start.x - p.x, item.start.y - p.y) <= radius / item.style.magnification
                        + tolerance
                {
                    return true
                }
            }
            if item.tool == .measure, item.measurementLabel.bounds.contains(p) { return true }
            guard outer.contains(p) else { return false }
            // Outlines should not turn their empty interiors into invisible drag targets.
            let inner = rect.insetBy(dx: tolerance, dy: tolerance)
            switch item.tool {
            case .rectangle:
                return inner.isEmpty || !inner.contains(p)
            case .oval:
                return CGPath(ellipseIn: outer, transform: nil).contains(p)
                    && (inner.isEmpty || !CGPath(ellipseIn: inner, transform: nil).contains(p))
            case .line, .arrow, .pen, .lens, .measure:
                let line = CGMutablePath()
                line.move(to: item.start)
                for pt in item.points { line.addLine(to: pt) }
                line.addLine(to: item.end)
                return line.copy(
                    strokingWithWidth: tolerance * 2, lineCap: .round,
                    lineJoin: .round, miterLimit: 1
                ).contains(p)
            default: return true
            }
        }
    }

    private func requestText(mark: CaptureMark, existing: Int?, surface: (NSView, CGRect)?) {
        let (host, frame) = surface ?? (self, bounds)
        let editor = MarkupTextEditor(mark, existing: existing)
        guard editor.install(in: host, imageRect: frame, size: base.captureSize, finish: { [weak self] commit in
            self?.finishText(commit: commit)
        }) else {
            onError?("无法在图片上输入文字，请重新点击图片。")
            return
        }
        selected = nil
        style = mark.style
        textEditor = editor
        if let existing {
            // Hide the original once, without mutating history or re-rendering
            // the screenshot for every keystroke.
            var preview = markup
            preview.marks.remove(at: existing)
            textBackdrop = preview.marks.isEmpty ? base : try? MarkupRenderer.render(base, visibleMarkup(preview))
        }
        redraw()
    }

    @discardableResult func finishText(commit: Bool = true) -> Bool {
        guard let editor = textEditor else { return !choosingWatermark }
        if commit {
            guard !editor.field.hasMarkedText() else { return false }
            if editor.number, editor.value == nil {
                onError?("请输入 0 – 99999 的整数，或按 Esc 取消。")
                return false
            }
        }
        let value = editor.value
        editor.remove()
        textEditor = nil
        textBackdrop = nil
        defer { redraw() }
        guard commit, let value else { return true }
        var item = editor.mark
        item.text = value
        var next = markup.marks
        if let existing = editor.existing {
            guard next.indices.contains(existing), next[existing].id == item.id else { return false }
            next[existing] = item
        } else {
            next.append(item)
        }
        if item.tool == .number, let number = Int(value) { nextNumber = min(99999, number + 1) }
        apply(next)
        return true
    }

    /// Returns false when the caller should move the crop or handle default confirmation.
    @discardableResult func begin(at point: CGPoint, clicks: Int, pixelsPerPoint: CGFloat = 1,
                                  surface: (NSView, CGRect)? = nil) -> Bool {
        if editingText { finishText(); return true }
        finishInteraction()
        if clicks >= 2, let index = hit(point, scale: pixelsPerPoint, textOnly: true) {
            requestText(mark: markup.marks[index], existing: index, surface: surface)
            return true
        }
        if clicks >= 2 { return false }
        if tool == .select {
            var handle: Handle?
            if let selected, markup.marks.indices.contains(selected) {
                let item = markup.marks[selected]
                if item.hasHandles {
                    let start = hypot(point.x - item.start.x, point.y - item.start.y)
                    let end = hypot(point.x - item.end.x, point.y - item.end.y)
                    if min(start, end) < 8 * pixelsPerPoint { handle = start < end ? .start : .end }
                }
            }
            guard let index = handle == nil ? hit(point, scale: pixelsPerPoint) : selected else {
                selected = nil
                redraw()
                return false
            }
            let item = markup.marks[index]
            selected = index
            style = item.style
            gesture = Gesture(
                down: point, mark: item, index: index, handle: handle, preview: item)
            redraw()
            return true
        }
        if tool == .text, let index = hit(point, scale: pixelsPerPoint, textOnly: true) {
            requestText(mark: markup.marks[index], existing: index, surface: surface)
            return true
        }
        var mark = CaptureMark(tool: tool, start: point, end: point, style: style)
        if tool == .text {
            requestText(mark: mark, existing: nil, surface: surface)
            return true
        }
        if tool == .number {
            mark.text = String(nextNumber)
            nextNumber = min(99999, nextNumber + 1)
            apply(markup.marks + [mark])
            return true
        }
        if tool == .watermark {
            guard let watermark else {
                chooseWatermark()
                return true
            }
            mark.watermark = watermark
        }
        if tool == .pen { mark.points = [point] }
        gesture = Gesture(down: point, mark: mark, index: nil, handle: .end, preview: mark)
        redraw()
        return true
    }

    func move(to point: CGPoint, shift: Bool) {
        // Mutate the polyline before making any copy of the gesture. Copying the
        // preview first forces an allocation for the whole path on every event.
        if gesture?.index == nil, gesture?.mark.tool == .pen {
            guard gesture?.preview.points.last != point else { return }
            gesture?.preview.points.append(point)
            gesture?.preview.end = point
            redraw()
            return
        }
        guard var control = gesture else { return }
        var mark = control.mark
        let delta = CGPoint(x: point.x - control.down.x, y: point.y - control.down.y)
        if let handle = control.handle {
            // Work relative to the grab point so a click near a handle never nudges the mark.
            if handle == .start { swap(&mark.start, &mark.end) }
            mark.end.x += delta.x
            mark.end.y += delta.y
            if shift, delta != .zero {
                let dx = mark.end.x - mark.start.x
                let dy = mark.end.y - mark.start.y
                switch mark.tool {
                case .rectangle, .oval:
                    let side = min(abs(dx), abs(dy))
                    mark.end = CGPoint(
                        x: mark.start.x + (dx < 0 ? -side : side), y: mark.start.y + (dy < 0 ? -side : side))
                case .line, .arrow, .measure:
                    let angle = (atan2(dy, dx) / (.pi / 4)).rounded() * (.pi / 4)
                    mark.end = CGPoint(
                        x: mark.start.x + cos(angle) * hypot(dx, dy),
                        y: mark.start.y + sin(angle) * hypot(dx, dy))
                default: break
                }
            }
            if handle == .start { swap(&mark.start, &mark.end) }
        } else if delta != .zero {
            mark.transform(offset: delta)
        }
        if mark.start != control.mark.start || mark.end != control.mark.end { mark.maskOrigin = nil }
        control.preview = mark
        gesture = control
        redraw()
    }
    func end(at point: CGPoint, shift: Bool) {
        move(to: point, shift: shift)
        guard let control = gesture else { return }
        gesture = nil
        let candidate = control.preview
        if candidate.bounds.isEmpty,
            [.mask, .mosaic, .blur, .spotlight, .watermark, .rectangle, .oval].contains(candidate.tool)
        {
            redraw()
            return
        }
        var next = markup.marks
        if let index = control.index {
            guard next.indices.contains(index), next[index].id == candidate.id else { return }
            next[index] = candidate
        } else if hypot(candidate.start.x - candidate.end.x, candidate.start.y - candidate.end.y) > 1
            || candidate.tool == .pen
        {
            next.append(candidate)
        }
        apply(next)
        redraw()
    }

    override func layout() {
        super.layout()
        if window != nil { textEditor?.layout(in: bounds) }
    }

    override func draw(_ dirtyRect: NSRect) {
        if let context = NSGraphicsContext.current?.cgContext { drawImage(in: context, frame: bounds) }
    }
    // Before the first edit the frozen desktop already contains the exact
    // pixels. Drawing a second copy over it can introduce a resampling pass.
    var needsMarkupPreview: Bool {
        !markup.marks.isEmpty || gesture != nil || textBackdrop != nil || numberPreview != nil
    }

    func drawImage(in context: CGContext, frame: CGRect, source: CGRect? = nil) {
        guard !frame.isEmpty else { return }
        let size = base.captureSize
        let full = CGRect(origin: .zero, size: size)
        let pixels = source ?? full
        guard !pixels.isEmpty else { return }
        let destination = context.pixelAlignedFrame(frame)
        context.saveGState()
        defer { context.restoreGState() }
        context.clip(to: destination)
        context.translateBy(x: destination.minX, y: destination.minY)
        context.scaleBy(x: destination.width / pixels.width, y: destination.height / pixels.height)
        context.translateBy(x: -pixels.minX, y: -pixels.minY)
        let px = pixels.width / destination.width
        do {
            let image: CGImage
            // Recompute blur and mosaic where they must sample the live mark.
            // Solid masks can be drawn over the preview without re-rendering
            // the entire screenshot on every mouse move.
            let overlay = gesture.flatMap { drag -> CaptureMark? in
                guard drag.index == nil, !drag.mark.tool.isMask, drag.mark.tool != .lens else { return nil }
                let intersectsFilter = markup.marks.contains {
                    ($0.tool == .blur || $0.tool == .mosaic)
                        && (drag.mark.tool == .spotlight || drag.preview.reaches($0.bounds.integral))
                }
                return intersectsFilter ? nil : drag.preview
            }
            if let gesture, overlay == nil {
                var preview = markup
                if let index = gesture.index {
                    guard preview.marks.indices.contains(index), preview.marks[index].id == gesture.mark.id
                    else { return }
                    preview.marks[index] = gesture.preview
                } else {
                    preview.marks.append(gesture.preview)
                }
                image = try MarkupRenderer.render(base, visibleMarkup(preview))
            } else {
                image = try textBackdrop ?? rendered()
            }
            if pixels == full {
                context.drawRaster(image, in: pixels, preservingSamples: source != nil)
            } else {
                let topDown = CGRect(x: pixels.minX, y: size.height - pixels.maxY,
                                     width: pixels.width, height: pixels.height)
                guard let piece = image.cropping(to: topDown) else { throw CaptureError.invalidImage }
                // FrozenDesktop expands 1× tiles with nearest-neighbour
                // sampling. Undo that expansion without blending adjacent pixels.
                context.drawRaster(piece, in: pixels, preservingSamples: true)
            }
            if let numberPreview {
                context.saveGState()
                context.setAlpha(0.75)
                try MarkupRenderer.draw(numberPreview, in: context, source: base)
                context.restoreGState()
            }
            if let overlay {
                try MarkupRenderer.draw(overlay, in: context, source: base)
                for mark in markup.marks where mark.tool == .mask {
                    try MarkupRenderer.draw(mark, in: context, source: base)
                }
            }
            if let selected, markup.marks.indices.contains(selected) {
                let item = gesture?.preview ?? markup.marks[selected]
                context.setLineWidth(px)
                context.setStrokeColor(NSColor.controlAccentColor.cgColor)
                context.setLineDash(phase: 0, lengths: [px * 4, px * 2])
                context.stroke(item.contentBounds.insetBy(dx: -px * 2, dy: -px * 2))
                if item.hasHandles {
                    context.setLineDash(phase: 0, lengths: [])
                    context.setStrokeColor(CGColor(gray: 1, alpha: 0.96))
                    context.setFillColor(NSColor.controlAccentColor.cgColor)
                    for point in [item.start, item.end] {
                        let handle = CGRect(origin: point, size: .zero).insetBy(dx: -px * 4, dy: -px * 4)
                        context.fillEllipse(in: handle)
                        context.strokeEllipse(in: handle)
                    }
                }
            }
        } catch {
            context.setFillColor(NSColor.windowBackgroundColor.cgColor)
            context.fill(CGRect(origin: .zero, size: size))
        }
    }
    private func local(_ e: NSEvent) -> CGPoint {
        let p = convert(e.locationInWindow, from: nil)
        return CGPoint(
            x: p.x * base.captureSize.width / bounds.width,
            y: p.y * base.captureSize.height / bounds.height)
    }
    override func scrollWheel(with event: NSEvent) {
        if !bounds.isEmpty, adjustSize(event, at: local(event),
                                       pixelsPerPoint: base.captureSize.width / bounds.width, host: self) { return }
        super.scrollWheel(with: event)
    }

    override func mouseDown(with e: NSEvent) {
        if editingText { finishText(); return }
        window?.makeFirstResponder(self)
        guard !bounds.isEmpty else { return }
        if !begin(
            at: local(e), clicks: e.clickCount, pixelsPerPoint: base.captureSize.width / bounds.width),
            e.clickCount == 2
        {
            onConfirm?()
        }
    }
    override func mouseDragged(with e: NSEvent) {
        move(to: local(e), shift: e.modifierFlags.contains(.shift))
    }
    override func mouseUp(with e: NSEvent) {
        end(at: local(e), shift: e.modifierFlags.contains(.shift))
    }
    override func keyDown(with e: NSEvent) { if !handleKey(e) { super.keyDown(with: e) } }
    func handleKey(_ e: NSEvent) -> Bool {
        guard !hasInputFocus, !(NSApp.keyWindow?.firstResponder is NSTextView) else { return false }
        let modifiers = e.modifierFlags.intersection([.option, .command, .shift, .control])
        let key = e.charactersIgnoringModifiers?.uppercased() ?? ""
        if key == "Z", modifiers == [.command] || modifiers == [.command, .shift] {
            modifiers.contains(.shift) ? redoStep() : undoStep()
            return true
        }
        guard modifiers.isEmpty else { return false }
        if e.keyCode == 53, tool != .select || selected != nil || gesture != nil {
            cancelTool()
            return true
        }
        if [51, 117].contains(e.keyCode), selected != nil {
            deleteSelection()
            return true
        }
        guard !e.isARepeat, let name = preferences.action(key: key) else { return false }
        if name == "取色" {
            onPickColor?()
            return true
        }
        if let mode = CaptureTool(rawValue: name) {
            tool = mode
            return true
        }
        return false
    }
}
