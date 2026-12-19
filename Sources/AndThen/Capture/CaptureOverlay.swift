import AppKit
import SwiftUI

@MainActor final class CapturePanel: NSPanel {
    init(frame: CGRect, level: Int) {
        super.init(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
        isReleasedWhenClosed = false
        isOpaque = false
        backgroundColor = .clear
        isFloatingPanel = true
        hidesOnDeactivate = false
        acceptsMouseMovedEvents = true
        self.level = NSWindow.Level(rawValue: NSWindow.Level.statusBar.rawValue + level)
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
        animationBehavior = .none
        setFrame(frame, display: false)
    }
    override var canBecomeKey: Bool { true }
    override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect { frameRect }
}

@MainActor final class CaptureBackdrop: NSView {
    weak var controller: CaptureController?
    let display: FrozenDisplay
    let snap: CaptureSnapOverlay
    private let liveTint = CALayer()
    init(display: FrozenDisplay, controller: CaptureController) {
        self.display = display
        self.controller = controller
        snap = CaptureSnapOverlay(screen: display.screen)
        super.init(frame: CGRect(origin: .zero, size: display.screen.frame.size))
        wantsLayer = true
        layer?.addSublayer(snap.layer)
        liveTint.backgroundColor = NSColor.systemBlue.withAlphaComponent(0.23).cgColor
        liveTint.borderColor = NSColor.systemBlue.withAlphaComponent(0.6).cgColor
        liveTint.borderWidth = 1
        liveTint.cornerCurve = .continuous
        layer?.addSublayer(liveTint)
    }
    required init?(coder: NSCoder) { nil }
    // Drawing is clipped to this piece below. Keep the other frozen displays
    // and the dimmed desktop outside the crop intact during every pen stroke.
    func markupRedrawRect(for selection: CGRect) -> CGRect? {
        let piece = display.localRect(selection).intersection(bounds)
        return piece.isEmpty ? nil : piece.integral
    }

    private var pointerArea: NSTrackingArea?
    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let pointerArea { removeTrackingArea(pointerArea) }
        let tracking = NSTrackingArea(
            rect: .zero, options: [.activeAlways, .inVisibleRect, .mouseMoved], owner: self, userInfo: nil)
        addTrackingArea(tracking)
        pointerArea = tracking
    }

    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseMoved(with e: NSEvent) { controller?.hover(e) }
    override func mouseDown(with e: NSEvent) { controller?.begin(e) }
    override func mouseDragged(with e: NSEvent) { controller?.drag(e) }
    override func mouseUp(with e: NSEvent) { controller?.end(e) }
    override func rightMouseDown(with e: NSEvent) { controller?.escape() }
    private static let camera: NSCursor = {
        let icon = NSImage(size: NSSize(width: 34, height: 32), flipped: false) { _ in
            let body = NSBezierPath(roundedRect: NSRect(x: 2, y: 5, width: 30, height: 21),
                                    xRadius: 4, yRadius: 4)
            let top = NSBezierPath()
            top.move(to: CGPoint(x: 9, y: 24))
            top.line(to: CGPoint(x: 12, y: 29))
            top.line(to: CGPoint(x: 22, y: 29))
            top.line(to: CGPoint(x: 25, y: 24))
            top.close()
            NSColor.white.setStroke()
            NSColor.black.setFill()
            for part in [body, top] {
                part.lineJoinStyle = .round
                part.lineWidth = 3
                part.stroke()
            }
            body.fill()
            top.fill()
            let lens = NSBezierPath(ovalIn: NSRect(x: 11, y: 9, width: 12, height: 12))
            lens.lineWidth = 2
            lens.stroke()
            NSColor.white.setFill()
            NSBezierPath(roundedRect: NSRect(x: 25, y: 21, width: 4, height: 2), xRadius: 1, yRadius: 1).fill()
            return true
        }
        return NSCursor(image: icon, hotSpot: CGPoint(x: 17, y: 17))
    }()
    private var cursor: NSCursor { controller?.liveWindowMode == true ? Self.camera : .crosshair }
    override func resetCursorRects() { addCursorRect(bounds, cursor: cursor) }
    func changeMode(live: Bool) {
        snap.layer.isHidden = live
        liveTint.isHidden = true
        needsDisplay = true
        window?.invalidateCursorRects(for: self)
        cursor.set()
    }
    func highlight(_ frame: CGRect?) {
        liveTint.isHidden = true
        guard let frame, frame.intersects(display.screen.frame) else { return }
        liveTint.frame = display.localRect(frame)
        liveTint.cornerRadius = min(16, min(frame.width, frame.height) / 2)
        liveTint.isHidden = false
    }
    override func draw(_ dirtyRect: NSRect) {
        guard let controller, let c = NSGraphicsContext.current?.cgContext else { return }
        if controller.liveWindowMode {
            // Fully clear windows can pass clicks through to the app below.
            c.clear(bounds)
            c.setFillColor(CGColor(gray: 0, alpha: 0.01))
            c.fill(bounds)
            return
        }
        if controller.historical {
            c.setFillColor(NSColor.windowBackgroundColor.cgColor)
            c.fill(bounds)
        } else {
            c.draw(display.frame(controller.includePins), in: bounds)
        }
        // Hover and uncropped drags are entirely composited by the snap layer.
        guard let selection = controller.selection else { return }
        let global = controller.preview ?? selection
        let selected = display.localRect(global)
        let piece = selected.intersection(bounds)
        if !piece.isEmpty {
            // Keep active masks and annotations anchored to the same pixels during a crop drag.
            c.saveGState()
            c.clip(to: piece)
            controller.canvas?.drawImage(in: c, frame: display.localRect(selection))
            c.restoreGState()
        }
        if !controller.historical {
            c.setFillColor(CGColor(gray: 0, alpha: 0.38))
            c.addRect(bounds)
            if !piece.isEmpty { c.addRect(piece) }
            c.fillPath(using: .evenOdd)
        }
        guard !piece.isEmpty else { return }
        c.saveGState()
        defer { c.restoreGState() }
        c.setStrokeColor(NSColor.white.cgColor)
        c.setShadow(offset: .zero, blur: 2, color: CGColor(gray: 0, alpha: 0.5))
        c.setLineWidth(1)
        c.stroke(selected)
        if !controller.historical {
            c.setFillColor(NSColor.white.cgColor)
            let radius = CaptureHandle.radius(in: selected)
            for (_, point) in CaptureHandle.points(selected) {
                c.fillEllipse(in: CGRect(x: point.x - radius, y: point.y - radius,
                                        width: radius * 2, height: radius * 2))
            }
        }
    }
}

