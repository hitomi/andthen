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
    var revision: Int { session.revision }
    var onChange: (() -> Void)?
    var onError: ((String) -> Void)?
    var onConfirm: (() -> Void)?
    var onPickColor: (() -> Void)?
    @Published private(set) var textEditor: MarkupTextEditor?
    var editingText: Bool { textEditor != nil }
    private var choosingWatermark = false { didSet { onChange?() } }
    var hasInputFocus: Bool { editingText || choosingWatermark }
    private var textBackdrop: CGImage?
    let session: MarkupSession
    var base: CGImage { session.base }
    var editOrigin: CaptureEditRevision? {
        get { session.editOrigin }
        set { session.editOrigin = newValue }
    }
    var captureSource: CaptureDocument.Source {
        get { session.captureSource }
        set { session.captureSource = newValue }
    }
    private var markup: CaptureMarkup { session.markup }
    private var watermark: Data?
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
    var hasUnfinishedEdit: Bool { isDraggingMark || hasInputFocus || session.editingStyle }
    var editableMarks: [CaptureMark] { markup.marks }
    var activeTool: CaptureTool {
        if let textEditor { return textEditor.mark.tool }
        guard let selected, markup.marks.indices.contains(selected) else { return tool }
        return markup.marks[selected].tool
    }
    var canUndo: Bool { session.canUndo }
    var canRedo: Bool { session.canRedo }
    var hasMasks: Bool { session.hasMasks }
    var visibleMasks: [CGRect] { session.visibleMasks }
    var beauty: CaptureBeauty? { session.beauty }
    var frameStyle: CaptureBeauty? { session.frameStyle }
    var outputSize: CGSize { session.outputSize }

    func setFrameStyle(_ style: CaptureBeauty?, adjusting key: PartialKeyPath<CaptureBeauty>? = nil) {
        guard frameStyle != style, !isDraggingMark, finishText() else { return }
        do {
            try session.setFrameStyle(style, adjusting: key)
            objectWillChange.send()
            redraw()
        } catch { onError?(error.localizedDescription) }
    }

    convenience init(document: CaptureDocument) throws {
        self.init(session: try MarkupSession(document: document))
    }
    convenience init(image: CGImage) {
        self.init(session: MarkupSession(image: image))
    }
    init(session: MarkupSession) {
        self.session = session
        super.init(frame: CGRect(origin: .zero, size: session.base.captureSize))
        let highest =
            markup.marks.filter { $0.tool == .number }.compactMap { Int($0.text) }
            .filter { (0...99999).contains($0) }.max() ?? 0
        nextNumber = min(99999, highest + 1)
    }
    required init?(coder: NSCoder) { nil }
    override var acceptsFirstResponder: Bool { true }

    func snapshot() throws -> CaptureDocument { try session.snapshot() }

    func encodedSnapshot() async throws -> CaptureDocument {
        let doc = try await session.encodedSnapshot()
        guard !hasUnfinishedEdit else { throw CancellationError() }
        return doc
    }

    var cropRect: CGRect { session.cropRect }
    func cropPreview() throws -> CGImage { try session.cropPreview() }

    func applyCrop(_ rect: CGRect) throws {
        guard !hasUnfinishedEdit, rect != cropRect else { return }
        try session.applyCrop(rect)
        selected = nil
        changed()
    }

    func reframe(image: CGImage, scale: CGFloat, offset: CGPoint,
                 remapMask: (CaptureMark, inout CaptureMark) -> Void = { _, _ in }) {
        dismissSizeHint()
        setStyleEditing(false)
        session.reframe(image: image, scale: scale, offset: offset, remapMask: remapMask)
        gesture = nil
        changed()
    }

    func rendered() throws -> CGImage { try session.rendered() }

    private func redraw() {
        needsDisplay = true
        onChange?()
    }
    private func changed() {
        correction = markup.marks.last?.corrected()?.tool
        redraw()
    }
    private func apply(_ next: [CaptureMark]) {
        setStyleEditing(false)
        guard next != markup.marks else { return }
        gesture = nil
        session.replaceMarks(next)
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
    private func restore(redo: Bool) {
        guard finishText() else { return }
        finishInteraction()
        do {
            guard try session.restore(redo: redo) else { return }
            selected = nil
            changed()
        } catch { onError?(error.localizedDescription) }
    }
    func undoStep() { restore(redo: false) }
    func redoStep() { restore(redo: true) }
    func deleteSelection() {
        guard let selected, markup.marks.indices.contains(selected) else { return }
        var next = markup.marks
        next.remove(at: selected)
        self.selected = nil
        apply(next)
    }
    func setStyleEditing(_ editing: Bool) {
        guard editing != session.editingStyle, !editing || selected != nil else { return }
        if editing { session.beginStyle() } else { session.endStyle() }
        objectWillChange.send()
        onChange?()
    }
    func applyStyle(_ newValue: CaptureStyle) {
        guard style != newValue else { return }
        gesture = nil
        style = newValue
        if let textEditor { textEditor.applyStyle(newValue); return }
        if let selected, markup.marks.indices.contains(selected) {
            var next = markup.marks
            next[selected].style = newValue
            session.replaceMarks(next)
            changed()
        } else {
            redraw()
        }
    }
    func dismissSizeHint() {
        session.endWheelAdjustment()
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
                session.resizeMark(at: target, key: key, value: value, time: event.timestamp)
                changed()
            } else if hadPreview {
                redraw()
            }
        } else {
            session.endWheelAdjustment()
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
            onError?(String(localized: "无法在图片上输入文字，请重新点击图片。"))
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
            textBackdrop = preview.marks.isEmpty ? base : try? MarkupRenderer.render(base, session.visibleMarkup(preview))
        }
        redraw()
    }

    @discardableResult func finishText(commit: Bool = true) -> Bool {
        guard let editor = textEditor else { return !choosingWatermark }
        if commit {
            guard !editor.field.hasMarkedText() else { return false }
            if editor.number, editor.value == nil {
                onError?(String(localized: "请输入 0 – 99999 的整数，或按 Esc 取消。"))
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
                image = try MarkupRenderer.render(base, session.visibleMarkup(preview))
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
        if name == .picker {
            onPickColor?()
            return true
        }
        if case .tool(let mode) = name {
            tool = mode
            return true
        }
        return false
    }
}
