import SwiftUI

enum AIServicePreset: String, CaseIterable {
    case ollama = "Ollama"
    case openRouter = "OpenRouter"

    var address: String {
        switch self {
        case .ollama: "http://127.0.0.1:11434/v1"
        case .openRouter: "https://openrouter.ai/api/v1"
        }
    }

    func draft(among services: [AIService]) -> AIService {
        let names = Set(services.map(\.name))
        var name = rawValue
        var number = 2
        while names.contains(name) {
            name = "\(rawValue) \(number)"
            number += 1
        }
        return AIService(name: name, address: address)
    }
}

@MainActor
struct AISettingsView: View {
    @ObservedObject var controller: AIController
    @State private var editing: AIService?
    @State private var deleting: AIService?
    @State private var message = ""
    @State private var language = ""

    private var settings: AISettings { controller.settings }
    var body: some View {
        Form {
            Section("OpenAI 兼容服务") {
                ForEach(settings.services) { service in
                    HStack(spacing: 12) {
                        Image(systemName: "server.rack").font(.title2).foregroundStyle(.secondary)
                        VStack(alignment: .leading, spacing: 4) {
                            Text(service.name).fontWeight(.medium).lineLimit(1).truncationMode(.middle)
                                .help(service.name)
                            Text(service.address).lineLimit(1).truncationMode(.middle)
                                .font(.caption).foregroundStyle(.secondary).help(service.address)
                            let models = service.models.map { "\($0.name) · \($0.capability)" }.joined(separator: "，")
                            Text(models).font(.caption).lineLimit(2).help(models)
                        }
                        Spacer()
                        Button("编辑") { editing = service }.fixedSize().accessibilityLabel("编辑服务 \(service.name)")
                        Button(role: .destructive) {
                            deleting = service
                        } label: {
                            Image(systemName: "trash")
                        }
                        .help("删除服务").accessibilityLabel("删除服务 \(service.name)")
                    }
                }
                HStack(spacing: 12) {
                    Menu {
                        ForEach(AIServicePreset.allCases, id: \.self) { preset in
                            Button {
                                editing = preset.draft(among: settings.services)
                            } label: {
                                Label(preset.rawValue, systemImage: preset == .ollama ? "desktopcomputer" : "network")
                            }
                        }
                        Divider()
                        Button("自定义兼容服务…", systemImage: "slider.horizontal.3") { editing = AIService() }
                    } label: {
                        Label("添加服务", systemImage: "plus")
                    }.fixedSize()
                    Text("密钥保存在本机钥匙串中。首次发送或更换地址时会核对目标和输入。")
                        .font(.caption).foregroundStyle(.secondary)
                }
            }
            Section("默认设置") {
                let target = settings.target(settings.defaultModelID)
                Picker(
                    selection: Binding(
                        get: { settings.defaultModelID }, set: { id in update { $0.defaultModelID = id } })
                ) {
                    Text("不设默认模型").tag(UUID?.none)
                    if let id = settings.defaultModelID, settings.target(id) == nil {
                        Text("原模型不可用").tag(Optional(id))
                    }
                    ForEach(settings.targets) { target in
                        Text(target.label + " · " + target.model.capability).tag(Optional(target.id))
                    }
                } label: {
                    Text("默认模型")
                } currentValueLabel: {
                    if let target {
                        Text(Self.modelSummary(target))
                    } else {
                        Text(settings.defaultModelID != nil ? "原模型不可用" : settings.services.isEmpty ? "请先添加服务" : "不设默认模型")
                    }
                }
                .disabled(settings.targets.isEmpty && settings.defaultModelID == nil)
                .help(target.map { $0.label + " · " + $0.model.capability } ?? "选择未指定模型的模板使用的默认模型")
                HStack {
                    TextField("目标语言", text: $language)
                        .onSubmit(applyLanguage)
                    Button("应用", action: applyLanguage)
                        .disabled(language.aiTrimmed.isEmpty || language.aiTrimmed == settings.language)
                }
                Button {
                    controller.openTemplates()
                } label: {
                    Label("管理提示词模板…", systemImage: "text.badge.star")
                }
            }
            if let issue = controller.issue { Text(issue).foregroundStyle(.red) }
            if !message.isEmpty { Text(message).foregroundStyle(.red) }
        }
        .formStyle(.grouped)
        .onAppear { language = settings.language }
        .sheet(item: $editing) { service in AIServiceEditor(controller: controller, service: service) }
        .alert(
            "删除此服务？", isPresented: Binding(get: { deleting != nil }, set: { if !$0 { deleting = nil } }),
            presenting: deleting
        ) { item in
            Button("删除", role: .destructive) {
                do {
                    try controller.deleteService(item)
                    message = ""
                } catch { message = error.localizedDescription }
            }
            Button("取消", role: .cancel) {}
        } message: { item in
            Text("删除「\(item.name)」和对应的本机密钥。历史会话仍可阅读，关联模板需另选模型。")
        }
    }

