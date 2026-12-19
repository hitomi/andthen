import AppKit
import Combine
import SwiftUI

struct UserScript: Identifiable, Codable, Equatable, Sendable {
    var id = UUID()
    var name = ""
    var code = "return input.trim()"
    var enabled = true
    var parameters: [ActionParameter]?
    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.id == rhs.id && lhs.name == rhs.name && lhs.enabled == rhs.enabled
            && lhs.parameters == rhs.parameters && lhs.code.utf8.elementsEqual(rhs.code.utf8)
    }

    // Persisted across launches, independent of display language and user edits.
    static let encodeBase64 = UserScript(id: UUID(uuidString: "00000000-0000-4000-8000-000000000101")!,
        name: "Base64 编码", code: "return base64.encode(input)")
    static let decodeBase64 = UserScript(id: UUID(uuidString: "00000000-0000-4000-8000-000000000102")!,
        name: "Base64 解码", code: "return base64.decode(input)")
    static let formatJSON = UserScript(id: UUID(uuidString: "00000000-0000-4000-8000-000000000103")!,
        name: "整理 JSON", code: "return json.format(input)")
    static let compactJSON = UserScript(id: UUID(uuidString: "00000000-0000-4000-8000-000000000104")!,
        name: "压缩 JSON", code: "return json.compact(input)")
    static let trim = UserScript(id: UUID(uuidString: "00000000-0000-4000-8000-000000000105")!,
        name: "去除首尾空白", code: "return input.trim()")
    static let defaults = [encodeBase64, decodeBase64, formatJSON, compactJSON, trim]
    static let defaultToolbarIDs: Set<UUID> = [encodeBase64.id, decodeBase64.id]

    func validate(in list: [UserScript]) throws {
        guard !name.aiTrimmed.isEmpty else { throw AIError(String(localized: "请填写脚本名称。")) }
        let trimmed = name.aiTrimmed
        guard !list.contains(where: { $0.id != id && $0.name.aiTrimmed == trimmed }) else {
            throw AIError(String(localized: "已存在同名脚本。"))
        }
        guard !code.aiTrimmed.isEmpty else { throw AIError(String(localized: "请填写 JavaScript 正文。")) }
        try ActionParameter.validate(parameters ?? [])
        if code.utf8.count > ScriptWorker.codeLimit { throw AIError(String(localized: "脚本超过 128 KiB。")) }
    }
}

@MainActor final class ScriptController: ObservableObject {
    let store: LibraryStore
    private let runner: any ScriptExecuting
    @Published private(set) var scripts = [UserScript]()
    @Published private(set) var error: String?
    var onAI: ((String) -> Void)?
    var onCopy: ((String) -> Void)?
    var onPin: ((String) -> Void)?
    var onNote: ((String) -> Void)?
    var onQR: ((String) -> Void)?
    var onWillShowTip: (() -> Void)?
    private(set) var tip: (panel: TextTipPanel, editor: ScriptEditor)?
    private var windows = [UUID: ScriptWindow]()
    init(store: LibraryStore, runner: any ScriptExecuting = ScriptRunner()) {
        self.store = store
        self.runner = runner
        do {
            if let data = try store.value(namespace: "scripts", key: "library") {
                let loaded = try JSONDecoder().decode([UserScript].self, from: data)
                try validate(loaded)
                scripts = loaded
            } else {
                scripts = UserScript.defaults
            }
        } catch { self.error = String(localized: "无法读取脚本资料。请检查资料库后重试。") }
    }
    func editor(_ text: String? = nil, script: UUID? = nil) -> ScriptEditor {
        let match: UserScript?
        if let script { match = scripts.first { $0.id == script } }
        else { match = scripts.first(where: { $0.enabled }) ?? scripts.first }
        let editor = ScriptEditor(
            controller: self, script: match ?? UserScript(code: ""), text: text ?? "", runner: runner)
        if script != nil && match == nil {
            editor.error = String(localized: "找不到脚本，请重新选择脚本。")
        }
        return editor
    }
    func editor(for script: UserScript) -> ScriptEditor {
        ScriptEditor(controller: self, script: script, text: "", runner: runner)
    }

