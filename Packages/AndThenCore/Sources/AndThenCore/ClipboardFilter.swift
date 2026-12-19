import Foundation

public enum ClipboardCategory: String, CaseIterable, Codable, Sendable {
    case all, text, image, files, favorites
}

/// A display label is never a predicate. Decoding an unknown category fails
/// before either a list query or a pending removal can be constructed.
public struct ClipboardFilter: Equatable, Sendable {
    public let category: ClipboardCategory
    public let query: String
    public var term: String { query.trimmingCharacters(in: .whitespacesAndNewlines) }
    public var isFiltered: Bool { category != .all || !term.isEmpty }

    public init(query: String = "", category: ClipboardCategory = .all) {
        self.query = query
        self.category = category
    }
}
