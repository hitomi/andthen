import AppKit
import SwiftUI

extension LibraryModel {
    var hasListRows: Bool { !page.items.isEmpty || !drafts.isEmpty }

    var selectionHint: String? {
        guard !loading, state.chosen.isEmpty, !page.items.isEmpty else { return nil }
        switch section {
        case .notes: return String(localized: "选择一条笔记")
        case .clipboard: return String(localized: "选择一条剪贴板记录")
        case .recordings: return String(localized: "选择一段录屏")
        default: return nil
        }
    }
}

struct LibraryRoot: View {
    @ObservedObject var model: LibraryModel
    @ObservedObject var ai: AIController
    @State private var columns = NavigationSplitViewVisibility.all
    @State private var filters = false
    @FocusState private var searching: Bool
    private var w: Workspace { model.workspace }
    private var codeCandidate: LibraryPictureRequest? {
        guard model.state.chosen.count == 1, let item = model.active, item.imageID != nil,
              model.page.missing[item.id] == nil else { return nil }
        return LibraryPictureRequest(item)
    }

    var body: some View {
        let candidate = codeCandidate
        NavigationSplitView(columnVisibility: $columns) {
            List(
                selection: Binding<LibrarySection?>(
                    get: { model.section },
                    set: { if let value = $0, value != model.section { model.navigate(value) } })
            ) {
                ForEach(LibrarySection.allCases.prefix(3), id: \.self) { section in
                    Label(section.label, systemImage: section.icon).tag(section)
                }
                Section("内容") {
                    ForEach(LibrarySection.allCases.dropFirst(3).filter(\.browsesRecords), id: \.self) { section in
                        Label(section.label, systemImage: section.icon).tag(section)
                    }
                }
                Section {
                    ForEach([LibrarySection.followUps, .storage], id: \.self) { section in
                        Label(section.label, systemImage: section.icon).tag(section)
                    }
                }
            }.listStyle(.sidebar).controlSize(.large)
                .safeAreaInset(edge: .bottom) {
                    HStack {
                        Button {
                            w.openSettings()
                        } label: {
                            Label("设置", systemImage: "gearshape")
                        }
                        Spacer()
                        ToolbarMenu(String(localized: "更多工具"), symbol: "ellipsis.circle") {
                            Button("导入图片…") { model.importImages() }
                            Button("新建笔记") { model.newNote() }
                            Button("新建对话") { model.navigate(.conversations, id: ai.newDraft()) }
                            Button("管理贴窗") { w.pins.manage() }
                            Divider()
                            Menu("清空一类历史") {
                                ForEach(ItemKind.allCases, id: \.self) { kind in
                                    Button(
                                        kind == .capture ? String(localized: "图片（仅截图）…")
                                            : LibrarySection.category(LibraryItem(kind: kind)).label + "…"
                                    ) { model.requestClear(kind) }
                                }
                            }
                        }
                    }.padding(.horizontal, 16).padding(.vertical, 13).buttonStyle(.plain)
                        .foregroundStyle(Color(nsColor: .labelColor))
                }.navigationSplitViewColumnWidth(min: 146, ideal: 178, max: 260)
        } detail: {
            Group {
                if model.section == .followUps {
                    FollowUpLibrary(editor: w.followUpEditor, keys: w.keys)
                } else if model.section == .storage {
                    StorageManagementView(
                        store: w.store, activity: model.storageActivity, onChange: model.volumesChanged, onRestore: model.restored,
                        beforeBackup: { try w.pins.flushSafely() })
                } else {
                    content
                        .overlay(alignment: .top) {
                            if model.section == .recordings {
                                RecordingWarningBar(recorder: w.recorder)
                                    .frame(maxWidth: 510).padding(12)
                            }
                        }
                        .overlay(alignment: .bottom) {
                            if let draft = model.detachedNoteDraft {
                                VStack(alignment: .leading, spacing: 6) {
                                    Label("有一份笔记草稿未保存", systemImage: "exclamationmark.triangle")
                                    Text(draft.text.prefix(100)).lineLimit(2).foregroundStyle(.secondary)
                                    HStack {
                                        Button("复制草稿") { model.copyText(draft.text) }
                                        Button("另存为新笔记") { model.saveNoteCopy(draft.id) }
                                    }.controlSize(.small)
                                }
                                .padding(12).frame(maxWidth: 420)
                                .feedbackSurface().padding(12)
                            }
                        }
                        .onChange(of: model.state.filter) { _, _ in model.filterChanged() }
                        .id(model.section)
                        .dropDestination(for: URL.self) { urls, _ in
                            guard urls.allSatisfy(\.isFileURL) else { return false }
                            model.importImages(urls)
                            return true
                        }
                }
            }
            .navigationTitle(model.section.label)
            .toolbar { tools }
        }
        .onChange(of: ai.drafts.map(\.id)) { _, _ in if model.section == .conversations { model.reload() } }
        .onReceive(NSWorkspace.shared.notificationCenter.publisher(for: NSWorkspace.didMountNotification)) { _ in
            model.volumesChanged()
        }
        .onReceive(NSWorkspace.shared.notificationCenter.publisher(for: NSWorkspace.didUnmountNotification)) { _ in
            model.volumesChanged()
        }
        .sheet(item: $model.batch) { batch in LibraryBatch(workspace: w, items: batch.items, mode: batch.mode) }
        .sheet(item: $model.removal) { request in RemovalView(model: model, request: request) }
        .alert("操作未完成", isPresented: Binding(get: { model.error != nil }, set: { if !$0 { model.error = nil } })) {
            Button("好", role: .cancel) {}
        } message: {
            Text(model.error ?? "")
        }
        .task(id: candidate, priority: .utility) {
            await model.qrHint.inspect(candidate, in: model.store, reader: w.catalog.reader)
        }
        .onDisappear { model.flush() }
    }
    @ViewBuilder private var content: some View {
        GeometryReader { geo in
            let narrow = geo.size.width < 610
            let inspectorOverlay = narrow || (!model.section.gallery && geo.size.width < 880)
            ZStack(alignment: .leading) {
                HSplitView {
                    if model.section.gallery {
                        LibraryBrowser(model: model, gallery: !model.state.compact)
                            .frame(minWidth: 240, maxWidth: .infinity, maxHeight: .infinity)
                    } else {
                        HStack(spacing: 0) {
                            if !model.hideList && !narrow && model.hasListRows {
                                RecordColumn(
                                    model: model,
                                    available: geo.size.width - (model.showInfo && !inspectorOverlay ? 345 : 0))
                            }
                            detail.frame(minWidth: 304, maxWidth: .infinity, maxHeight: .infinity)
                        }.frame(minWidth: 304, maxWidth: .infinity, maxHeight: .infinity)
                    }
                    if model.showInfo, let active = model.active, !inspectorOverlay, model.state.chosen.count == 1
                    {
                        LibraryInspector(model: model, item: active).id(active.id).frame(
                            minWidth: 220, idealWidth: 258, maxWidth: 345)
                    }
                }
                if inspectorOverlay && model.showInfo, model.state.chosen.count == 1, let active = model.active {
                    Color.black.opacity(0.08).onTapGesture { model.showInfo = false }
                    HStack {
                        Spacer()
                        LibraryInspector(model: model, item: active).id(active.id).frame(width: 262)
                            .floatingGlass(radius: 22, interactive: false).padding(10)
                    }
                }
                if narrow && !model.section.gallery && !model.hideList && model.hasListRows {
                    Color.black.opacity(0.08).onTapGesture { model.hideList = true }
                    LibraryBrowser(model: model, gallery: false).frame(width: 242)
                        .floatingGlass(radius: 22, interactive: false).padding(10)
                        .onChange(of: model.state.focus) { _, _ in
                            if model.active != nil || model.draft != nil { model.hideList = true }
                        }
                }
                if model.preview != nil { LibraryPreview(model: model) }
            }
            .onChange(of: narrow, initial: true) { _, small in
                model.hideList = small && (model.state.focus != nil || !model.hasListRows)
            }
            .onChange(of: model.hasListRows) { _, hasRows in
                if narrow && !hasRows { model.hideList = true }
            }
        }
    }
    @ViewBuilder private var detail: some View {
        if model.state.chosen.count > 1 {
            BatchBar(model: model).padding()
        } else if model.noMatchingConversations {
            LibraryEmpty(model: model)
        } else if model.section == .conversations {
            AIChatView(controller: ai, item: model.active, draftID: model.draft, volumeGeneration: model.volumeGeneration)
        } else if let item = model.active {
            if item.kind == .recording {
                RecordingDetail(model: model, item: item).id(item.id)
            } else {
                LibraryDetail(model: model, item: item).id(item.id)
            }
        } else if model.loading {
            ProgressView().controlSize(.small)
        } else if let hint = model.selectionHint {
            ContentUnavailableView(hint, systemImage: model.section.icon)
        } else {
            LibraryEmpty(model: model)
        }
    }
    @ToolbarContentBuilder private var tools: some ToolbarContent {
        if model.section == .followUps {
            ToolbarItem {
                Menu {
                    Button("AI 模板", systemImage: "sparkles") { w.followUpEditor.create(.ai(AITemplate())) }
                    Button("本地脚本", systemImage: "terminal") { w.followUpEditor.create(.script(UserScript())) }
                } label: {
                    Label("新建后续操作", systemImage: "plus")
                }.help("新建后续操作")
            }
        } else if model.section.browsesRecords {
            ToolbarItemGroup(placement: .automatic) {
                if model.section.gallery {
                    Picker("显示方式", selection: $model.state.compact) {
                        Image(systemName: "square.grid.2x2").tag(false)
                        Image(systemName: "list.bullet").tag(true)
                    }.labelsHidden().pickerStyle(.segmented).fixedSize().help("画廊或列表")
                } else {
                    Button {
                        model.hideList.toggle()
                    } label: {
                        Label("记录列表", systemImage: "list.bullet")
                    }.help("显示或隐藏记录列表")
                        .disabled(!model.hasListRows)
                }
                if model.section == .notes {
                    Button {
                        model.newNote()
                    } label: {
                        Label("新建笔记", systemImage: "square.and.pencil")
                    }
                } else if model.section == .conversations {
                    Button {
                        model.navigate(.conversations, id: ai.newDraft())
                    } label: {
                        Label("新建对话", systemImage: "square.and.pencil")
                    }
                } else if model.section == .recordings {
                    RecordingAction(recorder: w.recorder) { w.fire(GlobalAction.record.rawValue) }
                } else if model.section == .images || model.section == .all {
                    Button {
                        model.importImages()
                    } label: {
                        Label("导入图片", systemImage: "square.and.arrow.down")
                    }
                }
                Button {
                    filters.toggle()
                } label: {
                    Label(
                        "筛选",
                        systemImage: model.state.filter.restricted
                            ? "line.3.horizontal.decrease.circle.fill" : "line.3.horizontal.decrease.circle")
                }
                .popover(isPresented: $filters) { LibraryFilters(model: model) }
                Button(action: model.toggleInspector) {
                    Label(model.showInfo && model.preview == nil ? "隐藏详情" : "显示详情", systemImage: "sidebar.right")
                }.disabled(model.active == nil || model.state.chosen.count != 1)
            }
            ToolbarItem(placement: .automatic) {
                HStack(spacing: 5) {
                    if model.loading {
                        ProgressView().controlSize(.mini)
                    } else {
                        Image(systemName: "magnifyingglass").foregroundStyle(.secondary)
                    }
                    TextField("搜索\(model.section.label)", text: $model.state.filter.query)
                        .focused($searching).textFieldStyle(.plain)
                    if !model.state.filter.query.isEmpty {
                        Button {
                            model.state.filter.query = ""
                        } label: {
                            Image(systemName: "xmark.circle.fill").foregroundStyle(.secondary)
                        }.buttonStyle(.plain)
                    }
                }.padding(.horizontal, 7).frame(minWidth: 98, idealWidth: 188, maxWidth: 230, minHeight: 26)
                    .background { Button("") { searching = true }.keyboardShortcut("f").hidden() }
            }
        }
    }
}

