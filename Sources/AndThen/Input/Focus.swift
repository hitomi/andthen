import AppKit
import ApplicationServices
import Carbon.HIToolbox

enum AppControl {
    static func allowed(_ bundle: String?) -> Bool {
        if #available(macOS 27.3, *) {
            let key = kAXTrustedCheckOptionTargetBundleIdentifier as String
            let target = bundle ?? (kAXTrustedCheckTargetAllApplications as String)
            return AXIsProcessTrustedWithOptions([key: target] as CFDictionary)
        }
        return AXIsProcessTrusted()
    }
    static func request(_ bundle: String?) {
        var options: [String: Any] = [kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String: true]
        if #available(macOS 27.3, *) {
            guard let bundle, !bundle.isEmpty else { return }
            options[kAXTrustedCheckOptionTargetBundleIdentifier as String] = bundle
        }
        _ = AXIsProcessTrustedWithOptions(options as CFDictionary)
    }
}

enum InputFailure: LocalizedError {
    case accessibility, noTarget, noCopy, sensitive, unsupported, clipboard, unavailable, deleted, noSelection
    case copyTimeout, copyIncomplete
    case copiedOnly, clipboardChanged, originalFormat
    var errorDescription: String? {
        switch self {
        case .accessibility: return String(localized: "尚未取得目标应用的控制权限。可在 AndThen 的「权限与访问」中设置。")
        case .noTarget: return String(localized: "原输入位置已关闭或失去焦点。可从剪贴板历史仅复制。")
        case .noCopy: return String(localized: "复制期间剪贴板再次变化，或来源与当前应用不符。请重试。")
        case .copyTimeout: return String(localized: "没有检测到新的复制内容，请确认原应用允许复制。")
        case .copyIncomplete: return String(localized: "剪贴板已更新，但未收到可读内容，请稍后重试。")
        case .sensitive: return String(localized: "已跳过受保护的内容。")
        case .unsupported: return String(localized: "没有可用的文字、图片或文件引用。")
        case .clipboard: return String(localized: "剪贴板写入失败，请重试。")
        case .originalFormat: return String(localized: "这次复制的原格式缺失或损坏，请切换到纯文本。")
        case .unavailable: return String(localized: "无法读取原件。请接回对应卷或检查文件权限。")
        case .deleted: return String(localized: "记录已删除或版本发生变化。")
        case .noSelection: return String(localized: "请选择需要处理的文字。")
        case .copiedOnly: return String(localized: "已复制，请手动粘贴。")
        case .clipboardChanged: return String(localized: "剪贴板已被其他内容替换，未粘贴。")
        }
    }
}

enum AXSelection {
    // Missing optional attributes are normal. A failed or malformed privacy
    // probe must not authorize the next request for text or document metadata.
    static func isProtected(read: (String, inout AXError?) -> CFTypeRef?) -> Bool {
        var failure: AXError?
        let role = read(kAXSubroleAttribute, &failure)
        guard failure == nil else { return true }
        if let role {
            guard let value = role as? String, value != kAXSecureTextFieldSubrole else { return true }
        }
        let flag = read("AXProtectedContent", &failure)
        guard failure == nil else { return true }
        guard let flag else { return false }
        // Swift bridges numeric zero to false. Only an actual AX boolean
        // can confirm that the field is unprotected.
        return CFGetTypeID(flag) != CFBooleanGetTypeID() || !CFEqual(flag, kCFBooleanFalse)
    }

    static func text(at position: InputPosition?, read: () -> String?) -> String? {
        guard position?.failed != true, position?.range?.length != 0, let text = read(),
            text.unicodeScalars.contains(where: { !CharacterSet.whitespacesAndNewlines.contains($0) })
        else { return nil }
        return text
    }
}

