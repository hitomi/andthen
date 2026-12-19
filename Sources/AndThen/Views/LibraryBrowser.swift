import SwiftUI

/// Every date starts a fresh grid. A short last row must not change the
/// preferred column on the way into the next group or back out again.
struct GalleryCursor {
    static let minimum: CGFloat = 172
    static let spacing: CGFloat = 17

    static func columns(for width: CGFloat) -> Int {
        max(1, Int((width + spacing) / (minimum + spacing)))
    }

    private var last: UUID?
    private var column = 0

    mutating func vertical(from current: UUID, down: Bool, columns: Int, page: LibraryPage) -> UUID {
        guard columns > 0, let index = page.items.firstIndex(where: { $0.id == current }),
              let day = page.days.firstIndex(where: { $0.indices.contains(index) }),
              let offset = page.days[day].indices.firstIndex(of: index) else { return current }
        if last != current { column = offset % columns }
        let group = page.days[day].indices
        let start = offset - offset % columns + (down ? columns : -columns)
        let destination: Int
        if group.indices.contains(start) {
            destination = group[min(start + column, group.count - 1)]
        } else {
            let adjacent = day + (down ? 1 : -1)
            guard page.days.indices.contains(adjacent) else { return current }
            let next = page.days[adjacent].indices
            let row = down ? 0 : ((next.count - 1) / columns) * columns
            destination = next[min(row + column, next.count - 1)]
        }
        let id = page.items[destination].id
        last = id
        return id
    }
}

