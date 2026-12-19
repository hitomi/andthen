import AppKit
import SwiftUI

/// The editor owns a complete image. Only its presentation changes
/// as the window moves or resizes, never the pixel grid used for saved marks.
@MainActor final class CaptureEditorWindow: NSWindow, NSWindowDelegate {
    private weak var owner: CaptureController?
    private let surface: CaptureEditorSurface
    private let bar: NSHostingView<CaptureFloatingBar>

    private let inspectorButton = NSButton()
    private let inspector: NSView
    private var inspectorWidth: NSLayoutConstraint!
    private var wantsInspector = true

    private let zoomControl = NSSegmentedControl()
    private let zoomLevels: [CGFloat] = [0.1, 0.25, 0.5, 0.75, 1, 1.5, 2, 3, 4, 8, 16]
    var displayScale: CGFloat { surface.displayScale }

    init(owner: CaptureController, image: CGSize, screen: NSScreen) {
        self.owner = owner
        surface = CaptureEditorSurface(owner: owner, image: image)
        bar = NSHostingView(rootView: CaptureFloatingBar(owner: owner, compact: false, windowed: true))
        let properties = NSHostingView(rootView: owner.canvas.map { CaptureEditorInspector(owner: owner, canvas: $0) })
        let tools = NSHostingView(rootView: owner.canvas.map { CaptureEditorTools(owner: owner, canvas: $0) })
        inspector = properties
        let area = screen.visibleFrame
        let width = min(max(1000, image.width / screen.backingScaleFactor + 368), 1320, area.width * 0.86)
        let height = min(max(640, (width - 368) * image.height / image.width + 90), 880, area.height * 0.82)
        let size = CGSize(width: width, height: height)
        super.init(contentRect: CGRect(origin: .zero, size: size),
                   styleMask: [.titled, .closable, .miniaturizable, .resizable], backing: .buffered, defer: false)
        isReleasedWhenClosed = false
        title = String(localized: "编辑标注")
        acceptsMouseMovedEvents = true
        contentMinSize = CGSize(width: min(width, 420), height: min(height, 260))
        let center = CGPoint(x: area.midX - frame.width / 2, y: area.midY - frame.height / 2)
        setFrameOrigin(center)
        guard let root = contentView else { return }
        tools.sizingOptions = []
        properties.sizingOptions = []
        bar.sizingOptions = []
        for view: NSView in [surface, tools, inspector, bar] {
            root.addSubview(view)
            view.translatesAutoresizingMaskIntoConstraints = false
        }
        inspectorWidth = inspector.widthAnchor.constraint(equalToConstant: 284)
        NSLayoutConstraint.activate([
            bar.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            bar.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            bar.bottomAnchor.constraint(equalTo: root.bottomAnchor),
            bar.heightAnchor.constraint(equalToConstant: 48),
            tools.topAnchor.constraint(equalTo: root.topAnchor),
            tools.bottomAnchor.constraint(equalTo: bar.topAnchor),
            tools.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            tools.widthAnchor.constraint(equalToConstant: 48),
            inspector.topAnchor.constraint(equalTo: root.topAnchor),
            inspector.bottomAnchor.constraint(equalTo: bar.topAnchor),
            inspector.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            inspectorWidth,
            surface.leadingAnchor.constraint(equalTo: tools.trailingAnchor),
            surface.trailingAnchor.constraint(equalTo: inspector.leadingAnchor),
            surface.topAnchor.constraint(equalTo: root.topAnchor),
            surface.bottomAnchor.constraint(equalTo: bar.topAnchor)
        ])
        installTitlebarControls()
        delegate = self
        updateTools()
        root.layoutSubtreeIfNeeded()
    }

