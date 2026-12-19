import AppKit

private final class MarkupInputView: NSTextView {
    var finish: ((Bool) -> Void)?
    private let history = UndoManager()
    override var undoManager: UndoManager? { history }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        let flags = event.modifierFlags.intersection([.control, .shift, .option, .command])
        if flags == .command, [36, 76].contains(event.keyCode) {
            if !hasMarkedText() { finish?(true) }
            return true
        }
        return super.performKeyEquivalent(with: event)
    }

    override func keyDown(with event: NSEvent) {
        let flags = event.modifierFlags.intersection([.control, .shift, .option, .command])
        if !hasMarkedText() {
            if event.keyCode == 53, flags.isEmpty { finish?(false); return }
            if [36, 76].contains(event.keyCode), flags == .command { finish?(true); return }
        }
        super.keyDown(with: event)
    }
}

/// The host draws the image. TextKit owns only the active label, including
/// marked text, the insertion point and a private undo stack for this edit.
@MainActor final class MarkupTextEditor: NSObject, NSTextViewDelegate {
    private let input = MarkupInputView(frame: .zero)
    private let scroll = NSScrollView()
    private var imageRect = CGRect.zero
    private var imageSize = CGSize.zero
    private let inset: CGFloat = 4
    private let anchor: CGPoint
    private(set) var mark: CaptureMark
    let existing: Int?
    var field: NSTextView { input }
    var number: Bool { mark.tool == .number }

    init(_ mark: CaptureMark, existing: Int? = nil) {
        anchor = mark.start
        self.mark = mark
        self.existing = existing
        super.init()
        field.isRichText = false
        field.drawsBackground = false
        field.allowsUndo = true
        field.isAutomaticQuoteSubstitutionEnabled = false
        field.isAutomaticDashSubstitutionEnabled = false
        field.isAutomaticTextReplacementEnabled = false
        field.isAutomaticSpellingCorrectionEnabled = false
        field.isAutomaticTextCompletionEnabled = false
        field.isVerticallyResizable = false
        field.isHorizontallyResizable = false
        field.textContainerInset = NSSize(width: inset, height: inset)
        field.textContainer?.lineFragmentPadding = 0
        field.textContainer?.widthTracksTextView = false
        field.textContainer?.heightTracksTextView = false
        field.textContainer?.containerSize = NSSize(width: CGFloat.greatestFiniteMagnitude, height: CGFloat.greatestFiniteMagnitude)
        field.string = mark.text
        field.setAccessibilityLabel(number ? String(localized: "序号") : String(localized: "标注文字"))
        field.delegate = self
        scroll.drawsBackground = false
        scroll.wantsLayer = true
        scroll.layer?.cornerRadius = 4
        scroll.layer?.borderWidth = 1
        scroll.documentView = field
        scroll.toolTip = number ? String(localized: "序号范围 0 – 99999") : String(localized: "回车换行，⌘↩ 完成，Esc 取消")
    }

    var value: String? {
        guard !field.hasMarkedText() else { return nil }
        if number { return Self.parseNumber(field.string).map(String.init) }
        return field.string.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : field.string
    }

    static func parseNumber(_ string: String) -> Int? {
        let text = string.trimmingCharacters(in: .whitespacesAndNewlines)
            .applyingTransform(.fullwidthToHalfwidth, reverse: false) ?? ""
        guard text.utf8.allSatisfy({ (48...57).contains($0) }), let n = Int(text), n <= 99999 else {
            return nil
        }
        return n
    }

    func install(in host: NSView, imageRect: CGRect, size: CGSize, finish: @escaping (Bool) -> Void) -> Bool {
        guard let window = host.window, imageRect.intersects(host.bounds), size.width > 0, size.height > 0 else { return false }
        input.finish = finish
        imageSize = size
        host.addSubview(scroll)
        layout(in: imageRect)
        if window.isVisible { window.makeKey() }
        guard window.makeFirstResponder(field) else { remove(); return false }
        field.selectAll(nil)
        return true
    }

    func remove() {
        input.finish = nil
        if let window = field.window, window.firstResponder === field {
            window.makeFirstResponder(scroll.superview)
        }
        scroll.removeFromSuperview()
    }