struct LibraryFilters: View {
    @ObservedObject var model: LibraryModel
    var body: some View {
        let fields = model.state.filter.fields(in: model.section)
        Form {
            if model.section.gallery {
                Picker("类型", selection: $model.state.filter.kind) {
                    Text("全部").tag(ItemKind?.none)
                    Text("截图").tag(ItemKind?.some(.capture))
                    Text("剪贴板").tag(ItemKind?.some(.clipboard))
                    if model.section != .images {
                        Text("笔记").tag(ItemKind?.some(.note))
                        Text("录屏").tag(ItemKind?.some(.recording))
                        Text("对话").tag(ItemKind?.some(.conversation))
                    }
                }
            }
            if fields.source {
                TextField(fields.kind == .conversation ? "入口" : "来源应用", text: $model.state.filter.source)
            }
            if model.section == .conversations {
                Picker("调用状态", selection: $model.state.filter.status) {
                    Text("全部").tag(nil as AITurn.Status?)
                    ForEach(AITurn.Status.allCases, id: \.self) { status in
                        Text(status.label).tag(Optional(status))
                    }
                }
            }
            if fields.tags {
                TextField("标签", text: $model.state.filter.tag)
            }
            if fields.imageAvailability {
                Picker("图片", selection: $model.state.filter.online) {
                    Text("不限").tag(0)
                    Text("在线").tag(1)
                    Text("离线").tag(2)
                }
            }
            Toggle("仅收藏", isOn: $model.state.filter.starred)
            Toggle("限定日期", isOn: $model.state.filter.byDate)
            if model.state.filter.byDate {
                DatePicker("从", selection: $model.state.filter.start, displayedComponents: .date)
                DatePicker(
                    "至", selection: $model.state.filter.end, in: model.state.filter.start...,
                    displayedComponents: .date
                )
                .onChange(of: model.state.filter.start) { _, v in
                    if model.state.filter.end < v { model.state.filter.end = v }
                }
                if fields.includesClipboard {
                    Text("剪贴板按同一次复制的日期和来源筛选。").font(.caption).foregroundStyle(.secondary)
                }
            }
            Button("重置筛选") { model.state.filter = LibraryFilter(query: model.state.filter.query) }
        }.padding(18).frame(width: 286)
    }
}
enum ClipboardEmptyState {
    case denied, paused, recording

