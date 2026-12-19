import AppKit
import SwiftUI

struct ClipboardPreview: View {
    let item: LibraryItem
    let store: LibraryStore
    let reader: any CaptureImageReading
    let event: UsageEvent?
    let plain: Bool

    var body: some View {
        Group {
            if item.imageID != nil {
                ClipboardImagePreview(item: item, store: store, reader: reader)
                    .id(ClipboardImageRequest(item: item))
            } else if !item.filePaths.isEmpty {
                ClipboardFilePreview(item: item).id(item.id)
            } else if !plain, let event, event.hasOriginalFormat {
                if let bytes = event.payload {
                    ClipboardFormattedPreview(bytes: bytes, text: item.text).id(event.id)
                } else {
                    VStack(alignment: .leading) {
                        Text(InputFailure.originalFormat.localizedDescription).font(.caption).foregroundStyle(.secondary)
                        ClipboardTextPreview(text: item.text)
                    }
                }
            } else {
                ClipboardTextPreview(text: item.text)
            }
        }.frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// Let TextKit lay out only the visible lines of long, selectable copies.
/// A SwiftUI Text in an unbounded scroll view measures the entire document.
struct ClipboardTextPreview: View {
    let text: String
    var height: CGFloat = 240
    var body: some View {
        if text.utf8.count > 16_384 {
            VerbatimTextArea(text: .constant(text), readOnly: true, label: String(localized: "剪贴板原文"), inset: .zero)
                .frame(height: height)
        } else {
            Text(verbatim: text).textSelection(.enabled).font(.body).lineSpacing(3)
        }
    }
}

struct ClipboardImageRequest: Hashable {
    let recordID: UUID
    let imageID: String?
    let version: Int
    init(item: LibraryItem) {
        recordID = item.id
        imageID = item.imageID
        version = item.version
    }

    func load(from store: LibraryStore) async throws -> (CGImage, CaptureDocument) {
        // Arrow-key navigation should not issue an external volume read and
        // a Vision request for every item the user passes.
        try await Task.sleep(for: .milliseconds(85))
        let doc = try await Task.detached(priority: .userInitiated) {
            guard let imageID, let current = try store.item(id: recordID, withEvents: false),
                current.version == version, current.imageID == imageID
            else { throw InputFailure.deleted }
            guard let bytes = try store.image(id: imageID) else { throw InputFailure.unavailable }
            return CaptureDocument(id: recordID, original: bytes, composite: bytes, markup: current.markup)
        }.value
        try Task.checkCancellation()
        guard let image = await ThumbnailDecoder.shared.decode(doc.composite, maxPixels: 1600) else {
            throw CaptureError.invalidImage
        }
        try Task.checkCancellation()
        return (image, doc)
    }
}

private struct ClipboardImagePreview: View {
    let item: LibraryItem
    let store: LibraryStore
    let reader: any CaptureImageReading
    @State private var image: CGImage?
    @State private var issue: String?
    @State private var includesCode = false
    @State private var attempt = 0

    var body: some View {
        VStack(spacing: 8) {
            Group {
                if let image {
                    Image(decorative: image, scale: 1).resizable().scaledToFit()
                } else if let bytes = item.thumbnail {
                    LibraryThumbnail(bytes: bytes, maxPixels: 640)
                } else if issue == nil {
                    ProgressView().controlSize(.small)
                }
            }
            .frame(maxHeight: 400).clipShape(RoundedRectangle(cornerRadius: 8))
            if includesCode {
                Label("检测到二维码，可从工具栏查看内容。", systemImage: "qrcode.viewfinder")
                    .font(.caption).foregroundStyle(.secondary)
            }
            if let issue {
                HStack {
                    Label(issue, systemImage: "externaldrive.badge.exclamationmark")
                        .foregroundStyle(.secondary)
                    Button("重试") { attempt += 1 }.buttonStyle(.link)
                }.font(.callout)
            }
        }.task(id: attempt) {
            issue = nil
            includesCode = false
            do {
                let (preview, doc) = try await ClipboardImageRequest(item: item).load(from: store)
                guard !Task.isCancelled else { return }
                image = preview
                let detected = (try? await reader.detectQR(doc).isEmpty) == false
                if !Task.isCancelled { includesCode = detected }
            } catch {
                guard !Task.isCancelled else { return }
                image = nil
                if case InputFailure.unavailable = error {
                    issue = String(localized: "原件离线，请接回图片卷。")
                } else {
                    issue = error.localizedDescription
                }
            }
        }
    }
}

private struct ClipboardFilePreview: View {
    let item: LibraryItem
    @State private var files: [FileSummary] = []
    var body: some View {
        LazyVStack(alignment: .leading, spacing: 12) {
            ForEach(item.filePaths.indices, id: \.self) { index in
                FileReferenceRow(
                    path: item.filePaths[index],
                    details: files.indices.contains(index)
                        ? files[index].description : nil)
            }
        }
        .task(id: item.metadata) {
            guard let data = item.metadata else {
                files = []
                return
            }
            let decoded = await Task.detached { try? JSONDecoder().decode([FileSummary].self, from: data) }.value
            if !Task.isCancelled { files = decoded ?? [] }
        }
    }
}

private struct FileReferenceRow: View {
    let path: String
    let details: String?
    @State private var readable: Bool?
    var body: some View {
        HStack {
            Image(systemName: "doc")
            VStack(alignment: .leading) {
                Text(path).textSelection(.enabled)
                if let details { Text(details).font(.caption).foregroundStyle(.secondary) }
                if readable == false { Text("原件不可用").font(.caption).foregroundStyle(.orange) }
            }
            Spacer()
            Button("在 Finder 中显示") {
                NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
            }.disabled(readable != true)
        }
        .task(id: path) {
            readable = nil
            let result = await Task.detached { FileManager.default.isReadableFile(atPath: path) }.value
            if !Task.isCancelled { readable = result }
        }
    }
}

struct ClipboardFormattedPreview: View {
    let bytes: Data
    let text: String
    @State private var formatted: AttributedString?
    @State private var unavailable: String?
    var body: some View {
        Group {
            if let formatted {
                if text.utf8.count > 16_384 || formatted.characters.prefix(16_385).count > 16_384 {
                    ClipboardRichTextArea(content: formatted).frame(height: 240)
                } else {
                    Text(formatted).textSelection(.enabled)
                }
            } else {
                if let unavailable {
                    Text(unavailable).font(.caption).foregroundStyle(.secondary)
                }
                ClipboardTextPreview(text: text)
            }
        }
        .task {
            guard formatted == nil, unavailable == nil else { return }
            // Only the local RTF representation is rendered. Never import
            // arbitrary pasteboard HTML into a browser or network-backed view.
            do {
                let result = try await Task.detached(priority: .userInitiated) {
                    try Self.decode(bytes, matching: text)
                }.value
                guard !Task.isCancelled else { return }
                formatted = result
                if result == nil { unavailable = String(localized: "仅预览纯文本，可选择粘贴原格式。") }
            } catch {
                if !Task.isCancelled { unavailable = error.localizedDescription }
            }
        }
    }

    nonisolated static func decode(_ bytes: Data, matching text: String? = nil) throws -> AttributedString? {
        var rich: NSAttributedString?
        guard PasteContent.originalFormats(bytes, matching: text, renderedRTF: &rich) != nil else {
            throw InputFailure.originalFormat
        }
        guard let rich else { return nil }
        let rendered = NSMutableAttributedString(attributedString: rich)
        // Only the preview uses adaptive ink. Keep the original data for paste,
        // and leave URL handling to the explicit local recommendation.
        let full = NSRange(location: 0, length: rendered.length)
        for attribute in [NSAttributedString.Key.link, .attachment, .foregroundColor, .backgroundColor] {
            rendered.removeAttribute(attribute, range: full)
        }
        return AttributedString(rendered)
    }
}

/// The copy event's ID owns the preview. Format changes and new events
/// create a fresh editor, without rebuilding TextKit storage during scrolling.
private struct ClipboardRichTextArea: NSViewRepresentable {
    let content: AttributedString

    func makeNSView(context: Context) -> NSScrollView {
        let scroll = NSTextView.scrollableTextView()
        scroll.useCompactTextScroller()
        guard let editor = scroll.documentView as? NSTextView else { return scroll }
        scroll.drawsBackground = false
        editor.drawsBackground = false
        editor.isRichText = true
        editor.isEditable = false
        editor.isSelectable = true
        editor.isAutomaticLinkDetectionEnabled = false
        editor.layoutManager?.allowsNonContiguousLayout = true
        editor.setAccessibilityLabel(String(localized: "剪贴板富文本"))
        editor.textStorage?.setAttributedString(NSAttributedString(content))
        editor.textColor = .textColor
        return scroll
    }

    func updateNSView(_ scroll: NSScrollView, context: Context) {}
}
