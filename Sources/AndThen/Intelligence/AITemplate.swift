import Foundation

struct AITemplate: Identifiable, Codable, Equatable, Sendable {
    var id = UUID()
    var name = ""
    var body = ""
    var pinned = false
    var modelID: UUID?
    var parameters: [ActionParameter]?

    func inputs(language: String?) -> [ActionParameter] {
        (parameters ?? []).filter { body.contains($0.token) }.map { field in
            guard field.kind == .choice, field.defaultSource == .targetLanguage,
                  let language, !language.aiTrimmed.isEmpty else { return field }
            var resolved = field
            resolved.defaultValue = language
            if !resolved.options.contains(language) { resolved.options.append(language) }
            return resolved
        }
    }

    static let defaults = [
        AITemplate(
            id: UUID(uuidString: "00000000-0000-4000-8000-000000000001")!, name: "翻译",
            body: "将下文译成{{param.language}}，保留段落和代码。只输出译文。\n{{text}}", pinned: true,
            parameters: [ActionParameter(
                id: UUID(uuidString: "00000000-0000-4000-8000-000000000201")!,
                key: "language", label: "目标语言", kind: .choice, options: ["英语", "简体中文", "日语"],
                defaultValue: "简体中文", defaultSource: .targetLanguage)]),
        AITemplate(
            id: UUID(uuidString: "00000000-0000-4000-8000-000000000002")!, name: "提炼要点",
            body: "从以下内容提炼最多三条要点，保留关键数字。\n{{text}}", pinned: true),
        AITemplate(
            id: UUID(uuidString: "00000000-0000-4000-8000-000000000003")!, name: "解释报错",
            body: "请阅读这张截图，优先关注圈出的地方。解释报错并给出第一步排查建议。\n{{image}}"),
        AITemplate(
            id: UUID(uuidString: "00000000-0000-4000-8000-000000000004")!, name: "看图回答",
            body: "请根据图片回答我的问题。\n{{image}}\n问题是 {{input}}"),
        AITemplate(
            id: UUID(uuidString: "00000000-0000-4000-8000-000000000005")!, name: "整理截图文字",
            body: "按原有层级整理以下识别内容。\n{{ocr}}"),
    ]
    static let freeID = UUID(uuidString: "00000000-0000-4000-8000-000000000000")!
    static func free(_ input: AIInput) -> Self {
        var tokens = [String]()
        if !input.images.isEmpty { tokens.append("{{image}}") }
        if input.text?.aiTrimmed.isEmpty == false { tokens.append("{{text}}") }
        tokens.append("{{input}}")
        return Self(id: freeID, name: "自由提问", body: tokens.joined(separator: "\n"))
    }
    var isFree: Bool { id == Self.freeID }
    enum Field: String, CaseIterable, Sendable {
        case text, image, input, ocr, clipboard, app, url, language
        var label: String {
            switch self {
            case .text: return String(localized: "输入文字")
            case .image: return String(localized: "图片")
            case .input: return String(localized: "问题")
            case .ocr: return String(localized: "识别文字")
            case .clipboard: return String(localized: "剪贴板文字")
            case .app: return String(localized: "来源应用")
            case .url: return String(localized: "网页地址")
            case .language: return String(localized: "目标语言")
            }
        }
        var token: String { "{{" + rawValue + "}}" }
        var explanation: String {
            switch self {
            case .text: return String(localized: "选文、选中记录的纯文本或明确选用的回答。图片没有配套文字时可手填。")
            case .image: return String(localized: "按预览顺序插入全部图片。截图使用带标注的合成图。正文中只能出现一次。")
            case .input: return String(localized: "执行模板时要填写的问题或指令。")
            case .ocr: return String(localized: "当前图片有效的本地识别文字。单独引用时不发送图片，原件离线仍可使用。")
            case .clipboard: return String(localized: "提交核对时读取一次当前剪贴板纯文本，确认后才发送。重试沿用快照。")
            case .app: return String(localized: "本次输入关联的来源应用。历史记录按选择的复制事件取值。")
            case .url: return String(localized: "与来源应用同一次输入的网页地址，发送前可核对。")
            case .language: return String(localized: "设置中的目标语言，可在本次执行时修改。")
            }
        }
    }
    enum Part {
        case literal(String)
        case field(Field)
        case parameter(String)
    }
    var fields: [Field] { Field.allCases.filter { body.contains($0.token) } }

    /// Eligibility follows parsed variables, independent of the localized title.
    func canRunInTip(_ input: AIInput) -> Bool {
        guard !isFree, input.images.isEmpty, input.beforeSend == nil, input.onAbandon == nil,
            input.text?.aiTrimmed.isEmpty == false, let parts = try? parts() else { return false }
        var usesText = false
        for case .field(let field) in parts {
            if field == .text { usesText = true }
            else if field != .language { return false }
        }
        return usesText
    }

    func allows(_ input: AIInput) -> Bool {
        allows(text: input.text != nil, imageCount: input.images.count, ocr: input.ocr)
    }