extension AXUIElement {
    fileprivate func value(_ name: String, failure: inout AXError?) -> CFTypeRef? {
        guard failure == nil else { return nil }
        var raw: CFTypeRef?
        let status = AXUIElementCopyAttributeValue(self, name as CFString, &raw)
        // Finder and other non-text views legitimately omit some attributes.
        // A timed-out or denied query must not be treated as an omitted field.
        switch status {
        case .success: return raw
        case .attributeUnsupported, .noValue: return nil
        default:
            failure = status
            return nil
        }
    }
    fileprivate func value(_ name: String) -> CFTypeRef? {
        var failure: AXError?
        return value(name, failure: &failure)
    }
    fileprivate func element(_ name: String, failure: inout AXError?) -> AXUIElement? {
        guard let raw = value(name, failure: &failure) else { return nil }
        guard CFGetTypeID(raw) == AXUIElementGetTypeID() else {
            failure = .invalidUIElement
            return nil
        }
        let child = raw as! AXUIElement
        AXUIElementSetMessagingTimeout(child, 0.16)
        return child
    }
    fileprivate func selectedRangeBounds(position: InputPosition?) -> CGRect? {
        guard position?.failed != true else { return nil }
        let range: CFTypeRef
        if let span = position?.range {
            var saved = CFRange(location: span.location, length: span.length)
            guard let raw = AXValueCreate(.cfRange, &saved) else { return nil }
            range = raw
        } else {
            guard let raw = value(kAXSelectedTextRangeAttribute) else { return nil }
            range = raw
        }
        return Self.bounds(of: range) { name, target, result in
            AXUIElementCopyParameterizedAttributeValue(self, name as CFString, target, &result)
        }
    }

    static func bounds(
        of range: CFTypeRef, query: (String, CFTypeRef, inout CFTypeRef?) -> AXError
    ) -> CGRect? {
        // Do not stack several messaging timeouts while the main thread waits.
        var stopped = false
        func lookup(_ name: String, _ target: CFTypeRef) -> CFTypeRef? {
            guard !stopped else { return nil }
            var result: CFTypeRef?
            switch query(name, target, &result) {
            case .success: return result
            case .parameterizedAttributeUnsupported, .attributeUnsupported, .noValue, .illegalArgument:
                return nil
            default:
                stopped = true
                return nil
            }
        }
        func bounds(_ target: CFTypeRef) -> CGRect? {
            guard let result = lookup(kAXBoundsForRangeParameterizedAttribute, target),
                CFGetTypeID(result) == AXValueGetTypeID()
            else { return nil }
            var rect = CGRect.zero
            guard AXValueGetValue(result as! AXValue, .cgRect, &rect),
                rect.size.width >= 0, rect.size.height > 0, rect.minX.isFinite,
                rect.maxX.isFinite, rect.minY.isFinite, rect.maxY.isFinite
            else { return nil }
            return rect
        }
        guard let span = Self.span(range) else { return nil }
        // AX may return a composed glyph for the last UTF-16 index. Prefer its
        // whole range over splitting an emoji or anchoring to every selected line.
        if span.length == 1 {
            if let last = bounds(range) { return last }
        } else if span.length > 1 {
            let index = NSMaxRange(span) - 1
            if let glyph = lookup(kAXRangeForIndexParameterizedAttribute, NSNumber(value: index)),
                let group = Self.span(glyph),
                InputPosition.endsSelection(group, in: span), let last = bounds(glyph)
            {
                return last
            }
            var end = CFRange(location: index, length: 1)
            if let last = AXValueCreate(.cfRange, &end), let line = bounds(last) { return line }
        }
        if span.length > 0 && !stopped {
            // Some clients only expose insertion points, or reject a lone
            // trailing surrogate. This also applies to one-character selections.
            var trailing = CFRange(location: NSMaxRange(span), length: 0)
            if let point = AXValueCreate(.cfRange, &trailing), let line = bounds(point) { return line }
        }
        return span.length == 1 ? nil : bounds(range)
    }

