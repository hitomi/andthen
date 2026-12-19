import Foundation
import Synchronization

private struct PinDocumentCopy: Codable {
    // The same document can be pinned twice and independently edited. A
    // missing composite must never silently turn an edited copy into its
    // unredacted original. Older copies predate this field.
    private struct Contents: Codable {
        let pinID: UUID
        let original: Int
        let composite: Int?
        let markup: Int?
        let hashes: [String]?
    }
    private let contents: Contents?
    let id: UUID
    // Older copies carried the full base image inline, even across sibling pins.
    private let original: Data?
    let composite: Data?
    let markup: Data?
    let screenRect: CGRect?

    init(_ document: CaptureDocument, pinID: UUID, baseHash: String) {
        id = document.id
        original = nil
        composite = document.original == document.composite ? nil : document.composite
        markup = document.markup
        screenRect = document.screenRect
        contents = Contents(pinID: pinID, original: document.original.count, composite: composite?.count, markup: markup?.count,
                            hashes: Self.hashes(baseHash, composite, markup))
    }

    // Lengths alone do not distinguish two equally sized valid images.
    // Compute only on document save/restore, never on a window move.
    private static func hashes(_ baseHash: String, _ composite: Data?, _ markup: Data?) -> [String] {
        [baseHash] + [composite, markup].compactMap { $0.map(LibraryDigest.hash) }
    }

    func document(for pinID: UUID, base: (hash: String, bytes: Data)?) throws -> CaptureDocument {
        guard (original == nil) != (base == nil), let original = original ?? base?.bytes else {
            throw LibraryError.damaged(String(localized: "贴图恢复底图缺失或不匹配"))
        }
        if let contents {
            guard contents.pinID == pinID, contents.original == original.count,
                  contents.composite == composite?.count, contents.markup == markup?.count,
                  contents.hashes == nil || contents.hashes == Self.hashes(base?.hash ?? LibraryDigest.hash(original), composite, markup)
            else { throw LibraryError.damaged(String(localized: "贴图恢复副本与窗口或标注不匹配")) }
        } else if composite == nil, try CaptureMarkup.decode(markup).marks.contains(where: { $0.tool.isMask }) {
            // Legacy copies have no manifest. A sealed mask already belongs
            // to flattened pixels, but editable redactions need a composite.
            throw LibraryError.damaged(String(localized: "旧贴图缺少已遮挡的合成图"))
        }
        return CaptureDocument(id: id, original: original, composite: composite ?? original,
                               markup: markup, screenRect: screenRect)
    }
}

final class PinRecovery: Sendable {
    let store: LibraryStore
    private let states = "pin-state"
    private let documents = "pin-document"
    private let bases = "pin-base"
    private let references = "pin-base-ref"
    private enum Change: Sendable {
        case save(PinState, CaptureDocument?)
        case remove
    }
    private let pending = Mutex([UUID: Change]())

    init(store: LibraryStore) { self.store = store }

    func save(_ state: PinState, document: CaptureDocument?) throws {
        try pending.withLock { changes in
            // A later change to position or opacity must not discard a failed edit.
            var image = document
            if image == nil, case let .save(_, previous) = changes[state.id] { image = previous }
            let update = Change.save(state, image)
            changes[state.id] = update
            try write(update, id: state.id)
            changes[state.id] = nil
        }
    }

    private func write(_ update: Change, id: UUID) throws {
        let key = id.uuidString
        switch update {
        case let .save(state, image):
            let encoder = PropertyListEncoder()
            var changes: [(String, String, Data?)] = [(states, key, try encoder.encode(state))]
            guard let image else { return try store.setValues(changes) }
            let hash = LibraryDigest.hash(image.original)
            let copy = PinDocumentCopy(image, pinID: id, baseHash: hash)
            changes.append((documents, key, try encoder.encode(copy)))
            try commit(changes, for: key, base: (hash, image.original))
        case .remove:
            try commit([(states, key, nil), (documents, key, nil)], for: key, base: nil)
        }
    }

    // Keep the last-reference decision and all writes under the same store
    // lock, even when another recovery instance operates on this library.
    private func commit(_ changes: [(String, String, Data?)], for key: String,
                        base: (hash: String, bytes: Data)?) throws {
        try store.locked {
            var updates = changes
            let refs = try store.values(namespace: references)
            let next = base.map { Data($0.hash.utf8) }
            if let base, try store.value(namespace: bases, key: base.hash) != base.bytes {
                updates.append((bases, base.hash, base.bytes))
            }
            if refs[key] != next {
                updates.append((references, key, next))
                if let old = refs[key], !refs.contains(where: { $0.key != key && $0.value == old }),
                   let hash = String(data: old, encoding: .utf8) {
                    updates.append((bases, hash, nil))
                }
            }
            try store.setValues(updates)
        }
    }

    func retryFailedWrites(forSources sources: Set<UUID>? = nil) throws {
        try pending.withLock { changes in
            // A single bad document must not block a different window's save
            // or close. Keep failed entries only, and still signal an unsafe quit.
            var failure: Error?
            for (id, update) in changes {
                if let sources {
                    guard case let .save(state, _) = update, let source = state.sourceID,
                          sources.contains(source) else { continue }
                }
                do {
                    try write(update, id: id)
                    changes[id] = nil
                } catch {
                    if failure == nil { failure = error }
                }
            }
            if let failure { throw failure }
        }
    }

    func restore(_ onIssue: (Error) -> Void) throws -> [(PinState, CaptureDocument?)] {
        let decoder = PropertyListDecoder()
        var loaded: [String: Data] = [:]
        let saved = try store.values(namespace: states)
        return saved.compactMap { key, data -> (PinState, CaptureDocument?)? in
            do {
                var state = try decoder.decode(PinState.self, from: data)
                guard state.id.uuidString == key else { throw LibraryError.damaged(String(localized: "贴窗标识")) }
                guard state.canRestore else { throw LibraryError.damaged(String(localized: "贴窗位置或取色数据")) }
                state.normalizeControls()
                if state.text != nil || state.video != nil { return (state, nil) }
                let document = try store.locked {
                    guard let bytes = try store.value(namespace: documents, key: key) else {
                        throw LibraryError.damaged(String(localized: "缺少贴图恢复副本"))
                    }
                    let copy = try decoder.decode(PinDocumentCopy.self, from: bytes)
                    guard let ref = try store.value(namespace: references, key: key) else {
                        return try copy.document(for: state.id, base: nil)
                    }
                    let hash = String(decoding: ref, as: UTF8.self)
                    if let existing = loaded[hash] { return try copy.document(for: state.id, base: (hash, existing)) }
                    guard let base = try store.value(namespace: bases, key: hash), LibraryDigest.hash(base) == hash else {
                        throw LibraryError.damaged(String(localized: "贴图恢复底图缺失或不匹配"))
                    }
                    loaded[hash] = base
                    return try copy.document(for: state.id, base: (hash, base))
                }
                return (state, document)
            } catch {
                onIssue(error)
                return nil
            }
        }.sorted { $0.0.created < $1.0.created }
    }

    func remove(_ id: UUID) throws {
        try pending.withLock { changes in
            changes[id] = .remove
            try write(.remove, id: id)
            changes[id] = nil
        }
    }
}
