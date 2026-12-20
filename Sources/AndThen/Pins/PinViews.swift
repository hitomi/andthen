import AppKit
import SwiftUI

struct PinSurface: View {
    @ObservedObject var session: PinSession
    @State private var over = false
    @State private var optionDown = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var showHandle: Bool {
        session.foldTransition == nil && !session.state.folded && !session.automaticallyMoving
            && (!session.state.pass || session.interacting || session.editing || session.sampling)
            && (session.moving || over && (!session.sampling || optionDown))
    }

    private var content: some View {
        Group {
            if let playback = session.playback, let video = session.state.video {
                PinVideoSurface(playback: playback) { playback.restore(video) }
            } else if let text = session.state.text {
                Group {
                    if session.noteID != nil {
                        PinNote(session: session)
                    } else {
                        VerbatimTextArea(text: .constant(text), readOnly: true, label: String(localized: "贴文"), inset: .zero,
                                         fontSize: session.state.fontSize, readOnlyID: session.id)
                    }
                }.padding(16).background(.background, in: RoundedRectangle(cornerRadius: 12))
            } else {
                PinCanvas(session: session)
                    .accessibilityElement(children: .ignore)
                    .accessibilityLabel(session.title)
                    .accessibilityHint(session.sampling ? "点按图片添加取色点，按住 Option 拖动或调整贴窗大小。" : "拖动以移动贴窗。")
            }
        }
    }

    var body: some View {
        let transition = session.foldTransition
        TimelineView(.animation(paused: transition == nil)) { _ in
            let progress = transition?.progress ?? (session.state.folded ? 1 : 0)
            let travel = transition?.travel ?? .zero
            let opacity = transition == nil ? 1 : session.state.opacity
            ZStack(alignment: .topLeading) {
                if !session.state.folded || transition != nil {
                    content
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                        .scaleEffect(1 - progress * (1 - (transition?.scale ?? 1)))
                        .offset(x: travel.width * progress, y: travel.height * progress)
                        .opacity(opacity * min(1, (1 - progress) * 4))
                }
                if session.state.folded || transition != nil {
                    PinIcon(session: session)
                        .opacity(min(1, max(0, (progress - 0.68) / 0.32)))
                        .offset(transition?.iconOffset ?? .zero)
                }
            }
            .allowsHitTesting(transition == nil)
        }
        .overlay(alignment: .bottomTrailing) {
            // While sampling, the last pixels in the lower right must remain
            // reachable. Option invokes the same window tools as Option-drag.
            GlassEffectContainer {
                if showHandle {
                    PinResizeHandle(session: session)
                        .glassEffectTransition(reduceMotion ? .identity : .materialize)
                        .padding(3)
                }
            }
            .allowsHitTesting(showHandle)
            .animation(reduceMotion || session.sampling ? nil : .smooth(duration: 0.16), value: showHandle)
        }
        .onModifierKeysChanged(mask: .option) { _, flags in optionDown = flags.contains(.option) }
        .onHover { value in over = value; session.hover(value) }
    }
}

/// A new desktop coordinate space invalidates both the grab location and the panel frame.
struct PinDragOrigin {
    private var start: CGPoint?
    private var frame = CGRect.zero
    private var revision: UInt = 0

    @MainActor mutating func track(_ pointer: CGPoint, in session: PinSession) -> (frame: CGRect, dx: CGFloat, dy: CGFloat)? {
        guard let start, revision == session.layoutRevision else {
            self.start = pointer
            frame = session.panel.frame
            revision = session.layoutRevision
            return nil
        }
        return (frame, pointer.x - start.x, pointer.y - start.y)
    }
}

private struct PinIcon: View {
    @ObservedObject var session: PinSession
    @State private var drag = PinDragOrigin()