struct LibraryBrowser: View {
    @ObservedObject var model: LibraryModel
    let gallery: Bool
    @FocusState private var focused: Bool
    @State private var bounds: [UUID: CGRect] = [:]
    @State private var marquee: CGRect?
    @State private var starting = Set<UUID>()
    @State private var top: UUID?
    @State private var columns = 1
    @State private var cursor = GalleryCursor()
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Namespace private var actionGlass
    private var unified: Bool { model.section.gallery }
    private var calendar: Calendar { Calendar.current }
    var body: some View {
        // A safe-area inset still lets rows scroll behind the glass, hiding
        // a selected item's source when the available height is small.
        VStack(spacing: 0) {
            browser
            if unified { actions }
        }
    }
    private var browser: some View {
        let page = model.page
        return ScrollViewReader { reader in
            ScrollView {
                LazyVStack(alignment: .leading, spacing: gallery ? 15 : 3) {
                    if !model.drafts.isEmpty {
                        header("草稿")
                        ForEach(model.drafts) { draft in
                            HStack {
                                Image(systemName: "square.and.pencil")
                                Text(draft.title.isEmpty ? "新对话" : draft.title).lineLimit(2)
                                Spacer()
                                Button {
                                    model.workspace.ai.discardDraft(draft.id)
                                } label: {
                                    Image(systemName: "xmark.circle").foregroundStyle(.secondary)
                                }
                                .buttonStyle(.plain).help("放弃草稿")
                            }.padding(10).background(
                                model.state.focus == draft.id ? Color.accentColor.opacity(0.17) : Color.clear,
                                in: .rect(cornerRadius: 9)
                            )
                            .contentShape(Rectangle()).onTapGesture {
                                focused = true
                                model.select(draft.id)
                                model.workspace.ai.activateDraft(draft.id)
                            }.id(draft.id)
                        }
                    }
                    if page.hasNewer {
                        Button("载入更新的记录", systemImage: "chevron.up") { model.newer() }
                            .buttonStyle(.glass).disabled(model.loading)
                            .frame(maxWidth: .infinity).padding(.vertical, 8)
                    }
                    ForEach(page.days) { day in
                        header(dayTitle(day.id))
                        if gallery {
                            LazyVGrid(
                                columns: [
                                    GridItem(.adaptive(minimum: GalleryCursor.minimum, maximum: 290),
                                             spacing: GalleryCursor.spacing, alignment: .top)
                                ], spacing: 19
                            ) {
                                records(day.indices, in: page)
                            }.scrollTargetLayout()
                        } else {
                            records(day.indices, in: page)
                        }
                    }
                    if model.page.more && model.preview == nil {
                        ProgressView().controlSize(.small).frame(maxWidth: .infinity).onAppear { model.more() }.id(
                            model.page.items.count)
                    }
                }.scrollTargetLayout(isEnabled: !gallery)
                    .onGeometryChange(for: Int.self) { proxy in
                        gallery ? GalleryCursor.columns(for: proxy.size.width) : 1
                    } action: { count in
                        columns = count
                        cursor = GalleryCursor()
                    }
                    .padding(.horizontal, gallery ? 22 : 9).padding(.bottom, 18)
                    .coordinateSpace(name: "records")
                    .overlay(alignment: .topLeading) {
                        if let box = marquee {
                            Rectangle().fill(Color.accentColor.opacity(0.12)).border(Color.accentColor)
                                .frame(width: box.width, height: box.height).offset(x: box.minX, y: box.minY)
                                .allowsHitTesting(false)
                        }
                    }
                    .simultaneousGesture(boxGesture)
            }.scrollPosition(id: $top, anchor: .top)
                .onChange(of: top) { _, id in
                    if let id, model.state.top != id { model.state.top = id }
                }
                .onChange(of: model.state.chosen.isEmpty) { _, empty in
                    // The first selection makes the viewport shorter. Reveal
                    // the tapped row without moving a marquee or a restored page.
                    if unified, !empty, marquee == nil, model.scrollTo == nil,
                       let id = model.state.focus, bounds[id] != nil {
                        reader.scrollTo(id)
                    }
                }
                .onChange(of: model.scrollTo) { _, id in
                    if let id {
                        reader.scrollTo(id, anchor: id == model.state.top ? .top : nil)
                        model.scrollTo = nil
                    }
                }
                .onChange(of: gallery) { _, _ in
                    cursor = GalleryCursor()
                    if let id = model.state.focus ?? model.state.top { model.scrollTo = id }
                }
                .onChange(of: model.preview) { old, current in
                    if old != nil, current == nil, model.active != nil { focused = true }
                }
                .onAppear {
                    if let id = model.state.top {
                        reader.scrollTo(id, anchor: .top)
                    } else if let id = model.state.focus {
                        reader.scrollTo(id)
                    }
                }
                .onPreferenceChange(RecordFrames.self) { bounds = $0 }
        }
        .panelKeyboardFocus($focused)
        .onKeyPress(keys: [.space, .return, .escape]) { handle($0.key) }
        .onMoveCommand { move($0) }
        .overlay {
            if model.page.items.isEmpty && model.drafts.isEmpty && !model.loading && unified {
                LibraryEmpty(model: model)
            }
        }
    }
    private var actions: some View {
        GlassEffectContainer(spacing: 10) {
            if model.state.chosen.count > 1 {
                BatchBar(model: model).glassEffectID("actions", in: actionGlass)
            } else if !model.state.chosen.isEmpty, let item = model.active {
                HStack(spacing: 4) {
                    if let video = model.quickVideo {
                        ViewThatFits(in: .horizontal) {
                            VideoControls(playback: video.playback, compact: false).fixedSize()
                            VideoControls(playback: video.playback, compact: true).fixedSize()
                            VideoControls(playback: video.playback, compact: true, showsProgress: false).fixedSize()
                        }
                        .layoutPriority(-1)
                        .onReceive(video.playback.$issue) { issue in
                            guard let issue, model.quickVideo === video else { return }
                            model.quickVideo = nil
                            model.error = issue
                        }
                        Divider().frame(height: 16)
                    }
                    if (item.kind == .clipboard || item.kind == .note), item.imageID == nil, item.filePaths.isEmpty {
                        FollowUpStrip(input: model.workspace.input, text: item.text) { action in
                            { model.perform(action, item) }
                        }.layoutPriority(-1)
                        Divider().frame(height: 16)
                    }
                    LibraryActions(model: model, item: item)
                }
                .padding(.horizontal, 10).padding(.vertical, 6)
                .floatingGlass(radius: 24)
                .glassEffectID("actions", in: actionGlass)
            }
        }
        .padding(.horizontal, 6)
        .padding(.top, model.state.chosen.isEmpty ? 0 : 8)
        .padding(.bottom, model.state.chosen.isEmpty ? 0 : 14)
        .animation(reduceMotion ? nil : .snappy(duration: 0.19), value: min(model.state.chosen.count, 2))
    }
    private func handle(_ key: KeyEquivalent) -> KeyPress.Result {
        guard key == .escape || model.active != nil else { return .ignored }
        // Defer publishing changes until SwiftUI finishes its focus update.
        Task { @MainActor [section = model.section, focus = model.state.focus] in
            guard model.section == section, model.preview == nil, model.state.focus == focus else { return }
            if key == .escape {
                cursor = GalleryCursor()
                model.select(nil)
            } else if let item = model.active {
                if key == .return && section == .clipboard { model.select(item.id) }
                else { model.open(item) }
            }
        }
        return .handled
    }
    private func move(_ direction: MoveCommandDirection) {
        let id: UUID
        if gallery, direction == .up || direction == .down, let current = model.state.focus {
            id = cursor.vertical(from: current, down: direction == .down, columns: columns, page: model.page)
            guard current != id else { return }
        } else {
            cursor = GalleryCursor()
            let ids = model.drafts.map(\.id) + model.page.items.map(\.id)
            guard !ids.isEmpty else { return }
            let delta = (direction == .left || direction == .up) ? -1 : 1
            let index = ids.firstIndex(where: { $0 == model.state.focus }) ?? -1
            id = ids[max(0, min(ids.count - 1, index + delta))]
            guard id != model.state.focus else { return }
        }
        model.pick(id, modifiers: NSEvent.modifierFlags)
        model.scrollTo = id
    }
    private func header(_ title: String) -> some View {
        Text(title).font(gallery ? .title3.weight(.semibold) : .subheadline.weight(.medium)).foregroundStyle(
            gallery ? .primary : .secondary
        )
        .padding(.top, gallery ? 10 : 13).padding(.bottom, gallery ? 0 : 3).padding(.leading, gallery ? 0 : 8)
    }
    private func dayTitle(_ date: Date) -> String {
        if calendar.isDateInToday(date) { return "今天" }
        if calendar.isDateInYesterday(date) { return "昨天" }
        return date.formatted(
            .dateTime.year().month(.wide).day().weekday(.wide).locale(Locale(identifier: "zh_CN")))
    }
    private func records(_ indices: [Int], in page: LibraryPage) -> some View {
        let items = page.items
        return ForEach(indices.lazy.map { items[$0] }) { row in
            LibraryTile(
                item: row, copy: model.event(row), gallery: gallery, compact: columns == 1,
                selected: model.state.chosen.contains(row.id),
                offline: model.page.missing[row.id] != nil, conversation: model.section == .conversations,
                playback: model.quickVideo?.item.id == row.id ? model.quickVideo?.playback : nil,
                play: unified && row.isVideo ? { model.playVideo(row) } : nil
            )
            .background(
                GeometryReader { geo in
                    Color.clear.preference(
                        key: RecordFrames.self, value: [row.id: geo.frame(in: .named("records"))])
                }
            )
            .contentShape(Rectangle())
            // Never make selection wait for the double-click recognizer to fail.
            .onTapGesture {
                focused = true
                cursor = GalleryCursor()
                model.pick(row.id, modifiers: NSEvent.modifierFlags)
            }
            .simultaneousGesture(TapGesture(count: 2).onEnded {
                if model.quickVideo?.item.id != row.id { model.open(row) }
            })
            .contextMenu {
                Button("打开") { model.open(row) }
                Button("显示详情") {
                    model.select(row.id)
                    model.showInfo = true
                }
                Button(row.favorite ? "取消收藏" : "收藏") { model.mutate(row.id) { $0.favorite.toggle() } }
                if row.imageID != nil || row.isVideo {
                    Button("贴到屏幕") { model.perform(.pin, row) }
                }
                if row.imageID != nil {
                    Button("取色") { model.imageAction(row, .sample) }
                    Button("编辑标注") { model.imageAction(row, .edit) }
                }
                if row.kind != .recording && row.kind != .conversation {
                    Button("复制") { model.perform(.copy, row) }
                }
                Divider()
                Button("删除…", role: .destructive) {
                    model.requestDelete(model.state.chosen.contains(row.id) ? model.selected : [row])
                }
            }.id(row.id)
        }
    }
    private var boxGesture: some Gesture {
        DragGesture(minimumDistance: 5, coordinateSpace: .named("records"))
            .onChanged { event in
                if marquee == nil { starting = NSEvent.modifierFlags.contains(.command) ? model.state.chosen : [] }
                let box = CGRect(
                    x: min(event.startLocation.x, event.location.x),
                    y: min(event.startLocation.y, event.location.y), width: abs(event.translation.width),
                    height: abs(event.translation.height))
                marquee = box
                let hits = Set(bounds.filter { box.intersects($0.value) }.keys)
                model.selectBox(starting.union(hits))
            }.onEnded { _ in
                marquee = nil
                starting = []
                cursor = GalleryCursor()
                focused = true
            }
    }
}

