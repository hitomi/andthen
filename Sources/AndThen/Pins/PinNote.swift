import SwiftUI

/// Keep a range into the original Markdown. Ticking a task changes one ASCII
/// character, preserving indentation, mixed line endings and composed Unicode.
struct PinMarkdown {
    struct Line: Identifiable {
        enum Kind: Equatable {
            case heading(Int), bullet, quote, task(Bool), code, paragraph
        }
        let id: Int
        let kind: Kind
        let indent: Int
        let body: String
        var marker: String.Index?
    }

    let source: String
    let lines: [Line]

    init(_ text: String) {
        source = text
        var result: [Line] = []
        var fence: String?
        for raw in text.split(omittingEmptySubsequences: false, whereSeparator: \.isNewline) {
            let trimmed = raw.drop(while: { $0 == " " || $0 == "\t" })
            let indent = min(10, raw.distance(from: raw.startIndex, to: trimmed.startIndex))
            if let current = fence {
                if trimmed.hasPrefix(current) { fence = nil; continue }
                result.append(Line(id: result.count, kind: .code, indent: 0, body: String(raw)))
                continue
            }
            if trimmed.hasPrefix("```") || trimmed.hasPrefix("~~~") {
                fence = String(trimmed.prefix(3))
                continue
            }
            var body = trimmed
            var kind = Line.Kind.paragraph
            var marker: String.Index?
            let depth = trimmed.prefix(while: { $0 == "#" }).count
            if (1...6).contains(depth), trimmed.dropFirst(depth).first == " " {
                kind = .heading(depth)
                body = trimmed.dropFirst(depth + 1)
            } else if trimmed.hasPrefix("> ") {
                kind = .quote
                body = trimmed.dropFirst(2)
            } else if ["- ", "* ", "+ "].contains(String(trimmed.prefix(2))) {
                kind = .bullet
                body = trimmed.dropFirst(2).drop(while: { $0 == " " || $0 == "\t" })
                let token = body.prefix(3)
                if ["[ ]", "[x]", "[X]"].contains(String(token)), body.dropFirst(3).first?.isWhitespace != false {
                    marker = body.index(after: body.startIndex)
                    kind = .task(token != "[ ]")
                    body = body.dropFirst(3).drop(while: { $0.isWhitespace })
                }
            }
            result.append(Line(id: result.count, kind: kind, indent: indent, body: String(body), marker: marker))
        }
        lines = result
    }

    func toggled(_ index: Int) -> String? {
        guard lines.indices.contains(index), let marker = lines[index].marker else { return nil }
        var next = source
        next.replaceSubrange(marker...marker, with: source[marker] == " " ? "x" : " ")
        return next
    }
}

private struct MarkdownRow: View {
    let line: PinMarkdown.Line
    let size: CGFloat
    let toggle: () -> Void

    private var inline: Text {
        if let rich = try? AttributedString(markdown: line.body,
                options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace)) {
            return Text(rich)
        }
        return Text(verbatim: line.body)
    }

    @ViewBuilder var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: 7) {
            switch line.kind {
            case .task(let done):
                Toggle(isOn: Binding(get: { done }, set: { _ in toggle() })) {
                    Text(verbatim: line.body)
                }.toggleStyle(.checkbox).labelsHidden().accessibilityLabel(line.body)
                inline.strikethrough(done).foregroundStyle(done ? .secondary : .primary)
            case .heading(let depth):
                inline.font(.system(size: size * (depth == 1 ? 1.38 : depth == 2 ? 1.2 : 1.06), weight: .semibold))
            case .bullet:
                Text("•").foregroundStyle(.secondary)
                inline
            case .quote:
                inline.foregroundStyle(.secondary).padding(.leading, 10)
                    .overlay(alignment: .leading) { Capsule().fill(.tertiary).frame(width: 3) }
            case .code:
                Text(verbatim: line.body).font(.system(size: size * 0.92, design: .monospaced))
            case .paragraph:
                if line.body.isEmpty { Color.clear.frame(height: size * 0.32) }
                else { inline }
            }
        }
        .font(.system(size: size)).textSelection(.enabled)
        .padding(.leading, CGFloat(line.indent) * 5)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

struct PinNote: View {
    @ObservedObject var session: PinSession
    @FocusState private var focused: Bool

    var body: some View {
        let text = session.state.text ?? ""
        if session.editingNote {
            VerbatimTextArea(text: Binding(get: { session.state.text ?? "" }, set: { session.editNote($0) }),
                             label: String(localized: "编辑 Markdown 笔记"), inset: .zero, fontSize: session.state.fontSize,
                             composing: $session.composingNote, insertion: session.noteInsertion)
                .focused($focused).onAppear { focused = true }
        } else {
            PinNotePreview(text: text, size: session.state.fontSize) { next in
                guard session.state.text?.utf8.elementsEqual(text.utf8) == true else { return }
                session.editNote(next)
            }
        }
    }
}

private struct PinNotePreview: View {
    let text: String
    let size: CGFloat
    let update: (String) -> Void
    @State private var scrolling = false
    @State private var thumb = CGRect.zero

    var body: some View {
        let markdown = PinMarkdown(text)
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 5) {
                ForEach(markdown.lines) { line in
                    MarkdownRow(line: line, size: size) {
                        if let next = markdown.toggled(line.id) { update(next) }
                    }
                }
            }
        }
        .environment(\.openURL, OpenURLAction { url in
            guard let scheme = url.scheme?.lowercased(), ["http", "https"].contains(scheme),
                  url.host?.isEmpty == false else { return .discarded }
            return .systemAction
        })
        .scrollBounceBehavior(.basedOnSize)
        .scrollIndicators(.hidden)
        .onScrollGeometryChange(for: CGRect.self) { geometry in
            let height = geometry.containerSize.height
            let total = geometry.contentSize.height
            guard total > height + 1, height > 0 else { return .zero }
            let length = min(height, max(18, height * height / total))
            let fraction = max(0, min(1, geometry.contentOffset.y / (total - height)))
            return CGRect(x: 0, y: (height - length) * fraction, width: 3, height: length)
        } action: { _, next in thumb = next }
        .onScrollPhaseChange { _, phase in scrolling = phase != .idle }
        .overlay(alignment: .topTrailing) {
            Capsule().fill(.secondary.opacity(0.5)).frame(width: 3, height: thumb.height)
                .offset(x: 7, y: thumb.minY).allowsHitTesting(false).accessibilityHidden(true)
                .opacity(scrolling && !thumb.isEmpty ? 1 : 0)
                .animation(.easeOut(duration: 0.2), value: scrolling)
        }
    }
}