    private func installTitlebarControls() {
        zoomControl.segmentCount = 3
        zoomControl.trackingMode = .momentary
        zoomControl.segmentStyle = .texturedRounded
        zoomControl.target = self
        zoomControl.action = #selector(stepZoom)
        zoomControl.font = .monospacedDigitSystemFont(ofSize: 12, weight: .medium)
        for (segment, icon, label) in [(0, "minus", String(localized: "缩小 (⌘−)")), (2, "plus", String(localized: "放大 (⌘+)"))] {
            zoomControl.setImage(NSImage(systemSymbolName: icon, accessibilityDescription: label), forSegment: segment)
            zoomControl.setWidth(26, forSegment: segment)
            zoomControl.setToolTip(label, forSegment: segment)
        }
        zoomControl.setWidth(74, forSegment: 1)
        zoomControl.setToolTip(String(localized: "显示比例 · 适应窗口 (⌘0) · 实际像素 (⌘1)"), forSegment: 1)
        let menu = NSMenu()
        for (index, value) in ([CGFloat(0)] + zoomLevels).enumerated() {
            let label = value == 0 ? String(localized: "适应窗口") : value == 1 ? String(localized: "100% · 实际像素") : "\(Int(value * 100))%"
            let item = menu.addItem(withTitle: label, action: #selector(chooseZoom(_:)),
                                    keyEquivalent: value == 0 ? "0" : value == 1 ? "1" : "")
            item.target = self
            item.tag = index
            if index == 0 { menu.addItem(.separator()) }
        }
        zoomControl.setMenu(menu, forSegment: 1)
        zoomControl.setShowsMenuIndicator(true, forSegment: 1)
        zoomControl.sizeToFit()
        inspectorButton.image = NSImage(systemSymbolName: "sidebar.right", accessibilityDescription: String(localized: "标注样式与画布"))
        inspectorButton.bezelStyle = .texturedRounded
        inspectorButton.setButtonType(.pushOnPushOff)
        inspectorButton.imagePosition = .imageOnly
        inspectorButton.target = self
        inspectorButton.action = #selector(toggleInspector)
        inspectorButton.toolTip = String(localized: "标注样式与画布")
        inspectorButton.sizeToFit()
        inspectorButton.setFrameOrigin(NSPoint(x: zoomControl.frame.width + 10, y: 0))
        let accessory = NSTitlebarAccessoryViewController()
        accessory.layoutAttribute = .right
        let container = NSView(frame: CGRect(x: 0, y: 0, width: inspectorButton.frame.maxX + 10,
                                              height: max(zoomControl.frame.height, inspectorButton.frame.height)))
        for control in [zoomControl as NSControl, inspectorButton] {
            control.autoresizingMask = [.minYMargin, .maxYMargin]
            container.addSubview(control)
        }
        accessory.view = container
        addTitlebarAccessoryViewController(accessory)
    }

    @objc private func toggleInspector() {
        wantsInspector = inspector.isHidden
        if wantsInspector && contentLayoutRect.width < 640 {
            var expanded = frame
            expanded.size.width += 680 - contentLayoutRect.width
            setFrame(constrainFrameRect(expanded, to: screen), display: true)
        }
        updateTools()
    }

    fileprivate func updateZoomControl() {
        let value = displayScale
        let text = value < 0.01 ? "<1%" : "\(Int((value * 100).rounded()))%"
        guard zoomControl.segmentCount == 3 else { return }
        if zoomControl.label(forSegment: 1) != text { zoomControl.setLabel(text, forSegment: 1) }
        if zoomControl.isEnabled(forSegment: 0) != (value > surface.minimum) {
            zoomControl.setEnabled(value > surface.minimum, forSegment: 0)
        }
        if zoomControl.isEnabled(forSegment: 2) != (value < surface.maximum) {
            zoomControl.setEnabled(value < surface.maximum, forSegment: 2)
        }
        for item in zoomControl.menu(forSegment: 1)?.items ?? [] where !item.isSeparatorItem {
            let match = item.tag == 0 ? surface.fixedScale == nil : surface.fixedScale == zoomLevels[item.tag - 1]
            if (item.state == .on) != match { item.state = match ? .on : .off }
        }
    }

    @objc private func chooseZoom(_ item: NSMenuItem) {
        setDisplayScale(item.tag == 0 ? nil : zoomLevels[item.tag - 1])
    }

    @objc private func stepZoom() {
        switch zoomControl.selectedSegment {
        case 0: step(increasing: false)
        case 2: step(increasing: true)
        default: break
        }
    }

    private func step(increasing: Bool) {
        let next = increasing ? zoomLevels.first { $0 > displayScale + 0.0001 }
                              : zoomLevels.last { $0 < displayScale - 0.0001 }
        setDisplayScale(next ?? (increasing ? surface.maximum : surface.minimum))
    }