struct CaptureHandle: OptionSet {
    let rawValue: Int
    static let left = Self(rawValue: 1), right = Self(rawValue: 2), top = Self(rawValue: 4),
        bottom = Self(rawValue: 8)
    static func radius(in rect: CGRect, limit: CGFloat = 3.5) -> CGFloat {
        min(limit, min(rect.width, rect.height) / 4)
    }
    static func points(_ rect: CGRect) -> [(Self, CGPoint)] {
        [
            ([.left, .top], CGPoint(x: rect.minX, y: rect.maxY)),
            ([.right, .top], CGPoint(x: rect.maxX, y: rect.maxY)),
            ([.left, .bottom], CGPoint(x: rect.minX, y: rect.minY)),
            ([.right, .bottom], CGPoint(x: rect.maxX, y: rect.minY)),
            (.left, CGPoint(x: rect.minX, y: rect.midY)), (.right, CGPoint(x: rect.maxX, y: rect.midY)),
            (.bottom, CGPoint(x: rect.midX, y: rect.minY)), (.top, CGPoint(x: rect.midX, y: rect.maxY)),
        ]
    }
    func resizing(_ rect: CGRect, to p: CGPoint) -> CGRect {
        let x = contains(.left) ? p.x : rect.minX
        let y = contains(.bottom) ? p.y : rect.minY
        return CGRect(
            x: x, y: y, width: (contains(.right) ? p.x : rect.maxX) - x,
            height: (contains(.top) ? p.y : rect.maxY) - y
        ).standardized
    }
}

final class CaptureLoupeView: NSView {
    private static let nativeSize = CGSize(width: 131, height: 175)
    private var source: CGImage?
    private var point = CGPoint.zero
    private var sample: CaptureColor?