    fileprivate static func span(_ raw: CFTypeRef) -> NSRange? {
        var span = CFRange()
        guard CFGetTypeID(raw) == AXValueGetTypeID(),
            AXValueGetValue(raw as! AXValue, .cfRange, &span)
        else { return nil }
        let range = NSRange(location: span.location, length: span.length)
        return InputPosition.valid(range) ? range : nil
    }

    fileprivate var rect: CGRect? {
        guard let origin = value(kAXPositionAttribute), let size = value(kAXSizeAttribute),
            CFGetTypeID(origin) == AXValueGetTypeID(), CFGetTypeID(size) == AXValueGetTypeID()
        else { return nil }
        var result = CGRect.zero
        guard AXValueGetValue(origin as! AXValue, .cgPoint, &result.origin),
            AXValueGetValue(size as! AXValue, .cgSize, &result.size)
        else { return nil }
        return result
    }
}

enum Placement {
    static func fit(_ rect: CGRect, in area: CGRect) -> CGRect {
        let w = min(rect.width, area.width)
        let h = min(rect.height, area.height)
        return CGRect(
            x: max(area.minX, min(area.maxX - w, rect.minX)),
            y: max(area.minY, min(area.maxY - h, rect.minY)),
            width: w, height: h)
    }
    @MainActor static func desktop(_ axRect: CGRect) -> CGRect {
        var result = axRect
        result.origin.y = (NSScreen.screens.first?.frame.maxY ?? 0) - axRect.maxY
        return result
    }
    static func nearest(to point: CGPoint, in frames: [CGRect]) -> Int? {
        if let exact = frames.firstIndex(where: { $0.contains(point) }) { return exact }
        func distance(_ frame: CGRect) -> CGFloat {
            hypot(
                max(0, max(frame.minX - point.x, point.x - frame.maxX)),
                max(0, max(frame.minY - point.y, point.y - frame.maxY)))
        }
        return frames.indices.min { distance(frames[$0]) < distance(frames[$1]) }
    }

    @MainActor static func screen(near point: CGPoint) -> NSScreen? {
        let screens = NSScreen.screens
        guard let i = nearest(to: point, in: screens.map(\.frame)) else { return nil }
        return screens[i]
    }

    static func visibleCaret(_ caret: CGRect, window: CGRect?, frames: [CGRect]) -> CGRect? {
        guard caret.origin.x.isFinite, caret.origin.y.isFinite, caret.size.width.isFinite,
            caret.size.height.isFinite, caret.size.width >= 0, caret.size.height > 0
        else { return nil }
        // Intersect all three at once. A selection can intersect a display and
        // its window independently, yet overlap that window only in a desk gap.
        var best: CGRect?
        for frame in frames {
            let area = window.map { $0.intersection(frame) } ?? frame
            guard !area.isEmpty else { continue }
            let minX = max(area.minX, caret.minX)
            let maxX = min(area.maxX, caret.maxX)
            let minY = max(area.minY, caret.minY)
            let maxY = min(area.maxY, caret.maxY)
            guard minY < maxY, minX < maxX || (caret.width == 0 && minX == maxX) else { continue }
            let x = minX == frame.maxX ? minX - 0.5 : minX
            let clipped = CGRect(x: x, y: minY, width: maxX - minX, height: maxY - minY)
            if let best, best.maxX > clipped.maxX || (best.maxX == clipped.maxX && best.minY <= clipped.minY)
            {
                continue
            }
            best = clipped
        }
        return best
    }

    static func anchor(caret: CGRect?, window: CGRect?, mouse: CGPoint, frames: [CGRect], visible: [CGRect])
        -> CGRect
    {
        let pointer = CGRect(origin: mouse, size: .zero)
        if let caret, let clipped = visibleCaret(caret, window: window, frames: visible) { return clipped }
        guard let window else { return pointer }
        let parts = visible.map { $0.intersection(window) }
        if parts.contains(where: { !$0.isEmpty && $0.contains(mouse) }) { return pointer }
        guard
            let i = parts.indices.filter({ !parts[$0].isEmpty }).max(by: {
                parts[$0].width * parts[$0].height < parts[$1].width * parts[$1].height
            }),
            frames.indices.contains(i), !frames[i].contains(mouse)
        else { return pointer }
        return CGRect(x: parts[i].midX, y: parts[i].midY, width: 0, height: 0)
    }

