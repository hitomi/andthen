import AppKit
import SwiftUI

@MainActor
protocol TextTipContent: View {
    var heightLimit: CGFloat { get set }
    var widthLimit: CGFloat { get set }
    var resize: (CGSize) -> Void { get set }
    var active: () -> Bool { get }
    func handleShortcut(_ event: NSEvent) -> Bool
}

extension TextTipContent {
    func fitsInline(_ text: String) -> Bool {
        text.utf8.count <= 54 && !text.contains(where: { $0.isNewline || $0 == "\t" })
            && (text as NSString).size(withAttributes: [.font: NSFont.systemFont(ofSize: 14, weight: .medium)])
                .width < min(148, widthLimit - 170)
    }

    func icon(_ title: String, _ symbol: String, shortcut: String = "", action: @escaping () -> Void)
        -> some View
    {
        Button {
            if active() { action() }
        } label: {
            Image(systemName: symbol).font(.system(size: 15, weight: .regular)).frame(width: 30, height: 30)
        }
        .buttonStyle(FloatingActionStyle())
        .help(shortcut.isEmpty ? title : title + "  " + shortcut)
        .accessibilityLabel(title)
        .accessibilityHint(shortcut)
    }
}

@MainActor
class TextTipPanel: NSPanel {
    private let anchor: CGRect
    private var visibleFrame: CGRect
    private static func screenFrame(near anchor: CGRect) -> CGRect {
        let point = CGPoint(x: anchor.maxX - min(0.5, anchor.width), y: anchor.midY)
        return Placement.screen(near: point)?.visibleFrame
            ?? CGRect(origin: point, size: CGSize(width: Self.standardWidth, height: 480))
    }
    private var monitors: [Any] = []
    private var shortcut: ((NSEvent) -> Bool)?
    static let standardWidth: CGFloat = 316
    static let reviewHeight: CGFloat = 205
    static let compactHeight: CGFloat = 160
    var onDismiss: (() -> Void)?
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }

    init(anchor: CGRect, visibleFrame: CGRect? = nil) {
        self.anchor = anchor
        self.visibleFrame = visibleFrame ?? Self.screenFrame(near: anchor)
        super.init(
            contentRect: CGRect(x: 0, y: 0, width: Self.standardWidth, height: 44),
            styleMask: [.nonactivatingPanel, .borderless], backing: .buffered, defer: false)
        isReleasedWhenClosed = false
        becomesKeyOnlyIfNeeded = true
        level = .popUpMenu
        hidesOnDeactivate = false
        collectionBehavior = [.transient, .fullScreenAuxiliary, .moveToActiveSpace]
        isOpaque = false
        backgroundColor = .clear
        hasShadow = true
        animationBehavior = .none
        if visibleFrame == nil {
            NotificationCenter.default.addObserver(
                self, selector: #selector(screensChanged),
                name: NSApplication.didChangeScreenParametersNotification, object: nil)
        }
    }

    // Keep the same side while the bubble changes between review, wait and
    // answer. Only move sideways if a normal review cannot fit vertically.
    private func layout(in screen: CGRect, width: CGFloat) -> (sideX: CGFloat?, height: CGFloat) {
        let area = screen.insetBy(dx: 6, dy: 6)
        // The old anchor can be outside the new screen after disconnection.
        let span = max(anchor.minY - area.minY, area.maxY - anchor.maxY) - 8
        let available = floor(min(area.height, span))
        if available < Self.reviewHeight,
            let x = Placement.sideX(width: width, anchor: anchor, in: area, minimum: Self.standardWidth)
        {
            return (x, area.height)
        }
        // The compact review puts the destination in the header, reserving
        // two prompt lines and full-size confirmation buttons at 160 pt.
        return (nil, min(area.height, max(Self.compactHeight, available)))
    }

    private var updateLimits: ((CGFloat, CGFloat) -> Void)?

    func install<T: TextTipContent>(_ content: T) {
        var tip = content
        tip.resize = { [weak self] size in self?.resize(to: size) }
        tip.heightLimit = layout(in: visibleFrame, width: Self.standardWidth).height
        tip.widthLimit = max(1, floor(visibleFrame.width - 12))
        shortcut = tip.handleShortcut
        let host = NSHostingView(rootView: tip)
        host.sizingOptions = []
        contentView = host
        updateLimits = { [weak host] height, width in
            guard let host else { return }
            var tip = host.rootView
            tip.heightLimit = height
            tip.widthLimit = width
            host.rootView = tip
        }
        positionHost(host)
    }

    @objc private func screensChanged() {
        relayout(in: Self.screenFrame(near: anchor))
    }

    func relayout(in screen: CGRect) {
        guard let host = contentView, !screen.isEmpty else { return }
        visibleFrame = screen
        updateLimits?(layout(in: screen, width: Self.standardWidth).height, max(1, floor(screen.width - 12)))
        positionHost(host)
    }

    private func positionHost(_ host: NSView) {
        // During a display change SwiftUI can report zero until its next layout.
        // An unchanged result won't necessarily send another geometry callback.
        let size = host.fittingSize
        resize(to: size.width > 0 && size.height > 0 ? size : frame.size)
    }

    private func resize(to size: CGSize) {
        guard size.width > 0, size.height > 0 else { return }
        let desired = CGSize(width: ceil(size.width), height: ceil(size.height))
        let screen = visibleFrame
        let next: CGRect
        if let x = layout(in: screen, width: desired.width).sideX {
            let origin = CGPoint(x: x, y: anchor.midY - desired.height / 2)
            next = Placement.fit(CGRect(origin: origin, size: desired), in: screen.insetBy(dx: 6, dy: 6))
        } else {
            next = Placement.floating(desired, anchor: anchor, centered: true, in: screen, preferMoreRoom: true)
        }
        guard frame != next else { return }
        setFrame(next, display: true)
        invalidateShadow()
    }

    // Only handle keys already routed to this non-activating panel. In
    // particular, leave ordinary Command-C to the text selection responder.
    func handleKey(_ event: NSEvent) -> Bool {
        guard event.type == .keyDown, event.window === self, onDismiss != nil,
            (firstResponder as? NSTextInputClient)?.hasMarkedText() != true
        else { return false }
        if event.keyCode == 53 {
            close()
            return true
        }
        return shortcut?(event) == true
    }

    func present() {
        guard onDismiss != nil, monitors.isEmpty else { return }
        presentFloatingControls()
        let buttons: NSEvent.EventTypeMask = [.leftMouseDown, .rightMouseDown, .otherMouseDown]
        if let local = NSEvent.addLocalMonitorForEvents(
            matching: buttons.union(.keyDown),
            handler: { [weak self] event in
                guard let self else { return event }
                if event.type == .keyDown {
                    if self.handleKey(event) { return nil }
                } else if event.window !== self {
                    self.close()
                }
                return event
            })
        {
            monitors.append(local)
        }
        if let outside = NSEvent.addGlobalMonitorForEvents(
            matching: buttons,
            handler: { [weak self] _ in
                self?.close()
            })
        {
            monitors.append(outside)
        }
    }

    override func close() {
        NotificationCenter.default.removeObserver(
            self, name: NSApplication.didChangeScreenParametersNotification, object: nil)
        for monitor in monitors { NSEvent.removeMonitor(monitor) }
        monitors.removeAll()
        let done = onDismiss
        onDismiss = nil
        shortcut = nil
        updateLimits = nil
        super.close()
        contentView = nil
        done?()
    }
}

