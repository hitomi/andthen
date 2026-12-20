import SwiftUI

/// The first page is the pasteboard at invocation, including unrecorded copies.
/// Keep only history IDs and load the visible payload on demand.
@MainActor final class ClipboardPeek: ObservableObject {
    private let store: LibraryStore
    private var first: ContentSource
    @Published private var history: [UUID] = []
    @Published private(set) var total: Int?
    private var indexing: Task<Void, Never>?
    private var loading: Task<Void, Never>?
    @Published private(set) var index = 0
    @Published private(set) var source: ContentSource?
    @Published private(set) var issue: String?
    var count: Int { history.count + 1 }

    init(engine: ClipboardEngine, anchor: CGRect) throws {
        store = engine.store
        first = try engine.peekSource(near: anchor)
        if first.value.image == nil { source = first }
        let batch = 32
        let order = try ClipboardMenuOrder(store: store, pageSize: batch)
        indexing = Task { [weak self, first] in
            do {
                let match = try await engine.matchingHistory(first.value)
                guard let self else { return }
                if match.value.image != nil {
                    self.first.value = match.value
                    source = self.first
                }
                let excluded = match.id
                history = order.first.filter { $0 != excluded }
                if order.first.count > batch {
                    let ids = try await Task.detached(priority: .userInitiated) {
                        try order.all().filter { $0 != excluded }
                    }.value
                    try Task.checkCancellation()
                    history = ids
                }
                total = count
            } catch is CancellationError {
            } catch { self?.issue = error.localizedDescription }
        }
    }

    func cancel() {
        indexing?.cancel()
        loading?.cancel()
    }

    func move(_ delta: Int) {
        let next = index + delta
        guard (0..<count).contains(next), next != index else { return }
        loading?.cancel()
        index = next
        issue = nil
        source = next == 0 ? first : nil
        guard next > 0 else { return }
        let id = history[next - 1]
        loading = Task { [weak self, store, anchor = first.anchor] in
            do {
                try Task.checkCancellation()
                let page = try await Task.detached(priority: .userInitiated) {
                    guard let item = try store.item(id: id, withEvents: false), item.kind == .clipboard
                    else { throw InputFailure.deleted }
                    let event = try store.usageMetadata(id: id, latestCopyOnly: true).first
                    let (record, value) = try PastePlan(item, event: event).resolve(in: store)
                    return ContentSource(value: value, item: record, app: event?.app, url: event?.url,
                                         origin: "剪贴板", anchor: anchor, copyEventID: event?.id)
                }.value
                try Task.checkCancellation()
                self?.source = page
            } catch {
                if !Task.isCancelled { self?.issue = error.localizedDescription }
            }
        }
    }
}

struct ClipboardPeekView: View {
    let input: InputCoordinator
    @ObservedObject var pages: ClipboardPeek
    let width: CGFloat

    var body: some View {
        VStack(spacing: 6) {
            VStack(spacing: 6) {
                HStack(spacing: 3) {
                    Image(systemName: "clipboard").foregroundStyle(.secondary)
                    Text(verbatim: pages.index == 0 ? String(localized: "当前剪贴板")
                         : pages.source?.app ?? String(localized: "剪贴板历史"))
                        .fontWeight(.medium).lineLimit(1).padding(.leading, 3)
                    if let image = pages.source?.value.image {
                        Text(verbatim: image.pixelDescription).font(.caption).foregroundStyle(.secondary)
                            .lineLimit(1).fixedSize().padding(.leading, 3)
                    }
                    Spacer(minLength: 0)
                    ToolbarIconButton(String(localized: "上一条"), "chevron.left", shortcut: "←") { pages.move(-1) }
                        .disabled(pages.index == 0)
                    let total = pages.total.map(String.init) ?? "…"
                    Text(verbatim: "\(total) / \(total)").hidden()
                        .overlay { Text(verbatim: "\(pages.index + 1) / \(total)") }
                        .monospacedDigit().foregroundStyle(.secondary).fixedSize()
                    ToolbarIconButton(String(localized: "下一条"), "chevron.right", shortcut: "→") { pages.move(1) }
                        .disabled(pages.index + 1 == pages.count)
                    Divider().frame(height: 14)
                    ToolbarIconButton(String(localized: "关闭"), "xmark", shortcut: "Esc") { input.close() }
                }
                .font(.callout).padding(.leading, 6)
                Group {
                    if let source = pages.source {
                        preview(source.value)
                    } else if let issue = pages.issue {
                        Text(verbatim: issue).foregroundStyle(.secondary).lineLimit(4)
                    } else {
                        ProgressView().controlSize(.small)
                    }
                }
                .frame(maxWidth: .infinity).frame(height: 96)
                .background(.primary.opacity(0.045), in: RoundedRectangle(cornerRadius: 10))
            }
            .padding(9).frame(width: width).floatingToolbar(radius: 18)
            Group {
                if let source = pages.source {
                    SelectionBar(input: input, source: source, availableWidth: width).id(source.id)
                } else {
                    Color.clear
                }
            }.frame(width: width, height: 40)
        }
    }

    @ViewBuilder private func preview(_ value: PasteContent) -> some View {
        if let bytes = value.image {
            LibraryThumbnail(bytes: bytes, maxPixels: 720)
                .frame(maxWidth: .infinity, maxHeight: .infinity).padding(4)
                .accessibilityLabel(Text(verbatim: value.summary))
        } else {
            HStack(spacing: 10) {
                if !value.files.isEmpty {
                    Image(systemName: "doc.on.doc").font(.title2).foregroundStyle(.secondary)
                } else if let color = ContentSuggestion.hexColor(value.text) {
                    RoundedRectangle(cornerRadius: 7).fill(Color(nsColor: color)).frame(width: 34, height: 34)
                }
                Text(verbatim: value.files.isEmpty ? String(value.text.prefix(512)) : value.summary)
                    .font(.body).lineSpacing(3).lineLimit(4)
                    .frame(maxWidth: .infinity, alignment: .leading)
            }.padding(.horizontal, 12)
        }
    }
}