private struct RecordFrames: PreferenceKey {
    static let defaultValue: [UUID: CGRect] = [:]
    static func reduce(value: inout [UUID: CGRect], nextValue: () -> [UUID: CGRect]) {
        value.merge(nextValue(), uniquingKeysWith: { _, b in b })
    }
}

enum GalleryContent {
    // Never use a file clipboard's plain-text fallback: it can contain an
    // absolute path, or only the first of several copied files.
    static func filenames(_ item: LibraryItem) -> [String] {
        item.filePaths.prefix(3).map { URL(fileURLWithPath: $0).lastPathComponent }
    }

    static func preview(_ item: LibraryItem) -> String {
        if !item.filePaths.isEmpty { return filenames(item).joined(separator: "、") }
        if item.kind == .recording || item.imageID != nil { return item.caption }
        return String((item.text.isEmpty ? item.caption : item.text).prefix(360))
    }

    static func usesDarkInk(_ color: NSColor) -> Bool {
        func linear(_ component: CGFloat) -> CGFloat {
            component <= 0.04045 ? component / 12.92 : pow((component + 0.055) / 1.055, 2.4)
        }
        let luminance = 0.2126 * linear(color.redComponent) + 0.7152 * linear(color.greenComponent)
            + 0.0722 * linear(color.blueComponent)
        return (luminance + 0.05) / 0.05 > 1.05 / (luminance + 0.05)
    }
}

