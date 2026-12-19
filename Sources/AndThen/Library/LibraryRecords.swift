import Foundation

extension LibraryStore {
    private static let recordsQuery = """
        SELECT r.body, k.used, k.pinned, r.rowid
        FROM records r JOIN ranking k ON k.item=r.id
        """

    private func encode<T: Encodable>(_ value: T) throws -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
        return try encoder.encode(value)
    }

    private func imageClipboardKey(_ id: String) -> String { "image:" + id }

    /// The board already supplied the pixels. Read only the markup for this
    /// exact clipboard image, even when its volume is disconnected.
    func clipboardImageMarkup(for image: Data) throws -> Data? {
        let key = imageClipboardKey(LibraryDigest.hash(image))
        return try locked {
            try db.rows("""
                SELECT a.bytes FROM records r JOIN attachments a ON a.item=r.id
                WHERE r.fingerprint=? AND r.kind='clipboard' AND a.slot=1
                """, [.text(key)]) { $0.data(0) }.first
        }
    }

    private func clipboardKey(_ item: LibraryItem) throws -> String {
        if let image = item.imageID { return imageClipboardKey(image) }
        if !item.filePaths.isEmpty { return "files:" + LibraryDigest.hash(try encode(item.filePaths)) }
        // Fingerprints must not use Swift String equality or the search normalizer:
        // canonical equivalents can have different literal clipboard bytes.
        return "text:" + LibraryDigest.hash(Data(item.text.utf8))
    }

    private static func fields(_ item: LibraryItem) -> [String] {
        [item.title, item.text, item.source ?? "", item.url ?? "", item.ocr ?? "", item.comment]
            + item.filePaths + item.tags + item.searchTerms
    }

    func rebuildSearchIndex() throws {
        try locked {
            try db.transaction {
                try Self.rebuildSearchIndex(in: db, using: searchAdapter)
            }
        }
    }

    /// Called inside the install or explicit rebuild transaction. Normalized
    /// fields belong to the adapter and may themselves be missing or stale.
    static func rebuildSearchIndex(in db: LibrarySQLite, using adapter: any LibrarySearchAdapter) throws {
        try db.run(SearchCache.table)
        try db.run(SearchCache.longDocuments)
        try db.run("DELETE FROM searchable")
        try adapter.rebuild(in: db)
        let decoder = JSONDecoder()
        _ = try db.rows("SELECT rowid,body FROM records ORDER BY rowid") { row in
            let item = try decoder.decode(LibraryItem.self, from: row.data(1))
            try adapter.setFields(fields(item), id: row.integer(0), in: db)
        }
    }

    private func rowItem(_ row: SQLRow, withEvents: Bool) throws -> LibraryItem {
        var result = try JSONDecoder().decode(LibraryItem.self, from: row.data(0))
        result.lastUsed = Date(timeIntervalSince1970: row.real(1))
        result.pinned = row.isNull(2) ? nil : Date(timeIntervalSince1970: row.real(2))
        let key = SQLValue.text(result.id.uuidString)
        for (slot, data) in try db.rows("SELECT slot,bytes FROM attachments WHERE item=?", [key], {
            ($0.integer(0), $0.data(1))
        }) {
            switch slot {
            case 0: result.thumbnail = data
            case 1: result.markup = data
            case 2: result.metadata = data
            default: throw LibraryError.incompatible("未知的记录附件")
            }
        }
        if withEvents {
            // A single RTF or HTML payload may be referenced by thousands of
            // events. Keep one Data backing store per distinct format per read.
            var formats = [String: Data]()
            var unreadable = Set<String>()
            result.events = try db.rows("""
                SELECT body,format_hash FROM events WHERE item=? ORDER BY stamp DESC,serial DESC
                """, [key]) { eventRow in
                    var event = try JSONDecoder().decode(UsageEvent.self, from: eventRow.data(0))
                    if !eventRow.isNull(1) {
                        let hash = eventRow.string(1)
                        if formats[hash] == nil, !unreadable.contains(hash) {
                            let bytes = try db.rows("SELECT bytes FROM formats WHERE hash=?", [.text(hash)]) {
                                $0.data(0)
                            }.first
                            formats[hash] = bytes.flatMap { Self.verifiedFormat($0, hash: hash) }
                            if formats[hash] == nil { unreadable.insert(hash) }
                        }
                        event.payload = formats[hash]
                        if event.payload == nil { event.format = "原格式" }
                    }
                    return event
                }
        }
        return result
    }

    private func lookup(id: UUID, withEvents: Bool = true) throws -> LibraryItem? {
        try db.rows(Self.recordsQuery + " WHERE r.id=?", [.text(id.uuidString)]) {
            try rowItem($0, withEvents: withEvents)
        }.first
    }

    func item(id: UUID) throws -> LibraryItem? {
        try item(id: id, withEvents: true)
    }

    func item(id: UUID, withEvents: Bool) throws -> LibraryItem? {
        try locked { try lookup(id: id, withEvents: withEvents) }
    }

    // The reference index lives in the catalog even while all volumes are
    // detached. A conversation can own attachments without being an image,
    // so the browser still checks the actual record after narrowing the set.
    private static let ownsImage = "r.id IN (SELECT owner FROM image_refs)"

    private func orderedRows(kind: ItemKind?, query: String, creationOrder: Bool,
                             requiringImage: Bool = false, args: inout [SQLValue]) -> String {
        var sql = requiringImage ? " WHERE " + Self.ownsImage : " WHERE 1"
        if let kind {
            sql += " AND r.kind=?"
            args.append(.text(kind.rawValue))
        }
        sql += " " + searchAdapter.predicate(LibrarySearchText.query(query), parameters: &args)
        sql += !creationOrder && (kind == .clipboard || kind == .conversation)
            ? " ORDER BY k.pinned DESC,k.used DESC,r.rowid DESC"
            : " ORDER BY r.created DESC,r.rowid DESC"
        return sql
    }

    /// Freeze just the matching identities and their order for one filter pass.
    /// Subsequent pages must not re-run FTS or drift if a new copy arrives.
    func matchingIDs(kind: ItemKind? = nil, query: String = "", creationOrder: Bool = false,
                     requiringImage: Bool = false) throws -> [UUID] {
        try locked {
            var args = [SQLValue]()
            var sql = "SELECT r.id FROM records r"
            if !creationOrder && (kind == .clipboard || kind == .conversation) {
                sql += " JOIN ranking k ON k.item=r.id"
            }
            sql += orderedRows(kind: kind, query: query, creationOrder: creationOrder,
                               requiringImage: requiringImage, args: &args)
            return try db.rows(sql, args) { try $0.uuid(0) }
        }
    }

    /// A deleted record drops out without moving another item across a page boundary.
    func items(ids: ArraySlice<UUID>, withEvents: Bool = false, requiringImage: Bool = false) throws -> [LibraryItem] {
        guard !ids.isEmpty else { return [] }
        let page = String(decoding: try JSONEncoder().encode(Array(ids)), as: UTF8.self)
        return try locked {
            // Keep the small page on the outside of both indexed lookups.
            let sql = """
                SELECT r.body,k.used,k.pinned,r.rowid
                FROM json_each(?) page
                CROSS JOIN records r ON r.id=page.value
                CROSS JOIN ranking k ON k.item=r.id
                \(requiringImage ? "WHERE " + Self.ownsImage : "")
                ORDER BY page.key
                """
            return try db.rows(sql, [.text(page)]) { try rowItem($0, withEvents: withEvents) }
        }
    }

    func items(kind: ItemKind? = nil, query: String = "", limit: Int? = nil, offset: Int = 0,
               withEvents: Bool = true, creationOrder: Bool = false) throws -> [LibraryItem] {
        try locked {
            var args = [SQLValue]()
            var sql = Self.recordsQuery + orderedRows(kind: kind, query: query, creationOrder: creationOrder, args: &args)
            sql += " LIMIT ? OFFSET ?"
            args += [.integer(limit.map { Int64(max(0, $0)) } ?? -1), .integer(Int64(max(0, offset)))]
            return try db.rows(sql, args) { try rowItem($0, withEvents: withEvents) }
        }
    }

    /// Gallery rows need one source, even when a frequently copied item has years of history.
    /// Skip pastes without loading the corresponding rich-text payloads.
    func usageMetadata(id: UUID, latestCopyOnly: Bool = false) throws -> [UsageEvent] {
        try locked {
            let query = latestCopyOnly
                ? """
                  SELECT body FROM events WHERE item=? AND json_extract(CAST(body AS TEXT),'$.action')='copy'
                  ORDER BY stamp DESC,serial DESC LIMIT 1
                  """
                : "SELECT body FROM events WHERE item=? ORDER BY stamp DESC,serial DESC"
            return try db.rows(query,
                        [.text(id.uuidString)]) { try JSONDecoder().decode(UsageEvent.self, from: $0.data(0)) }
        }
    }

    /// Use event_order to seek directly into the selected calendar days. Keep
    /// the same localized source match as the timeline, rather than SQLite's
    /// ASCII-only case folding. A missing match is distinct from legacy rows
    /// that have no timeline at all.
    func matchingCopy(id: UUID, dates: Range<Date>?, source: String) throws
        -> (event: UsageEvent?, hasHistory: Bool) {
        try locked {
            let key = SQLValue.text(id.uuidString)
            var sql = "SELECT stamp,serial,body FROM events WHERE item=?"
            var params = [key]
            if let dates {
                sql += " AND stamp>=? AND stamp<?"
                params += [SQLValue(dates.lowerBound), SQLValue(dates.upperBound)]
            }
            sql += " AND json_extract(CAST(body AS TEXT),'$.action')='copy'"
            let limit = source.isEmpty ? 1 : 48
            let decoder = JSONDecoder()
            var cursor: (Double, Int64)?
            while true {
                try Task.checkCancellation()
                var statement = sql
                var values = params
                if let cursor {
                    statement += " AND (stamp,serial)<(?,?)"
                    values += [.real(cursor.0), .integer(cursor.1)]
                }
                statement += " ORDER BY stamp DESC,serial DESC LIMIT ?"
                values.append(.integer(Int64(limit)))
                let rows = try db.rows(statement, values) { ($0.real(0), $0.integer(1), $0.data(2)) }
                for row in rows {
                    let event = try decoder.decode(UsageEvent.self, from: row.2)
                    if source.isEmpty || event.app?.localizedCaseInsensitiveContains(source) == true {
                        return (event, true)
                    }
                }
                guard rows.count == limit, let last = rows.last else {
                    if cursor != nil || !rows.isEmpty { return (nil, true) }
                    return (nil, try db.scalar("SELECT EXISTS(SELECT 1 FROM events WHERE item=?)", [key]) != 0)
                }
                cursor = (last.0, last.1)
            }
        }
    }

    private static func verifiedFormat(_ bytes: Data, hash: String) -> Data? {
        // Keep the timeline and plain text usable when a shared style blob
        // is corrupt. It may contain completely different text.
        LibraryDigest.hash(bytes) == hash ? bytes : nil
    }

    /// Fetch just the requested copy's representation. A pasted event, or
    /// a copy from another record, must not substitute for a missing version.
    func copyEvent(id: UUID, eventID: UUID) throws -> UsageEvent? {
        try locked {
            let event = try db.rows("""
                SELECT e.body,f.bytes,e.format_hash FROM events e LEFT JOIN formats f ON f.hash=e.format_hash
                WHERE e.item=? AND e.id=?
                """, [.text(id.uuidString), .text(eventID.uuidString)]) { row in
                    var body = try JSONDecoder().decode(UsageEvent.self, from: row.data(0))
                    if !row.isNull(1) { body.payload = Self.verifiedFormat(row.data(1), hash: row.string(2)) }
                    if !row.isNull(2), body.payload == nil { body.format = "原格式" }
                    return body
                }.first
            return event?.action == .copy ? event : nil
        }
    }

    private func appendEvent(_ event: UsageEvent, itemID: UUID) throws {
        let existing = try db.rows("SELECT item FROM events WHERE id=?", [.text(event.id.uuidString)]) {
            $0.string(0)
        }.first
        if let existing {
            guard existing == itemID.uuidString else { throw LibraryError.conflict("使用事件已属于其他记录。") }
            return
        }
        var body = event
        body.payload = nil
        let hash = event.payload.map(LibraryDigest.hash)
        if let hash, let bytes = event.payload {
            try db.run("INSERT OR IGNORE INTO formats VALUES(?,?)", [.text(hash), .blob(bytes)])
        }
        try db.run("INSERT INTO events(id,item,stamp,body,format_hash) VALUES(?,?,?,?,?)",
                   [.text(event.id.uuidString), .text(itemID.uuidString), SQLValue(event.date),
                    .blob(try encode(body)), SQLValue(hash)])
        try db.run("UPDATE ranking SET used=? WHERE item=? AND used<?",
                   [SQLValue(event.date), .text(itemID.uuidString), SQLValue(event.date)])
    }

    /// The large binary fields and event payloads are kept off the frequently
    /// updated rows. Re-ranking a clipboard item never touches its image or FTS row.
    private func write(_ item: LibraryItem, previous: LibraryItem?) throws {
        if let previous {
            guard item.kind == previous.kind else { throw LibraryError.conflict("不支持改变记录类型。") }
            guard item.version >= previous.version else { throw LibraryError.conflict("记录已更新，请重新打开。") }
        }
        var body = item
        let key = SQLValue.text(item.id.uuidString)
        body.created = previous?.created ?? item.created
        body.events = []
        body.thumbnail = nil
        body.markup = nil
        body.metadata = nil
        body.pinned = nil
        body.lastUsed = body.created
        let fingerprint = try item.kind == .clipboard ? clipboardKey(item) : nil
        try db.run("""
            INSERT INTO records(id,kind,created,fingerprint,body) VALUES(?,?,?,?,?)
            ON CONFLICT(id) DO UPDATE SET body=excluded.body, fingerprint=excluded.fingerprint
            WHERE body<>excluded.body OR fingerprint IS NOT excluded.fingerprint
            """, [key, .text(item.kind.rawValue), SQLValue(body.created), SQLValue(fingerprint),
                  .blob(try encode(body))])
        let rowID = try db.scalar("SELECT rowid FROM records WHERE id=?", [key])
        try db.run("""
            INSERT INTO ranking(item,used,pinned) VALUES(?,?,?)
            ON CONFLICT(item) DO UPDATE SET pinned=excluded.pinned WHERE pinned IS NOT excluded.pinned
            """, [key, SQLValue(item.lastUsed), SQLValue(item.pinned)])
        if item.kind == .conversation {
            try db.run("UPDATE ranking SET used=? WHERE item=? AND used<>?",
                       [SQLValue(item.lastUsed), key, SQLValue(item.lastUsed)])
        }
        let oldFields = [previous?.thumbnail, previous?.markup, previous?.metadata]
        for (slot, data) in [item.thumbnail, item.markup, item.metadata].enumerated() where data != oldFields[slot] {
            let index = SQLValue.integer(Int64(slot))
            if let data {
                try db.run("INSERT OR REPLACE INTO attachments VALUES(?,?,?)", [key, index, .blob(data)])
            } else {
                try db.run("DELETE FROM attachments WHERE item=? AND slot=?", [key, index])
            }
        }
        try setReferences(owner: item.id.uuidString,
                          ids: [item.imageID, item.originalID].compactMap { $0 } + item.attachments)
        try searchAdapter.setFields(Self.fields(body), id: rowID, in: db)
        for event in item.events.reversed() { try appendEvent(event, itemID: item.id) }
    }

    /// Keep small catalog edits atomic without hydrating or replaying the
    /// clipboard timeline. Apply only the fields owned by the inspector.
    func updateDetails(id: UUID, _ edit: (inout LibraryItem) throws -> Void) throws {
        try locked {
            guard let latest = try lookup(id: id, withEvents: false) else { throw LibraryError.missingRecord }
            var proposed = latest
            try edit(&proposed)
            var item = latest
            item.favorite = proposed.favorite
            item.pinned = proposed.pinned
            item.tags = proposed.tags
            item.comment = proposed.comment
            guard item.favorite != latest.favorite || item.pinned != latest.pinned
                || item.tags != latest.tags || !item.comment.utf8.elementsEqual(latest.comment.utf8)
            else { return }
            try recordTransaction { try write(item, previous: latest) }
        }
    }

    @discardableResult
    func save(_ item: LibraryItem) throws -> LibraryItem {
        try locked {
            try recordTransaction {
                let old = try lookup(id: item.id, withEvents: false)
                try write(item, previous: old)
                try db.run("DELETE FROM pending_writes WHERE id=?", [.text(item.id.uuidString)])
                guard let stored = try lookup(id: item.id) else { throw LibraryError.missingRecord }
                return stored
            }
        }
    }

    @discardableResult
    func addClipboard(_ item: LibraryItem, event: UsageEvent? = nil) throws -> LibraryItem {
        try addClipboard(item, event: event) { id in
            guard let stored = try lookup(id: id) else { throw LibraryError.missingRecord }
            return stored
        }
    }

    /// Background capture needs a durable write, not the entire usage timeline.
    func appendClipboard(_ item: LibraryItem, event: UsageEvent) throws {
        try addClipboard(item, event: event) { _ in () }
    }

    private func addClipboard<T>(_ item: LibraryItem, event: UsageEvent?,
                                 result: (UUID) throws -> T) throws -> T {
        try locked {
            try recordTransaction {
                guard item.kind == .clipboard else { throw LibraryError.invalid("只能添加剪贴板记录。") }
                let fingerprint = try clipboardKey(item)
                let found = try db.rows(Self.recordsQuery + " WHERE r.fingerprint=?", [.text(fingerprint)]) {
                    try rowItem($0, withEvents: false)
                }.first
                var entry = item
                let copy = event ?? item.events.first ?? UsageEvent(action: .copy, date: item.created, app: item.source, url: item.url)
                if let found {
                    entry = found
                    // Preserve first source, tags, user notes, OCR and pin position.
                    // A newer plain-text copy also clears the old rich preview.
                    if copy.date >= found.lastUsed { entry.metadata = item.metadata }
                    if item.imageID != nil, entry.markup != item.markup {
                        if let mergeMasks {
                            entry.markup = try mergeMasks(found.markup, item.markup)
                        } else if found.markup == nil {
                            entry.markup = item.markup
                        } else if item.markup != nil {
                            throw LibraryError.conflict("无法安全合并图片的遮挡区域。")
                        }
                    }
                    if entry.markup != found.markup {
                        entry.version += 1
                        entry.ocr = nil
                        entry.searchTerms = []
                    }
                    if entry.metadata != found.metadata || entry.markup != found.markup {
                        try write(entry, previous: found)
                    }
                } else {
                    entry.events = []
                    entry.lastUsed = entry.created
                    try write(entry, previous: nil)
                }
                try appendEvent(copy, itemID: entry.id)
                try db.run("DELETE FROM pending_writes WHERE id=?", [.text(item.id.uuidString)])
                return try result(entry.id)
            }
        }
    }

    @discardableResult
    func recordUsage(id: UUID, event: UsageEvent) throws -> LibraryItem {
        try recordUsage(id: id, event: event) {
            guard let stored = try lookup(id: id) else { throw LibraryError.missingRecord }
            return stored
        }
    }

    func appendUsage(id: UUID, event: UsageEvent) throws {
        try recordUsage(id: id, event: event) { () }
    }

    private func recordUsage<T>(id: UUID, event: UsageEvent, result: () throws -> T) throws -> T {
        try locked {
            try recordTransaction {
                guard try db.scalar("SELECT EXISTS(SELECT 1 FROM records WHERE id=?)", [.text(id.uuidString)]) != 0
                else { throw LibraryError.missingRecord }
                try appendEvent(event, itemID: id)
                return try result()
            }
        }
    }

    /// Compare-and-set prevents late OCR tasks from reviving a replaced or deleted image.
    @discardableResult
    func updateOCR(id: UUID, version: Int, text: String?) throws -> Bool {
        try locked {
            try recordTransaction {
                guard var current = try lookup(id: id, withEvents: false), current.version == version else {
                    return false
                }
                let old = current
                current.ocr = text
                try write(current, previous: old)
                return true
            }
        }
    }

    func delete(id: UUID) throws { try delete(ids: [id]) }

    /// Preview counts by original, not by the number of selected records. Re-check
    /// references in the delete transaction and again before purging each volume.
    func deletionSummary(ids: Set<UUID>) throws -> String {
        guard !ids.isEmpty else { return "" }
        let selection = String(decoding: try JSONEncoder().encode(ids), as: UTF8.self)
        return try locked {
            let rows = try db.rows("""
                WITH selected(owner) AS (SELECT value FROM json_each(?)),
                affected(digest) AS (SELECT DISTINCT digest FROM image_refs WHERE owner IN selected)
                SELECT a.digest, l.volume, EXISTS(
                    SELECT 1 FROM image_refs r WHERE r.digest=a.digest AND r.owner NOT IN selected
                )
                FROM affected a JOIN locations l ON l.digest=a.digest
                """, [.text(selection)]) { ($0.string(0), try $0.uuid(1), $0.integer(2) != 0) }
            let shared = Set(rows.filter(\.2).map(\.0))
            var lines = [String]()
            if !shared.isEmpty { lines.append("\(shared.count) 张图片仍被其他记录使用，保留所有副本。") }
            let pending = Dictionary(grouping: rows.filter { !$0.2 }, by: \.1)
            let sources = try pending.keys.map { try catalogVolume($0) }.sorted { $0.number < $1.number }
            for volume in sources {
                let status = !volume.online ? "需接回核对" : volume.externalSource ? "保留只读源卷" :
                    volume.file.deletingLastPathComponent().standardizedFileURL.path == root.path ? "本机" : "外部目录"
                lines.append("\(volume.name)（\(status)）· \(pending[volume.id]?.count ?? 0) 份原件将待清理。")
            }
            return lines.joined(separator: "\n")
        }
    }

    func delete(ids: [UUID]) throws {
        try locked {
            let deleted = Set(ids)
            try recordTransaction(deleting: deleted) {
                var payloads = Set<String>()
                try discardPendingCopies(of: deleted)
                for id in deleted {
                    let key = SQLValue.text(id.uuidString)
                    try db.run("DELETE FROM pending_writes WHERE id=?", [key])
                    let number = try db.scalar("SELECT rowid FROM records WHERE id=?", [key])
                    if number == 0 { continue }
                    let hashes = try db.rows("SELECT DISTINCT format_hash FROM events WHERE item=? AND format_hash IS NOT NULL",
                                             [key]) { $0.string(0) }
                    payloads.formUnion(hashes)
                    try setReferences(owner: id.uuidString, ids: [])
                    try searchAdapter.setFields(nil, id: number, in: db)
                    try db.run("DELETE FROM records WHERE id=?", [key])
                }
                for hash in payloads {
                    try db.run("DELETE FROM formats WHERE hash=? AND NOT EXISTS(SELECT 1 FROM events WHERE format_hash=?)",
                               [.text(hash), .text(hash)])
                }
            }
        }
    }
}
