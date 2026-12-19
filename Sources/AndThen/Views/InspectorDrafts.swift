import SwiftUI

// A split-view resize or a change of selection can destroy the inspector.
// Keep only edited fields in memory. Never retain the record's image or timeline.
@MainActor @Observable final class InspectorDrafts {
    private struct Edit {
        let base: String
        var text: String
    }
    private var tags: [UUID: Edit] = [:]
    private var comments: [UUID: Edit] = [:]

    func contains(_ id: UUID) -> Bool { tags[id] != nil || comments[id] != nil }

    func discard(_ id: UUID) {
        tags[id] = nil
        comments[id] = nil
    }

    func tagField(_ item: LibraryItem) -> Binding<String> {
        field(\.tags, id: item.id, saved: item.tags.joined(separator: "，"))
    }

    func commentField(_ item: LibraryItem) -> Binding<String> {
        field(\.comments, id: item.id, saved: item.comment)
    }

    private func field(_ key: ReferenceWritableKeyPath<InspectorDrafts, [UUID: Edit]>,
                       id: UUID, saved: String) -> Binding<String> {
        Binding(get: { self[keyPath: key][id]?.text ?? saved }, set: { text in
            let base = self[keyPath: key][id]?.base ?? saved
            self[keyPath: key][id] = text.utf8.elementsEqual(saved.utf8) ? nil : Edit(base: base, text: text)
        })
    }

    func save(_ id: UUID, in store: LibraryStore) throws {
        guard contains(id) else { return }
        try store.updateDetails(id: id) { latest in
            if let draft = comments[id] {
                guard latest.comment.utf8.elementsEqual(draft.base.utf8) ||
                      latest.comment.utf8.elementsEqual(draft.text.utf8) else {
                    throw LibraryError.conflict(String(localized: "其他操作已更新备注。草稿仍保留，可先复制，再撤销改动以查看新备注。"))
                }
                latest.comment = draft.text
            }
            if let draft = tags[id] {
                var proposed = [String]()
                for part in draft.text.split(whereSeparator: { ",，".contains($0) }) {
                    let name = part.trimmingCharacters(in: .whitespacesAndNewlines)
                    if !name.isEmpty && !proposed.contains(name) { proposed.append(name) }
                }
                let original = draft.base.split(separator: "，").map(String.init)
                // Batch tagging only appends. Retain additions made after typing began.
                for tag in latest.tags where !original.contains(tag) && !proposed.contains(tag) {
                    proposed.append(tag)
                }
                latest.tags = proposed
            }
        }
        discard(id)
    }
}
