import Foundation
import Synchronization

/// A single edit may span multiple debounced writes. An earlier write can
/// finish after the next keystroke. Advance the comparison base inside the
/// same critical section as the save, never in a delayed UI callback.
final class NoteDraft: Sendable {
    let id: UUID
    let original: String
    fileprivate let expected: Mutex<String>
    @MainActor var submitted = false

    init(id: UUID, original: String) {
        self.id = id
        self.original = original
        expected = Mutex(original)
    }
}

extension LibraryStore {
    @concurrent func autosave(_ draft: NoteDraft, text: String) async throws -> LibraryItem {
        try locked {
            try Task.checkCancellation()
            return try saveNote(draft, text: text)
        }
    }

    func saveNote(_ draft: NoteDraft, text: String) throws -> LibraryItem {
        try locked {
            guard var latest = try item(id: draft.id, withEvents: false), latest.kind == .note else {
                throw InputFailure.deleted
            }
            return try draft.expected.withLock { expected in
                if !latest.text.utf8.elementsEqual(text.utf8) {
                    guard latest.text.utf8.elementsEqual(expected.utf8) else {
                        throw LibraryError.conflict(String(localized: "笔记已在别处更新，当前草稿尚未保存。"))
                    }
                    latest.text = text
                    latest.title = String(text.prefix(48).prefix { !$0.isNewline })
                    latest.lastUsed = Date()
                    latest = try save(latest)
                }
                expected = text
                return latest
            }
        }
    }

    func saveNoteCopy(of id: UUID, text: String) throws -> (copy: LibraryItem, original: LibraryItem?) {
        try locked {
            let original = try item(id: id, withEvents: false)
            let copy = try save(LibraryItem(
                kind: .note, title: String(text.prefix(48).prefix { !$0.isNewline }), text: text))
            return (copy, original)
        }
    }

    func saveConversation(_ conversation: AIConversation, firstSource: AIInput? = nil) throws {
        try locked {
            try firstSource?.verifySource(in: self, template: conversation.template)
            let existing = try item(id: conversation.id)
            guard existing != nil || firstSource != nil else { throw AIError(String(localized: "该会话已删除。")) }
            _ = try save(conversation.record(merging: existing))
        }
    }

    @concurrent func saveProgress(_ conversation: AIConversation) async throws {
        try locked {
            // A stop/final checkpoint cancels the queued write before taking
            // this same lock. A writer already inside finishes first.
            try Task.checkCancellation()
            try saveConversation(conversation)
        }
    }
}
