import AppKit
import SwiftUI
import AndThenCore

private extension ClipboardCategory {
    var label: String {
        switch self {
        case .all: String(localized: "全部")
        case .text: String(localized: "文本")
        case .image: String(localized: "图片")
        case .files: String(localized: "文件")
        case .favorites: String(localized: "收藏")
        }
    }
}

extension LibraryItem {
    // Two-line previews preserve indentation. One-line menus normalize it.
    var historyExcerpt: String {
        guard filePaths.isEmpty, imageID == nil else { return inputSummary }
        let prefix = text.prefix(1024)
        guard let first = prefix.firstIndex(where: { !$0.isWhitespace }) else { return inputSummary }
        let indent = prefix[..<first].suffix(24)
        let start = indent.lastIndex(where: \.isNewline).map { prefix.index(after: $0) } ?? indent.startIndex
        return String(prefix[start...].prefix(180))
    }

    var isCodeExcerpt: Bool {
        guard filePaths.isEmpty, imageID == nil else { return false }
        let snippet = text.prefix(300).drop(while: \.isWhitespace)
        return snippet.contains("func ") || snippet.contains("const ") || snippet.contains("=>")
            || ["{", "#!", "let ", "import ", "def ", "class "].contains(where: { snippet.hasPrefix($0) })
    }

    var inputSummary: String {
        // The complete text is reserved for preview, search and actions.
        // Bounding the string before layout matters for long clipboard entries.
        Self.fileSummary(filePaths) ?? Self.inputSummary(caption, limit: 180)
    }

    static func fileSummary(_ paths: [String]) -> String? {
        guard let first = paths.first else { return nil }
        // Use only the stored name, even for an unavailable volume.
        let name = inputSummary((first as NSString).lastPathComponent, limit: 180)
        return paths.count == 1 ? name : String(localized: "\(name) 等 \(paths.count) 项")
    }

    static func inputSummary(_ text: String, limit: Int) -> String {
        let prefix = text.prefix(1024)
        let compact = prefix.drop(while: \.isWhitespace).prefix(limit)
            .split(whereSeparator: \.isWhitespace).joined(separator: " ")
        if !compact.isEmpty { return compact }
        return prefix.endIndex == text.endIndex ? String(localized: "空白文本") : String(localized: "以空白开头的文本")
    }
}

// The selected ID can stay unchanged while a search field takes one row
// of space, or the same item moves between pinned and recent groups.
private struct ClipboardScrollTarget: Equatable {
    let id: UUID?
    let index: Int?
    let pinned: Bool
    let searching: Bool
    let query: String
    let filter: ClipboardCategory

    @MainActor init(_ input: InputCoordinator) {
        id = input.selected
        index = input.selectedPosition
        pinned = input.active?.pinned != nil
        searching = input.searching
        query = input.query
        filter = input.filter
    }
}