    func applyStyle(_ style: CaptureStyle) {
        mark.style = style
        updateAppearance()
    }

    func layout(in rect: CGRect) {
        guard !rect.isEmpty, imageSize.width > 0, imageSize.height > 0 else { return }
        guard rect != imageRect else { return }
        let initial = imageRect.isEmpty
        imageRect = rect
        updateAppearance(fitLabel: initial)
    }

    private func updateAppearance(fitLabel: Bool = true) {
        let rect = imageRect
        let size = max(1, mark.style.fontSize * rect.height / imageSize.height)
        let font = NSFont(name: "HelveticaNeue-Medium", size: size) ?? .systemFont(ofSize: size, weight: .medium)
        let color = NSColor(cgColor: mark.style.color.color) ?? .labelColor
        let paragraph = NSMutableParagraphStyle()
        paragraph.minimumLineHeight = size * 1.25
        paragraph.maximumLineHeight = size * 1.25
        let attributes: [NSAttributedString.Key: Any] = [.font: font, .foregroundColor: color, .paragraphStyle: paragraph]
        field.typingAttributes = attributes
        field.textStorage?.addAttributes(attributes, range: NSRange(location: 0, length: field.string.utf16.count))
        let ink = mark.style.color
        let light = ink.red * 0.299 + ink.green * 0.587 + ink.blue * 0.114 > 0.58
        scroll.layer?.backgroundColor = NSColor(white: light ? 0 : 1, alpha: 0.38).cgColor
        field.insertionPointColor = light ? .white : .black
        resize(fitLabel: fitLabel)
    }

    func textDidChange(_ notification: Notification) { resize() }

    private func resize(fitLabel: Bool = true) {
        guard let host = scroll.superview, let manager = field.layoutManager, let container = field.textContainer else { return }
        let area = host.clipsToBounds ? imageRect : imageRect.intersection(host.bounds)
        guard !area.isEmpty else { return }
        manager.ensureLayout(for: container)
        let used = manager.usedRect(for: container)
        let size = mark.style.fontSize * imageRect.height / imageSize.height
        let line = max(1, size * 1.25)
        // TextKit's used rect may include the entire unbounded line fragment
        // after a newline. Measure the actual string for horizontal placement.
        let textWidth = field.attributedString().size().width
        let width = ceil(max(textWidth + 2, number ? 40 : 64) + 2 * inset)
        let height = ceil(max(line, used.maxY, manager.extraLineFragmentRect.maxY) + 2 * inset)
        let sx = imageRect.width / imageSize.width
        let sy = imageRect.height / imageSize.height
        // A zoom or pan only changes presentation. Refit the anchor on edits,
        // never round-trip a stored image coordinate through view points.
        let origin = fitLabel ? anchor : mark.start
        var point = CGPoint(x: imageRect.minX + origin.x * sx, y: imageRect.minY + origin.y * sy)
        if existing == nil && fitLabel {
            // A new label can grow back into the image from the bottom/right.
            // Persist the same anchor we display, even on a scaled second screen.
            let inkWidth = max(size, textWidth)
            point.x = max(area.minX, min(point.x, area.maxX - inkWidth - inset))
            point.y = min(area.maxY, max(point.y, area.minY + height - inset))
            mark.start = CGPoint(x: (point.x - imageRect.minX) / sx, y: (point.y - imageRect.minY) / sy)
            mark.end = mark.start
        }
        let x = max(area.minX, min(point.x - (number ? width / 2 : inset), area.maxX - min(width, line + 8)))
        let top = min(area.maxY, max(point.y + inset + (number ? line / 2 : 0), area.minY + min(height, line + 8)))
        let visible = CGSize(width: min(width, area.maxX - x), height: min(height, top - area.minY))
        let frame = CGRect(x: x, y: top - visible.height, width: visible.width, height: visible.height)
        scroll.frame = host.backingAlignedRect(frame, options: .alignAllEdgesNearest)
        field.setFrameSize(NSSize(width: width, height: height))
        scroll.layer?.borderColor = (number && value == nil ? NSColor.systemRed : .controlAccentColor).cgColor
        field.scrollRangeToVisible(field.selectedRange())
    }
}