    init(denied: Bool, recording: Bool) {
        self = denied ? .denied : (recording ? .recording : .paused)
    }

    var message: String {
        switch self {
        case .denied: String(localized: "请先允许 AndThen 读取剪贴板。")
        case .paused: String(localized: "在「设置 → 通用」开启自动记录后，复制的内容会保存在这里。")
        case .recording: String(localized: "自动记录已开启。试着复制一段文字或一张图片。")
        }
    }

    var settingsTab: SettingsTab? { self == .paused ? .general : nil }
}

private struct EmptyClipboard: View {
    let workspace: Workspace
    @ObservedObject var prefs: Preferences
    @State private var denied = false

    var body: some View {
        let state = ClipboardEmptyState(denied: denied, recording: prefs.record)
        ContentUnavailableView {
            Label("还没有剪贴板记录", systemImage: LibrarySection.clipboard.icon)
        } description: {
            Text(state.message)
        } actions: {
            if state == .denied {
                Button("检查访问权限") { workspace.openPermissions(.paste) }
            } else if let tab = state.settingsTab {
                Button("打开通用设置") { workspace.openSettings(tab) }
            }
        }
        .onAppear { denied = workspace.clipboard.readDenied }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            denied = workspace.clipboard.readDenied
        }
        .onReceive(workspace.permissions.$state.dropFirst()) { statuses in
            if let access = statuses[.paste] { denied = access == .denied }
        }
    }
}

