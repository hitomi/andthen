import AppKit
import SwiftUI

// An IME can replace a selection without sending textDidChange until it commits.
// Invalidate the previous value immediately, including during reconversion.
private final class MarkupInputView: NSTextView {
    var compositionChanged: (() -> Void)?
    override func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
        super.setMarkedText(string, selectedRange: selectedRange, replacementRange: replacementRange)
        compositionChanged?()
    }
    override func unmarkText() {
        super.unmarkText()
        compositionChanged?()
    }
}

/// Keeps text input beside the annotation. Only the explicit checkmark and
/// Command-Return commit, leaving plain Return and IME candidate keys to AppKit.
@MainActor final class MarkupTextEditor: NSObject, ObservableObject, NSTextViewDelegate {
    let field: NSTextView
    let number: Bool
    @Published private(set) var value: String?

    init(_ mark: CaptureMark) {
        let input = MarkupInputView()
        field = input
        number = mark.tool == .number
        super.init()
        input.compositionChanged = { [weak self] in self?.validate() }
        field.isRichText = false
        field.drawsBackground = false
        field.allowsUndo = true
        field.isAutomaticQuoteSubstitutionEnabled = false
        field.isAutomaticDashSubstitutionEnabled = false
        field.isAutomaticTextReplacementEnabled = false
        field.isAutomaticSpellingCorrectionEnabled = false
        field.font = .systemFont(ofSize: 15)
        field.textColor = .labelColor
        field.textContainerInset = NSSize(width: 4, height: 8)
        field.isVerticallyResizable = true
        field.isHorizontallyResizable = false
        field.autoresizingMask = [.width]
        field.textContainer?.widthTracksTextView = true
        field.string = mark.text
        field.setAccessibilityLabel(number ? "序号" : "标注文字")
        field.selectAll(nil)
        field.delegate = self
        validate()
    }

    func textDidChange(_ notification: Notification) { validate() }
    static func parseNumber(_ string: String) -> Int? {
        let text = string.trimmingCharacters(in: .whitespacesAndNewlines)
            .applyingTransform(.fullwidthToHalfwidth, reverse: false) ?? ""
        guard text.utf8.allSatisfy({ (48...57).contains($0) }), let n = Int(text), n <= 99999 else {
            return nil
        }
        return n
    }

    private func validate() {
        guard !field.hasMarkedText() else { value = nil; return }
        if number {
            value = Self.parseNumber(field.string).map(String.init)
        } else {
            value = field.string.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty ? nil : field.string
        }
    }

    func panel(near point: CGPoint) -> ToolPanel {
        let panel = ToolPanel(key: true)
        panel.level = NSWindow.Level(rawValue: NSWindow.Level.statusBar.rawValue + 7)
        let host = NSHostingView(rootView: MarkupTextEntry(editor: self))
        panel.contentView = host
        panel.setFrame(
            Placement.floating(
                host.fittingSize, anchor: CGRect(origin: point, size: .zero),
                centered: true), display: false)
        host.layoutSubtreeIfNeeded()
        panel.initialFirstResponder = field
        panel.onKey = { [weak self] event in
            let modifiers = event.modifierFlags.intersection([.control, .shift, .option, .command])
            if event.keyCode == 53, modifiers.isEmpty {
                NSApp.stopModal(withCode: .cancel)
                return true
            }
            if [36, 76].contains(event.keyCode), modifiers == .command {
                self?.confirm()
                return true
            }
            return false
        }
        return panel
    }

    func confirm() {
        validate()
        guard !field.hasMarkedText(), value != nil else { return }
        NSApp.stopModal(withCode: .OK)
    }

    func run() -> String? {
        let panel = panel(near: NSEvent.mouseLocation)
        defer { panel.close() }
        return NSApp.runModal(for: panel) == .OK ? value : nil
    }
}

private struct MarkupTextField: NSViewRepresentable {
    let field: NSTextView
    func makeNSView(context: Context) -> NSScrollView {
        let scroll = NSScrollView()
        scroll.hasVerticalScroller = true
        scroll.useCompactTextScroller()
        scroll.drawsBackground = false
        scroll.documentView = field
        return scroll
    }
    func updateNSView(_ view: NSScrollView, context: Context) {}
}

struct MarkupTextEntry: View {
    @ObservedObject var editor: MarkupTextEditor
    var body: some View {
        VStack(spacing: 8) {
            MarkupTextField(field: editor.field)
                .frame(height: editor.number ? 38 : 96)
                .background(.primary.opacity(0.055), in: .rect(cornerRadius: 11))
            HStack(spacing: 8) {
                CaptureIconButton("取消 (Esc)", "xmark") { NSApp.stopModal(withCode: .cancel) }
                Spacer(minLength: 0)
                if editor.number && editor.value == nil && !editor.field.hasMarkedText() {
                    Text("请输入 0 – 99999 的整数").font(.caption).foregroundStyle(.red)
                } else {
                    Text(editor.number ? "序号范围 0 – 99999" : "回车换行　⌘↩ 完成")
                        .font(.callout).foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
                Button(action: editor.confirm) {
                    Image(systemName: "checkmark").font(.system(size: 14, weight: .semibold))
                        .frame(width: 20, height: 20)
                }
                .buttonStyle(.borderedProminent).buttonBorderShape(.circle)
                .accessibilityLabel("完成").help("完成 (⌘↩)").disabled(editor.value == nil)
            }
        }
        .padding(10).frame(width: editor.number ? 244 : 328)
        .floatingGlass(radius: 20, interactive: false)
    }
}