    static func placement(at p: CGPoint, on screen: CGRect, avoiding controls: CGRect?) -> CGRect? {
        guard screen.contains(p) else { return nil }
        let margin: CGFloat = 20
        // Only shrink on displays where even a centred pointer leaves no
        // room in any direction. Keep the scale stable as the pointer moves.
        let room = max((screen.width / 2 - margin) / nativeSize.width,
                       (screen.height / 2 - margin) / nativeSize.height)
        let scale = min(1, screen.width / nativeSize.width, screen.height / nativeSize.height, room)
        let w = floor(nativeSize.width * scale), h = floor(nativeSize.height * scale)
        guard w >= 1, h >= 1 else { return nil }
        let candidates = [
            CGPoint(x: p.x + margin, y: p.y - 75 * scale),
            CGPoint(x: p.x - margin - w, y: p.y - 75 * scale),
            CGPoint(x: p.x - w / 2, y: p.y + margin),
            CGPoint(x: p.x - w / 2, y: p.y - margin - h),
        ]
        var fallback: CGRect?
        var overlap = CGFloat.infinity
        for origin in candidates {
            let rect = CGRect(x: min(max(screen.minX, origin.x), screen.maxX - w),
                              y: min(max(screen.minY, origin.y), screen.maxY - h), width: w, height: h)
            guard !rect.insetBy(dx: -10, dy: -10).contains(p) else { continue }
            guard let controls, controls.intersects(rect) else { return rect }
            let part = controls.intersection(rect)
            let area = part.width * part.height
            if area < overlap {
                overlap = area
                fallback = rect
            }
        }
        return fallback
    }

    func update(_ image: CGImage, at position: CGPoint) {
        guard source !== image || point != position else { return }
        source = image
        point = position
        sample = CaptureBitmap.pixel(image, x: Int(position.x), yFromTop: Int(position.y))
        needsDisplay = true
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let source, let c = NSGraphicsContext.current?.cgContext else { return }
        let box = CGRect(x: 5, y: 49, width: 121, height: 121)
        c.saveGState()
        c.scaleBy(x: bounds.width / Self.nativeSize.width, y: bounds.height / Self.nativeSize.height)
        c.addEllipse(in: box.insetBy(dx: -4, dy: -4))
        c.addPath(
            CGPath(
                roundedRect: CGRect(x: 0, y: 0, width: 131, height: 44), cornerWidth: 13, cornerHeight: 13,
                transform: nil))
        c.clip()
        c.setFillColor(CGColor(gray: 0.08, alpha: 0.96))
        c.fill(CGRect(origin: .zero, size: Self.nativeSize))
        c.saveGState()
        c.addEllipse(in: box)
        c.clip()
        c.interpolationQuality = .none
        // The source uses top-down rows. Crop to the 11×11 neighbourhood
        // before magnifying and retain the offset at the display edges.
        let center = CGRect(x: box.midX - 5.5, y: box.midY - 5.5, width: 11, height: 11)
        let piece = CGRect(x: point.x - 5, y: point.y - 5, width: 11, height: 11)
            .intersection(CGRect(origin: .zero, size: source.captureSize))
        if !piece.isEmpty, let crop = source.cropping(to: piece) {
            c.draw(crop, in: CGRect(
                x: center.minX - (point.x - piece.minX) * 11,
                y: center.minY - (piece.maxY - point.y - 1) * 11,
                width: piece.width * 11, height: piece.height * 11))
        }
        c.setStrokeColor(CGColor(gray: 0, alpha: 0.3))
        c.setLineWidth(0.5)
        for i in 0...11 {
            let offset = CGFloat(i * 11)
            c.move(to: CGPoint(x: box.minX + offset, y: box.minY))
            c.addLine(to: CGPoint(x: box.minX + offset, y: box.maxY))
            c.move(to: CGPoint(x: box.minX, y: box.minY + offset))
            c.addLine(to: CGPoint(x: box.maxX, y: box.minY + offset))
        }
        c.strokePath()
        if let sample {
            // The copied sRGB value is independent of the lens background,
            // including on a partially transparent edge of a saved crop.
            c.setFillColor(sample.color)
            c.fill(center)
        } else {
            for (width, gray): (CGFloat, CGFloat) in [(4, 0), (2, 1)] {
                c.setStrokeColor(CGColor(gray: gray, alpha: 1))
                c.setLineWidth(width)
                c.move(to: center.origin)
                c.addLine(to: CGPoint(x: center.maxX, y: center.maxY))
                c.strokePath()
            }
        }
        c.setStrokeColor(CGColor(gray: 0, alpha: 1))
        c.setLineWidth(3)
        c.stroke(center)
        c.setStrokeColor(CGColor(gray: 1, alpha: 1))
        c.setLineWidth(1)
        c.stroke(center)
        c.restoreGState()
        c.setStrokeColor(CGColor(gray: 1, alpha: 0.88))
        c.setLineWidth(1.5)
        c.strokeEllipse(in: box)
        let attrs: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedSystemFont(ofSize: 12, weight: .medium),
            .foregroundColor: NSColor.white,
        ]
        if let sample {
            c.setFillColor(sample.color)
            c.fillEllipse(in: CGRect(x: 15, y: 28, width: 12, height: 12))
            (sample.hex as NSString).draw(at: CGPoint(x: 34, y: 27), withAttributes: attrs)
            let rgb = sample.bytes.map { String(format: "%3ld", $0) }.joined(separator: "  ")
            (rgb as NSString).draw(at: CGPoint(x: 17, y: 8), withAttributes: attrs)
        } else {
            ("不可取样" as NSString).draw(at: CGPoint(x: 41, y: 15), withAttributes: attrs)
        }
        c.restoreGState()
    }
}