    func setDisplayScale(_ value: CGFloat?) { surface.zoom(to: value) }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        let flags = event.modifierFlags.intersection([.command, .control, .option, .shift])
        if event.type == .keyDown, flags == .command || flags == [.command, .shift] {
            switch event.charactersIgnoringModifiers {
            case "+", "=": step(increasing: true)
            case "-": step(increasing: false)
            case "0" where flags == .command: setDisplayScale(nil)
            case "1" where flags == .command: setDisplayScale(1)
            default: return super.performKeyEquivalent(with: event)
            }
            return true
        }
        return super.performKeyEquivalent(with: event)
    }

    private func updateTools() {
        let show = wantsInspector && contentLayoutRect.width >= 640
        inspectorButton.state = show ? .on : .off
        inspector.isHidden = !show
        inspectorWidth.constant = show ? 284 : 0
        let compact = contentLayoutRect.width < 590
        if bar.rootView.compact != compact { bar.rootView.compact = compact }
    }

    func redraw() { surface.updateFrameStyle() }
    func refreshCursor() { invalidateCursorRects(for: surface) }

    func outputPixel(at point: CGPoint) -> CGPoint? {
        surface.outputPixel(at: convertPoint(fromScreen: point))
    }
    func windowDidResize(_ notification: Notification) {
        owner?.canvas?.dismissSizeHint()
        updateTools()
    }
    func windowDidMove(_ notification: Notification) { surface.syncGeometry() }
    func windowDidChangeScreen(_ notification: Notification) { surface.refresh() }
    func windowDidChangeBackingProperties(_ notification: Notification) { surface.refresh() }
    func windowDidResignKey(_ notification: Notification) { owner?.hideEditorLoupe() }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        owner?.cancel()
        return false
    }
}

@MainActor private final class CaptureEditorSurface: NSView {
    private weak var owner: CaptureController?
    private var image: CGSize
    private var style: CaptureBeauty?
    private var layoutSize: CGSize { style?.outputSize(for: image) ?? image }
    private var tracking: NSTrackingArea?

    init(owner: CaptureController, image: CGSize) {
        self.owner = owner
        self.image = image
        style = owner.canvas?.frameStyle
        super.init(frame: .zero)
        clipsToBounds = true
    }

    required init?(coder: NSCoder) { nil }

    // 100% maps one source pixel to one backing pixel, including on Retina.
    private(set) var fixedScale: CGFloat?
    private var offset = CGPoint.zero
    private var backing: CGFloat { window?.backingScaleFactor ?? 1 }
    private var fit: CGFloat {
        min(max(1, bounds.width - 32) / layoutSize.width, max(1, bounds.height - 20) / layoutSize.height) * backing
    }
    var minimum: CGFloat { min(0.1, fit) }
    var maximum: CGFloat { max(16, fit) }
    var displayScale: CGFloat { fixedScale ?? fit }
    private var outputRect: CGRect {
        let factor = displayScale / backing
        let size = CGSize(width: layoutSize.width * factor, height: layoutSize.height * factor)
        let origin = CGPoint(x: bounds.midX + offset.x - size.width / 2, y: bounds.midY + offset.y - size.height / 2)
        return CGRect(origin: origin, size: size).alignedToPixels(scale: backing)
    }

    // Input, text editing and sampling share the very same snapped source rect.
    private var imageRect: CGRect {
        let outer = outputRect
        guard let layout = try? style?.layout(for: image) else { return outer }
        let sx = outer.width / layout.size.width, sy = outer.height / layout.size.height
        return CGRect(x: outer.minX + layout.source.minX * sx, y: outer.minY + layout.source.minY * sy,
                      width: image.width * sx, height: image.height * sy).alignedToPixels(scale: backing)
    }

    func updateFrameStyle() {
        guard let owner, let canvas = owner.canvas else { return }
        let next = owner.editorCrop == nil ? canvas.frameStyle : nil
        let size = owner.editorCrop?.image.captureSize ?? canvas.base.captureSize
        if image != size || style != next {
            image = size
            style = next
            refresh()
        } else { needsDisplay = true }
    }

    func zoom(to value: CGFloat?, around point: CGPoint? = nil) {
        guard owner?.canvas?.isDraggingMark != true else { return }
        guard value?.isFinite != false else { return }
        owner?.canvas?.dismissSizeHint()
        let old = outputRect
        fixedScale = value.map { min(maximum, max(minimum, $0)) }
        let anchor = point ?? CGPoint(x: bounds.midX, y: bounds.midY)
        let ratio = outputRect.width / old.width
        offset = CGPoint(x: anchor.x - bounds.midX + (old.midX - anchor.x) * ratio,
                         y: anchor.y - bounds.midY + (old.midY - anchor.y) * ratio)
        refresh()
    }

    override func magnify(with event: NSEvent) {
        zoom(to: displayScale * (1 + event.magnification), around: convert(event.locationInWindow, from: nil))
    }