    static func modelSummary(_ target: AITarget) -> String {
        func shorten(_ text: String, limit: Int) -> String {
            guard text.count > limit else { return text }
            return String(text.prefix(limit / 2)) + "…" + String(text.suffix(limit / 2))
        }
        return shorten(target.service, limit: 10) + " · " + shorten(target.model.name, limit: 20)
            + " · " + target.model.capability
    }

    private func applyLanguage() {
        language = language.aiTrimmed
        guard !language.isEmpty, language != settings.language else { return }
        update { $0.language = language }
    }

    private func update(_ change: (inout AISettings) -> Void) {
        var updated = settings
        change(&updated)
        do {
            try controller.saveSettings(updated)
            message = ""
        } catch { message = error.localizedDescription }
    }
}

struct AIServiceEditor: View {
    @ObservedObject var controller: AIController
    private let initial: AIService
    @State private var service: AIService
    @State private var key = ""
    @State private var removeKey = false
    @State private var limits = [UUID: String]()
    @State private var multiLimits = [UUID: Int]()
    @State private var discard = false
    @FocusState private var focusedModel: UUID?
    @State private var error = ""
    @Environment(\.dismiss) private var dismiss
    private var old: AIService? { controller.settings.services.first { $0.id == service.id } }

    init(controller: AIController, service: AIService) {
        self.controller = controller
        initial = service
        _service = State(initialValue: service)
    }

    private var preset: AIServicePreset? {
        AIServicePreset.allCases.first { $0.address == service.address.aiTrimmed }
    }
    private var modelHint: String {
        switch preset {
        case .ollama: "本机模型名，如 qwen3.5:0.8b"
        case .openRouter: "提供方/模型名"
        case nil: "服务提供的模型名"
        }
    }
    private var keyHint: String {
        if let old, old.endpoint == service.endpoint { return "留空保留同一地址的密钥" }
        switch preset {
        case .ollama: return "本机服务可留空"
        case .openRouter: return "输入 OpenRouter API Key"
        case nil: return "无认证服务可留空"
        }
    }

