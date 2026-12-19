import AndThenCore
import Foundation

typealias ActionParameter = AndThenCore.ActionParameter

extension ActionParameter {
    // A runtime override can add a custom language. Never translate custom
    // options or change the value inserted in the actual request.
    private var languageField: Self? {
        guard let original = AITemplate.defaults.first?.parameters?.first,
              id == original.id, key == original.key, kind == original.kind, label == original.label,
              defaultSource == original.defaultSource, options.starts(with: original.options) else { return nil }
        return original
    }

    var displayLabel: String { languageField == nil ? label : L10n.text(label) }
    func displayOption(_ option: String) -> String {
        languageField?.options.contains(option) == true ? L10n.text(option) : option
    }
}

extension ActionParameter.Kind {
    var label: String {
        switch self {
        case .choice: String(localized: "下拉选项")
        case .text: String(localized: "文字")
        case .toggle: String(localized: "开关")
        }
    }
}

extension ActionParameter.Issue: @retroactive LocalizedError {
    public var errorDescription: String? {
        switch self {
        case .duplicate: String(localized: "参数标识不能重复。")
        case .missingLabel: String(localized: "请填写参数名称。")
        case .invalidKey: String(localized: "参数标识请使用英文字母、数字和下划线，不能以数字开头。")
        case .invalidOptions: String(localized: "请填写不重复的选项，并选择默认值。")
        case .invalidDefault: String(localized: "请选择开关默认值。")
        case .invalidChoice(let label): String(localized: "请重新选择「\(label)」。")
        case .invalidToggle(let label): String(localized: "请重新设置「\(label)」。")
        case .required(let label): String(localized: "请填写「\(label)」。")
        case .unknownOverride: String(localized: "参数已变更，请重新选择。")
        }
    }
}
