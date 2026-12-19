import AppKit
import SwiftUI

enum EditorCloseChoice {
    case save, discard, cancel

    @MainActor static func ask(_ title: String) -> Self {
        let alert = NSAlert()
        alert.messageText = title
        alert.informativeText = "放弃修改后，未保存的内容将丢失。"
        alert.addButton(withTitle: "保存")
        alert.addButton(withTitle: "取消")
        alert.addButton(withTitle: "放弃修改")
        switch alert.runModal() {
        case .alertFirstButtonReturn: return .save
        case .alertThirdButtonReturn: return .discard
        default: return .cancel
        }
    }
}

enum GlassBackdrop {
    case standard, media, dimmedMedia

    func resolved(reduceTransparency: Bool, increasedContrast: Bool) -> Self {
        reduceTransparency || increasedContrast ? .standard : self
    }
}

extension EnvironmentValues {
    @Entry var onClearGlass = false
}

private struct FloatingGlass: ViewModifier {
    let radius: CGFloat
    let interactive: Bool
    let backdrop: GlassBackdrop
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.colorScheme) private var scheme

    func body(content: Content) -> some View {
        let surface = backdrop.resolved(reduceTransparency: reduceTransparency, increasedContrast: contrast == .increased)
        let clear = surface != .standard
        let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
        // Keep the controls inside the effect. A separate glass sibling can
        // cover the foreground during WindowServer composition of a panel.
        content
            .environment(\.onClearGlass, clear)
            .environment(\.colorScheme, clear ? .dark : scheme)
            .glassEffect((clear ? Glass.clear : .regular).interactive(interactive), in: shape)
            .background {
                // Clear glass doesn't adjust luminosity. Only shade its own footprint.
                if surface == .media { shape.fill(.black.opacity(0.48)).allowsHitTesting(false) }
            }
    }
}

/// A container receives keyboard commands, but the selection inside it is
/// the visual cue. Keep the inherited focus treatment for its controls.
private struct PanelKeyboardFocus: ViewModifier {
    let focus: FocusState<Bool>.Binding
    let enabled: Bool
    @Environment(\.isFocusEffectEnabled) private var childFocusEffects

    func body(content: Content) -> some View {
        content
            .environment(\.isFocusEffectEnabled, childFocusEffects)
            .focusable(enabled)
            .focused(focus)
            .focusEffectDisabled()
    }
}

extension View {
    func panelKeyboardFocus(_ focus: FocusState<Bool>.Binding, enabled: Bool = true) -> some View {
        modifier(PanelKeyboardFocus(focus: focus, enabled: enabled))
    }

    func floatingGlass(radius: CGFloat = 18, interactive: Bool = true, backdrop: GlassBackdrop = .standard) -> some View {
        modifier(FloatingGlass(radius: radius, interactive: interactive, backdrop: backdrop))
    }

    /// Animate the label only, leaving the button frame and focus ring stationary.
    func floatingPress(_ pressed: Bool, reduceMotion: Bool) -> some View {
        scaleEffect(pressed && !reduceMotion ? 0.94 : 1)
            .animation(reduceMotion ? nil : .snappy(duration: 0.16, extraBounce: 0), value: pressed)
    }
}

/// The result replaces the selection bar at the same anchor. Keep their
/// hit targets, keyboard focus ring and press feedback consistent.
struct FloatingActionStyle: ButtonStyle {
    var minimumHeight: CGFloat = 0
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.isFocused) private var focused
    @Environment(\.isEnabled) private var enabled
    @State private var hovered = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .floatingPress(configuration.isPressed, reduceMotion: reduceMotion)
            .frame(minHeight: minimumHeight)
            .contentShape(Rectangle())
            .background(Color.primary.opacity(configuration.isPressed ? 0.17 : hovered && enabled ? 0.09 : 0),
                        in: Capsule())
            .overlay {
                if focused { Capsule().strokeBorder(Color(nsColor: .keyboardFocusIndicatorColor), lineWidth: 2) }
            }
            .onHover { hovered = $0 }
            .animation(reduceMotion ? nil : .easeOut(duration: 0.10), value: hovered)
    }
}

extension NSPanel {
    /// Keep the actual frame and hit region fixed from the first event.
    /// A visible panel can refresh repeatedly during a drag or streamed answer.
    func presentFloatingControls() {
        guard !isVisible else {
            orderFrontRegardless()
            return
        }
        let animate = !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        alphaValue = animate ? 0.45 : 1
        orderFrontRegardless()
        guard animate else { return }
        NSAnimationContext.runAnimationGroup { context in
            context.duration = 0.12
            context.timingFunction = CAMediaTimingFunction(name: .easeOut)
            animator().alphaValue = 1
        }
    }
}