    private var dirty: Bool {
        initial != service || removeKey || !key.isEmpty || service.models.contains { model in
            if let limit = limits[model.id] { return limit != String(model.contextCharacters) }
            return false
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack {
                Text(old == nil ? "添加兼容服务" : "编辑服务").font(.headline)
                Spacer()
            }.padding(18)
            Divider()
            Form {
                Section {
                    TextField("名称", text: $service.name, prompt: Text("工作室"))
                    TextField("基础地址", text: $service.address, prompt: Text("https://example.org/v1"))
                        .onChange(of: service.endpoint) {
                            key = ""
                            removeKey = false
                        }
                    if let endpoint = service.endpoint {
                        Text(endpoint.absoluteString).textSelection(.enabled).font(.caption).foregroundStyle(.secondary)
                    } else if !service.address.aiTrimmed.isEmpty {
                        Text("请使用 HTTPS 或本地回环地址，不要包含密钥、查询参数或片段。")
                            .font(.caption).foregroundStyle(.orange)
                    }
                    SecureField("API Key", text: $key, prompt: Text(keyHint))
                        .disabled(removeKey || service.endpoint == nil)
                    if old != nil {
                        if old?.endpoint != service.endpoint {
                            Text("更换地址不会沿用旧密钥。请为新地址重新输入。").foregroundStyle(.orange)
                        } else {
                            Toggle("移除现有密钥", isOn: $removeKey)
                        }
                    }
                }
                Section("模型") {
                    ForEach($service.models) { $model in
                        let id = model.id
                        VStack(alignment: .leading, spacing: 9) {
                            HStack {
                                TextField("模型 ID", text: $model.name, prompt: Text(modelHint))
                                    .focused($focusedModel, equals: id)
                                Button(role: .destructive) {
                                    service.models.removeAll { $0.id == id }
                                    limits.removeValue(forKey: id)
                                    multiLimits.removeValue(forKey: id)
                                } label: {
                                    Image(systemName: "minus.circle")
                                }
                                .disabled(service.models.count == 1).help("移除模型")
                                .accessibilityLabel("移除模型 \(model.name)")
                            }
                            if let previous = old?.models.first(where: { $0.id == model.id }),
                                previous.name != model.name.aiTrimmed
                            {
                                Text("修改模型 ID 会替换原模型。原有默认项、模板和会话需重新选择目标。")
                                    .font(.caption).foregroundStyle(.orange)
                            }
                            Picker(
                                "图片支持",
                                selection: Binding(
                                    get: { min(model.maxImages, 2) }, set: { n in
                                        if model.maxImages > 1 { multiLimits[id] = model.maxImages }
                                        model.maxImages = n == 2 ? multiLimits[id] ?? 8 : n
                                    })
                            ) {
                                Text("仅文字").tag(0)
                                Text("单图").tag(1)
                                Text("多图").tag(2)
                            }.pickerStyle(.segmented)
                            if model.maxImages > 1 {
                                Stepper("图片上限 \(model.maxImages) 张", value: $model.maxImages, in: 2...256)
                            }
                            TextField("上下文字符上限", text: Binding(
                                get: { limits[id] ?? String(model.contextCharacters) },
                                set: { limits[id] = $0 }))
                            Picker("直接回答", selection: $model.directAnswers) {
                                Text("服务默认").tag(AIModel.DirectAnswers?.none)
                                Text("仅文字快捷工具").tag(AIModel.DirectAnswers.textTools)
                                Text("全部请求").tag(AIModel.DirectAnswers.all)
                            }
                            .help("仅适用于支持 reasoning_effort = none 的模型。「仅文字快捷工具」用于翻译、提炼等文字模板的首轮，不影响追问。")
                            if let scope = model.directAnswers {
                                Text(scope == .textTools
                                     ? "翻译、提炼等文字模板的首轮会请求直接回答。追问仍按服务默认方式处理。"
                                     : "所有请求都将使用直接回答，包括追问和图片。")
                                    .font(.caption).foregroundStyle(.secondary)
                                Text("需模型支持 reasoning_effort = none。重试沿用原请求设置。")
                                    .font(.caption).foregroundStyle(.secondary)
                            }
                        }.padding(.vertical, 4)
                    }
                }
                Text("地址须为 HTTPS 或本地回环地址。字符上限用于发送前预检，实际容量受服务的分词方式和图片大小影响。")
                    .font(.caption).foregroundStyle(.secondary)
            }.formStyle(.grouped)
            Divider()
            if !error.isEmpty {
                Text(error).foregroundStyle(.red).font(.callout)
                    .frame(maxWidth: .infinity, alignment: .leading).padding(.horizontal, 16).padding(.top, 10)
            }
            HStack {
                Button {
                    let model = AIModel()
                    service.models.append(model)
                    focusedModel = model.id
                } label: {
                    Label("添加模型", systemImage: "plus")
                }
                Spacer()
                Button("取消") {
                    if dirty { discard = true } else { dismiss() }
                }.keyboardShortcut(.cancelAction)
                Button("保存") { save() }.keyboardShortcut(.defaultAction)
            }.padding(16)
        }.frame(width: 530, height: 570)
        .interactiveDismissDisabled(dirty)
        .alert("放弃对服务的修改？", isPresented: $discard) {
            Button("放弃修改", role: .destructive) { dismiss() }
            Button("继续编辑", role: .cancel) {}
        }
    }
    // Keep incomplete numeric edits as strings. A formatted value binding
    // would silently commit the previous limit when the visible input is invalid.
    static func normalized(_ service: AIService, limits: [UUID: String]) throws -> AIService {
        var next = service
        next.name = next.name.aiTrimmed
        next.address = next.address.aiTrimmed
        for i in next.models.indices {
            next.models[i].name = next.models[i].name.aiTrimmed
            if let rawValue = limits[next.models[i].id] {
                guard let value = Int(rawValue.aiTrimmed), value > 0 else {
                    throw AIError("第 \(i + 1) 个模型的上下文字符上限必须为正整数。")
                }
                next.models[i].contextCharacters = value
            }
        }
        return next
    }
    private func save() {
        do {
            let next = try Self.normalized(service, limits: limits)
            try controller.saveService(next, key: removeKey ? nil : key.aiTrimmed, removeKey: removeKey)
            key = ""
            dismiss()
        } catch { self.error = error.localizedDescription }
    }
}