    override func scrollWheel(with event: NSEvent) {
        if owner?.adjustSize(event, host: self) == true { return }
        guard owner?.canvas?.isDraggingMark != true, owner?.busy != true, owner?.picking != true,
              outputRect.width > bounds.width || outputRect.height > bounds.height else { return }
        owner?.canvas?.dismissSizeHint()
        let delta: CGFloat = event.hasPreciseScrollingDeltas ? 1 : 16
        offset.x += event.scrollingDeltaX * delta
        offset.y -= event.scrollingDeltaY * delta
        refresh()
    }

    func refresh() {
        let rect = outputRect
        let dx = max(0, (rect.width - bounds.width) / 2)
        let dy = max(0, (rect.height - bounds.height) / 2)
        offset.x = min(dx, max(-dx, offset.x))
        offset.y = min(dy, max(-dy, offset.y))
        syncGeometry()
        window?.invalidateCursorRects(for: self)
        needsDisplay = true
    }

    override func layout() {
        super.layout()
        refresh()
    }

    func syncGeometry() {
        guard let window, !imageRect.isEmpty else { return }
        owner?.updateEditorFrame(window.convertToScreen(convert(imageRect, to: nil)), on: window.screen)
        (window as? CaptureEditorWindow)?.updateZoomControl()
        if let host = owner?.canvas?.textEditor?.field.enclosingScrollView?.superview {
            owner?.canvas?.textEditor?.layout(in: convert(imageRect, to: host))
        }
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let context = NSGraphicsContext.current?.cgContext else { return }
        NSColor.underPageBackgroundColor.setFill()
        dirtyRect.fill()
        let source = imageRect
        guard !source.isEmpty else { return }
        context.saveGState()
        defer { context.restoreGState() }
        if let crop = owner?.editorCrop {
            crop.draw(in: context, frame: source)
            return
        }
        if let style, let layout = try? style.layout(for: image) {
            let outer = outputRect
            let transform = CGAffineTransform(translationX: outer.minX, y: outer.minY)
                .scaledBy(x: outer.width / layout.size.width, y: outer.height / layout.size.height)
            context.clip(to: outer)
            context.concatenate(transform)
            let inverse = transform.inverted()
            style.drawBackdrop(in: context, size: layout.size, source: source.applying(inverse), scale: displayScale)
            context.concatenate(inverse)
        }
        owner?.canvas?.drawImage(in: context, frame: source)
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking { removeTrackingArea(tracking) }
        let area = NSTrackingArea(rect: .zero, options: [.activeInKeyWindow, .inVisibleRect, .mouseMoved,
            .mouseEnteredAndExited], owner: self)
        addTrackingArea(area)
        tracking = area
    }

    func outputPixel(at windowPoint: CGPoint) -> CGPoint? {
        let point = convert(windowPoint, from: nil)
        let rect = outputRect
        guard bounds.contains(point), rect.contains(point) else { return nil }
        let x = min(layoutSize.width - 1, floor((point.x - rect.minX) * layoutSize.width / rect.width))
        let y = min(layoutSize.height - 1, floor((point.y - rect.minY) * layoutSize.height / rect.height))
        return CGPoint(x: x, y: layoutSize.height - 1 - y)
    }

    override func resetCursorRects() {
        let rect = owner?.picking == true ? outputRect : imageRect
        addCursorRect(rect.intersection(bounds), cursor: .crosshair)
    }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseMoved(with event: NSEvent) { owner?.hover(event) }
    override func mouseExited(with event: NSEvent) { owner?.hideEditorLoupe() }
    override func mouseDown(with event: NSEvent) {
        syncGeometry()
        if let crop = owner?.editorCrop {
            crop.begin(at: convert(event.locationInWindow, from: nil), in: imageRect)
            return
        }
        owner?.begin(event, host: self)
    }
    private func updateDrag(_ event: NSEvent, ending: Bool) {
        if let crop = owner?.editorCrop {
            crop.update(at: convert(event.locationInWindow, from: nil), in: imageRect, ending: ending)
            needsDisplay = true
        } else if ending { owner?.end(event) }
        else { owner?.drag(event) }
    }
    override func mouseDragged(with event: NSEvent) { updateDrag(event, ending: false) }
    override func mouseUp(with event: NSEvent) { updateDrag(event, ending: true) }
    override func rightMouseDown(with event: NSEvent) { owner?.escape() }
}