    var body: some View {
        Group {
            if let image = session.display {
                Image(decorative: image, scale: 1).resizable().scaledToFill()
                    .frame(width: 40, height: 40)
                    .clipShape(.rect(cornerRadius: 10))
            } else {
                Image(systemName: session.playback != nil ? "video.fill" : session.state.text == nil ? "photo" : "note.text")
                    .font(.system(size: 22, weight: .medium))
            }
        }
        .frame(width: 48, height: 48)
        .floatingGlass(radius: 14, interactive: true)
        .contentShape(Rectangle())
        .gesture(DragGesture(minimumDistance: 0).onChanged { _ in
            guard let (frame, dx, dy) = drag.track(NSEvent.mouseLocation, in: session) else { return }
            guard abs(dx) + abs(dy) > 3 || session.moving else { return }
            if !session.moving { session.beginMotion() }
            session.panel.setFrameOrigin(CGPoint(x: frame.minX + dx, y: frame.minY + dy))
        }.onEnded { _ in
            drag = PinDragOrigin()
            if session.moving { session.endMotion() } else { session.fold() }
        }).accessibilityLabel(String(localized: "展开") + session.title).accessibilityAddTraits(.isButton).accessibilityAction { session.fold() }
    }
}

private struct PinResizeHandle: View {
    @ObservedObject var session: PinSession
    @State private var drag = PinDragOrigin()
    var body: some View {
        Image(systemName: "arrow.down.right")
            .font(.system(size: 10, weight: .semibold))
            .frame(width: 19, height: 19)
            .glassEffect(.regular.interactive(), in: .circle)
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: 1).onChanged { _ in
                if !session.moving { session.beginMotion() }
                guard let (frame, dx, dy) = drag.track(NSEvent.mouseLocation, in: session) else { return }
                session.resize(to: frame.width + dx, height: frame.height - dy)
            }.onEnded { _ in
                drag = PinDragOrigin()
                session.endMotion()
            }).help("拖动调整大小")
            .accessibilityLabel("调整贴窗大小")
            .accessibilityAdjustableAction { direction in
                let factor: CGFloat = direction == .increment ? 1.1 : 1 / 1.1
                session.beginMotion()
                session.resize(to: session.panel.frame.width * factor, height: session.panel.frame.height * factor)
                session.endMotion()
            }
    }
}

/// Keep the grab offset in points while the marker itself stays in source pixels.
struct PinSampleGrab {
    let index: Int
    let offset: CGPoint
    let count: Int
    var point: PinSample

    static func hit(_ location: CGPoint, raster: PinRaster, bounds: CGRect, settings: PinSampling) -> Self? {
        guard let hit = raster.marker(at: location, in: bounds, sampling: settings) else { return nil }
        return Self(index: hit.index, offset: hit.offset, count: settings.points.count, point: settings.points[hit.index])
    }

    func matches(_ settings: PinSampling) -> Bool {
        settings.visible && settings.selected == index && settings.points.count == count
            && settings.points.indices.contains(index) && settings.points[index] == point
    }

    func pixel(at location: CGPoint, raster: PinRaster, bounds: CGRect) -> PinSample {
        raster.pixel(at: CGPoint(x: location.x + offset.x, y: location.y + offset.y), in: bounds)
    }
}

private struct PinCanvas: NSViewRepresentable {
    @ObservedObject var session: PinSession
    func makeNSView(context: Context) -> PinImageView { PinImageView() }
    func updateNSView(_ view: PinImageView, context: Context) { view.update(session) }
}

final class PinImageView: NSView {
    private weak var session: PinSession?
    private var image: CGImage?
    private var raster: PinRaster?
    private var tracking: NSTrackingArea?
    private var grab: PinSampleGrab?
    private var grabRevision = 0
    private var regionStart: PinSample?
    private var box: CGRect?
    private var markers = [PinSample]()
    private var badges = [CGRect]()
    private var badgeBounds = CGRect.null
    private var selection = 0
    private var sampling = false

    func update(_ session: PinSession) {
        self.session = session
        let state = session.state.sampling
        let available = session.canUseColors
        let newRaster = available ? session.raster : nil
        let next = available && state.visible ? state.points : []
        let region = available ? (session.dragBox ?? (state.automatic ? state.region : nil)) : nil
        if !session.choosingRegion || raster !== newRaster { regionStart = nil }
        if raster !== newRaster || grabRevision != session.sampleSelectionRevision || grab?.matches(state) == false {
            grab = nil
        }
        if sampling != session.sampling {
            sampling = session.sampling
            window?.invalidateCursorRects(for: self)
        }
        if image !== session.display || raster !== newRaster || box != region || markers.count != next.count {
            needsDisplay = true
        } else if let newRaster {
            // A one-pixel nudge should not invalidate the full-resolution photograph.
            for i in next.indices where markers[i] != next[i] ||
                    (selection != state.selected && (i == selection || i == state.selected)) {
                setNeedsDisplay(markerArea(newRaster.point(markers[i], in: bounds)))
                setNeedsDisplay(markerArea(newRaster.point(next[i], in: bounds)))
            }
        }
        if raster !== newRaster || markers != next {
            updateBadges(next, raster: newRaster)
        }
        image = session.display
        raster = newRaster
        markers = next
        selection = state.selected
        box = region
    }