@MainActor final class AITemplateDraft: ObservableObject {
    @Published var current: AITemplate {
        didSet { if !message.isEmpty { message = "" } }
    }
    @Published var composing = false
    @Published var message = ""

    init(_ initial: AITemplate?) { current = initial ?? AITemplate() }

    func isDirty(in items: [AITemplate]) -> Bool {
        if let saved = items.first(where: { $0.id == current.id }) {
            return current != saved || !current.body.utf8.elementsEqual(saved.body.utf8)
        }
        return !current.name.isEmpty || !current.body.isEmpty || current.pinned || current.modelID != nil
    }

    func problem(in settings: AISettings) -> String? {
        do {
            try current.validate(in: settings)
            return nil
        } catch { return error.localizedDescription }
    }

    func save(in controller: AIController) -> Bool {
        guard !composing, problem(in: controller.settings) == nil else { return false }
        current.name = current.name.aiTrimmed
        var items = controller.templates
        if let index = items.firstIndex(where: { $0.id == current.id }) {
            items[index] = current
        } else {
            items.append(current)
        }
        return commit(items, in: controller)
    }

    func commit(_ items: [AITemplate], in controller: AIController) -> Bool {
        var updated = controller.settings
        updated.templates = items
        do {
            try controller.saveSettings(updated)
            message = ""
            return true
        } catch {
            message = error.localizedDescription
            return false
        }
    }
}

@MainActor
struct AITemplatesView: View {
    @ObservedObject var controller: AIController
    @ObservedObject var draft: AITemplateDraft
    @State private var insertion = VerbatimTextArea.Insertion()
    @State private var requestedID: UUID?
    @State private var next: AITemplate?
    @State private var deleting = false
    private var items: [AITemplate] { controller.templates }
    private var index: Int? { items.firstIndex { $0.id == current.id } }
    private var dirty: Bool { draft.isDirty(in: items) }
    private var problem: String? { draft.problem(in: controller.settings) }
    private var composing: Bool { draft.composing }
    private var current: AITemplate { draft.current }

    init(controller: AIController, draft: AITemplateDraft? = nil) {
        self.controller = controller
        self.draft = draft ?? AITemplateDraft(controller.templates.first)
    }
    private var preview: String {
        let data: [AITemplate.Field: String] = [
            .text: "A morning by the sea.", .ocr: "沿海步道", .input: "如何裁切？", .app: "Safari", .url: "https://example.org/",
            .clipboard: "日落 18:25", .language: controller.settings.language,
        ]
        return (try? current.expand(values: data, images: [AIImage(title: "海岸")], preview: true).text) ?? "请先修正变量"
    }