enum CaptureBarPlacement {
    @MainActor static func fit(
        _ view: NSHostingView<CaptureFloatingBar>, in bounds: CGRect, avoiding selection: CGRect?
    ) -> CGRect {
        let bar = view.rootView
        let size = view.fittingSize
        let full = frame(fitting: size, in: bounds, avoiding: selection)
        guard !bar.compact else { return full }
        // A portrait screen can fit the entire strip but leave only a
        // narrow column beside the crop. Measure both before showing it.
        let overflow = size.width > bounds.width
        let area = selection?.intersection(bounds) ?? .null
        guard overflow || (full.intersects(area) && area.width < bounds.width) else { return full }
        view.rootView = CaptureFloatingBar(owner: bar.owner, compact: true)
        let compact = frame(fitting: view.fittingSize, in: bounds, avoiding: selection)
        if overflow || !compact.intersects(area) { return compact }
        view.rootView = bar
        return full
    }

    static func frame(fitting: CGSize, in bounds: CGRect, avoiding selection: CGRect?) -> CGRect {
        let width = min(fitting.width, bounds.width)
        let height = min(fitting.height, bounds.height)
        var x = bounds.midX - width / 2
        var y = bounds.maxY - height - 18
        if let area = selection?.intersection(bounds), !area.isEmpty {
            let gap: CGFloat = 7
            x = area.midX - width / 2
            if area.minY - gap - height >= bounds.minY {
                y = area.minY - gap - height
            } else if area.maxY + gap + height <= bounds.maxY {
                y = area.maxY + gap
            } else if area.maxX + gap + width <= bounds.maxX {
                x = area.maxX + gap
                y = area.midY - height / 2
            } else if area.minX - gap - width >= bounds.minX {
                x = area.minX - width - gap
                y = area.midY - height / 2
            } else {
                // For a full-height crop, use the visible edge with more space.
                y =
                    area.minY - bounds.minY >= bounds.maxY - area.maxY
                    ? bounds.minY + gap : bounds.maxY - height - gap
            }
        }
        return CGRect(
            x: max(bounds.minX, min(x, bounds.maxX - width)),
            y: max(bounds.minY, min(y, bounds.maxY - height)), width: width, height: height)
    }
}

private struct CaptureMenuLabel: View {
    @Environment(\.onClearGlass) private var clear

    var body: some View {
        Image(systemName: "ellipsis").font(.system(size: 17, weight: .medium))
            .foregroundStyle(clear ? Color.white : .primary)
            .frame(width: 30, height: 30).contentShape(Circle())
    }
}

struct CaptureFloatingBar: View {
    @Environment(\.colorScheme) private var hostScheme
    @ObservedObject var owner: CaptureController
    var compact: Bool
    var overDimmedDesktop = false
    var windowed = false

    private var backdrop: GlassBackdrop {
        guard !windowed, owner.canvas != nil, !owner.picking else { return .standard }
        return overDimmedDesktop ? .dimmedMedia : .media
    }
    @State private var showProgress = false

