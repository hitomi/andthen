import SwiftUI

struct ParameterFields: View {
    let definitions: [ActionParameter]
    @Binding var values: [String: String]
    var limit: CGFloat = 180

    var body: some View {
        if !definitions.isEmpty {
            ViewThatFits(in: .vertical) {
                fields.fixedSize(horizontal: false, vertical: true)
                ScrollView { fields }.scrollBounceBehavior(.basedOnSize)
            }.frame(maxHeight: max(32, limit))
        }
    }

    private var fields: some View {
        VStack(spacing: 6) {
            ForEach(definitions) { field in
                let current = { values[field.key] ?? field.defaultValue }
                let value = Binding(get: current, set: { new in
                    if !current().utf8.elementsEqual(new.utf8) { values[field.key] = new }
                })
                HStack(spacing: 10) {
                    Text(verbatim: field.displayLabel).lineLimit(1).help(field.displayLabel)
                    if field.kind != .text { Spacer(minLength: 0) }
                    switch field.kind {
                    case .choice:
                        Picker(field.displayLabel, selection: value) {
                            ForEach(field.options, id: \.self) { Text(verbatim: field.displayOption($0)).tag($0) }
                        }.labelsHidden().pickerStyle(.menu).buttonStyle(.bordered).lineLimit(1)
                    case .text:
                        TextField(field.displayLabel, text: value).textFieldStyle(.roundedBorder)
                    case .toggle:
                        Toggle(field.displayLabel, isOn: Binding(get: { value.wrappedValue == "true" },
                                                          set: { value.wrappedValue = String($0) }))
                            .toggleStyle(.switch).labelsHidden().controlSize(.small)
                    }
                }.frame(minHeight: 26)
            }
        }.padding(2)
    }
}

struct ParameterPrompt: View {
    let definitions: [ActionParameter]
    @Binding var values: [String: String]
    let limit: CGFloat
    let error: String?
    let title: String
    let run: () -> Void

    var body: some View {
        ParameterFields(definitions: definitions, values: $values, limit: min(196, limit - 100))
        HStack {
            Spacer(minLength: 2)
                .overlay(alignment: .leading) {
                    if let error {
                        Text(verbatim: error).font(.caption).lineLimit(2).help(error)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            Button(title, action: run).buttonStyle(.borderedProminent).fixedSize()
        }
    }
}

struct ParameterEditorButton: View {
    @Binding var definitions: [ActionParameter]?
    let script: Bool
    let insert: (String) -> Void
    @State private var showing = false

    var body: some View {
        Button("参数", systemImage: "slider.horizontal.3") { showing.toggle() }
            .controlSize(.small).fixedSize()
            .popover(isPresented: $showing) {
                ParameterEditor(definitions: $definitions, script: script) { reference in
                    showing = false
                    insert(reference)
                }
            }
    }
}

struct ParameterEditor: View {
    @Binding var definitions: [ActionParameter]?
    let script: Bool
    let insert: (String) -> Void
    @State private var draft: ActionParameter?
    private var fields: [ActionParameter] { definitions ?? [] }
    private func reference(_ field: ActionParameter) -> String { script ? field.scriptExpression : field.token }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            if let draft {
                let existing = fields.firstIndex { $0.id == draft.id }
                ParameterForm(field: draft, script: script, existing: existing != nil, fields: fields,
                              cancel: { self.draft = nil }) { field in
                    var updated = fields
                    if let existing { updated[existing] = field } else { updated.append(field) }
                    definitions = updated
                    self.draft = nil
                    if existing == nil { insert(reference(field)) }
                }
            } else {
                Text("操作参数").font(.headline)
                Text(script ? "添加后可在脚本中读取参数。开关返回布尔值，其他参数返回字符串。" :
                        "点击参数插入正文。运行时只询问正文里用到的参数。")
                    .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                if !fields.isEmpty {
                    ScrollView {
                        VStack(spacing: 0) {
                            ForEach(fields) { field in
                                HStack {
                                    Button {
                                        insert(reference(field))
                                    } label: {
                                        VStack(alignment: .leading, spacing: 3) {
                                            Text(verbatim: field.label)
                                            Text(verbatim: reference(field)).font(.caption.monospaced()).foregroundStyle(.secondary)
                                        }.frame(maxWidth: .infinity, alignment: .leading).contentShape(Rectangle())
                                    }.buttonStyle(.plain).help("在光标处插入").lineLimit(1)
                                    Button("编辑") { self.draft = field }
                                    Button("移除", systemImage: "minus.circle") {
                                        let remaining = fields.filter { $0.id != field.id }
                                        definitions = remaining.isEmpty ? nil : remaining
                                    }.labelStyle(.iconOnly).buttonStyle(.plain).help("移除参数，正文中的引用需手动修改")
                                }.frame(height: 46)
                            }
                        }
                    }.frame(height: min(230, CGFloat(fields.count) * 46))
                }
                Button("添加参数", systemImage: "plus") {
                    draft = ActionParameter(key: "", label: "", kind: .choice)
                }
            }
        }.padding(16).frame(width: 356, alignment: .leading)
    }
}