struct QuickMenu: View {
    @ObservedObject var input: InputCoordinator
    let cycle: Shortcut?
    @FocusState private var focus: Bool
    @State private var hovering: UUID?
    nonisolated static let rowHeight: CGFloat = 34
    nonisolated static let chrome: CGFloat = 60
    static func size(count: Int) -> CGSize {
        CGSize(width: 320, height: CGFloat(min(5, max(2, count))) * rowHeight + chrome)
    }
    var body: some View {
        VStack(spacing: 4) {
            if input.searching {
                HStack(spacing: 6) {
                    Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                    TextField("搜索历史", text: input.searchBinding(for: .quick))
                        .textFieldStyle(.plain).focused($focus)
                        .onAppear { DispatchQueue.main.async { focus = true } }
                        .onChange(of: input.searchFocus) { focus = true }
                    if !input.query.isEmpty {
                        Button("清空搜索", systemImage: "xmark.circle.fill") {
                            input.updateQuery("")
                            focus = true
                        }.labelStyle(.iconOnly).buttonStyle(.plain).foregroundStyle(.secondary)
                            .focusable(false).help("清空搜索")
                    }
                }.padding(.horizontal, 9).frame(height: Self.rowHeight - 4)
                    .background(.quaternary.opacity(0.5), in: Capsule())
            }
            ScrollViewReader { reader in
                ScrollView {
                    LazyVStack(spacing: 0) {
                        if input.hasPrevious { Button("载入前面的记录") { input.previousPage() } }
                        ForEach(input.visible) { item in
                            let selected = item.id == input.selected
                            Button(action: input.rowConfirmation(for: item)) {
                                HStack(spacing: 9) {
                                    RecordGlyph(item: item, side: 21)
                                    Text(verbatim: item.inputSummary).lineLimit(1)
                                        .font(item.isCodeExcerpt ? .system(.callout, design: .monospaced) : .body)
                                        .truncationMode(item.filePaths.isEmpty ? .tail : .middle)
                                    Spacer(minLength: 0)
                                    if selected && cycle == nil { Image(systemName: "return").font(.caption) }
                                }.padding(.horizontal, 8).frame(height: Self.rowHeight).frame(
                                    maxWidth: .infinity, alignment: .leading
                                )
                                .foregroundStyle(selected ? Color.white : Color.primary)
                                .background(
                                    selected
                                        ? Color.accentColor
                                        : hovering == item.id ? Color.secondary.opacity(0.11) : Color.clear,
                                    in: RoundedRectangle(cornerRadius: 8)
                                )
                                .contentShape(Rectangle())
                            }.buttonStyle(.plain).focusable(false).id(item.id)
                                .onHover { inside in
                                    if cycle == nil && (inside || hovering == item.id) {
                                        hovering = inside ? item.id : nil
                                    }
                                }
                                .accessibilityAddTraits(selected ? [.isSelected] : [])
                        }
                        if input.more {
                            Button("载入更多") { input.nextPage() }.onAppear { input.nextPage() }.id(
                                input.snapshot.count)
                        }
                        if input.visible.isEmpty {
                            Text("没有匹配的历史").foregroundStyle(.secondary).frame(height: Self.rowHeight)
                        }
                    }
                }
                .onChange(of: ClipboardScrollTarget(input), initial: true) {
                    // Before the panel gets its final frame, automatic
                    // alignment can park the first row above the viewport.
                    if let id = input.selected {
                        reader.scrollTo(id, anchor: id == input.visible.first?.id ? .top : nil)
                    }
                }
            }
            Divider().frame(height: 1)
            Group {
                if let error = input.failure {
                    HStack(spacing: 6) {
                        Image(systemName: "exclamationmark.triangle.fill")
                            .foregroundStyle(.orange).accessibilityHidden(true)
                        if let retry = input.plainRetry {
                            Text("原格式不可用").font(.callout).lineLimit(2).help(error)
                            Spacer(minLength: 0)
                            Button("粘贴纯文本") { input.pastePlain(retry) }
                                .controlSize(.small).fixedSize()
                        } else {
                            Text(error).font(.callout).lineLimit(2).help(error)
                            Spacer(minLength: 0)
                        }
                        if cycle == nil {
                            ToolbarIconButton(String(localized: "打开历史详情，检查内容与粘贴格式"), "clock.arrow.circlepath") {
                                input.history(input.active?.id, keep: true)
                            }.accessibilityLabel("历史详情")
                        }
                    }.padding(.leading, 6)
                } else if let cycle {
                    Text("\(cycle.description) · 松开修饰键粘贴，Esc 取消").foregroundStyle(.secondary).font(.caption)
                        .padding(5)
                } else {
                    Button {
                        if input.searching {
                            input.history(input.active?.id, keep: true)
                        } else {
                            input.focusSearch()
                        }
                    } label: {
                        HStack {
                            Label(
                                input.searching ? "历史详情" : "搜索历史…",
                                systemImage: input.searching ? "clock.arrow.circlepath" : "magnifyingglass")
                            Spacer()
                            if input.searching { Image(systemName: "arrow.up.right") } else { Text("⌘F") }
                        }.font(.callout).foregroundStyle(.secondary).padding(.horizontal, 9).padding(
                            .vertical, 4
                        )
                        .contentShape(Rectangle())
                    }.buttonStyle(.plain).focusable(false)
                }
            }.frame(height: 35)
        }.padding(8).frame(maxWidth: .infinity, maxHeight: .infinity).floatingGlass(
            radius: 17, interactive: false)
    }
}