    private func markerArea(_ p: CGPoint) -> CGRect {
        // A neighbouring number may switch sides when this point moves.
        CGRect(x: p.x - 104, y: p.y - 56, width: 208, height: 112)
    }

    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override var mouseDownCanMoveWindow: Bool { false }

    override func updateTrackingAreas() {
        if let tracking { removeTrackingArea(tracking) }
        let area = NSTrackingArea(rect: .zero, options: [.mouseMoved, .mouseEnteredAndExited, .activeAlways, .inVisibleRect],
                                  owner: self, userInfo: nil)
        addTrackingArea(area)
        tracking = area
        super.updateTrackingAreas()
    }

    override func resetCursorRects() {
        super.resetCursorRects()
        if sampling { addCursorRect(visibleRect, cursor: .crosshair) }
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let ctx = NSGraphicsContext.current?.cgContext else { return }
        ctx.clear(dirtyRect)
        guard let image, session?.display === image else { return }
        ctx.drawRaster(image, in: bounds)
        guard let raster, session?.raster === raster, session?.canUseColors == true else { return }
        if let box {
            let sx = bounds.width / CGFloat(raster.width), sy = bounds.height / CGFloat(raster.height)
            let rect = CGRect(x: box.minX * sx, y: bounds.height - box.maxY * sy, width: box.width * sx, height: box.height * sy)
            ctx.setStrokeColor(NSColor.white.cgColor)
            ctx.stroke(rect, width: 2)
            ctx.setStrokeColor(NSColor.black.cgColor)
            ctx.setLineDash(phase: 0, lengths: [4, 4])
            ctx.stroke(rect, width: 1)
            ctx.setLineDash(phase: 0, lengths: [])
        }
        if bounds != badgeBounds { updateBadges(markers, raster: raster) }
        for i in markers.indices where i != selection { drawMarker(i, at: raster.point(markers[i], in: bounds), in: ctx) }
        if markers.indices.contains(selection) {
            drawMarker(selection, at: raster.point(markers[selection], in: bounds), in: ctx)
        }
    }

    private static let labelAttributes: [NSAttributedString.Key: Any] = [
        .font: NSFont.monospacedDigitSystemFont(ofSize: 10, weight: .semibold),
        .foregroundColor: NSColor.white
    ]

    private func updateBadges(_ points: [PinSample], raster: PinRaster?) {
        defer { badgeBounds = bounds }
        guard let raster, !points.isEmpty else { badges.removeAll(); return }
        let centers = points.map { raster.point($0, in: bounds) }
        let next = Self.badgeFrames(centers: centers, in: bounds)
        // A moved badge can displace a neighbour further down the list.
        if badgeBounds == bounds, next.count == badges.count {
            for i in next.indices where badges[i] != next[i] {
                setNeedsDisplay(badges[i].insetBy(dx: -1, dy: -1))
                setNeedsDisplay(next[i].insetBy(dx: -1, dy: -1))
            }
        }
        badges = next
    }