private struct ParameterForm: View {
    @State var field: ActionParameter
    let script: Bool
    let existing: Bool
    let fields: [ActionParameter]
    let cancel: () -> Void
    let save: (ActionParameter) -> Void
    @State private var options = ""
    @State private var error: String?

    private var choices: [String] {
        options.split(whereSeparator: \.isNewline).map { String($0).aiTrimmed }.filter { !$0.isEmpty }
    }

    private var defaultChoice: Binding<String?> {
        Binding(get: { field.defaultSource == nil ? field.defaultValue : nil }, set: { value in
            field.defaultSource = value == nil ? .targetLanguage : nil
            if let value { field.defaultValue = value }
        })
    }

    var body: some View {
        Text(existing ? "编辑参数" : "添加参数").font(.headline)
        Grid(alignment: .leading, verticalSpacing: 9) {
            GridRow { Text("名称"); TextField("例如，语气", text: $field.label) }
            GridRow {
                Text("标识")
                TextField("tone", text: $field.key).disabled(existing)
                    .help("英文字母、数字和下划线，不能以数字开头。创建后固定，避免引用失效。")
            }
            GridRow {
                Text("类型")
                Picker("类型", selection: $field.kind) {
                    ForEach(ActionParameter.Kind.allCases, id: \.self) { Text($0.label).tag($0) }
                }.labelsHidden().pickerStyle(.segmented)
            }
            switch field.kind {
            case .choice:
                GridRow(alignment: .top) {
                    Text("选项")
                    VStack(alignment: .leading, spacing: 4) {
                        TextEditor(text: $options).font(.body).frame(height: 76)
                            .overlay(RoundedRectangle(cornerRadius: 4).strokeBorder(.quaternary))
                        Text("每行一个选项").font(.caption).foregroundStyle(.secondary)
                    }
                }
                if !choices.isEmpty {
                    GridRow {
                        Text("默认值")
                        Picker("默认值", selection: defaultChoice) {
                            if !script {
                                Text("跟随设置 · 目标语言").tag(String?.none)
                                Divider()
                            }
                            ForEach(Array(choices.enumerated()), id: \.offset) { _, option in
                                Text(verbatim: option).tag(Optional(option))
                            }
                        }.labelsHidden()
                    }
                }
            case .text:
                GridRow { Text("默认值"); TextField("留空则运行时必填", text: $field.defaultValue) }
            case .toggle:
                GridRow {
                    Text("默认值")
                    Toggle("开启", isOn: Binding(get: { field.defaultValue == "true" },
                                              set: { field.defaultValue = String($0) }))
                }
            }
        }.textFieldStyle(.roundedBorder)
            .onAppear { options = field.options.joined(separator: "\n") }
            .onChange(of: choices) {
                if field.kind == .choice, !choices.contains(field.defaultValue) { field.defaultValue = choices.first ?? "" }
            }
            .onChange(of: field.kind) {
                field.defaultSource = nil
                switch field.kind {
                case .choice: field.defaultValue = choices.first ?? ""
                case .text: field.defaultValue = ""
                case .toggle: field.defaultValue = "false"
                }
            }
            .floatingFeedback(error) { error = nil }
        HStack {
            Spacer()
            Button("取消", action: cancel)
            Button(existing ? "完成" : "添加并插入") {
                field.key = field.key.aiTrimmed
                field.label = field.label.aiTrimmed
                field.options = field.kind == .choice ? choices : []
                do {
                    try ActionParameter.validate(fields.filter { $0.id != field.id } + [field])
                    save(field)
                } catch { self.error = error.localizedDescription }
            }.buttonStyle(.borderedProminent)
        }
    }
}
