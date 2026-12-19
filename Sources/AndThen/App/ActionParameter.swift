import Foundation

struct ActionParameter: Identifiable, Codable, Equatable, Sendable {
    enum Kind: String, Codable, CaseIterable, Sendable {
        case choice, text, toggle
        var label: String {
            switch self {
            case .choice: "下拉选项"
            case .text: "文字"
            case .toggle: "开关"
            }
        }
    }

    var id = UUID()
    var key: String
    var label: String
    var kind: Kind
    var options: [String] = []
    var defaultValue = ""
    enum DefaultSource: String, Codable, Sendable {
        case targetLanguage
    }
    var defaultSource: DefaultSource?

    var token: String { "{{param." + key + "}}" }
    var scriptExpression: String { "params." + key }

    static func validate(_ fields: [Self]) throws {
        guard Set(fields.map(\.key)).count == fields.count, Set(fields.map(\.id)).count == fields.count else {
            throw AIError("参数标识不能重复。")
        }
        for field in fields {
            guard !field.label.aiTrimmed.isEmpty else { throw AIError("请填写参数名称。") }
            guard field.key.wholeMatch(of: #/[A-Za-z_][A-Za-z0-9_]*/#) != nil, field.key != "__proto__" else {
                throw AIError("参数标识请使用英文字母、数字和下划线，不能以数字开头。")
            }
            switch field.kind {
            case .choice:
                guard !field.options.isEmpty, field.options.allSatisfy({ !$0.aiTrimmed.isEmpty }),
                      Set(field.options).count == field.options.count, field.options.contains(field.defaultValue)
                else { throw AIError("请填写不重复的选项，并选择默认值。") }
            case .toggle:
                guard ["true", "false"].contains(field.defaultValue) else { throw AIError("请选择开关默认值。") }
            case .text: break
            }
        }
    }

    static func values(_ fields: [Self], overrides: [String: String], preview: Bool = false) throws -> [String: String] {
        try validate(fields)
        var result = [String: String]()
        for field in fields {
            var value = overrides[field.key] ?? field.defaultValue
            switch field.kind {
            case .choice:
                guard field.options.contains(value) else { throw AIError("请重新选择「\(field.label)」。") }
            case .toggle:
                guard value == "true" || value == "false" else { throw AIError("请重新设置「\(field.label)」。") }
            case .text:
                if value.aiTrimmed.isEmpty {
                    guard preview else { throw AIError("请填写「\(field.label)」。") }
                    value = "〔待补充\(field.label)〕"
                }
            }
            result[field.key] = value
        }
        guard overrides.keys.allSatisfy({ result[$0] != nil }) else { throw AIError("参数已变更，请重新选择。") }
        return result
    }
}
