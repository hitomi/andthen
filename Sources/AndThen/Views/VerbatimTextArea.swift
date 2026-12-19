import SwiftUI

extension NSScrollView {
    func useCompactTextScroller() {
        autohidesScrollers = true
        scrollerStyle = .overlay
        verticalScroller?.controlSize = .mini
        hasHorizontalScroller = false
    }
}

/// Keep straight quotes, ASCII dashes, and exact Unicode in both source and test data.
struct VerbatimTextArea: NSViewRepresentable {
    @Binding var text: String
    let code: Bool
    let readOnly: Bool
    let label: String?
    let inset: NSSize
    let fontSize: CGFloat
    let readOnlyID: UUID?
    @Binding var composing: Bool
    let insertion: Insertion?
    var styleText: (@MainActor (NSTextView, Bool) -> Void)?
    init(text: Binding<String>, code: Bool = false, readOnly: Bool = false,
         label: String? = nil, inset: NSSize = NSSize(width: 3, height: 6),
         fontSize: CGFloat = 13, readOnlyID: UUID? = nil, composing: Binding<Bool> = .constant(false),
         insertion: Insertion? = nil) {
        _text = text
        self.code = code
        self.readOnly = readOnly
        self.label = label
        self.inset = inset
        self.fontSize = fontSize
        self.readOnlyID = readOnly ? readOnlyID : nil
        _composing = composing
        self.insertion = insertion
    }

    /// Use AppKit's live selection, including its UTF-16 boundaries and undo grouping.
    @MainActor final class Insertion {
        fileprivate weak var editor: NSTextView?

        func insertTask() {
            guard let editor, !editor.hasMarkedText() else { return }
            let text = editor.string as NSString
            let location = editor.selectedRange().location
            guard location <= text.length else { return }
            let line = text.lineRange(for: NSRange(location: location, length: 0))
            let prefix = text.substring(with: NSRange(location: line.location, length: location - line.location))
            insert(prefix.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? "- [ ] " : "\n- [ ] ")
        }

        func insert(_ token: String) {
            guard let editor, let window = editor.window, editor.isEditable,
                  !editor.hasMarkedText(), window.makeFirstResponder(editor) else { return }
            editor.breakUndoCoalescing()
            editor.insertText(token, replacementRange: editor.selectedRange())
            editor.breakUndoCoalescing()
            editor.scrollRangeToVisible(editor.selectedRange())
        }
    }

    func makeCoordinator() -> Coordinator { Coordinator(view: self) }
    func makeNSView(context: Context) -> NSScrollView {
        let scroll = VerbatimEditor.scrollableTextView()
        guard let editor = scroll.documentView as? NSTextView else { return scroll }
        scroll.drawsBackground = false
        scroll.useCompactTextScroller()
        editor.drawsBackground = false
        editor.isRichText = false
        editor.isEditable = !readOnly
        editor.allowsUndo = !readOnly
        editor.layoutManager?.allowsNonContiguousLayout = true
        editor.isAutomaticQuoteSubstitutionEnabled = false
        editor.isAutomaticDashSubstitutionEnabled = false
        editor.isAutomaticTextReplacementEnabled = false
        editor.isAutomaticSpellingCorrectionEnabled = false
        editor.isAutomaticLinkDetectionEnabled = false
        editor.isContinuousSpellCheckingEnabled = false
        editor.smartInsertDeleteEnabled = false
        editor.isAutomaticTextCompletionEnabled = false
        editor.textContainerInset = inset
        editor.font = font
        editor.setAccessibilityLabel(label ?? (code ? String(localized: "JavaScript 正文") : readOnly ? String(localized: "输出") : String(localized: "输入")))
        editor.delegate = context.coordinator
        if !readOnly, insertion != nil || styleText != nil {
            insertion?.editor = editor
            (editor as? VerbatimEditor)?.localUndo = UndoManager()
        }
        styleText?(editor, true)
        return scroll
    }

    static func dismantleNSView(_ scroll: NSScrollView, coordinator: Coordinator) {
        guard let editor = scroll.documentView as? VerbatimEditor else { return }
        editor.delegate = nil
        if coordinator.view.insertion?.editor === editor { coordinator.view.insertion?.editor = nil }
        editor.localUndo?.removeAllActions()
    }
    private var font: NSFont {
        code ? .monospacedSystemFont(ofSize: fontSize, weight: .regular) : .systemFont(ofSize: fontSize)
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {
        context.coordinator.view = self
        guard let editor = scroll.documentView as? NSTextView, !editor.hasMarkedText() else { return }
        if styleText == nil, editor.font != font { editor.font = font }
        // A pin's text is immutable. Hover, size and opacity changes shouldn't
        // bridge its full contents to Swift on every frame.
        if let readOnlyID, readOnlyID == context.coordinator.loadedID { return }
        context.coordinator.loadedID = readOnlyID
        guard !text.utf8.elementsEqual(editor.string.utf8) else { return }
        if let local = (editor as? VerbatimEditor)?.localUndo {
            local.removeAllActions()
        } else {
            editor.undoManager?.removeAllActions(withTarget: editor)
        }
        editor.string = text
        styleText?(editor, true)
        editor.setSelectedRange(NSRange(location: insertion == nil ? 0 : editor.string.utf16.count, length: 0))
        if insertion == nil { editor.scrollRangeToVisible(editor.selectedRange()) }
    }

    final class Coordinator: NSObject, NSTextViewDelegate {
        var loadedID: UUID?
        var view: VerbatimTextArea
        init(view: VerbatimTextArea) { self.view = view }
        func textDidChange(_ notification: Notification) {
            guard let editor = notification.object as? NSTextView else { return }
            synchronize(editor)
        }
        func synchronize(_ editor: NSTextView) {
            if editor.hasMarkedText() {
                if !view.composing { view.composing = true }
            } else {
                view.styleText?(editor, false)
                view.text = editor.string
                if view.composing { view.composing = false }
            }
        }
    }

    // AppKit need not send textDidChange while a candidate is still marked.
    private final class VerbatimEditor: NSTextView {
        var localUndo: UndoManager?
        override var undoManager: UndoManager? { localUndo ?? super.undoManager }

        override func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
            super.setMarkedText(string, selectedRange: selectedRange, replacementRange: replacementRange)
            (delegate as? Coordinator)?.synchronize(self)
        }

        override func unmarkText() {
            super.unmarkText()
            if let coordinator = delegate as? Coordinator, coordinator.view.composing {
                coordinator.synchronize(self)
            }
        }
    }
}