private struct LibraryTile: View {
    let item: LibraryItem
    let copy: UsageEvent?
    let gallery: Bool
    let compact: Bool
    let selected: Bool
    let offline: Bool
    let conversation: Bool
    let playback: VideoPlayback?
    let play: (() -> Void)?
    private var subtitle: String? {
        if item.kind == .clipboard { return item.sourceApp(for: copy) }
        return gallery ? item.caption : item.source
    }
    @State private var hovering = false
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Group {
            if gallery {
                VStack(alignment: .leading, spacing: 8) {
                    ZStack {
                        Rectangle().fill(.background)
                        if let playback {
                            InlineVideo(playback: playback)
                        } else if let bytes = item.thumbnail {
                            LibraryThumbnail(bytes: bytes, maxPixels: 580, gallery: true)
                                .overlay(alignment: .bottomTrailing) {
                                    if item.kind == .clipboard, let size = item.searchTerms.first, item.imageID != nil {
                                        Text(verbatim: String(size.prefix(28)))
                                            .font(.caption2.monospacedDigit().weight(.medium)).lineLimit(1)
                                            .foregroundStyle(.white).padding(.horizontal, 7).padding(.vertical, 3)
                                            .background(.black.opacity(0.66), in: Capsule()).padding(7)
                                    }
                                }
                        } else if play != nil {
                            Image(systemName: "film").font(.system(size: 56, weight: .thin)).foregroundStyle(.quaternary)
                        } else if item.filePaths.isEmpty, let color = ContentSuggestion.hexColor(item.text) {
                            Color(nsColor: color)
                            Text(verbatim: item.text).font(.system(size: 17, weight: .medium, design: .monospaced))
                                .foregroundStyle(GalleryContent.usesDarkInk(color) ? .black : .white)
                        } else {
                            excerpt
                        }
                        if playback == nil, let play {
                            Button(action: play) { VideoPlaySymbol() }
                                .buttonStyle(.plain).help("快速播放").accessibilityLabel("快速播放")
                        }
                    }
                    .frame(height: compact ? 122 : 142).clipShape(.rect(cornerRadius: 14))
                    .overlay { RoundedRectangle(cornerRadius: 14).strokeBorder(.primary.opacity(0.09)) }
                    .overlay {
                        RoundedRectangle(cornerRadius: 17).inset(by: -3)
                            .strokeBorder(selected ? Color.accentColor : .clear, lineWidth: 2)
                    }
                    .background {
                        RoundedRectangle(cornerRadius: 14).fill(.background)
                            .shadow(color: .black.opacity(hovering ? 0.13 : 0.07),
                                    radius: hovering ? 7 : 3, y: 2)
                    }
                    VStack(alignment: .leading, spacing: 3) {
                        if play != nil, let file = item.videoFile {
                            Text(verbatim: file.lastPathComponent)
                                .font(.callout.weight(.medium)).lineLimit(1).truncationMode(.middle)
                                .help(file.lastPathComponent)
                        }
                        meta
                    }.padding(.horizontal, 2)
                }
            } else {
                VStack(spacing: 8) {
                    HStack(spacing: 10) {
                        if let play, playback == nil {
                            Button(action: play) {
                                if item.thumbnail != nil {
                                    RecordGlyph(item: item, side: 34).overlay { VideoPlaySymbol() }
                                } else {
                                    Image(systemName: "play.circle").font(.title).frame(width: 34, height: 34)
                                }
                            }.buttonStyle(.plain).help("快速播放").accessibilityLabel("快速播放")
                        } else {
                            RecordGlyph(item: item, side: 34)
                        }
                        VStack(alignment: .leading, spacing: 5) {
                            Text(verbatim: item.kind == .clipboard ? item.historyExcerpt : String(item.caption.prefix(180)))
                                .lineLimit(2).font(item.isCodeExcerpt ? .system(.callout, design: .monospaced) : .body)
                            meta
                        }
                    }
                    if let playback {
                        InlineVideo(playback: playback).frame(height: 216).clipShape(.rect(cornerRadius: 8))
                    }
                }.padding(10).background(
                    selected ? Color.accentColor.opacity(0.16) : .primary.opacity(hovering ? 0.05 : 0),
                    in: .rect(cornerRadius: 10))
            }
        }
        .contentShape(Rectangle())
        .accessibilityElement(children: play == nil ? .combine : .contain)
        .accessibilityAddTraits(selected ? [.isButton, .isSelected] : .isButton)
        .onHover { hovering = $0 }
        .animation(reduceMotion ? nil : .easeOut(duration: 0.14), value: hovering)
    }

    private var excerpt: some View {
        let value = GalleryContent.preview(item)
        let link = item.kind == .clipboard && item.text.utf8.count <= 8192 ? SafeLink.url(item.text) : nil
        let isCode = link == nil && item.isCodeExcerpt
        return VStack(alignment: .leading, spacing: compact ? 6 : 9) {
            if !item.filePaths.isEmpty {
                Label("\(item.filePaths.count) 个文件", systemImage: "doc.on.doc")
                    .font(.callout.weight(.medium)).foregroundStyle(.secondary)
                ForEach(Array(GalleryContent.filenames(item).enumerated()), id: \.offset) { _, name in
                    Text(verbatim: name).lineLimit(1).truncationMode(.middle)
                }
            } else if let host = link?.host {
                Label(host, systemImage: "link").font(.callout.weight(.medium))
                    .foregroundStyle(Color.accentColor).lineLimit(1).truncationMode(.middle)
                Text(verbatim: value).lineSpacing(3).lineLimit(4)
            } else {
                let symbol = isCode ? "chevron.left.forwardslash.chevron.right"
                    : (item.kind == .clipboard ? "text.alignleft" : item.symbol)
                Image(systemName: symbol).font(.system(size: 15, weight: .medium))
                    .foregroundStyle(item.kind == .note ? Color.orange : .secondary)
                if item.kind == .note {
                    let lines = value.split(maxSplits: 1, omittingEmptySubsequences: false, whereSeparator: \.isNewline)
                    if let title = lines.first, !title.isEmpty {
                        Text(verbatim: String(title)).font(.headline).lineLimit(2)
                    }
                    if lines.count > 1 {
                        Text(verbatim: String(lines[1])).font(.callout)
                            .foregroundStyle(.secondary).lineSpacing(2).lineLimit(3)
                    }
                } else {
                    Text(verbatim: value).font(isCode ? .system(.callout, design: .monospaced) : .body)
                        .lineSpacing(3).lineLimit(5)
                }
            }
            Spacer(minLength: 0)
        }.padding(compact ? 12 : 15).frame(maxWidth: .infinity, alignment: .leading)
    }
    private var meta: some View {
        HStack(spacing: 5) {
            if offline { Image(systemName: "externaldrive.badge.exclamationmark").help("原件离线") }
            if let subtitle, !subtitle.isEmpty {
                Text(verbatim: String(subtitle.prefix(54))).lineLimit(1).truncationMode(.middle)
            }
            if item.favorite { Image(systemName: "star.fill").foregroundStyle(.orange) }
            Spacer(minLength: 0)
            Text(conversation ? item.lastUsed : item.created, style: .time).monospacedDigit().fixedSize()
        }.font(gallery ? .callout : .caption).foregroundStyle(.secondary)
    }
}