    func allows(text: Bool, imageCount: Int, ocr textOCR: String?, requireImageField: Bool = false) -> Bool {
        guard let parts = try? parts() else { return false }
        var image = false, ocr = false
        for case .field(let field) in parts {
            if field == .image { image = true }
            if field == .ocr { ocr = true }
        }
        if imageCount > 1 { return image && !ocr }
        if requireImageField && imageCount > 0 && !image { return false }
        if image && imageCount == 0 && (text || textOCR != nil) { return false }
        if ocr && textOCR?.aiTrimmed.isEmpty != false { return false }
        return true
    }

    var inputSummary: String {
        let used = fields
        var labels: [String] = []
        if used.contains(.image) { labels.append(used.contains(.ocr) ? String(localized: "单图") : String(localized: "图片")) }
        if used.contains(.ocr) { labels.append(used.contains(.image) ? String(localized: "OCR 文字") : String(localized: "OCR 文字（不发图）")) }
        for field in used where field != .image && field != .ocr { labels.append(field.label) }
        let count = inputs(language: nil).count
        if count > 0 { labels.append(String(localized: "\(count) 个参数")) }
        return labels.joined(separator: " · ")
    }

    func defaultWarning(_ settings: AISettings) -> String? {
        guard modelID == nil else { return nil }
        guard let target = settings.target(settings.defaultModelID) else {
            return String(localized: "未设置可用的默认模型。模板可先保存，发送前需选择模型。")
        }
        if fields.contains(.image), target.model.maxImages == 0 {
            return String(localized: "默认模型仅支持文字。发送前请改选支持图片的模型。")
        }
        return nil
    }

    func parts() throws -> [Part] {
        let parameters = parameters ?? []
        try ActionParameter.validate(parameters)
        var remaining = body[...]
        var result = [Part]()
        var keys = [Field]()
        while let open = remaining.range(of: "{{") {
            let prefix = remaining[..<open.lowerBound]
            guard !prefix.contains("}}"), let close = remaining[open.upperBound...].range(of: "}}"),
                !remaining[close.upperBound...].hasPrefix("}")
            else { throw AIError(String(localized: "变量括号不匹配。")) }
            if !prefix.isEmpty { result.append(.literal(String(prefix))) }
            let key = String(remaining[open.upperBound..<close.lowerBound])
            if key.hasPrefix("param."), let parameter = parameters.first(where: { "param." + $0.key == key }) {
                result.append(.parameter(parameter.key))
                remaining = remaining[close.upperBound...]
                continue
            }
            guard let field = Field(rawValue: key) else {
                if key.utf8.count > 48 || key.contains(where: \.isNewline) {
                    throw AIError(String(localized: "无法识别变量。请检查双花括号中的内容。"))
                }
                throw AIError(String(localized: "未知变量 {{\(key)}}。"))
            }
            keys.append(field)
            result.append(.field(field))
            remaining = remaining[close.upperBound...]
        }
        guard !remaining.contains("}}") else { throw AIError(String(localized: "变量括号不匹配。")) }
        if !remaining.isEmpty { result.append(.literal(String(remaining))) }
        if keys.isEmpty && inputs(language: nil).isEmpty { throw AIError(String(localized: "请插入至少一个变量。")) }
        if keys.filter({ $0 == .image }).count > 1 { throw AIError(String(localized: "{{image}} 只能出现一次，按所选顺序插入全部图片。")) }
        return result
    }

    func validate(in settings: AISettings) throws {
        guard !name.aiTrimmed.isEmpty, name.aiTrimmed != "自由提问",
            !settings.templates.contains(where: { $0.id != id && $0.name == name.aiTrimmed })
        else {
            throw AIError(String(localized: "请输入未使用的模板名称。"))
        }
        _ = try parts()
        if let modelID {
            guard let model = settings.target(modelID)?.model else { throw AIError(String(localized: "指定的模型已不可用，请重新选择。")) }
            if fields.contains(.image) && model.maxImages == 0 { throw AIError(String(localized: "此模型只支持文字，请选择图像模型。")) }
        }
    }

    /// A single pass over the original template. Neither snippets nor user input are parsed twice.
    func expand(values: [Field: String], images: [AIImage], arguments: [String: String] = [:],
                preview: Bool = false) throws -> AIPrompt {
        let inputs = inputs(language: values[.language])
        let parameters = try ActionParameter.values(inputs, overrides: arguments,
                                                    placeholder: preview ? { String(localized: "〔待补充\($0)〕") } : nil)
        var result = AIPrompt()
        var after = false
        for part in try parts() {
            let value: String
            switch part {
            case .literal(let literal): value = literal
            case .parameter(let key):
                guard let argument = parameters[key] else { throw AIError(String(localized: "请检查模板参数。")) }
                value = argument
            case .field(.image):
                if !images.isEmpty {
                    result.images = images
                    after = true
                    continue
                }
                guard preview else { throw AIError(String(localized: "请添加图片。")) }
                value = String(localized: "〔图片〕")
            case .field(let field):
                if let text = values[field], !text.aiTrimmed.isEmpty {
                    value = text
                } else if preview {
                    value = field == .clipboard ? String(localized: "〔发送时读取剪贴板〕") : String(localized: "〔待补充\(field.label)〕")
                } else {
                    throw AIError(String(localized: "缺少\(field.label)，请补充后再发送。"))
                }
            }
            if after { result.after.append(value) } else { result.before.append(value) }
        }
        return result
    }
}