    func open(_ text: String, script: UUID? = nil, near anchor: CGRect? = nil,
              arguments: [String: String]? = nil) {
        makeTip(text, script: script, near: anchor ?? CGRect(origin: NSEvent.mouseLocation, size: .zero),
                arguments: arguments).present()
    }

    func makeTip(_ text: String, script: UUID?, near anchor: CGRect, visibleFrame: CGRect? = nil,
                 arguments: [String: String]? = nil) -> TextTipPanel {
        dismissTip()
        onWillShowTip?()
        let model = editor(text, script: script)
        let panel = TextTipPanel(anchor: anchor, visibleFrame: visibleFrame)
        tip = (panel, model)
        panel.onDismiss = { [weak self, weak model] in
            guard let self, let model, self.tip?.editor === model else { return }
            self.tip = nil
            model.close()
        }
        if script != nil, error == nil, model.error == nil {
            if let arguments { model.arguments = arguments }
            if arguments != nil || model.parameters.isEmpty { model.run() }
        }
        panel.install(ScriptTip(
            controller: self, model: model, choosing: script == nil,
            active: { [weak panel] in panel?.onDismiss != nil }, dismiss: { [weak panel] in panel?.close() }))
        return panel
    }

    func dismissTip() { tip?.panel.close() }

    func expand(_ model: ScriptEditor) {
        guard tip?.editor === model else { return }
        let window = createWindow(for: model)
        NSApp.activate(ignoringOtherApps: true)
        window.center()
        window.makeKeyAndOrderFront(nil)
    }
    func createWindow(for model: ScriptEditor) -> NSWindow {
        // Transfer the running job and its exact output without executing twice.
        if let current = tip, current.editor === model {
            tip = nil
            current.panel.close()
        }
        let key = UUID()
        let window = ScriptWindow(
            contentRect: NSRect(x: 0, y: 0, width: 720, height: 570),
            styleMask: [.titled, .resizable, .miniaturizable, .closable], backing: .buffered, defer: false)
        window.title = String(localized: "处理文字")
        window.editor = model
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: ScriptEditorView(model: model, controller: self))
        window.contentMinSize = NSSize(width: 535, height: 445)
        window.onClose = { [weak self] in
            model.close()
            self?.windows.removeValue(forKey: key)
        }
        window.delegate = window
        windows[key] = window
        return window
    }

    private var confirming = false

    func confirmTermination(
        decide: ((ScriptEditor) -> EditorCloseChoice)? = nil, remainingEditors: () -> Bool = { true }
    ) -> Bool {
        guard !confirming, !windows.values.contains(where: { $0.composing }) else { return false }
        confirming = true
        defer { confirming = false }
        // A modal alert runs a nested event loop. Never close a window here:
        // another editor can cancel, fail to save or change while we ask.
        var approved = [UUID: UserScript]()
        for (id, window) in windows where window.editor?.isDirty == true {
            guard window.confirm(decide: decide) else { return false }
            approved[id] = window.editor?.script
        }
        guard remainingEditors() else { return false }
        return windows.allSatisfy { id, window in
            guard let editor = window.editor, !window.composing else { return false }
            return !editor.isDirty || approved[id] == editor.script
        }
    }
    func commit(_ list: [UserScript]) throws {
        guard error == nil else { throw AIError(String(localized: "脚本资料尚未正确载入，不能覆盖。")) }
        try validate(list)
        try store.setValue(JSONEncoder().encode(list), namespace: "scripts", key: "library")
        scripts = list
    }
    private func validate(_ list: [UserScript]) throws {
        guard Set(list.map(\.id)).count == list.count else { throw AIError(String(localized: "脚本标识重复。")) }
        for value in list { try value.validate(in: list) }
    }
    func cancelAll() {
        dismissTip()
        for window in Array(windows.values) { window.close() }
    }
}