/// The progress panel never takes focus. Only these explicit actions advance
/// or skip the pending item. A removed item carries no text into the view.
struct PasteProgress: View {
    enum Action { case advance, copy, access, skip, cancel }
    let position: Int
    let count: Int
    let caption: String?
    let failure: String?
    let blocked: Bool
    let needsPermission: Bool
    var availableWidth: CGFloat = 640
    let action: (Action) -> Void

    private var counter: some View {
        Text("第 \(position) / \(count) 项").foregroundStyle(.secondary).monospacedDigit().fixedSize()
    }

    private var summary: some View {
        Text(verbatim: caption ?? String(localized: "此项已删除或变更，已暂停"))
            .lineLimit(caption == nil ? 2 : 1)
    }

    var statusMessage: String? {
        guard caption != nil else { return nil }
        // A late focus loss can leave the requested item on the pasteboard.
        // Keep that outcome visible alongside the manual-copy controls.
        return failure ?? (blocked ? String(localized: "原目标不可用") : nil)
    }

    @ViewBuilder private var reason: some View {
        if let message = statusMessage {
            Text(message).font(.caption).foregroundStyle(.secondary).lineLimit(2).help(message)
        }
    }

    @ViewBuilder private var actions: some View {
        if caption == nil {
            Button("跳过") { action(.skip) }
        } else if blocked {
            Button("仅复制") { action(.copy) }
        } else {
            Button(failure == nil ? "下一条" : "重试") { action(.advance) }
                .buttonStyle(.borderedProminent)
        }
        Button("取消剩余") { action(.cancel) }
    }

    @ViewBuilder private var permission: some View {
        if caption != nil && blocked && needsPermission {
            Button("设置直接粘贴权限…") { action(.access) }
        }
    }

    var body: some View {
        InputRowSize(width: max(1, availableWidth - 20)) {
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 10) {
                    counter
                    VStack(alignment: .leading, spacing: 2) {
                        summary
                        reason
                    }.frame(maxWidth: 230, alignment: .leading)
                    permission
                    actions
                }.fixedSize()
                VStack(alignment: .leading, spacing: 6) {
                    HStack(spacing: 8) { counter; summary }
                    reason
                    ViewThatFits(in: .horizontal) {
                        HStack { permission; actions }.fixedSize()
                        VStack(alignment: .leading, spacing: 6) {
                            permission
                            HStack { actions }
                        }
                    }.frame(maxWidth: .infinity, alignment: .trailing)
                }
            }
        }.controlSize(.small).padding(10).floatingToolbar(radius: 18)
    }
}

/// The text of a clipboard record is immutable. A format switch, queue
/// reorder or timeline redraw should not rescan a large JSON document.
private struct HistoryRecommendations: View {
    let input: InputCoordinator
    let item: LibraryItem
    @State private var suggestion: ContentSuggestion?

    var body: some View {
        FollowUpStrip(input: input, text: item.text, suggestion: suggestion) { input.historyCommand($0, for: item) }
        HStack {
            if let color = ContentSuggestion.hexColor(item.text) {
                Circle().fill(Color(nsColor: color)).frame(width: 15, height: 15)
                Button("复制 HEX", action: input.historyCommand(.copyText(item.text), for: item))
            }
            ContentChoices(input: input, item: item, suggestion: suggestion)
            if suggestion?.destination != nil { Button("复制地址", action: input.historyCommand(.copyText(item.text), for: item)) }
        }
        .task {
            let result = await Task.detached(priority: .userInitiated) { [text = item.text] in
                ContentSuggestion.detect(text)
            }.value
            if !Task.isCancelled { suggestion = result }
        }
    }
}