extension FrozenBatch {
    static func checked(items: [LibraryItem], chosen: Set<UUID>, unsaved: Set<UUID>, mode: BatchMode) throws -> FrozenBatch {
        guard chosen.isDisjoint(with: unsaved) else {
            throw LibraryError.conflict("所选笔记尚未保存，草稿已保留。请先保存再批量处理。")
        }
        guard !chosen.isEmpty, Set(items.map(\.id)) == chosen else {
            throw LibraryError.conflict("所选记录已变化，请重新选择。")
        }
        return FrozenBatch(items: items, mode: mode)
    }
}

struct BatchBar: View {
    @ObservedObject var model: LibraryModel
    var body: some View {
        HStack(spacing: 6) {
            ViewThatFits(in: .horizontal) {
                Text("已选 \(model.state.chosen.count) 项").fixedSize()
                Text("\(model.state.chosen.count) 项").fixedSize()
                Text("\(model.state.chosen.count)").fixedSize()
            }.font(.callout.weight(.medium)).monospacedDigit()
                .accessibilityLabel("已选 \(model.state.chosen.count) 项")
            Menu("批量操作") {
                ForEach(BatchMode.allCases, id: \.self) { mode in
                    Button(mode.rawValue) {
                        let chosen = model.state.chosen
                        for id in chosen where model.draftNotes[id] != nil { model.flush(id) }
                        do {
                            model.batch = try FrozenBatch.checked(
                                items: model.batchItems(), chosen: chosen,
                                unsaved: Set(model.draftNotes.keys), mode: mode)
                        } catch {
                            if model.error == nil { model.error = error.localizedDescription }
                        }
                    }
                }
            }.menuStyle(.borderlessButton).fixedSize()
            Divider().frame(height: 16)
            Button {
                model.requestDelete(model.selected)
            } label: {
                Image(systemName: "trash").frame(width: 28, height: 30).contentShape(Rectangle())
            }.help("删除所选项").accessibilityLabel("删除所选项")
            Button {
                model.select(model.state.focus)
            } label: {
                Image(systemName: "xmark.circle").frame(width: 28, height: 30).contentShape(Rectangle())
            }.help("结束多选").accessibilityLabel("结束多选")
        }.buttonStyle(.plain).padding(.leading, 14).padding(.trailing, 8).padding(.vertical, 6).floatingGlass(radius: 22)
    }
}