    // Reserve the pixels under all rings first, then place numbers in list
    // order so a change of selection doesn't move the surrounding labels.
    static func badgeFrames(centers: [CGPoint], in bounds: CGRect) -> [CGRect] {
        func tile(_ p: CGPoint) -> SIMD2<Int> { SIMD2(Int(floor(p.x / 4)), Int(floor(p.y / 4))) }
        let samples = Set(centers.filter { bounds.contains($0) }.map(tile))
        var occupied = Set<SIMD2<Int>>()
        func walk(_ rect: CGRect, _ visit: (SIMD2<Int>) -> Bool) -> Bool {
            let a = tile(rect.origin), b = tile(CGPoint(x: rect.maxX, y: rect.maxY))
            for x in a.x...b.x {
                for y in a.y...b.y where visit(SIMD2(x, y)) { return true }
            }
            return false
        }
        let digit = ("0" as NSString).size(withAttributes: labelAttributes).width
        return centers.enumerated().map { i, p in
            let width = ceil(digit * CGFloat(String(i + 1).count)) + 8
            let right = p.x + 11, left = p.x - 11 - width, middle = p.x - width / 2
            let options = [
                (right, p.y + 5), (right, p.y - 21), (left, p.y + 5), (left, p.y - 21),
                (middle, p.y + 11), (middle, p.y - 27), (right, p.y - 8), (left, p.y - 8)
            ]
            var fallback: CGRect?
            var clear: CGRect?
            for (x, y) in options {
                let frame = CGRect(x: x.rounded(), y: y.rounded(), width: width, height: 16)
                guard bounds.contains(frame) else { continue }
                if fallback == nil { fallback = frame }
                if walk(frame.insetBy(dx: -2, dy: -2), samples.contains) { continue }
                if clear == nil { clear = frame }
                if walk(frame.insetBy(dx: -6, dy: -6), samples.contains) || walk(frame, occupied.contains) { continue }
                clear = frame
                break
            }
            let badge = clear ?? fallback ?? CGRect(origin: bounds.origin, size: CGSize(width: width, height: 16))
            _ = walk(badge) { occupied.insert($0); return false }
            return badge
        }
    }

    private func drawMarker(_ i: Int, at p: CGPoint, in ctx: CGContext) {
        guard needsToDraw(markerArea(p)) else { return }
        let circle = CGRect(x: p.x - 7, y: p.y - 7, width: 14, height: 14)
        let selected = i == selection
        let ink = NSColor.black.withAlphaComponent(0.82)
        ctx.setLineWidth(selected ? 6 : 4)
        ctx.setStrokeColor(ink.cgColor)
        ctx.strokeEllipse(in: circle)
        if selected {
            ctx.setStrokeColor(NSColor.controlAccentColor.cgColor)
            ctx.setLineWidth(4)
            ctx.strokeEllipse(in: circle)
        }
        ctx.setLineWidth(1.5)
        ctx.setStrokeColor(NSColor.white.cgColor)
        ctx.strokeEllipse(in: circle)
        let label = "\(i + 1)" as NSString
        let attributes = Self.labelAttributes
        let size = label.size(withAttributes: attributes)
        let badge = badges[i]
        (selected ? NSColor.controlAccentColor : ink).setFill()
        NSBezierPath(roundedRect: badge, xRadius: 6, yRadius: 6).fill()
        label.draw(at: CGPoint(x: badge.minX + 4, y: badge.midY - size.height / 2), withAttributes: attributes)
    }

    override func mouseMoved(with event: NSEvent) {
        guard let session, session.canUseColors, !session.choosingRegion, let raster,
              session.raster === raster else { return }
        session.owner?.showLoupe(session, at: raster.pixel(at: convert(event.locationInWindow, from: nil), in: bounds))
    }

    override func mouseExited(with event: NSEvent) {
        if session?.sampling == true, grab == nil { session?.owner?.hideLoupe() }
    }

    override func mouseDown(with event: NSEvent) {
        guard let session else { return }
        regionStart = nil
        grab = nil
        if !session.sampling || event.modifierFlags.contains(.option) {
            session.handleDragAreaClick(event)
            return
        }
        guard session.canUseColors, let raster, session.raster === raster else { return }
        window?.makeFirstResponder(self)
        let p = convert(event.locationInWindow, from: nil)
        let selected = raster.pixel(at: p, in: bounds)
        if session.choosingRegion {
            regionStart = selected
            session.owner?.hideLoupe()
            return
        }
        let settings = session.state.sampling
        if let hit = PinSampleGrab.hit(p, raster: raster, bounds: bounds, settings: settings) {
            grab = hit
        } else {
            session.add(selected)
            guard session.state.sampling.points.count > settings.points.count else { return }
            grab = PinSampleGrab(index: settings.points.count, offset: .zero, count: settings.points.count + 1,
                                 point: selected)
        }
        if let grab {
            session.select(grab.index, holding: true)
            grabRevision = session.sampleSelectionRevision
        }
    }