struct LibraryEmpty: View {
    @ObservedObject var model: LibraryModel
    var body: some View {
        let filtered = model.state.filter.restricted || !model.state.filter.query.isEmpty
        if !filtered && model.section == .clipboard {
            EmptyClipboard(workspace: model.workspace, prefs: model.workspace.prefs)
        } else {
            placeholder(filtered: filtered)
        }
    }
    private func placeholder(filtered: Bool) -> some View {
        let noMatches = model.section == .conversations ? String(localized: "没有匹配的对话") : String(localized: "没有匹配的记录")
        return ContentUnavailableView {
            Label(filtered ? noMatches : String(localized: "还没有内容"), systemImage: filtered ? "magnifyingglass" : model.section.icon)
        } actions: {
            if filtered {
                Button("清除搜索和筛选") { model.state.filter = LibraryFilter() }
            } else if model.section == .notes {
                Button("新建笔记") { model.newNote() }
            } else if model.section == .recordings {
                RecordingAction(recorder: model.workspace.recorder) {
                    model.workspace.fire(GlobalAction.record.rawValue)
                }
            } else if model.section != .favorites {
                Button("截图") { model.workspace.fire(GlobalAction.capture.rawValue) }
                Button("导入图片…") { model.importImages() }
            }
        }
    }
}