struct TipText: View {
    let text: String
    var font: Font = .system(size: 14)
    var minimumHeight: CGFloat = 30
    var maximumHeight: CGFloat = 198
    var followTail = false
    @State private var height: CGFloat = 20
    @State private var position = ScrollPosition()

    var body: some View {
        ScrollView {
            Text(verbatim: text).font(font).lineSpacing(3).textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading).fixedSize(horizontal: false, vertical: true)
                .onGeometryChange(for: CGFloat.self, of: { ceil($0.size.height) }) { h in
                    height = min(maximumHeight, max(20, h))
                }
        }
        .scrollBounceBehavior(.basedOnSize)
        .scrollPosition($position)
        .onScrollGeometryChange(for: ScrollGeometry.self) { $0 } action: { old, new in
            // A reader who scrolled to the tail wants new tokens. Leave an
            // earlier passage undisturbed, including the initial reading position.
            guard followTail, old.visibleRect.minY > 0,
                old.visibleRect.maxY >= old.contentSize.height - 1,
                new.contentSize.height > old.contentSize.height,
                new.visibleRect.maxY < new.contentSize.height - 1
            else { return }
            position.scrollTo(edge: .bottom)
        }
        .frame(minHeight: min(minimumHeight, height), idealHeight: height, maxHeight: height)
    }
}