    override func mouseDragged(with event: NSEvent) {
        guard let session, session.canUseColors, let raster, session.raster === raster else { return }
        let p = convert(event.locationInWindow, from: nil)
        if let start = regionStart, session.choosingRegion {
            let end = raster.pixel(at: p, in: bounds)
            session.dragBox = CGRect(x: min(start.x, end.x), y: min(start.y, end.y),
                                     width: abs(start.x - end.x) + 1, height: abs(start.y - end.y) + 1)
        } else if let grab, grabRevision == session.sampleSelectionRevision, grab.matches(session.state.sampling) {
            session.moveSample(grab.pixel(at: p, raster: raster, bounds: bounds), dragging: true)
            self.grab?.point = session.state.sampling.points[grab.index]
        }
    }

    override func mouseUp(with event: NSEvent) {
        defer { regionStart = nil; grab = nil }
        guard let session, session.canUseColors, raster === session.raster else { return }
        if regionStart != nil, session.choosingRegion {
            mouseDragged(with: event)
            session.state.sampling.region = session.dragBox
            session.choosingRegion = false
            session.dragBox = nil
            session.refreshPalette()
        } else if let grab, grabRevision == session.sampleSelectionRevision, grab.matches(session.state.sampling) {
            // The last drag event may be coalesced before mouse-up. Ignore a
            // stale grip if the keyboard already deleted or adjusted this row.
            mouseDragged(with: event)
            session.select(grab.index)
        }
    }
}

struct PinCloseButton: View {
    let session: PinSession
    @State private var hovering = false

    var body: some View {
        let label = session.playback != nil ? String(localized: "关闭视频贴窗") : session.document == nil ? String(localized: "关闭这张贴文") : String(localized: "关闭这张贴图")
        Button { session.owner?.close(session) } label: {
            Image(systemName: "xmark")
                .font(.system(size: 11, weight: .bold))
                .foregroundStyle(hovering ? Color.white : Color.primary)
                .frame(width: PinScreen.closeDiameter, height: PinScreen.closeDiameter)
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.tint(hovering ? .red : nil).interactive(), in: .circle)
        .help(label)
        .accessibilityLabel(label)
        .onHover { active in
            hovering = active
            session.hover(active, region: .close)
        }
    }
}

struct PinTools: View {
    @ObservedObject var session: PinSession
    private enum Layout { case full, compact, narrow }

    var body: some View {
        ViewThatFits(in: .horizontal) {
            actions(.full)
                .environment(\.toolbarButtonWidth, session.document == nil ? 30 : 28)
            actions(.compact)
            actions(.narrow)
        }
        .padding(4)
        .floatingToolbar(backdrop: session.document == nil ? .standard : .media)
        .onHover { session.hover($0, region: .toolbar) }
        .accessibilityElement(children: .contain)
        .accessibilityLabel(session.playback != nil ? "视频贴窗工具" : session.document == nil ? "贴文工具" : "贴图工具")
    }

    private func actions(_ layout: Layout) -> some View {
        let fullImage = layout == .full && session.document != nil
        return HStack(spacing: fullImage ? 0 : 1) {
            ToolbarIconButton(String(localized: "折叠为图标"), "minus") { session.fold() }
            Divider().frame(height: 16).padding(.horizontal, 1)
            if let playback = session.playback {
                VideoControls(playback: playback, compact: layout != .full)
            } else if session.document != nil {
                if layout != .narrow { ToolbarIconButton(String(localized: "标注"), "pencil.tip") { session.edit() } }
                ToolbarIconButton(session.sampling ? String(localized: "退出取色") : String(localized: "贴图取色"), "eyedropper", selected: session.sampling) {
                    if session.sampling { session.owner?.stopSampling(session) }
                    else { session.owner?.showSampling(session) }
                }
                if layout == .full {
                    let gray = session.state.sampling.effect == .gray
                    ToolbarIconButton(gray ? String(localized: "恢复原色") : String(localized: "灰度预览"), "circle.lefthalf.filled", selected: gray) {
                        session.toggleGrayscale()
                    }
                    ToolbarIconButton(String(localized: "识别文字"), "text.viewfinder", action: session.recognizeText)
                    QRButton(detected: !session.editing && session.containsQR == true, action: code)
                    Divider().frame(height: 16)
                }
                if layout != .narrow { ToolbarIconButton(String(localized: "复制图片"), "doc.on.doc", action: session.copyContent) }
            } else if session.state.text != nil {
                if session.noteID != nil {
                    ToolbarIconButton(session.editingNote ? String(localized: "完成编辑") : String(localized: "编辑笔记"),
                                      session.editingNote ? "checkmark" : "square.and.pencil",
                                      selected: session.editingNote) { session.toggleNoteEditor() }
                        .disabled(session.composingNote)
                    if layout == .full {
                        ToolbarIconButton(String(localized: "插入待办事项"), "checklist") {
                            session.noteInsertion.insertTask()
                        }.disabled(!session.editingNote)
                    }
                } else if session.owner?.notes != nil {
                    ToolbarIconButton(String(localized: "转为笔记并编辑"), "note.text.badge.plus") {
                        session.owner?.convertToNote(session)
                    }
                }
                if layout != .narrow { ToolbarIconButton(String(localized: "复制文字"), "doc.on.doc", action: session.copyContent) }
                if layout == .full { ToolbarIconButton(String(localized: "生成二维码"), "qrcode") { code() } }
            }
            if layout == .full && session.playback == nil { ToolbarIconButton(String(localized: "AI 模板"), "sparkles") { ai() } }
            ToolbarIconButton(String(localized: "贴窗选项"), "ellipsis", selected: session.optionsOpen) {
                session.setOptionsOpen(!session.optionsOpen)
            }
            .qrIndicator(layout != .full && !session.editing && session.containsQR == true)
            .popover(isPresented: Binding(get: { session.optionsOpen }, set: session.setOptionsOpen)) {
                options(layout)
            }
        }
        .fixedSize()
    }