@MainActor private final class ScriptWindow: NSWindow, NSWindowDelegate {
    weak var editor: ScriptEditor?
    var onClose: (() -> Void)?
    var composing: Bool {
        editor?.composing == true || (firstResponder as? NSTextInputClient)?.hasMarkedText() == true
    }
    func windowShouldClose(_ sender: NSWindow) -> Bool { confirm() }
    func confirm(decide: ((ScriptEditor) -> EditorCloseChoice)? = nil) -> Bool {
        guard !composing else { return false }
        guard let editor, editor.isDirty else { return true }
        let draft = editor.script
        let choice: EditorCloseChoice
        if let decide {
            choice = decide(editor)
        } else {
            let name = draft.name.aiTrimmed
            choice = .ask(name.isEmpty ? String(localized: "是否保存新脚本？") : String(localized: "是否保存对「\(name.prefix(48))」的修改？"))
        }
        guard !composing, editor.script == draft else { return false }
        switch choice {
        case .discard: return true
        case .cancel: return false
        case .save:
            if editor.save() { return true }
            if decide == nil { makeKeyAndOrderFront(nil) }
            return false
        }
    }
    func windowWillClose(_ notification: Notification) {
        onClose?()
        onClose = nil
    }
}

@MainActor final class ScriptEditor: ObservableObject {
    let controller: ScriptController
    let runner: any ScriptExecuting
    private var job: Task<Void, Never>?
    private var token: UUID?
    private var baseline: UserScript
    private(set) var wasSaved: Bool
    private var committing = false
    private var changes: AnyCancellable?
    private var closed = false
    private(set) var editID = UUID()
    private(set) var outputID = UUID()
    @Published var composingInput = false { didSet { if composingInput { reset() } } }
    @Published private var composingCode = false { didSet { if composingCode { reset() } } }
    var composing: Bool { composingInput || composingCode }
    @Published var script: UserScript {
        didSet {
            if oldValue.id != script.id || oldValue.parameters != script.parameters {
                arguments = [:]
            } else if oldValue.enabled != script.enabled
                || !oldValue.code.utf8.elementsEqual(script.code.utf8)
            {
                reset()
            } else {
                error = nil
            }
        }
    }
    var parameters: [ActionParameter] { script.parameters ?? [] }
    @Published var arguments: [String: String] = [:] { didSet { reset() } }
    @Published var input: String { didSet { reset() } }
    @Published var output: String? { didSet { outputID = UUID() } }
    @Published var error: String?
    @Published var running = false
    @Published private(set) var originalInput: String?
    var isDirty: Bool { baseline != script }
    init(controller: ScriptController, script: UserScript, text: String, runner: any ScriptExecuting) {
        self.controller = controller
        self.runner = runner
        self.script = script
        wasSaved = controller.scripts.contains(where: { $0.id == script.id })
        baseline = script
        input = text
        changes = controller.$scripts.dropFirst().sink { [weak self] scripts in
            guard let self, !self.committing, self.wasSaved,
                scripts.first(where: { $0.id == self.baseline.id }) != self.baseline
            else { return }
            self.reset()
            self.error = Self.staleMessage
        }
    }
    func reset() {
        cancel()
        output = nil
        error = nil
    }
    func cancel() {
        token = nil
        job?.cancel()
        job = nil
        running = false
    }
    func close() {
        closed = true
        changes = nil
        reset()
    }
    // The old NSTextView can deliver one final delegate callback after the
    // menu selection has changed but before SwiftUI replaces its editor.
    fileprivate func field<T>(_ key: ReferenceWritableKeyPath<ScriptEditor, T>) -> Binding<T> {
        let id = editID
        return Binding(get: { self[keyPath: key] }, set: { value in
            guard !self.closed, self.editID == id else { return }
            self[keyPath: key] = value
        })
    }
    fileprivate var codeComposition: Binding<Bool> { field(\.composingCode) }
    func select(_ item: UserScript) {
        guard !closed, !composing else { return }
        // Only a new, unnamed draft can come from outside the saved list.
        guard item.name.isEmpty || controller.scripts.contains(item) else {
            error = Self.staleMessage
            return
        }
        if !committing { editID = UUID() }
        script = item
        baseline = item
        wasSaved = controller.scripts.contains(where: { $0.id == item.id })
    }
    private static let staleMessage = String(localized: "此脚本已在其他窗口更新或删除，请重新选择。")
    func runSelected(_ item: UserScript) {
        guard !closed, !running, !composing else { return }
        guard item.enabled, controller.scripts.contains(item) else {
            error = Self.staleMessage
            return
        }
        select(item)
        if parameters.isEmpty { run() }
    }
    private func checkCurrent() -> Bool {
        guard !closed, !composing else { return false }
        if wasSaved && controller.scripts.first(where: { $0.id == baseline.id }) != baseline {
            error = Self.staleMessage
            return false
        }
        return true
    }
    func run() {
        guard !running, !closed, !composing else { return }
        reset()
        guard checkCurrent() else { return }
        guard !script.code.aiTrimmed.isEmpty else {
            error = String(localized: "请先选择脚本或填写 JavaScript 正文。")
            return
        }
        guard script.enabled else {
            error = String(localized: "脚本已停用。")
            return
        }
        var request = ScriptJob(code: script.code, text: input)
        do {
            let values = try ActionParameter.values(parameters, overrides: arguments)
            for field in parameters {
                guard let value = values[field.key] else { continue }
                request.arguments[field.key] = field.kind == .toggle ? .toggle(value == "true") : .text(value)
            }
        } catch {
            self.error = error.localizedDescription
            return
        }
        let id = UUID()
        token = id
        running = true
        job = Task { [weak self, runner] in
            let result = await runner.execute(request)
            guard let self, self.token == id else { return }
            self.running = false
            self.job = nil
            self.token = nil
            guard self.checkCurrent() else { return }
            self.error = result.error
            self.output = result.error == nil ? result.text : nil
        }
    }
    func send(to destination: ((String) -> Void)?, matching id: UUID? = nil) {
        guard id == nil || outputID == id, !running, checkCurrent(), let output, !output.isEmpty else { return }
        destination?(output)
    }
    func useOutput(next: UserScript? = nil, matching id: UUID? = nil) {
        guard id == nil || outputID == id, !running, checkCurrent(), let output else { return }
        if let next {
            guard next.enabled, controller.scripts.contains(next) else {
                error = String(localized: "下一项脚本已停用或发生变化，请重新选择。")
                return
            }
            select(next)
        }
        if originalInput == nil { originalInput = input }
        input = output
        if next != nil && parameters.isEmpty { run() }
    }
    func restoreInput() {
        guard !closed, !composing, let originalInput else { return }
        self.originalInput = nil
        input = originalInput
    }
    @discardableResult func save() -> Bool {
        guard checkCurrent() else { return false }
        var list = controller.scripts
        do {
            var current = script
            current.name = current.name.aiTrimmed
            try current.validate(in: list)
            if let index = list.firstIndex(where: { $0.id == current.id }) {
                list[index] = current
            } else {
                list.append(current)
            }
            committing = true
            defer { committing = false }
            try controller.commit(list)
            select(current)
            return true
        } catch {
            self.error = error.localizedDescription
            return false
        }
    }
    @discardableResult func remove() -> Bool {
        guard wasSaved, checkCurrent() else { return false }
        let list = controller.scripts.filter { $0.id != script.id }
        do {
            try controller.commit(list)
            select(list.first ?? UserScript())
            return true
        } catch {
            self.error = error.localizedDescription
            return false
        }
    }
}

