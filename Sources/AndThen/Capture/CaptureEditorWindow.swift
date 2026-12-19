import AppKit
import SwiftUI

/// The editor owns a complete image. Only its presentation changes
/// as the window moves or resizes, never the pixel grid used for saved marks.
@MainActor final class CaptureEditorWindow: NSWindow, NSWindowDelegate {
    private weak var owner: CaptureController?
    private let surface: CaptureEditorSurface
    private let bar: NSHostingView<CaptureFloatingBar>

    init(owner: CaptureController, image: CGSize, screen: NSScreen) {
        self.owner = owner
        surface = CaptureEditorSurface(owner: owner, image: image)
        bar = NSHostingView(rootView: CaptureFloatingBar(owner: owner, compact: false, windowed: true))
        let area = screen.visibleFrame
        let width = min(max(680, image.width / screen.backingScaleFactor + 40), 1080, area.width * 0.86)
        let height = min(max(320, (width - 40) * image.height / image.width + 90), 820, area.height * 0.78)
        let size = CGSize(width: width, height: height)
        super.init(contentRect: CGRect(origin: .zero, size: size),
                   styleMask: [.titled, .closable, .miniaturizable, .resizable], backing: .buffered, defer: false)
        isReleasedWhenClosed = false
        title = "编辑标注"
        acceptsMouseMovedEvents = true
        contentMinSize = CGSize(width: min(width, 420), height: min(height, 260))
        let center = CGPoint(x: area.midX - frame.width / 2, y: area.midY - frame.height / 2)
        setFrameOrigin(center)
        guard let root = contentView else { return }
        root.addSubview(surface)
        root.addSubview(bar)
        bar.translatesAutoresizingMaskIntoConstraints = false
        surface.translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            bar.centerXAnchor.constraint(equalTo: root.centerXAnchor),
            bar.bottomAnchor.constraint(equalTo: root.bottomAnchor, constant: -7),
            surface.leadingAnchor.constraint(equalTo: root.leadingAnchor),
            surface.trailingAnchor.constraint(equalTo: root.trailingAnchor),
            surface.topAnchor.constraint(equalTo: root.topAnchor),
            surface.bottomAnchor.constraint(equalTo: bar.topAnchor)
        ])
        delegate = self
        updateTools()
        root.layoutSubtreeIfNeeded()
    }

    private func updateTools() {
        let compact = contentLayoutRect.width < 600
        if bar.rootView.compact != compact { bar.rootView.compact = compact }
    }

    func redraw() { surface.needsDisplay = true }
    func windowDidResize(_ notification: Notification) { updateTools() }
    func windowDidMove(_ notification: Notification) { surface.syncGeometry() }
    func windowDidChangeScreen(_ notification: Notification) { surface.syncGeometry() }
    func windowDidResignKey(_ notification: Notification) { owner?.hideEditorLoupe() }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        owner?.cancel()
        return false
    }
}

@MainActor private final class CaptureEditorSurface: NSView {
    private weak var owner: CaptureController?
    private let image: CGSize
    private var tracking: NSTrackingArea?

    init(owner: CaptureController, image: CGSize) {
        self.owner = owner
        self.image = image
        super.init(frame: .zero)
    }

    required init?(coder: NSCoder) { nil }

    private var imageRect: CGRect {
        let available = bounds.insetBy(dx: 16, dy: 10)
        guard !available.isEmpty else { return .zero }
        let factor = min(available.width / image.width, available.height / image.height)
        let size = CGSize(width: image.width * factor, height: image.height * factor)
        return CGRect(x: bounds.midX - size.width / 2, y: bounds.midY - size.height / 2,
                      width: size.width, height: size.height)
    }

    override func layout() {
        super.layout()
        syncGeometry()
        needsDisplay = true
    }

    func syncGeometry() {
        guard let window, !imageRect.isEmpty else { return }
        owner?.updateEditorFrame(window.convertToScreen(convert(imageRect, to: nil)), on: window.screen)
        if let host = window.contentView {
            owner?.canvas?.textEditor?.layout(in: convert(imageRect, to: host))
        }
    }

    override func draw(_ dirtyRect: NSRect) {
        guard let context = NSGraphicsContext.current?.cgContext else { return }
        owner?.canvas?.drawImage(in: context, frame: imageRect)
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking { removeTrackingArea(tracking) }
        let area = NSTrackingArea(rect: .zero, options: [.activeInKeyWindow, .inVisibleRect, .mouseMoved,
            .mouseEnteredAndExited], owner: self)
        addTrackingArea(area)
        tracking = area
    }

    override func resetCursorRects() { addCursorRect(imageRect, cursor: .crosshair) }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    override func mouseMoved(with event: NSEvent) { owner?.hover(event) }
    override func mouseExited(with event: NSEvent) { owner?.hideEditorLoupe() }
    override func mouseDown(with event: NSEvent) {
        syncGeometry()
        owner?.begin(event)
    }
    override func mouseDragged(with event: NSEvent) { owner?.drag(event) }
    override func mouseUp(with event: NSEvent) { owner?.end(event) }
    override func rightMouseDown(with event: NSEvent) { owner?.escape() }
}