@MainActor final class ToolPanel: NSPanel {
    private let acceptsKeys: Bool
    override var canBecomeKey: Bool { acceptsKeys }
    override var canBecomeMain: Bool { false }
    var onKey: ((NSEvent) -> Bool)?
    init(key: Bool = false) {
        acceptsKeys = key
        super.init(
            contentRect: .zero, styleMask: [.nonactivatingPanel, .borderless, .fullSizeContentView],
            backing: .buffered, defer: false)
        isReleasedWhenClosed = false
        level = .popUpMenu
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .transient]
        backgroundColor = .clear
        isOpaque = false
        hasShadow = true
        hidesOnDeactivate = false
        animationBehavior = .none
    }
    func show<V: View>(_ content: V, near rect: CGRect, size: CGSize? = nil, centered: Bool = false) {
        let host = NSHostingView(rootView: content)
        contentView = host
        let bounds = Placement.floating(size ?? host.fittingSize, anchor: rect, centered: centered)
        setFrame(bounds, display: true)
        presentFloatingControls()
        if acceptsKeys { makeKey() }
    }
    override func sendEvent(_ event: NSEvent) {
        if event.type == .keyDown, (firstResponder as? NSTextView)?.hasMarkedText() != true, onKey?(event) == true
        {
            return
        }
        super.sendEvent(event)
    }
}

@MainActor final class MessageBar {
    private let panel = ToolPanel()
    private var expiry: Task<Void, Never>?
    static func content(_ message: String) -> some View {
        Text(message).font(.callout).lineLimit(4).multilineTextAlignment(.center)
            .frame(maxWidth: 360).fixedSize(horizontal: false, vertical: true)
            .padding(.horizontal, 18).padding(.vertical, 12).floatingGlass(interactive: false)
    }

    func show(_ message: String) {
        expiry?.cancel()
        guard let screen = Placement.screen(near: NSEvent.mouseLocation) else { return }
        panel.ignoresMouseEvents = true
        let area = screen.visibleFrame
        panel.show(Self.content(message), near: CGRect(x: area.midX, y: area.maxY - 20, width: 0, height: 0), centered: true)
        expiry = Task { [weak self] in
            try? await Task.sleep(for: .seconds(3))
            if !Task.isCancelled { self?.panel.orderOut(nil) }
        }
    }
}

@MainActor final class WindowHost: NSObject, NSWindowDelegate {
    private(set) var window: NSWindow?
    private var completion: (() -> Void)?
    var visible: Bool { window?.isVisible == true }
    func show<V: View>(
        _ content: V, title: String, size: CGSize, min: CGSize? = nil, autosave: String? = nil,
        present: Bool = true, onClose: (() -> Void)? = nil
    ) {
        let fresh = window == nil
        let frame = NSRect(origin: .zero, size: size)
        let w =
            window
            ?? NSWindow(
                contentRect: frame,
                styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
                backing: .buffered, defer: false)
        w.isReleasedWhenClosed = false
        w.delegate = self
        w.title = title
        w.toolbarStyle = .unified
        let host = NSHostingController(rootView: content)
        host.sizingOptions = []
        host.view.frame = frame
        w.contentViewController = host
        w.contentMinSize = min ?? size
        w.setContentSize(size)
        if fresh {
            w.center()
            if let autosave { w.setFrameAutosaveName(autosave) }
        }
        window = w
        completion = onClose
        if present { front() }
    }
    func front() {
        NSApp.activate(ignoringOtherApps: true)
        if window?.isMiniaturized == true { window?.deminiaturize(nil) }
        window?.makeKeyAndOrderFront(nil)
    }
    func close() { window?.close() }
    func windowWillClose(_ notification: Notification) {
        let callback = completion
        completion = nil
        window = nil
        callback?()
    }
}

enum SelectionAppMode: String {
    case blocklist, allowlist
}

@MainActor final class Preferences: ObservableObject {
    let defaults: UserDefaults
    @Published var record: Bool { didSet { defaults.set(record, forKey: "record") } }
    @Published var bubble: Bool { didSet { defaults.set(bubble, forKey: "bubble") } }
    @Published var ignoredCopies: Set<String> {
        didSet { defaults.set(Array(ignoredCopies), forKey: "ignoredCopies") }
    }
    @Published var ignoredSelections: Set<String> {
        didSet { defaults.set(Array(ignoredSelections), forKey: "ignoredSelections") }
    }
    @Published var allowedSelections: Set<String> {
        didSet { defaults.set(Array(allowedSelections), forKey: "allowedSelections") }
    }
    @Published var selectionAppMode: SelectionAppMode {
        didSet { defaults.set(selectionAppMode.rawValue, forKey: "selectionAppMode") }
    }
    let recognition: RecognitionSettings
    var recognitionReader: any CaptureImageReading { recognition.reader }
    var recognitionStartupMessage: String? { recognition.startupMessage }
    var pendingFastOCR: Bool {
        get { recognition.next.fast }
        set { recognition.savePreference(newValue) }
    }
    var activeFastOCR: Bool { recognition.current?.fast == true }