    private func code() {
        session.setOptionsOpen(false)
        if let text = session.state.text { session.owner?.onQR?(text) }
        else { session.useCurrentImage { session.owner?.onRecognize?($0, session) } }
    }

    private func ai() {
        session.setOptionsOpen(false)
        if let text = session.state.text { session.owner?.onTextAI?(text) }
        else { session.useCurrentImage { session.owner?.onAI?($0) } }
    }

    private func options(_ layout: Layout) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            if layout == .narrow && session.playback == nil {
                Button(session.state.text == nil ? "复制图片" : "复制文字", systemImage: "doc.on.doc", action: session.copyContent)
                if session.document != nil {
                    Button("标注", systemImage: "pencil.tip") {
                        session.setOptionsOpen(false)
                        session.edit()
                    }
                }
                Divider()
            }
            HStack {
                Text("透明度")
                Slider(value: Binding(get: { session.state.opacity }, set: session.setOpacity), in: 0.15...1)
                    .accessibilityLabel("贴窗透明度")
                Text(session.state.opacity, format: .percent.precision(.fractionLength(0))).monospacedDigit()
                    .frame(width: 44, alignment: .trailing)
            }
            PinMotionControls(session: session, preferences: session.motionPreferences)
            Divider()
            if session.document != nil {
                PinEffectPicker(session: session)
                Button("恢复原尺寸", systemImage: "arrow.up.left.and.arrow.down.right") {
                    session.setOptionsOpen(false)
                    session.originalScale()
                }
                Divider()
                Button("新建实例", systemImage: "plus.square.on.square") {
                    session.setOptionsOpen(false)
                    session.owner?.duplicate(session)
                }
                Button("另存为新截图", systemImage: "photo.badge.plus") {
                    session.setOptionsOpen(false)
                    session.useCurrentImage { session.owner?.saveAsNew($0) }
                }
                Button("导出 PNG…", systemImage: "square.and.arrow.up") {
                    session.setOptionsOpen(false)
                    session.exportPNG()
                }
            } else if session.state.text != nil {
                Stepper("字号  \(Int(session.state.fontSize))", value: $session.state.fontSize, in: 10...48)
            }
            if layout != .full && session.playback == nil {
                if session.document != nil {
                    Button("识别文字", systemImage: "text.viewfinder", action: session.recognizeText)
                }
                Button(session.state.text == nil ? "识别二维码" : "生成二维码", systemImage: "qrcode", action: code)
                Button("AI 模板", systemImage: "sparkles", action: ai)
            }
            Divider()
            Button(session.state.pass ? "关闭鼠标穿透" : "开启鼠标穿透", systemImage: "cursorarrow") {
                session.toggleClickThrough()
            }
        }.buttonStyle(.borderless).padding(16).frame(width: 268)
    }
}