    static func menuHeight(_ requested: CGFloat, anchor: CGRect, in frame: CGRect) -> CGFloat {
        let space = max(anchor.minY - frame.minY, frame.maxY - anchor.maxY) - 14
        let rows = floor((space - QuickMenu.chrome) / QuickMenu.rowHeight)
        return min(requested, QuickMenu.chrome + max(2, rows) * QuickMenu.rowHeight)
    }

    @MainActor static func floating(_ size: CGSize, anchor: CGRect, centered: Bool = false) -> CGRect {
        let point = CGPoint(x: anchor.maxX - min(0.5, anchor.width), y: anchor.midY)
        let frame = screen(near: point)?.visibleFrame ?? CGRect(origin: point, size: size)
        return floating(size, anchor: anchor, centered: centered, in: frame)
    }

    static func sideX(width: CGFloat, anchor: CGRect, in area: CGRect, minimum: CGFloat = 0) -> CGFloat? {
        let reserved = max(width, minimum)
        if anchor.maxX + 8 + reserved <= area.maxX { return anchor.maxX + 8 }
        if anchor.minX - 8 - reserved >= area.minX { return anchor.minX - 8 - width }
        return nil
    }

    static func floating(
        _ size: CGSize, anchor: CGRect, centered: Bool = false, in frame: CGRect, preferMoreRoom: Bool = false
    ) -> CGRect {
        let area = frame.insetBy(dx: 6, dy: 6)
        let lower = anchor.minY - 8 - area.minY
        let upper = area.maxY - anchor.maxY - 8
        if centered, max(lower, upper) < size.height,
            let x = sideX(width: size.width, anchor: anchor, in: area)
        {
            let origin = CGPoint(x: x, y: anchor.midY - size.height / 2)
            return fit(CGRect(origin: origin, size: size), in: area)
        }
        let above = upper > lower && (preferMoreRoom || lower < size.height)
        // Scrollable menus can contract vertically on a short display. The
        // centered history and other panels retain their own content sizing.
        let height = centered ? size.height : menuHeight(size.height, anchor: anchor, in: frame)
        let y = above ? anchor.maxY + 8 : anchor.minY - 8 - height
        let rect = CGRect(
            x: anchor.maxX - (centered ? size.width / 2 : 0), y: y, width: size.width, height: height)
        return fit(rect, in: area)
    }

}

/// AX can reuse the focused element across browser tabs or a selection change.
/// Do not let a previously known document or range silently become unknown.
struct InputPosition: Equatable {
    var document: String?
    var range: NSRange?
    var failed = false
    var requiresLiveRange = false
    // Some editors accept ⌘V but expose only AXFocusedWindow. This is a
    // property of the original snapshot, never a downgrade after losing focus.
    var windowOnly = false
    // Use the document that isCurrent validates. A second AXDocument read
    // in between can belong to a different tab, even in the same window.
    var webDocument: String? {
        guard !failed, let document, let url = URL(string: document),
            ["http", "https"].contains(url.scheme?.lowercased()),
            url.host?.isEmpty == false, url.user == nil, url.password == nil
        else { return nil }
        return document
    }
    static func valid(_ span: NSRange) -> Bool {
        span.location >= 0 && span.location != NSNotFound && span.length >= 0
            && span.location <= Int.max - span.length
    }
    static func endsSelection(_ glyph: NSRange, in span: NSRange) -> Bool {
        valid(glyph) && valid(span) && glyph.length > 0 && glyph.location >= span.location
            && NSMaxRange(glyph) == NSMaxRange(span)
    }
    func matches(_ other: Self) -> Bool {
        guard !failed, !other.failed, other.range.map(Self.valid) != false else { return false }
        guard windowOnly == other.windowOnly else { return false }
        if windowOnly, document == nil, other.document != nil { return false }
        if let document {
            guard let live = other.document, document.utf8.elementsEqual(live.utf8) else { return false }
        }
        if let range { return range == other.range }
        return !requiresLiveRange || other.range != nil
    }
    var afterPaste: Self {
        // A successful paste moves the caret, but the same text field should
        // still report a valid range if one was available at the first step.
        Self(document: document, failed: failed, requiresLiveRange: range != nil || requiresLiveRange,
             windowOnly: windowOnly)
    }
}