    init(_ defaults: UserDefaults = .standard, recognitionProbe: RecognitionSettings.Probe? = nil) {
        self.defaults = defaults
        record = defaults.bool(forKey: "record")
        bubble = defaults.bool(forKey: "bubble")
        ignoredCopies = Set(defaults.stringArray(forKey: "ignoredCopies") ?? [])
        ignoredSelections = Set(defaults.stringArray(forKey: "ignoredSelections") ?? [])
        allowedSelections = Set(defaults.stringArray(forKey: "allowedSelections") ?? [])
        selectionAppMode = defaults.string(forKey: "selectionAppMode").flatMap(SelectionAppMode.init(rawValue:)) ?? .blocklist
        recognition = RecognitionSettings(defaults: defaults, probe: recognitionProbe)
    }
    func allowed(_ bundle: String?) -> Bool { record && !ignoredCopies.contains(bundle ?? "") }

    func allowsSelection(in bundle: String?) -> Bool {
        guard bubble else { return false }
        switch selectionAppMode {
        case .blocklist: return !ignoredSelections.contains(bundle ?? "")
        case .allowlist:
            guard let bundle, !bundle.isEmpty else { return false }
            return allowedSelections.contains(bundle)
        }
    }

    func disableSelection(in bundle: String) {
        guard !bundle.isEmpty else { return }
        switch selectionAppMode {
        case .blocklist: ignoredSelections.insert(bundle)
        case .allowlist: allowedSelections.remove(bundle)
        }
    }
}

extension LibraryItem {
    var symbol: String {
        if imageID != nil && kind != .conversation { return "photo" }
        if !filePaths.isEmpty { return "doc" }
        switch kind {
        case .note: return "note.text"
        case .capture: return "camera.viewfinder"
        case .conversation: return "bubble.left.and.bubble.right"
        case .recording: return "video"
        case .clipboard:
            if SafeLink.url(text) != nil { return "link" }
            return isCodeExcerpt ? "chevron.left.forwardslash.chevron.right" : "text.alignleft"
        }
    }
}

enum SafeLink {
    static func url(_ text: String) -> URL? {
        // Library rows also call this for arbitrary text. Check the scheme before
        // scanning the payload or asking Foundation to parse an address.
        let prefix = String(decoding: text.utf8.prefix(8), as: UTF8.self).lowercased()
        guard prefix.hasPrefix("https://") || prefix.hasPrefix("http://"),
              text.rangeOfCharacter(from: .whitespacesAndNewlines.union(.controlCharacters)) == nil,
              let url = URL(string: text, encodingInvalidCharacters: false),
              url.host?.isEmpty == false, url.user == nil, url.password == nil,
              let parts = URLComponents(url: url, resolvingAgainstBaseURL: false), let scheme = parts.scheme,
              let host = parts.percentEncodedHost, !host.contains("%"), !text.contains("\\"),
              !host.hasPrefix("."), !host.contains("..") else { return nil }
        // Foundation reports nil both for absent ports and overflowing or empty ones.
        let authority = text.dropFirst(scheme.count + 3).prefix { !"/?#".contains($0) }
        if authority != host {
            guard authority.hasPrefix(host + ":"), let port = parts.port, (1...65535).contains(port) else { return nil }
        }
        if host.hasPrefix("[") {
            var address = in6_addr()
            guard inet_pton(AF_INET6, String(host.dropFirst().dropLast()), &address) == 1 else { return nil }
        }
        return url
    }
}

struct RecordGlyph: View {
    let item: LibraryItem
    var side: CGFloat = 30
    var body: some View {
        Group {
            if let bytes = item.thumbnail {
                LibraryThumbnail(bytes: bytes, maxPixels: Int(ceil(side * 2)), fill: true)
            } else if item.text.utf8.count == 7, let color = ContentSuggestion.hexColor(item.text) {
                Color(nsColor: color)
                    .overlay(RoundedRectangle(cornerRadius: side * 0.2).strokeBorder(.primary.opacity(0.16)))
            } else {
                Image(systemName: item.symbol).foregroundStyle(.secondary)
            }
        }.frame(width: side, height: side).clipShape(RoundedRectangle(cornerRadius: side * 0.2))
    }
}
