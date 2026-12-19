import SwiftUI

/// Keep the note a single plain-text document. The heading is presentation
/// only, so selection, undo and pasted line endings can span the first line.
struct NoteEditor: View {
    @ObservedObject var model: LibraryModel
    let item: LibraryItem
    @State private var composing = false
    @FocusState private var editing: Bool

    private var content: Binding<String> {
        Binding(get: { model.draftNotes[item.id] ?? item.text },
                set: { model.edit(item.id, text: $0, base: item.text) })
    }

    private var editor: VerbatimTextArea {
        var result = VerbatimTextArea(text: content, label: String(localized: "笔记"), inset: .init(width: 4, height: 8),
                                      fontSize: 16, composing: $composing)
        result.styleText = Self.style
        return result
    }

    var body: some View {
        editor.focused($editing)
            .overlay(alignment: .topLeading) {
                if content.wrappedValue.isEmpty && !composing {
                    Text("标题").font(.system(size: 23, weight: .semibold))
                        .foregroundStyle(.tertiary).padding(9).allowsHitTesting(false)
                }
            }
            .overlay(alignment: .bottom) {
                if let message = model.noteErrors[item.id] {
                    VStack(spacing: 8) {
                        Text(message).font(.callout).lineLimit(3).help(message)
                        HStack {
                            Button("重试保存") { model.flush(item.id) }
                            Button("另存为新笔记") { model.saveNoteCopy(item.id) }
                        }.controlSize(.small).disabled(composing)
                    }
                    .padding(12).feedbackSurface().padding(8)
                }
            }
            .onAppear { if content.wrappedValue.isEmpty { editing = true } }
            .onDisappear { model.flush(item.id) }
    }

    private static func style(_ editor: NSTextView, initial: Bool) {
        guard let storage = editor.textStorage else { return }
        let paragraph = NSMutableParagraphStyle()
        paragraph.lineSpacing = 5
        let body: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 16), .paragraphStyle: paragraph, .foregroundColor: NSColor.textColor
        ]
        let headingParagraph = NSMutableParagraphStyle()
        headingParagraph.lineSpacing = paragraph.lineSpacing
        headingParagraph.paragraphSpacing = 12
        let heading: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 23, weight: .semibold),
            .paragraphStyle: headingParagraph, .foregroundColor: NSColor.textColor
        ]
        // Bound work on a long, unbroken paste. Paragraph-length first lines
        // remain body text instead of turning the entire note into a heading.
        let titleLimit = 96
        let prefix = storage.string.prefix(titleLimit + 1).prefix { !$0.isNewline }
        let length = prefix.count > titleLimit ? 0 : prefix.utf16.count
        storage.beginEditing()
        if initial {
            storage.addAttributes(body, range: NSRange(location: 0, length: storage.length))
        } else if storage.length > length {
            let tail = NSRange(location: length, length: storage.length - length)
            storage.enumerateAttribute(.font, in: tail) { value, range, _ in
                if (value as? NSFont)?.pointSize != 16 { storage.addAttributes(body, range: range) }
            }
        }
        if length > 0 {
            var run = NSRange()
            let first = storage.attribute(.font, at: 0, effectiveRange: &run) as? NSFont
            if first?.pointSize != 23 || run.length < length {
                storage.addAttributes(heading, range: NSRange(location: 0, length: length))
            }
        }
        storage.endEditing()
        editor.typingAttributes = storage.length == 0 ? heading : body
    }
}
