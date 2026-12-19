import SwiftUI

struct FollowUpLibrary: View {
    @ObservedObject var editor: FollowUpEditor
    @ObservedObject var catalog: FollowUpCatalog
    @ObservedObject var keys: ShortcutRegistry
    @State private var requestedID: String?
    @State private var deleting: FollowUpAction?

    init(editor: FollowUpEditor, keys: ShortcutRegistry) {
        self.editor = editor
        catalog = editor.catalog
        self.keys = keys
    }

    var body: some View {
        GeometryReader { geometry in
            let limit = max(152, min(278, geometry.size.width * 0.32, geometry.size.width - 300))
            HSplitView {
                VStack(spacing: 0) {
                    actions
                    Divider()
                    controls
                }
                .frame(minWidth: min(174, limit), idealWidth: min(225, limit), maxWidth: limit)
                detail.frame(minWidth: 270, maxWidth: .infinity, maxHeight: .infinity)
            }
        }
        .onChange(of: catalog.list.all, initial: true) { editor.reconcile() }
        .alert("删除「\(deleting?.displayName ?? "")」？", isPresented: Binding(
            get: { deleting != nil }, set: { if !$0 { deleting = nil } }
        ), presenting: deleting) { item in
            Button("取消", role: .cancel) {}
            Button("删除", role: .destructive) { editor.remove(item) }
        } message: { _ in
            Text("将同时移除相应的工具栏入口和快捷键。已有 AI 对话会保留。")
        }
    }

    private var actions: some View {
        ScrollViewReader { proxy in
            List(selection: Binding<String?>(
                get: { editor.current?.id },
                set: { requestedID = $0 }
            )) {
                if let current = editor.current, editor.saved == nil {
                    Section("草稿") { row(current, draft: true) }
                }
                Section("工具栏") {
                    ForEach(catalog.list.toolbar) { item in row(item) }
                    if catalog.list.toolbar.isEmpty {
                        Text("用图钉添加操作").font(.callout).foregroundStyle(.secondary)
                    }
                }
                if !catalog.list.other.isEmpty {
                    Section("其他操作") {
                        ForEach(catalog.list.other) { item in row(item) }
                    }
                }
            }
            .listStyle(.inset)
            .accessibilityLabel("后续操作")
            .onChange(of: requestedID) {
                guard let requestedID else { return }
                self.requestedID = nil
                if let item = catalog.list.all.first(where: { $0.id == requestedID }) {
                    editor.select(item)
                }
            }
            .onChange(of: editor.current?.id, initial: true) { _, id in
                if let id { proxy.scrollTo(id) }
            }
            .onChange(of: catalog.list.all.map(\.id)) {
                if let id = editor.current?.id { proxy.scrollTo(id) }
            }
        }
    }

    private func subtitle(_ item: FollowUpAction) -> String {
        switch item {
        case .ai(let template):
            let count = template.inputs(language: nil).count
            return count > 0 ? String(localized: "AI · \(count) 个参数") : "AI · " + template.inputSummary
        case .script(let script):
            guard script.enabled else { return String(localized: "本地脚本 · 已停用") }
            let count = script.parameters?.count ?? 0
            return count > 0 ? String(localized: "脚本 · \(count) 个参数") : String(localized: "本地脚本")
        }
    }

    private func row(_ item: FollowUpAction, draft: Bool = false) -> some View {
        HStack(spacing: 9) {
            Image(systemName: item.symbol).font(.system(size: 15, weight: .medium))
                .foregroundStyle(item.enabled ? Color.accentColor : Color.secondary)
                .frame(width: 20)
            VStack(alignment: .leading, spacing: 2) {
                Text(verbatim: item.displayName.isEmpty ? String(localized: "未命名") : item.displayName).fontWeight(.medium)
                Text(subtitle(item))
                    .font(.caption).foregroundStyle(.secondary)
            }.lineLimit(1).truncationMode(.middle)
            Spacer(minLength: 0)
            if !draft, let shortcut = keys.bindings[item.id] {
                Text(shortcut.description).font(.caption).foregroundStyle(.secondary).lineLimit(1)
            }
        }
        .padding(.vertical, 5).contentShape(Rectangle())
        .listRowSeparator(.hidden)
        .tag(item.id)
        .help(item.displayName)
        .contextMenu {
            if !draft {
                pin(item)
                if case .ai(let template) = item {
                    Divider()
                    ForEach([-1, 1], id: \.self) { step in
                        Button(step < 0 ? "在 AI 列表中上移" : "在 AI 列表中下移") {
                            editor.moveTemplate(template, by: step)
                        }.disabled(!editor.canMoveTemplate(template, by: step))
                    }
                }
            }
        }
    }

    private func pin(_ item: FollowUpAction) -> some View {
        let pinned = catalog.list.toolbar.contains(item)
        let label = pinned ? String(localized: "从工具栏移除") : String(localized: "固定到工具栏")
        return Button(label, systemImage: pinned ? "pin.fill" : "pin") {
            catalog.setPinned(item, !pinned)
        }.help(label).disabled(!item.enabled && !pinned)
    }

    private var controls: some View {
        let item = editor.saved
        let index = item.flatMap { catalog.list.toolbar.firstIndex(of: $0) }
        return HStack(spacing: 10) {
            if let item { pin(item) }
            Button("上移", systemImage: "chevron.up") {
                if let item { catalog.move(item, by: -1) }
            }.help("在工具栏中上移").disabled(index == nil || index == 0)
            Button("下移", systemImage: "chevron.down") {
                if let item { catalog.move(item, by: 1) }
            }.help("在工具栏中下移").disabled(index == nil || index == catalog.list.toolbar.count - 1)
            Spacer(minLength: 0)
            Button("创建副本", systemImage: "plus.square.on.square") { editor.duplicate() }
                .help("创建副本").disabled(item == nil || editor.dirty)
            if let item {
                Button("删除", systemImage: "trash") { deleting = item }.help("删除操作")
            } else if editor.current != nil {
                Button("取消新建", systemImage: "xmark") { editor.cancelDraft() }.help("取消新建")
            }
        }
        .labelStyle(.iconOnly).buttonStyle(.borderless)
        .padding(.horizontal, 12).frame(height: 40)
        .disabled(editor.composing)
    }

    @ViewBuilder private var detail: some View {
        VStack(spacing: 0) {
            switch editor.draft {
            case .ai(let draft):
                TemplateEditor(controller: editor.ai, draft: draft).id(ObjectIdentifier(draft))
            case .script(let model):
                ScriptEditorView(model: model, controller: editor.scripts, embedded: true)
                    .id(ObjectIdentifier(model))
            case nil:
                ContentUnavailableView("还没有后续操作", systemImage: LibrarySection.followUps.icon,
                                       description: Text("点右上角的加号新建 AI 模板或本地脚本。"))
            }
        }
        .floatingFeedback(catalog.issue ?? editor.ai.issue ?? editor.scripts.error, alignment: .bottom, persistent: true)
    }
}

struct FollowUpEditorHeader: View {
    let title: String
    let toggle: String
    @Binding var isOn: Bool
    let canSave: Bool
    let save: () -> Void

    var body: some View {
        HStack {
            Text(title).font(.headline)
            Spacer()
            Toggle(toggle, isOn: $isOn).toggleStyle(.switch).controlSize(.small)
            Button("保存", action: save).keyboardShortcut("s")
                .buttonStyle(.borderedProminent).disabled(!canSave)
        }
    }
}