struct PinManagerView: View {
    @ObservedObject var controller: PinController
    var body: some View {
        Group {
            if controller.sessions.isEmpty {
                ContentUnavailableView("还没有贴窗", systemImage: "pin",
                                       description: Text("在截图或选文工具条中点图钉，把内容留在屏幕上。"))
            } else {
                List(controller.sessions) { PinManagerRow(session: $0, preferences: controller.motionPreferences) }
                    .listStyle(.inset)
            }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) {
            VStack(spacing: 0) {
                Divider()
                PinMotionSettings(preferences: controller.motionPreferences, compact: true)
                    .padding(.horizontal, 16).padding(.vertical, 11)
            }.background(.bar)
        }
        .toolbar {
            ToolbarItemGroup {
                Button("显示全部", systemImage: "eye") { controller.setAllHidden(false) }
                    .help("显示全部贴窗")
                Button("隐藏全部", systemImage: "eye.slash") { controller.setAllHidden(true) }
                    .help("隐藏全部贴窗")
            }
            ToolbarItem {
                Button("全部取消穿透") {
                    for session in controller.sessions where session.state.pass { session.setPass(false) }
                }
            }
        }
    }
}

private struct PinManagerRow: View {
    @ObservedObject var session: PinSession
    @ObservedObject var preferences: PinMotionPreferences
    @State private var showMotion = false

    private var detail: String {
        var labels = [String]()
        if let image = session.display {
            labels.append("\(image.width) × \(image.height)")
            switch session.state.sampling.effect {
            case .gray: labels.append(String(localized: "灰度"))
            case .proof: labels.append(String(localized: "ICC 打样"))
            case .original: break
            }
        } else if session.playback != nil {
            labels.append(String(localized: "视频"))
        } else if session.state.text != nil {
            labels.append(String(localized: "贴文"))
        }
        if session.motionMode != .still {
            labels.append(L10n.text(session.motionMode.rawValue) + " " + PinSpeedSlider.label(session.motionSpeed))
        }
        if session.state.folded { labels.append(String(localized: "已折叠")) }
        if session.state.hidden { labels.append(String(localized: "已隐藏")) }
        return labels.joined(separator: " · ")
    }

    var body: some View {
        HStack(spacing: 10) {
            Group {
                if let image = session.display {
                    Image(decorative: image, scale: 1).resizable().scaledToFit()
                } else {
                    Image(systemName: session.playback != nil ? "video" : session.document == nil ? "text.alignleft" : "photo")
                        .font(.title2).foregroundStyle(.secondary)
                }
            }
            .frame(width: 52, height: 42)
            .background(.quaternary.opacity(0.45))
            .clipShape(.rect(cornerRadius: 6))
            VStack(alignment: .leading, spacing: 3) {
                Text(session.title).font(.body.weight(.medium)).lineLimit(1)
                Text(detail).font(.caption).foregroundStyle(.secondary)
                    .lineLimit(2).fixedSize(horizontal: false, vertical: true).help(detail)
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            Toggle("穿透", isOn: Binding(get: { session.state.pass }, set: session.setPass))
                .toggleStyle(.switch).controlSize(.small).fixedSize()
            HStack(spacing: 1) {
                ToolbarIconButton(String(localized: "移动方式与速度"),
                                  session.motionMode == .still ? "arrow.up.and.down.and.arrow.left.and.right" : session.motionMode.symbol,
                                  selected: showMotion || session.motionMode != .still) {
                    showMotion.toggle()
                }
                .accessibilityValue(L10n.text(session.motionMode.rawValue))
                .popover(isPresented: $showMotion) {
                    PinMotionControls(session: session, preferences: preferences)
                        .padding(16).frame(width: 276)
                }
                if session.document != nil {
                    ToolbarIconButton(String(localized: "标注"), "pencil.tip") { session.edit() }
                } else {
                    Color.clear.frame(width: 30, height: 30).accessibilityHidden(true)
                }
                ToolbarIconButton(session.state.folded ? String(localized: "展开") : String(localized: "折叠"), session.state.folded ? "plus" : "minus") {
                    session.fold()
                }
                ToolbarIconButton(session.state.hidden ? String(localized: "显示") : String(localized: "隐藏"), session.state.hidden ? "eye" : "eye.slash") {
                    session.hide(!session.state.hidden)
                }
                ToolbarIconButton(String(localized: "关闭贴窗"), "xmark") { session.owner?.close(session) }
            }
        }.padding(.vertical, 5)
    }
}