private struct RecordingAction: View {
    @ObservedObject var recorder: RecordingController
    let start: () -> Void
    var body: some View {
        if recorder.isSaving {
            ProgressView().controlSize(.small).accessibilityLabel("正在保存录屏")
        } else if recorder.isRecording {
            Button("停止录制", systemImage: "stop.circle.fill", action: recorder.stopAction)
                .tint(.red).help("停止录制并保存视频")
        } else {
            Button("开始录屏", systemImage: "record.circle", action: start).help("选择范围和声音")
        }
    }
}

/// The browser width is common to Notes, Clipboard and Conversations.
private struct RecordColumn: View {
    @ObservedObject var model: LibraryModel
    let available: CGFloat
    @AppStorage("AndThen.listWidth") private var preferred = 258.0
    @GestureState private var motion: CGFloat = 0
    private var maximum: CGFloat { min(425, max(185, available - 310)) }
    private var width: CGFloat { min(maximum, max(185, preferred)) }
    var body: some View {
        LibraryBrowser(model: model, gallery: false)
            .frame(width: min(maximum, max(185, width + motion)))
            .frame(maxHeight: .infinity)
            .overlay(alignment: .trailing) {
                Divider().overlay {
                    Color.clear.frame(width: 8).contentShape(Rectangle())
                        .onHover { inside in if inside { NSCursor.resizeLeftRight.push() } else { NSCursor.pop() }
                        }
                        .onTapGesture(count: 2) { preferred = 258 }
                        .gesture(
                            DragGesture(minimumDistance: 2, coordinateSpace: .global)
                                .updating($motion) { value, offset, _ in offset = value.translation.width }
                                .onEnded { preferred = min(maximum, max(185, width + $0.translation.width)) }
                        )
                        .accessibilityLabel("调整记录列表宽度")
                        .accessibilityAdjustableAction { direction in
                            preferred = min(maximum, max(185, width + (direction == .increment ? 15 : -15)))
                        }
                }
            }
    }
}