    var body: some View {
        HSplitView {
            VStack(spacing: 0) {
                List(items, selection: Binding<UUID?>(
                    get: { index == nil ? nil : current.id },
                    set: { requestedID = $0 }
                )) { item in
                    HStack {
                        Label(item.name, systemImage: item.fields.contains(.image) ? "photo" : "text.alignleft")
                            .lineLimit(1).truncationMode(.middle)
                        Spacer(minLength: 4)
                        if item.pinned {
                            Image(systemName: "pin.fill").font(.caption).accessibilityLabel("已置顶")
                        }
                    }
                    .padding(.vertical, 4)
                    .listRowSeparator(.hidden)
                    .help(item.name)
                    .tag(item.id)
                }
                .onChange(of: requestedID) {
                    guard let requestedID else { return }
                    self.requestedID = nil
                    if let item = items.first(where: { $0.id == requestedID }) { choose(item) }
                }
                .listStyle(.inset)
                .scrollContentBackground(.hidden)
                .accessibilityLabel("提示词模板")
                .padding(.top, 6)
                HStack {
                    Button {
                        choose(AITemplate())
                    } label: {
                        Image(systemName: "plus")
                    }.help("新建模板").accessibilityLabel("新建模板")
                    Button {
                        duplicate()
                    } label: {
                        Image(systemName: "plus.square.on.square")
                    }.disabled(index == nil || dirty).help("复制模板").accessibilityLabel("复制模板")
                    Button {
                        deleting = true
                    } label: {
                        Image(systemName: "trash")
                    }.disabled(index == nil).help("删除模板").accessibilityLabel("删除模板")
                    Spacer()
                    Button {
                        move(-1)
                    } label: {
                        Image(systemName: "chevron.up")
                    }.disabled(!canMove(-1)).help("在同一置顶分组内上移").accessibilityLabel("上移模板")
                    Button {
                        move(1)
                    } label: {
                        Image(systemName: "chevron.down")
                    }.disabled(!canMove(1)).help("在同一置顶分组内下移").accessibilityLabel("下移模板")
                }.buttonStyle(.borderless).padding(12)
            }.frame(minWidth: 178, idealWidth: 210, maxWidth: 230).disabled(composing)
            VStack(spacing: 0) {
                ScrollView { editor.padding(16) }
                Divider()
                HStack {
                    let error = draft.message.isEmpty ? problem : draft.message
                    if let error, !composing {
                        Label {
                            Text(error).lineLimit(2).help(error)
                        } icon: {
                            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
                        }.font(.callout)
                    } else {
                        Text(composing ? "请先完成输入法组词。" : dirty ? "尚未保存" : "历史调用保留原模板快照。")
                            .font(.callout).foregroundStyle(.secondary)
                    }
                    Spacer()
                    Button("保存") { _ = draft.save(in: controller) }.keyboardShortcut("s").buttonStyle(.borderedProminent)
                        .disabled(composing || !dirty || problem != nil)
                }.padding(16).frame(minHeight: 60)
            }.frame(minWidth: 390)
        }
        .frame(minWidth: 630, minHeight: 430)
        .alert(
            "放弃未保存的修改？", isPresented: Binding(get: { next != nil }, set: { if !$0 { next = nil } }), presenting: next
        ) { item in
            Button("放弃修改", role: .destructive) { switchTo(item) }
            Button("取消", role: .cancel) {}
        }
        .alert("删除「\(index.map { items[$0].name } ?? current.name)」？", isPresented: $deleting) {
            Button("删除", role: .destructive) { remove() }
            Button("取消", role: .cancel) {}
        } message: {
            Text(dirty ? "未保存的修改会丢失。已有会话和模板快照将保留。" : "已有会话和模板快照将保留。")
        }
    }
    private var editor: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                TextField("模板名称", text: $draft.current.name).font(.title3).textFieldStyle(.plain)
                Toggle(isOn: $draft.current.pinned) {
                    Label("置顶", systemImage: current.pinned ? "pin.fill" : "pin")
                }.toggleStyle(.button).fixedSize()
            }
            Picker("目标模型", selection: $draft.current.modelID) {
                let target = controller.settings.target(controller.settings.defaultModelID)
                Text(target.map { "默认 · " + $0.label } ?? "跟随默认模型").tag(UUID?.none)
                if let id = current.modelID, controller.settings.target(id) == nil { Text("模型已不可用").tag(Optional(id)) }
                ForEach(controller.settings.targets) { target in
                    Text(target.label + " · " + target.model.capability).tag(Optional(target.id))
                }
            }
            .truncationMode(.middle)
            .help(controller.settings.target(controller.settings.preferred(current))?.label ?? "选择使用的模型")
            if let warning = current.defaultWarning(controller.settings) {
                Label { Text(warning) } icon: {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
                }.font(.callout).fixedSize(horizontal: false, vertical: true)
            }
            HStack(alignment: .firstTextBaseline) {
                Text("模板正文").fontWeight(.medium).fixedSize()
                Spacer()
                Text(current.inputSummary).font(.callout).foregroundStyle(.secondary).multilineTextAlignment(.trailing)
            }
            let id = current.id
            VerbatimTextArea(
                text: Binding(get: { current.body }, set: { if id == current.id { draft.current.body = $0 } }),
                label: "模板正文", inset: .init(width: 6, height: 8),
                composing: Binding(get: { composing }, set: { if id == current.id { draft.composing = $0 } }),
                insertion: insertion)
                .id(current.id)
                .frame(height: 118).background(.background, in: RoundedRectangle(cornerRadius: 9))
                .clipShape(RoundedRectangle(cornerRadius: 9))
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 154))], alignment: .leading) {
                ForEach(AITemplate.Field.allCases, id: \.rawValue) { field in
                    Button { insertion.insert(field.token) } label: {
                        HStack(spacing: 4) {
                            Text(field.label).font(.caption)
                            Spacer(minLength: 0)
                            Text(field.token).font(.system(.caption, design: .monospaced)).foregroundStyle(.secondary)
                        }.frame(maxWidth: .infinity)
                    }
                    .disabled(composing)
                    .help(field.explanation)
                    .accessibilityLabel("插入\(field.label)")
                    .accessibilityHint(field.explanation)
                }
            }
            Text("输入预览 · 示例数据").fontWeight(.medium)
            Text(preview).frame(maxWidth: .infinity, alignment: .leading).textSelection(.enabled)
                .padding(12).background(.quaternary, in: RoundedRectangle(cornerRadius: 9))
        }
    }
    private func choose(_ item: AITemplate) {
        guard !composing, item.id != current.id else { return }
        if dirty { next = item } else { switchTo(item) }
    }
    private func switchTo(_ item: AITemplate) {
        insertion = VerbatimTextArea.Insertion()
        draft.current = item
    }
    private func duplicate() {
        var copy = current
        copy.id = UUID()
        copy.pinned = false
        copy.name = current.name + " 副本"
        var i = 1
        while items.contains(where: { $0.name == copy.name }) {
            i += 1
            copy.name = current.name + " 副本 \(i)"
        }
        switchTo(copy)
    }
    private func canMove(_ by: Int) -> Bool {
        guard !dirty, let index, items.indices.contains(index + by) else { return false }
        return items[index + by].pinned == current.pinned
    }
    private func move(_ by: Int) {
        guard let index, canMove(by) else { return }
        var revised = items
        revised.swapAt(index, index + by)
        _ = draft.commit(revised, in: controller)
    }
    private func remove() {
        let revised = items.filter { $0.id != current.id }
        if draft.commit(revised, in: controller) { switchTo(revised.first ?? AITemplate()) }
    }
}