enum InputDispatchGate {
    static func check(
        allowed: @autoclosure () -> Bool, secure: @autoclosure () -> Bool,
        frontmost: @autoclosure () -> Bool, unchanged: () -> Bool
    ) throws {
        func requireTarget() throws {
            guard allowed() else { throw InputFailure.accessibility }
            guard !secure() else { throw InputFailure.sensitive }
            guard frontmost() else { throw InputFailure.noTarget }
        }
        try requireTarget()
        guard unchanged() else { throw InputFailure.clipboardChanged }
        // The freshness check can wait on the record store or pasteboard.
        // Do not post on the strength of a pre-wait focus or permission.
        try requireTarget()
    }
}

@MainActor protocol PasteDestination {
    var name: String? { get }
    var bundle: String? { get }
    var isCurrent: Bool { get }
    var documentURL: String? { get }
    var selectedText: String? { get }
    func validate() throws
    func send(_ key: Int) throws
    func copy(ifUnchanged: () -> Bool) throws
    func paste(_ value: PasteContent, ifUnchanged: () -> Bool) throws
}

extension PasteDestination {
    var selectedText: String? { nil }
    func copy(ifUnchanged: () -> Bool) throws {
        try validate()
        guard ifUnchanged() else { throw InputFailure.clipboardChanged }
        try send(kVK_ANSI_C)
    }
    func paste(_ value: PasteContent, ifUnchanged: () -> Bool) throws {
        try validate()
        guard ifUnchanged() else { throw InputFailure.clipboardChanged }
        try send(kVK_ANSI_V)
    }
}

// The history panel temporarily takes key status. A field editor can be
// reused for another control, so keep the original delegate as well as the view.
@MainActor struct LocalPasteTarget {
    weak var window: NSWindow?
    weak var editor: NSTextView?
    weak var panel: NSPanel?
    private weak var field: AnyObject?
    private let hadField: Bool
    var ranges: [NSValue]?

    init?(window: NSWindow, panel: NSPanel) {
        guard window !== panel,
              let editor = window.firstResponder as? NSTextView, editor.isEditable,
              !editor.hasMarkedText() else { return nil }
        self.window = window
        self.editor = editor
        self.panel = panel
        field = editor.delegate
        hadField = editor.delegate != nil
        ranges = editor.selectedRanges
    }

    var isCurrent: Bool {
        guard NSApp.isActive, let window, window.isVisible, !window.isMiniaturized,
              window.isKeyWindow || panel?.isKeyWindow == true else { return false }
        return matchesEditor
    }

    var matchesEditor: Bool {
        guard let window, let editor, editor.window === window, window.firstResponder === editor,
              editor.isEditable, !editor.isHiddenOrHasHiddenAncestor, !editor.hasMarkedText(),
              !hadField || field != nil, editor.delegate === field else { return false }
        return ranges == nil || editor.selectedRanges == ranges
    }

    var anchor: CGRect {
        if let editor {
            let rect = editor.firstRect(forCharacterRange: editor.selectedRange(), actualRange: nil)
            if !rect.isNull, rect.height > 0 { return rect }
        }
        return CGRect(origin: NSEvent.mouseLocation, size: .zero)
    }