struct HistoryView: View {
    @ObservedObject var input: InputCoordinator
    @FocusState private var focused: Bool
    private func controls(compact: Bool) -> some View {
        HStack(spacing: compact ? 8 : 12) {
            ToolbarIconButton(String(localized: "关闭历史"), "xmark.circle.fill") { input.close() }
            if !compact { Text("剪贴板历史").font(.headline).fixedSize() }
            HStack(spacing: 7) {
                Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                TextField("搜索剪贴板历史", text: input.searchBinding(for: .history))
                    .textFieldStyle(.plain).focused($focused)
                    .onAppear { DispatchQueue.main.async { focused = true } }
                    .onChange(of: input.searchFocus) {
                        focused = true
                        input.searching = false
                    }
                if !input.query.isEmpty {
                    Button("清空搜索", systemImage: "xmark.circle.fill") {
                        input.updateQuery("")
                        focused = true
                    }.buttonStyle(.plain).labelStyle(.iconOnly).foregroundStyle(.secondary).help("清空搜索")
                }
            }.padding(.horizontal, 11).frame(maxWidth: 320).frame(height: 30)
                .background(.quaternary.opacity(0.55), in: Capsule())
            Spacer(minLength: 0)
            Picker("筛选历史", selection: $input.filter) {
                ForEach(ClipboardCategory.allCases, id: \.self) { Text($0.label).tag($0) }
            }.labelsHidden().frame(width: compact ? 76 : 100)
            Button(input.plans == nil ? "多选" : "取消多选") { input.plans = input.plans == nil ? [] : nil }
            ToolbarMenu(String(localized: "更多"), symbol: "ellipsis.circle") {
                if input.historyFiltered {
                    Button("删除当前筛选结果…", role: .destructive) { input.clearHistory(.matches) }
                        .disabled(input.snapshot.isEmpty)
                    Divider()
                }
                Button("清空全部剪贴板历史…", role: .destructive) { input.clearHistory(.all) }
                    .disabled(input.snapshot.isEmpty && !input.historyFiltered)
            }
        }.padding(.horizontal, compact ? 12 : 17).frame(height: compact ? 46 : 56)
    }
    private var sidebar: some View {
        VStack(spacing: 8) {
            ScrollViewReader { scroll in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 2) {
                        let rows = input.visible
                        if input.hasPrevious { Button("载入前面的记录") { input.previousPage() } }
                        ForEach([true, false], id: \.self) { top in
                            let group = rows.filter { ($0.pinned != nil) == top }
                            if !group.isEmpty {
                                Text(top ? "置顶" : "最近使用").foregroundStyle(.secondary).font(
                                    .caption.weight(.semibold)
                                ).padding(.leading, 10).padding(.vertical, 5).id(top)
                                ForEach(group) { item in historyRow(item).id(item.id) }
                            }
                        }
                        if input.more {
                            Button("载入更多") { input.nextPage() }.onAppear { input.nextPage() }.id(
                                input.snapshot.count)
                        }
                        if rows.isEmpty { Text("没有匹配的记录").foregroundStyle(.secondary).padding() }
                    }.padding(.horizontal, 8)
                }.onChange(of: ClipboardScrollTarget(input), initial: true) {
                    if let id = input.selected {
                        if let first = input.visible.first, first.id == id, !input.hasPrevious {
                            scroll.scrollTo(first.pinned != nil, anchor: .top)
                        } else {
                            scroll.scrollTo(id)
                        }
                    }
                }
            }
        }.padding(.top, 7)
    }
    private func historyRow(_ item: LibraryItem) -> some View {
        let active = input.selected == item.id
        let source = active ? input.active ?? item : item
        return HStack(spacing: 8) {
            if let plans = input.plans {
                let index = plans.firstIndex { $0.id == item.id }
                Text(index.map { String($0 + 1) } ?? "").font(.caption).frame(width: 19, height: 19).overlay(
                    Circle().stroke(.secondary))
            }
            RecordGlyph(item: item, side: 30)
            VStack(alignment: .leading, spacing: 4) {
                Text(verbatim: item.historyExcerpt).lineLimit(2)
                    .font(item.isCodeExcerpt ? .system(.callout, design: .monospaced) : .body)
                    .multilineTextAlignment(.leading)
                HStack(spacing: 4) {
                    let name = source.sourceApp(for: input.event(source)) ?? ""
                    if !name.isEmpty { Text(name).lineLimit(1).help(name) }
                    if item.favorite { Image(systemName: "heart.fill") }
                    Spacer(minLength: 0)
                    ViewThatFits(in: .horizontal) {
                        Text(item.lastUsed, format: .dateTime.month().day().hour().minute())
                        Text(item.lastUsed, format: .dateTime.hour().minute()).fixedSize()
                    }.lineLimit(1)
                }.font(.caption).opacity(0.72)
            }
        }.padding(9).frame(maxWidth: .infinity, alignment: .leading)
            .foregroundStyle(active ? Color.white : Color.primary).background(
                active ? Color.accentColor : Color.clear, in: RoundedRectangle(cornerRadius: 10)
            )
            .contentShape(Rectangle()).onTapGesture(count: 2, perform: input.rowConfirmation(for: item))
            .onTapGesture { input.pick(item, modifiers: NSEvent.modifierFlags) }
            .accessibilityAddTraits(.isButton)
            .accessibilityAddTraits(active ? [.isSelected] : [])
            .accessibilityAction { input.pick(item, modifiers: []) }
    }
    @ViewBuilder private func detail(_ item: LibraryItem, compact: Bool) -> some View {
        let e = input.event(item)
        HStack(spacing: compact ? 3 : 6) {
            ToolbarIconButton(item.pinned == nil ? String(localized: "置顶") : String(localized: "取消置顶"),
                              item.pinned == nil ? "arrow.up.to.line" : "arrow.down.from.line",
                              action: input.historyAction(for: item) { $0.mark($1, star: false) })
            ToolbarIconButton(item.favorite ? String(localized: "取消收藏") : String(localized: "收藏"), item.favorite ? "heart.fill" : "heart",
                              action: input.historyAction(for: item) { $0.mark($1, star: true) })
            Spacer(minLength: 0)
            if item.filePaths.isEmpty {
                ToolbarIconButton(String(localized: "贴屏"), "pin", action: input.historyCommand(.pin, for: item))
                if item.imageID != nil {
                    ToolbarIconButton(String(localized: "识别文字"), "text.viewfinder", action: input.historyCommand(.ocr, for: item))
                    ToolbarIconButton(String(localized: "AI 模板"), "sparkles", action: input.historyCommand(.chooseAI, for: item))
                } else {
                    ToolbarIconButton(String(localized: "保存为笔记"), "square.and.pencil", action: input.historyCommand(.note, for: item))
                }
                ToolbarIconButton(item.imageID == nil ? String(localized: "生成二维码") : String(localized: "识别二维码"), "qrcode",
                                  action: input.historyCommand(.qr, for: item))
            } else {
                if item.isVideo {
                    ToolbarIconButton(String(localized: "贴视频"), "pin", action: input.historyCommand(.pin, for: item))
                }
                ToolbarMenu(String(localized: "处理完整路径文本")) {
                    ClipboardPathActions(files: item.filePaths) { input.historyCommand($0, for: item) }
                } label: { Text("路径操作") }
            }
            if input.plans == nil {
                ToolbarIconButton(String(localized: "删除记录"), "trash", action: input.historyAction(for: item) { $0.remove = [$1.id] })
            }
        }.padding(.horizontal, compact ? 12 : 18)
            .padding(.top, compact ? 10 : 16)
        ScrollView {
            VStack(alignment: .leading, spacing: compact ? 9 : 14) {
                if item.imageID == nil && item.filePaths.isEmpty {
                    HistoryRecommendations(input: input, item: item).id(item.id)
                }
                ClipboardPreview(
                    item: item, store: input.store, reader: input.prefs.recognitionReader,
                    event: e, plain: input.plainIDs.contains(item.id))
                if input.plans != nil && e?.hasOriginalFormat == true { formatSelector(item) }
                if !item.filePaths.isEmpty {
                    Button("复制路径", action: input.historyCommand(.copyText(item.text), for: item))
                }
                Divider()
                if let url = e?.url {
                    Text(url).font(.callout).foregroundStyle(.secondary).textSelection(.enabled)
                }
                Text("使用时间线 · \(item.events.count)").font(.callout.weight(.semibold))
                let dates = compact
                    ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2))
                    : AnyLayout(HStackLayout(spacing: 12))
                dates {
                    Text(String(localized: "首次创建  ") + item.created.formatted())
                    Text(String(localized: "最近使用  ") + item.lastUsed.formatted())
                }.font(.caption).foregroundStyle(.secondary)
                LazyVStack(spacing: 1) {
                    ForEach(item.events) { ev in
                        Button(action: input.historyAction(for: item) { coordinator, current in
                            coordinator.eventIDs[current.id] = ev.id
                            coordinator.plainIDs.remove(current.id)
                            coordinator.updatePlan(current)
                        }) {
                            let layout = compact
                                ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2))
                                : AnyLayout(HStackLayout())
                            HStack {
                                Image(
                                    systemName: e?.id == ev.id
                                        ? "checkmark.circle.fill"
                                        : ev.action == .copy ? "doc.on.doc" : "doc.on.clipboard"
                                )
                                .frame(width: 15).foregroundStyle(
                                    e?.id == ev.id ? Color.accentColor : Color.secondary)
                                layout {
                                    HStack {
                                        Text(ev.action == .copy ? "复制" : "粘贴")
                                        if let app = ev.app { Text(app).help(app) }
                                        Text(ev.format.flatMap(ClipboardFormat.init(rawValue:)).map { L10n.text($0.rawValue) } ?? ev.format ?? "").foregroundStyle(.secondary)
                                        Spacer(minLength: 0)
                                    }
                                    Text(ev.date, format: .dateTime.year().month().day().hour().minute().second())
                                        .foregroundStyle(.secondary).fixedSize()
                                }
                            }.lineLimit(1).padding(.horizontal, 9).frame(height: compact ? 43 : 29)
                                .background(
                                    e?.id == ev.id ? Color.accentColor.opacity(0.08) : Color.clear,
                                    in: RoundedRectangle(cornerRadius: 7)
                                )
                                .contentShape(Rectangle())
                        }.disabled(ev.action != .copy).buttonStyle(.plain).font(.callout)
                    }
                }
            }.padding(compact ? 12 : 18)
        }.id(item.id)
    }
    @ViewBuilder private func order(availableHeight: CGFloat) -> some View {
        if let plans = input.plans, !plans.isEmpty {
            Divider()
            ScrollViewReader { reader in
                ScrollView {
                    LazyVStack(spacing: 0) {
                        ForEach(Array(plans.enumerated()), id: \.element.id) { index, entry in
                            queueRow(entry, index: index, plans: plans)
                        }
                    }.padding(.horizontal, 9)
                }
                .onChange(of: plans.count) { old, new in
                    if new > old, let last = plans.last { reader.scrollTo(last.id, anchor: .bottom) }
                }
                .onChange(of: input.selected) {
                    if let id = input.selected, plans.contains(where: { $0.id == id }) {
                        reader.scrollTo(id)
                    }
                }
            }.frame(height: min(130, max(32, floor(availableHeight / 4)), CGFloat(plans.count) * 26))
        }
    }
    private func queueRow(_ entry: PastePlan, index: Int, plans: [PastePlan]) -> some View {
        let title = input.planTitle(entry)
        let selected = input.selected == entry.id
        let original = entry.hasOriginalFormat
        return HStack(spacing: 0) {
            Button(action: input.queueAction { $0.previewPlan(entry) }) {
                HStack(spacing: 6) {
                    Text(String(index + 1)).monospacedDigit().font(.caption).frame(minWidth: 16)
                    Text(verbatim: title).lineLimit(1)
                    Spacer(minLength: 0)
                    if original {
                        Image(systemName: entry.plain ? "text.alignleft" : "doc.richtext")
                            .font(.caption).foregroundStyle(.secondary)
                            .help(entry.plain ? "纯文本" : "原格式")
                    }
                }
                .padding(.leading, 4).padding(.trailing, 6)
                .frame(height: 26).contentShape(Rectangle())
            }
            .buttonStyle(.plain).help("预览这一项，不改变粘贴顺序")
            .accessibilityLabel("预览第 \(index + 1) 项，\(title)")
            .accessibilityValue(original ? (entry.plain ? "纯文本" : "原格式") : "")
            .accessibilityAddTraits(selected ? [.isSelected] : [])
            Button(action: input.queueAction { coordinator in
                if index > 0 { coordinator.movePlan(entry.id, to: plans[index - 1].id) }
            }) {
                Image(systemName: "chevron.up").frame(width: 25, height: 26).contentShape(Rectangle())
            }.disabled(index == 0).help("上移").accessibilityLabel("上移第 \(index + 1) 项")
            Button(action: input.queueAction { coordinator in
                if index + 1 < plans.count { coordinator.movePlan(entry.id, to: plans[index + 1].id) }
            }) {
                Image(systemName: "chevron.down").frame(width: 25, height: 26).contentShape(Rectangle())
            }.disabled(index + 1 == plans.count).help("下移").accessibilityLabel("下移第 \(index + 1) 项")
            Button(action: input.queueAction { $0.plans?.removeAll { $0.id == entry.id } }) {
                Image(systemName: "xmark").frame(width: 25, height: 26).contentShape(Rectangle())
            }.help("移除").accessibilityLabel("移除第 \(index + 1) 项")
        }
        .buttonStyle(.borderless)
        .foregroundStyle(selected ? Color.accentColor : Color.primary)
        .background(selected ? Color.accentColor.opacity(0.10) : Color.clear, in: RoundedRectangle(cornerRadius: 7))
        .id(entry.id)
        .draggable(input.dragValue(entry))
        .dropDestination(for: String.self) { values, _ in return input.dropPlan(values, onto: entry) }
    }

    private func formatSelector(_ item: LibraryItem) -> some View {
        Picker("本次格式", selection: input.formatBinding(for: item)) {
            Text("原格式").tag(false)
            Text("纯文本").tag(true)
        }.pickerStyle(.segmented).labelsHidden().frame(maxWidth: 145)
    }
    @ViewBuilder private var destination: some View {
        if input.historyNeedsAccessibility {
            Button("设置直接粘贴权限…") { input.requestAccessibility() }.buttonStyle(.link)
                .help("开启后，请从原输入位置重新打开历史。")
        } else {
            Text(input.hasSequence ? String(localized: "请先结束当前队列") : input.canPaste ? input.targetName : String(localized: "没有可用的粘贴目标"))
            .lineLimit(2).font(.caption).foregroundStyle(.secondary)
        }
    }
    private func commitButtons(stacked: Bool = false) -> some View {
        let layout = stacked ? AnyLayout(VStackLayout(alignment: .trailing)) : AnyLayout(HStackLayout())
        return layout {
            if let plans = input.plans {
                HStack {
                    Text("已选 \(plans.count) 项")
                    Button("逐条粘贴", action: input.queueAction { $0.confirm(plans) }).buttonStyle(.borderedProminent).disabled(
                        !input.canPaste || plans.isEmpty)
                }
            } else if let item = input.active {
                if input.event(item)?.hasOriginalFormat == true {
                    formatSelector(item)
                }
                HStack {
                    Button("仅复制", systemImage: "doc.on.doc",
                           action: input.historyAction(for: item) { $0.copyOnly($0.plan($1)) }).help("仅复制")
                    Button("粘贴", action: input.historyAction(for: item) { $0.confirm([$0.plan($1)]) })
                        .buttonStyle(.borderedProminent).disabled(!input.canPaste)
                }
            }
        }.fixedSize()
    }
    private func footer(compact: Bool) -> some View {
        ViewThatFits(in: .horizontal) {
            HStack {
                destination.fixedSize()
                Spacer(minLength: 8)
                commitButtons()
            }
            VStack(alignment: .leading, spacing: 8) {
                destination
                HStack {
                    Spacer(minLength: 0)
                    ViewThatFits(in: .horizontal) {
                        commitButtons()
                        commitButtons(stacked: true)
                    }
                }
            }
        }.padding(compact ? 9 : 15)
    }
    var body: some View {
        GeometryReader { proxy in
            columns(size: proxy.size)
        }
        .floatingGlass(radius: 20, interactive: false).disabled(!input.remove.isEmpty)
        .floatingFeedback(input.historyNeedsAccessibility ? nil : input.failure)
        .overlay { deletion }.clipShape(RoundedRectangle(cornerRadius: 20))
    }
    private func columns(size: CGSize) -> some View {
        let compact = size.width < 580 || size.height < 360
        let width = min(280, max(148, min(floor(size.width * 0.41), size.width - 304)))
        return VStack(spacing: 0) {
            controls(compact: compact)
            Divider()
            HStack(spacing: 0) {
                sidebar.frame(width: width)
                Divider()
                VStack(spacing: 0) {
                    if let active = input.active {
                        detail(active, compact: compact)
                    } else if input.waitingForCopy {
                        ContentUnavailableView("等待本次复制入库", systemImage: "doc.on.clipboard",
                            description: Text("也可以从左侧选择其他记录。"))
                    } else if input.needsSelection {
                        ContentUnavailableView("原记录已不在列表中", systemImage: "doc.on.clipboard",
                            description: Text("请从左侧重新选择记录。"))
                    } else {
                        ContentUnavailableView("没有匹配的记录", systemImage: "doc.on.clipboard")
                    }
                    order(availableHeight: size.height)
                    Divider()
                    footer(compact: compact)
                }.background(.background)
            }
        }
    }
    @ViewBuilder private var deletion: some View {
        if !input.remove.isEmpty {
            let count = input.pinCount?(input.remove) ?? 0
            let clearing = input.clearing
            let all = clearing?.scope == .all
            let details = VStack(alignment: .leading, spacing: 8) {
                if let clearing {
                    if all && clearing.outside > 0 {
                        Text("包含当前筛选以外的 \(clearing.outside) 条记录。").fontWeight(.medium)
                    } else if !all {
                        Text("删除全部匹配项，包含尚未显示的记录。")
                    }
                    Text("待删除记录中，收藏 \(clearing.favorites) 条，置顶 \(clearing.pinned) 条。")
                    Text("使用时间线将一并删除。源文件和其他类型的历史将保留。")
                } else {
                    Text("其他记录和源文件将保留。")
                }
                if let detail = try? input.store.deletionSummary(ids: input.remove), !detail.isEmpty {
                    Text(detail).textSelection(.enabled)
                    Text("在存储管理中另行确认清理原件。")
                }
                if count > 0 { Text("关联的 \(count) 个贴窗将继续显示，需单独关闭。") }
                if input.sequence?.contains(input.remove) == true { Text("粘贴队列将在已删除项暂停。") }
            }
            VStack(alignment: .leading, spacing: 12) {
                Group {
                    if all {
                        Text("清空全部 \(input.remove.count) 条剪贴板历史？")
                    } else if clearing != nil {
                        Text("删除当前筛选的 \(input.remove.count) 条记录？")
                    } else {
                        Text("删除 \(input.remove.count) 条历史及使用时间线？")
                    }
                }.font(.headline)
                ViewThatFits(in: .vertical) {
                    details.fixedSize(horizontal: false, vertical: true)
                    ScrollView { details }.frame(maxHeight: 210)
                }
                HStack {
                    Spacer()
                    Button("取消") { input.remove = [] }
                    Button(all ? "清空全部" : "删除", role: .destructive) { input.delete() }
                }
            }.padding(20).frame(maxWidth: 350).background(
                .background, in: RoundedRectangle(cornerRadius: 18)
            )
            .shadow(color: .black.opacity(0.2), radius: 16).padding(10)
        }
    }
}
