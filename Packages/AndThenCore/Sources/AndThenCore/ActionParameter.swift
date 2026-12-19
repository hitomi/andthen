import Foundation

public struct ActionParameter: Identifiable, Codable, Equatable, Sendable {
    public enum Kind: String, Codable, CaseIterable, Sendable {
        case choice, text, toggle
    }

    public enum DefaultSource: String, Codable, Sendable {
        case targetLanguage
    }

    public enum Issue: Error, Equatable, Sendable {
        case duplicate, missingLabel, invalidKey, invalidOptions, invalidDefault
        case invalidChoice(String), invalidToggle(String), required(String), unknownOverride
    }

    public var id: UUID
    public var key: String
    public var label: String
    public var kind: Kind
    public var options: [String]
    public var defaultValue: String
    public var defaultSource: DefaultSource?

    public init(id: UUID = UUID(), key: String, label: String, kind: Kind, options: [String] = [],
                defaultValue: String = "", defaultSource: DefaultSource? = nil) {
        self.id = id
        self.key = key
        self.label = label
        self.kind = kind
        self.options = options
        self.defaultValue = defaultValue
        self.defaultSource = defaultSource
    }

    public var token: String { "{{param." + key + "}}" }
    public var scriptExpression: String { "params." + key }

    public static func validate(_ fields: [Self]) throws {
        guard Set(fields.map(\.key)).count == fields.count, Set(fields.map(\.id)).count == fields.count else {
            throw Issue.duplicate
        }
        for field in fields {
            guard !field.label.isBlank else { throw Issue.missingLabel }
            guard field.key.wholeMatch(of: #/[A-Za-z_][A-Za-z0-9_]*/#) != nil, field.key != "__proto__" else {
                throw Issue.invalidKey
            }
            switch field.kind {
            case .choice:
                guard !field.options.isEmpty, !field.options.contains(where: \.isBlank),
                      Set(field.options).count == field.options.count, field.options.contains(field.defaultValue)
                else { throw Issue.invalidOptions }
            case .toggle:
                guard ["true", "false"].contains(field.defaultValue) else { throw Issue.invalidDefault }
            case .text: break
            }
        }
    }

    public static func values(_ fields: [Self], overrides: [String: String],
                              placeholder: ((String) -> String)? = nil) throws -> [String: String] {
        try validate(fields)
        var result = [String: String]()
        for field in fields {
            var value = overrides[field.key] ?? field.defaultValue
            switch field.kind {
            case .choice:
                guard field.options.contains(value) else { throw Issue.invalidChoice(field.label) }
            case .toggle:
                guard value == "true" || value == "false" else { throw Issue.invalidToggle(field.label) }
            case .text:
                if value.isBlank {
                    guard let placeholder else { throw Issue.required(field.label) }
                    value = placeholder(field.label)
                }
            }
            result[field.key] = value
        }
        guard overrides.keys.allSatisfy({ result[$0] != nil }) else { throw Issue.unknownOverride }
        return result
    }
}

private extension String {
    var isBlank: Bool { trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
}