    var pickerTitle: String { owner.preferences.title(for: "取色") }
    private var selectionHint: String {
        if owner.picking { return "点按复制颜色 · Esc 取消" }
        if owner.liveWindowMode { return compact ? "空格 + 单击实时截窗" : "按住空格键单击截窗 · 松开使用冻结画面" }
        var hint = compact ? "按住空格实时截窗" : "单击选窗或拖动框选 · 按住空格实时截窗 · ⌥ 暂停吸附"
        if let key = owner.preferences.keys["上次选区"], !key.isEmpty {
            hint += " · \(key) 上次选区"
        }
        return hint
    }
    private var statusWidth: CGFloat {
        let action = !owner.picking && (owner.canExportOnly || owner.retryAvailable)
        return compact ? (action ? 144 : 216) : 390
    }
    var body: some View {
        // Keep the two rows farther apart than the container's merge distance.
        GlassEffectContainer(spacing: 4) { controls }
            .task(id: owner.busy) {
                showProgress = false
                guard owner.busy else { return }
                // A short copy should finish without a spinner flashing.
                do { try await Task.sleep(for: .milliseconds(180)) } catch { return }
                showProgress = owner.busy
            }
    }
    private var controls: some View {
        VStack(spacing: 6) {
            if !owner.status.isEmpty {
                HStack(spacing: 6) {
                    Text(owner.status).font(.callout).lineLimit(3)
                        .frame(maxWidth: statusWidth).fixedSize().help(owner.status)
                    if owner.retryAvailable && !owner.picking {
                        Button("重试复制") { owner.commit(.retryCopy) }
                            .buttonStyle(.plain).foregroundStyle(Color.accentColor).fontWeight(.medium)
                    } else if owner.canExportOnly && !owner.picking {
                        Button("仅导出 PNG") { owner.exportOnly() }
                            .buttonStyle(.plain).foregroundStyle(Color.accentColor).fontWeight(.medium)
                    }
                    CaptureIconButton("关闭提示", "xmark") { owner.clearMessage() }
                }
                .padding(.leading, 12).padding(.trailing, 3).padding(.vertical, 2)
                .floatingGlass(radius: 17)
                .disabled(owner.busy)
            }
            HStack(spacing: compact ? 1 : 2) {
                if !windowed || owner.picking {
                    CaptureIconButton(owner.picking ? "取消取色" : "取消", "xmark") {
                        owner.escape(cancel: !owner.picking)
                    }
                }
                if let canvas = owner.canvas, !owner.picking {
                    if !windowed { Divider().frame(height: 20) }
                    MarkupToolbar(canvas: canvas, compact: compact, useCaptureLayout: true,
                                  reserveCorrection: true, prefs: owner.preferences)
                    Divider().frame(height: 20)
                    if !compact {
                        CaptureIconButton(pickerTitle, "eyedropper", selected: owner.picking) {
                            owner.togglePicker()
                        }
                        CaptureIconButton("复制识别文字", "text.viewfinder") { owner.recognize(qr: false) }
                        CaptureIconButton("贴屏", "pin") { owner.commit(.pin) }
                        CaptureIconButton("AI 模板", "sparkles") { owner.commit(.ai) }
                    }
                    if !windowed && (!compact || !owner.historical) {
                        CaptureIconButton("在窗口中编辑", "macwindow.badge.plus") { owner.detachSelection() }
                    }
                    if !owner.historical {
                        CaptureIconButton(owner.selectedWindow == nil ? "录制选区" : "录制窗口", "record.circle") {
                            owner.chooseRecording()
                        }
                    }
                    Menu {
                        if !windowed && compact && owner.historical {
                            Button("在窗口中编辑") { owner.detachSelection() }
                        }
                        Button("复制识别文字") { owner.recognize(qr: false) }
                        Button("识别二维码") { owner.recognize(qr: true) }
                        Button(pickerTitle) { owner.togglePicker() }
                        Button("AI 模板…") { owner.commit(.ai) }
                        if !owner.historical {
                            Button(owner.includePins ? "排除贴窗" : "包含贴窗") { owner.togglePins() }
                        }
                        Divider()
                        Button("贴屏") { owner.commit(.pin) }
                        Button("收入资料库") { owner.commit(.save) }
                        Button("另存为 PNG…") { owner.commit(.export) }
                        Button("美化截图…") { owner.openBeauty() }
                    } label: {
                        CaptureMenuLabel()
                    }
                    .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize().help("更多操作")
                    .accessibilityLabel("更多操作")
                    if showProgress {
                        ProgressView().controlSize(.small).frame(width: 30, height: 30)
                            .accessibilityLabel("正在处理截图")
                    } else {
                        Button {
                            owner.commit(.copy)
                        } label: {
                            Image(systemName: "checkmark").font(.system(size: 17, weight: .semibold))
                                .foregroundStyle(.white).frame(
                                    width: 30, height: 30
                                ).background(Color.accentColor, in: Circle())
                        }
                        .buttonStyle(.plain).help("复制并保存 ↵").accessibilityLabel("复制并保存")
                    }
                } else {
                    Text(selectionHint)
                        .font(.callout).padding(.horizontal, 5)
                    CaptureIconButton(pickerTitle, "eyedropper", selected: owner.picking) { owner.togglePicker() }
                    if !owner.historical {
                        CaptureIconButton("包含贴窗", "pin", selected: owner.includePins) { owner.togglePins() }
                    }
                }
            }
            // Clear glass needs light glyphs, but native menus and popovers
            // draw their own backgrounds and must use the window's appearance.
            .environment(\.colorScheme, hostScheme)
            .padding(4).floatingGlass(radius: 19, backdrop: backdrop).disabled(owner.busy)
        }
        .padding(7)
    }
}