    func paste(_ value: PasteContent, ifUnchanged: () -> Bool) throws {
        guard isCurrent, let window else { throw InputFailure.noTarget }
        if !window.isKeyWindow { window.makeKey() }
        guard NSApp.isActive, window.isKeyWindow else { throw InputFailure.noTarget }
        try insert(value, ifUnchanged: ifUnchanged)
    }

    func insert(_ value: PasteContent, ifUnchanged: () -> Bool) throws {
        guard value.isText, !value.text.isEmpty else { throw InputFailure.unsupported }
        guard matchesEditor, let editor else { throw InputFailure.noTarget }
        guard ifUnchanged() else { throw InputFailure.clipboardChanged }
        editor.insertText(value.text, replacementRange: editor.selectedRange())
    }
}

@MainActor struct InputTarget: PasteDestination {
    let app: NSRunningApplication
    let window: AXUIElement?
    let element: AXUIElement?
    private var local: LocalPasteTarget?
    var isLocal: Bool { local != nil }
    private var position: InputPosition?
    private var denied = false
    private var hasAccess: Bool { !isLocal && !denied && AppControl.allowed(bundle) }
    private var livePosition: InputPosition {
        var failure: AXError?
        let rawDocument = window?.value(kAXDocumentAttribute, failure: &failure)
        let document = rawDocument as? String
        let raw = element?.value(kAXSelectedTextRangeAttribute, failure: &failure)
        let range = raw.flatMap(AXUIElement.span)
        return InputPosition(
            document: document, range: range,
            failed: failure != nil || (raw != nil && range == nil)
                || (element == nil && rawDocument != nil && document == nil),
            windowOnly: element == nil && window != nil)
    }
    var afterPaste: Self {
        var result = self
        result.local?.ranges = nil
        result.position = position?.afterPaste
        return result
    }
    var name: String? { app.localizedName }
    var bundle: String? { app.bundleIdentifier }
    var isProtected: Bool {
        guard hasAccess, !IsSecureEventInputEnabled() else { return true }
        return AXSelection.isProtected { (element ?? window)?.value($0, failure: &$1) }
    }
    var selectedText: String? {
        AXSelection.text(at: position) {
            guard frontmost, !isProtected,
                let text = element?.value(kAXSelectedTextAttribute) as? String,
                frontmost, !IsSecureEventInputEnabled(), hasAccess else { return nil }
            return text
        }
    }
    var textRect: CGRect? {
        guard position?.failed != true, !isProtected,
            let rect = element?.selectedRangeBounds(position: position).map(Placement.desktop) else {
            return nil
        }
        return Placement.visibleCaret(
            rect, window: window?.rect.map(Placement.desktop), frames: NSScreen.screens.map(\.visibleFrame))
    }
    var anchor: CGRect {
        if let local { return local.anchor }
        let screens = NSScreen.screens
        guard position?.failed != true, !isProtected else { return CGRect(origin: NSEvent.mouseLocation, size: .zero) }
        return Placement.anchor(
            caret: element?.selectedRangeBounds(position: position).map(Placement.desktop),
            window: window?.rect.map(Placement.desktop),
            mouse: NSEvent.mouseLocation, frames: screens.map(\.frame), visible: screens.map(\.visibleFrame))
    }
    // Never use this route for copying, reading selections or shortcut AI input.
    static func pasteTarget(panel: NSPanel) -> InputTarget? {
        guard NSApp.isActive else { return current(trackPosition: true) }
        guard let window = NSApp.keyWindow, let local = LocalPasteTarget(window: window, panel: panel) else { return nil }
        return InputTarget(app: .current, window: nil, element: nil, local: local)
    }
    static func current(trackPosition: Bool = false) -> InputTarget? {
        guard let app = NSWorkspace.shared.frontmostApplication, app.processIdentifier != getpid(),
            !app.isTerminated
        else { return nil }
        guard AppControl.allowed(app.bundleIdentifier) else {
            return InputTarget(app: app, window: nil, element: nil, denied: true)
        }
        let root = AXUIElementCreateApplication(app.processIdentifier)
        AXUIElementSetMessagingTimeout(root, 0.16)
        var failure: AXError?
        let element = root.element(kAXFocusedUIElementAttribute, failure: &failure)
        let window =
            root.element(kAXFocusedWindowAttribute, failure: &failure)
            ?? element?.element(kAXWindowAttribute, failure: &failure)
        if let failure {
            return InputTarget(app: app, window: nil, element: nil, denied: failure == .apiDisabled)
        }
        var result = InputTarget(app: app, window: window, element: element)
        if trackPosition {
            result.position = result.isProtected
                ? InputPosition(failed: true)
                : result.livePosition
        }
        return result
    }
    private var frontmost: Bool {
        !app.isTerminated
            && NSWorkspace.shared.frontmostApplication?.processIdentifier == app.processIdentifier
    }
    var isCurrent: Bool {
        if let local { return local.isCurrent }
        guard position?.failed != true, window != nil || element != nil, frontmost, let active = Self.current(),
            active.app.processIdentifier == app.processIdentifier
        else { return false }
        if let window { guard let other = active.window, CFEqual(window, other) else { return false } }
        if let element { guard let other = active.element, CFEqual(element, other) else { return false } }
        guard !active.isProtected else { return false }
        if let position, !position.matches(active.livePosition) { return false }
        return frontmost && hasAccess
    }
    func validate() throws {
        if let local {
            guard local.isCurrent else { throw InputFailure.noTarget }
            return
        }
        guard hasAccess else { throw InputFailure.accessibility }
        guard !isProtected else { throw InputFailure.sensitive }
        // Only a tracked window can stand in for an unavailable field. isCurrent
        // rechecks the frontmost PID, AX window, document and protection flags.
        guard element != nil || position?.windowOnly == true, isCurrent else { throw InputFailure.noTarget }
    }
    func send(_ key: Int) throws {
        guard !isLocal else { throw InputFailure.noTarget }
        if key == kVK_ANSI_C { return try copy(ifUnchanged: { true }) }
        try validate()
        try post(key, ifUnchanged: { true })
    }
    func copy(ifUnchanged: () -> Bool) throws {
        guard hasAccess else { throw InputFailure.accessibility }
        guard !isProtected else { throw InputFailure.sensitive }
        guard isCurrent else { throw InputFailure.noTarget }
        try post(kVK_ANSI_C, ifUnchanged: ifUnchanged)
    }
    func paste(_ value: PasteContent, ifUnchanged: () -> Bool) throws {
        try validate()
        if let local { return try local.paste(value, ifUnchanged: ifUnchanged) }
        try post(kVK_ANSI_V, ifUnchanged: ifUnchanged)
    }
    private func post(_ key: Int, ifUnchanged: () -> Bool) throws {
        let source = CGEventSource(stateID: .privateState)
        guard let down = CGEvent(keyboardEventSource: source, virtualKey: CGKeyCode(key), keyDown: true),
            let up = CGEvent(keyboardEventSource: source, virtualKey: CGKeyCode(key), keyDown: false)
        else { throw InputFailure.accessibility }
        down.flags = .maskCommand
        up.flags = .maskCommand
        // AX calls can take time. Recheck revocation and the frontmost process
        // immediately before posting, without inspecting another app's content.
        try InputDispatchGate.check(
            allowed: hasAccess, secure: IsSecureEventInputEnabled(),
            frontmost: frontmost, unchanged: ifUnchanged)
        down.postToPid(app.processIdentifier)
        up.postToPid(app.processIdentifier)
    }
}

extension InputTarget {
    var documentURL: String? {
        guard let raw = position?.webDocument, frontmost, !isProtected,
            frontmost, !IsSecureEventInputEnabled(), hasAccess
        else { return nil }
        return raw
    }
}
