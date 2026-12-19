import Foundation

/// Compute each digest once before taking the catalog lock. Distinct originals
/// keep their own entry so an interruption can be recovered by hash alone.
struct LibraryImageWrite {
    let imageID: String
    let originalID: String?
    let sources: [(id: String, bytes: Data)]

    init(image: Data, original: Data?) throws {
        guard !image.isEmpty && original?.isEmpty != true else {
            throw LibraryError.invalid(String(localized: "图片为空，记录未保存。"))
        }
        imageID = LibraryDigest.hash(image)
        if let original, original != image {
            let digest = LibraryDigest.hash(original)
            originalID = digest
            sources = [(imageID, image), (digest, original)]
        } else {
            originalID = original == nil ? nil : imageID
            sources = [(imageID, image)]
        }
    }
}

private struct PendingLibraryWrite: Codable {
    var item: LibraryItem
    var event: UsageEvent?

    var imageIDs: Set<String> {
        Set([item.imageID, item.originalID].compactMap { $0 } + item.attachments)
    }
}

extension LibraryStore {
    // A pending intent can include a full thumbnail and formatted clipboard
    // payload. Materialize only the keys, never every pending payload at once.
    private func pendingKeys() throws -> [String] {
        try db.rows("SELECT id FROM pending_writes") { $0.string(0) }
    }

    private func pendingWrite(_ key: String) throws -> PendingLibraryWrite {
        let bytes = try db.rows("SELECT intent FROM pending_writes WHERE id=?", [.text(key)]) { $0.data(0) }.first
        guard let bytes,
              let intent = try? PropertyListDecoder().decode(PendingLibraryWrite.self, from: bytes),
              intent.item.id.uuidString == key, let id = intent.item.imageID, !id.isEmpty else {
            throw LibraryError.damaged(String(localized: "未完成的图片记录 \(key.prefix(8))。"))
        }
        return intent
    }

    func pendingImageIDs() throws -> Set<String> {
        try locked {
            var ids = Set<String>()
            for key in try pendingKeys() { ids.formUnion(try pendingWrite(key).imageIDs) }
            return ids
        }
    }

    @discardableResult
    func saveWithImages(_ item: LibraryItem, image: Data, original: Data? = nil,
                        event: UsageEvent? = nil) throws -> LibraryItem {
        try saveWithImages(item, images: LibraryImageWrite(image: image, original: original), event: event)
    }

    /// The intent contains only the catalog fields and hashes, never a second
    /// copy of image bytes. The final catalog commit consumes it atomically.
    func saveWithImages(_ item: LibraryItem, images: LibraryImageWrite, event: UsageEvent? = nil,
                        unchangedCapture: Bool = false) throws -> LibraryItem {
        try locked {
            var pending = item
            pending.imageID = images.imageID
            if let id = images.originalID { pending.originalID = id }
            let intent = PendingLibraryWrite(item: pending, event: event)
            // Without incoming bytes we cannot repair an offline or damaged
            // reference. Do not create an unrecoverable intent in that case.
            for id in intent.imageIDs.subtracting(images.sources.map(\.id)) {
                try requireOriginal(id, item: pending)
            }
            let missing = try images.sources.filter { try !verifyImageCopy(id: $0.id, receivingOriginal: true) }
            if missing.isEmpty {
                if unchangedCapture, item.kind == .capture, event == nil,
                   try db.scalar("SELECT EXISTS(SELECT 1 FROM pending_writes WHERE id=?)",
                                 [.text(item.id.uuidString)]) == 0 { return item }
                return try finish(intent)
            }
            let bytes = try PropertyListEncoder().encode(intent)
            try db.run("INSERT OR REPLACE INTO pending_writes VALUES(?,?)",
                       [.text(item.id.uuidString), .blob(bytes)])
            for source in missing { try putImage(source.bytes, digest: source.id) }
            return try finish(intent)
        }
    }

    private func requireOriginal(_ id: String, item: LibraryItem) throws {
        guard try verifyImageCopy(id: id, receivingOriginal: false) else {
            let name = item.title.isEmpty ? String(item.id.uuidString.prefix(8)) : item.title
            throw LibraryError.conflict(String(localized: "「\(name)」尚缺原件 \(id.prefix(12))，未登记为完整记录。"))
        }
    }

    private func finish(_ intent: PendingLibraryWrite) throws -> LibraryItem {
        if intent.item.kind == .clipboard {
            return try addClipboard(intent.item, event: intent.event)
        }
        return try save(intent.item)
    }

    /// A second copy of an offline clipboard image gets a provisional ID.
    /// Deleting its deduplicated row must also cancel any uncommitted copies
    /// of that row, or reconnecting the old disk would resurrect the history.
    func discardPendingCopies(of deleted: Set<UUID>) throws {
        for key in try pendingKeys() {
            let item: LibraryItem
            do { item = try pendingWrite(key).item }
            catch LibraryError.damaged { continue } // Invalid intents cannot be replayed.
            guard item.kind == .clipboard, let digest = item.imageID else { continue }
            let owner = try db.rows("SELECT id FROM records WHERE fingerprint=?", [.text("image:" + digest)]) {
                try $0.uuid(0)
            }.first
            if let owner, deleted.contains(owner) {
                try db.run("DELETE FROM pending_writes WHERE id=?", [.text(key)])
            }
        }
    }

    func recoverPendingWrites() throws {
        try locked {
            clearRecoveryIssues()
            try recoverVolumes()
            for key in try pendingKeys() {
                do {
                    var intent = try pendingWrite(key)
                    for id in intent.imageIDs { try requireOriginal(id, item: intent.item) }
                    // A failed image edit need not prevent further inspector
                    // edits. Preserve those fields when the image comes back.
                    if intent.item.kind == .capture, let current = try item(id: intent.item.id, withEvents: false) {
                        intent.item.favorite = current.favorite
                        intent.item.tags = current.tags
                        intent.item.pinned = current.pinned
                        intent.item.comment = current.comment
                    }
                    _ = try finish(intent)
                } catch {
                    reportIssue(String(localized: "上次图片写入尚未完成。\(error.localizedDescription)"))
                }
            }
        }
    }
}
