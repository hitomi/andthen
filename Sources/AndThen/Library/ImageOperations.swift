import Foundation

struct RecognitionTarget: Equatable, Sendable {
    let id: UUID
    let version: Int
    let imageID: String
    let markup: Data?

    func matches(_ item: LibraryItem) -> Bool {
        id == item.id && version == item.version && imageID == item.imageID && markup == item.markup
    }

    func current(in store: LibraryStore) throws -> LibraryItem {
        try Task.checkCancellation()
        guard let current = try store.item(id: id, withEvents: false), matches(current) else {
            throw InputFailure.deleted
        }
        try Task.checkCancellation()
        return current
    }
}

extension LibraryStore {
    func saveCapture(_ doc: CaptureDocument, images: LibraryImageWrite, title: String?, source: String?,
                     terms: [String], thumbnail: Data?) throws -> LibraryItem {
        return try locked {
            let existing = try item(id: doc.id, withEvents: false)
            guard existing?.kind == nil || existing?.kind == .capture else { throw InputFailure.deleted }
            if let origin = doc.editOrigin, origin.id == doc.id,
                existing.map(CaptureEditRevision.init) != origin {
                throw InputFailure.deleted
            }
            if let existing, existing.imageID == images.imageID, existing.originalID == images.originalID,
               existing.markup == doc.markup {
                // A retry can repair missing bytes without creating a new image generation.
                return try saveWithImages(existing, images: images, unchangedCapture: true)
            }
            let date = Date()
            var record =
                existing
                ?? LibraryItem(
                    id: doc.id, kind: .capture,
                    title: title ?? (String(localized: "截图 \(date.formatted(.dateTime.month().day().hour().minute().second()))")),
                    created: date, lastUsed: date, source: source)
            record.searchTerms = terms
            record.markup = doc.markup
            record.thumbnail = thumbnail
            record.ocr = nil
            if existing != nil {
                guard record.version < Int.max else { throw InputFailure.deleted }
                record.version += 1
            }
            return try saveWithImages(record, images: images)
        }
    }

    func commitRecognition(_ text: String, for target: RecognitionTarget) throws {
        try locked {
            let latest = try target.current(in: self)
            guard latest.ocr?.utf8.elementsEqual(text.utf8) != true else { return }
            guard try updateOCR(id: target.id, version: target.version, text: text) else {
                throw InputFailure.deleted
            }
        }
    }

    /// An old composite can remain readable after a redaction, particularly
    /// if another clipboard entry refers to the same image bytes.
    func checkExport(_ snapshot: LibraryItem) throws {
        let latest = try item(id: snapshot.id, withEvents: false)
        guard let latest else { throw LibraryError.missingRecord }
        guard latest.kind == snapshot.kind, latest.version == snapshot.version,
              latest.imageID == snapshot.imageID, latest.markup == snapshot.markup else {
            throw LibraryError.conflict(String(localized: "图片已修改，请重新选择后再处理。"))
        }
    }

    func exportBytes(for snapshot: LibraryItem) throws -> Data {
        guard let id = snapshot.imageID else { throw LibraryError.invalid(String(localized: "不是图片记录。")) }
        return try locked {
            try checkExport(snapshot)
            if let bytes = try image(id: id) { return bytes }
            let volumes = try volumeNumbers(imageID: id)
            let reason = volumes.isEmpty ? String(localized: "原图缺失") : String(localized: "原图离线，请接回卷 ") + volumes.map(String.init).joined(separator: "、")
            throw LibraryError.invalid(reason)
        }
    }
}