struct ScriptPreview {
    let text: String
    let shortened: Bool
    static func isLong(_ value: String) -> Bool { value.utf8.count > 16 * 1024 }

    init(_ value: String) {
        // Bound layout work for a single unbroken Base64 line or combining sequence.
        shortened = Self.isLong(value)
        text = shortened ? String(value.unicodeScalars.prefix(4096)) : value
    }
}

struct ScriptEditorView: View {
    @ObservedObject var model: ScriptEditor
    @ObservedObject var controller: ScriptController
    var embedded = false
    @State private var pending: UserScript?
    @State private var deleting = false
    @State private var insertion = VerbatimTextArea.Insertion()
    @State private var chaining: UUID?
    @State private var showingHelp = false
    @State private var showingParameters = false
    @State private var editingFullInput = false
    @State private var showingFullOutput = false
    private var validation: String? {
        do {
            try model.script.validate(in: controller.scripts)
            return nil
        } catch { return error.localizedDescription }
    }
    private var exists: Bool { controller.scripts.contains(where: { $0.id == model.script.id }) }
    var body: some View {
        let resultID = model.outputID
        VStack(alignment: .leading, spacing: 11) {
            Group {
                if embedded {
                    FollowUpEditorHeader(title: String(localized: "本地脚本"), toggle: String(localized: "启用"), isOn: model.field(\.script.enabled),
                                         canSave: validation == nil && (model.isDirty || !exists)) { model.save() }
                } else {
                    HStack {
                        Menu {
                            ForEach(controller.scripts) { script in
                                Button { choose(script) } label: {
                                    let title = script.displayName + (script.enabled ? "" : String(localized: " · 已停用"))
                                    if model.script.id == script.id { Label(title, systemImage: "checkmark") }
                                    else { Text(verbatim: title) }
                                }
                            }
                        } label: {
                            Label("选择脚本", systemImage: "list.bullet")
                        }.fixedSize().disabled(controller.scripts.isEmpty)
                        Button {
                            choose(UserScript())
                        } label: {
                            Image(systemName: "plus")
                        }.help("新建脚本").accessibilityLabel("新建脚本")
                        Button {
                            deleting = true
                        } label: {
                            Image(systemName: "trash")
                        }.help("删除脚本").accessibilityLabel("删除脚本").disabled(!exists)
                        Spacer()
                        Toggle("启用", isOn: model.field(\.script.enabled)).toggleStyle(.switch).controlSize(.small)
                        Button("保存") { model.save() }.disabled(validation != nil || !model.isDirty && exists)
                            .keyboardShortcut("s")
                    }
                }
            }.disabled(model.composing)
            HStack(spacing: 6) {
                TextField("脚本名称", text: model.field(\.script.name)).textFieldStyle(.plain)
                    .font(.title3.weight(.semibold)).id(model.editID)
                HStack(spacing: 6) {
                    Text("未保存").foregroundStyle(.secondary).font(.caption).fixedSize()
                    Divider().frame(height: 12).padding(.horizontal, 2)
                }.opacity(model.isDirty ? 1 : 0)
                ParameterEditorButton(definitions: model.field(\.script.parameters), script: true, insert: insertion.insert)
                    .id(model.editID).disabled(model.composing)
                Text("JavaScript").font(.callout.monospaced()).foregroundStyle(.secondary)
                Button("编写说明", systemImage: "questionmark.circle") { showingHelp.toggle() }
                    .labelStyle(.iconOnly).buttonStyle(.plain).foregroundStyle(.secondary)
                    .help("查看参数、内置函数和运行限制")
                    .popover(isPresented: $showingHelp) {
                        VStack(alignment: .leading, spacing: 10) {
                            Text("编写 JavaScript 函数体").font(.headline)
                            Text("使用 input 读取原文，params.标识 读取参数。开关为布尔值，其余为字符串。通过 return 返回字符串。")
                            Text(verbatim: "base64.encode(input)    base64.decode(input)\njson.format(input)      json.compact(input)")
                                .font(.callout.monospaced()).textSelection(.enabled)
                            Text("脚本最多 128 KiB，输入（含参数）和输出各最多 4 MiB。运行限时 3 秒。")
                                .foregroundStyle(.secondary)
                        }.frame(width: 340, alignment: .leading).padding(16)
                    }
            }
            VerbatimTextArea(text: model.field(\.script.code), code: true, inset: NSSize(width: 8, height: 10),
                             composing: model.codeComposition, insertion: insertion)
                .id(model.editID)
                .frame(minHeight: 88, maxHeight: 190)
                .scriptField()
            HSplitView {
                VStack(alignment: .leading) {
                    HStack {
                        Text("输入").fontWeight(.medium)
                        if !embedded && ScriptPreview.isLong(model.input) { sizeLabel(model.input) }
                        Spacer()
                        if model.originalInput != nil {
                            Button("恢复原文") {
                                editingFullInput = false
                                model.restoreInput()
                            }.buttonStyle(.link).disabled(model.composing)
                        }
                    }.frame(height: 22)
                    let preview = ScriptPreview(model.input)
                    if preview.shortened && !editingFullInput {
                        outputText(preview.text).scriptField()
                        Button("预览开头 · 编辑全文") { editingFullInput = true }
                            .font(.caption).buttonStyle(.link)
                    } else {
                        VerbatimTextArea(
                            text: Binding(
                                get: { model.input },
                                set: {
                                    editingFullInput = true
                                    model.input = $0
                                }), inset: NSSize(width: 5, height: 8), composing: $model.composingInput
                        ).scriptField()
                    }
                }.frame(minWidth: embedded ? 105 : 210).padding(.trailing, 8)
                VStack(alignment: .leading) {
                    HStack {
                        Text("输出").fontWeight(.medium)
                        if !embedded, let result = model.output, ScriptPreview.isLong(result) { sizeLabel(result) }
                        Spacer()
                        if model.output != nil {
                            ToolbarMenu(String(localized: "接续处理")) {
                                Button("用作输入") { continueWith(nil, resultID: resultID) }
                                Divider()
                                ForEach(controller.scripts.filter(\.enabled)) { script in
                                    Button("运行「\(script.displayName)」") { choose(script, chain: resultID) }
                                }
                            } label: { Text("接续处理") }
                        }
                    }.frame(height: 22)
                    if let result = model.output {
                        let preview = ScriptPreview(result)
                        if showingFullOutput && preview.shortened {
                            VerbatimTextArea(text: .constant(result), readOnly: true,
                                             inset: NSSize(width: 5, height: 8), readOnlyID: resultID).scriptField()
                        } else {
                            outputText(result.isEmpty ? String(localized: "（空字符串）") : preview.text).id(resultID).scriptField()
                        }
                        if preview.shortened {
                            Button(showingFullOutput ? "收起全文" : "预览开头 · 查看全文") {
                                showingFullOutput.toggle()
                            }.font(.caption).buttonStyle(.link).help("复制与接续处理均使用全文")
                        }
                    } else {
                        outputText(placeholder).foregroundStyle(.secondary).scriptField()
                    }
                }.frame(minWidth: embedded ? 105 : 210).padding(.leading, 8)
            }.frame(minHeight: 105)
                .onChange(of: resultID) { showingFullOutput = false }
            HStack {
                if model.output?.isEmpty == false {
                    if embedded {
                        ViewThatFits(in: .horizontal) {
                            outputActions.fixedSize()
                            outputActions.labelStyle(.iconOnly).fixedSize()
                        }.buttonStyle(.borderless).layoutPriority(-1)
                    } else {
                        outputActions.buttonStyle(.plain)
                            .padding(.horizontal, 12).padding(.vertical, 8).floatingToolbar(radius: 18)
                    }
                }
                Spacer(minLength: 6)
                if model.running {
                    ProgressView().controlSize(.small)
                    Button("停止") {
                        model.cancel()
                        model.error = String(localized: "已停止。")
                    }.keyboardShortcut(.cancelAction)
                } else {
                    Button(model.parameters.isEmpty ? "试运行" : "试运行…", systemImage: "play.fill") {
                        if model.parameters.isEmpty { model.run() } else { showingParameters = true }
                    }
                    .keyboardShortcut(.return, modifiers: [.command])
                    .disabled(model.composing || !model.script.enabled || model.script.code.aiTrimmed.isEmpty)
                    .help("试运行  ⌘↩")
                    .buttonStyle(.borderedProminent)
                    .popover(isPresented: $showingParameters) {
                        VStack(alignment: .leading, spacing: 10) {
                            Text("试运行参数").font(.headline)
                            ParameterPrompt(definitions: model.parameters, values: model.field(\.arguments),
                                            limit: 330, error: model.error, title: String(localized: "运行")) {
                                model.run()
                                if model.running { showingParameters = false }
                            }
                        }.padding(14).frame(width: 326)
                    }
                }
            }.frame(height: 34)
        }.padding(embedded ? 14 : 18)
            .floatingFeedback((embedded ? nil : controller.error) ?? model.error ?? validation,
                              alignment: .center, persistent: true)
            .alert(
                "是否保存修改的脚本？",
                isPresented: Binding(get: { pending != nil }, set: { if !$0 { pending = nil } }),
                presenting: pending
            ) { script in
                Button("取消", role: .cancel) {}
                Button("保存并继续") {
                    if model.save() { proceed(script.id == model.script.id ? model.script : script) }
                }
                Button("放弃修改", role: .destructive) { proceed(script) }
            }
            .alert("删除「\(model.script.name)」？", isPresented: $deleting) {
                Button("取消", role: .cancel) {}
                Button("删除", role: .destructive) { model.remove() }
            }
    }
    private var outputActions: some View {
        HStack(spacing: 10) {
            action(String(localized: "复制"), "doc.on.doc", controller.onCopy)
            action(String(localized: "贴屏"), "pin", controller.onPin)
            action(String(localized: "存笔记"), "square.and.pencil", controller.onNote)
            action(String(localized: "二维码"), "qrcode", controller.onQR)
            action(String(localized: "AI 模板…"), "bubble.left.and.bubble.right", controller.onAI)
        }.font(.callout)
    }
    private func action(_ title: String, _ image: String, _ destination: ((String) -> Void)?) -> some View {
        let id = model.outputID
        return Button {
            model.send(to: destination, matching: id)
        } label: {
            Label(title, systemImage: image).fixedSize().frame(minWidth: 18, minHeight: 18)
        }.disabled(destination == nil).accessibilityLabel(title).help(title)
    }
    private func outputText(_ text: String) -> some View {
        ScrollView {
            Text(verbatim: text).textSelection(.enabled)
                .frame(maxWidth: .infinity, alignment: .leading).padding(8)
        }
    }
    private var placeholder: String {
        if model.composing { return String(localized: "请先完成输入法选字。") }
        if model.running { return String(localized: "正在运行…") }
        if model.error != nil { return String(localized: "尚无输出。") }
        if !model.script.enabled { return String(localized: "启用脚本后可试运行。") }
        return String(localized: "按 ⌘↩ 试运行，结果将在这里显示。")
    }
    private func sizeLabel(_ value: String) -> some View {
        Text("\((value.utf8.count + 1023) / 1024) KiB")
            .font(.caption.monospacedDigit()).foregroundStyle(.secondary).lineLimit(1)
    }
    private func choose(_ script: UserScript, chain: UUID? = nil) {
        guard !model.composing, chain == nil || chain == model.outputID else { return }
        chaining = chain
        if model.isDirty { pending = script } else { proceed(script) }
    }
    private func proceed(_ script: UserScript) {
        if let chaining { continueWith(script, resultID: chaining) } else { model.select(script) }
    }
    private func continueWith(_ script: UserScript?, resultID: UUID) {
        guard resultID == model.outputID else { return }
        editingFullInput = false
        model.useOutput(next: script, matching: resultID)
    }
}

private extension View {
    func scriptField() -> some View {
        background(.background).clipShape(.rect(cornerRadius: 8))
            .overlay(RoundedRectangle(cornerRadius: 8).strokeBorder(.primary.opacity(0.12)).allowsHitTesting(false))
    }
}
