import Foundation

struct ClipboardClear {
    enum Scope { case matches, all }
    fileprivate struct Entry: Equatable {
        let id: UUID
        let version: Int64
        let lastUsed: Double
        let favorite: Bool
        let pinned: Bool
        let eventCount: Int64
    }
    let scope: Scope
    let query: String
    let category: String
    fileprivate let entries: [Entry]
    let ids: Set<UUID>
    var orderedIDs: [UUID] { entries.reversed().map(\.id) }
    let outside: Int
    let favorites: Int
    let pinned: Int
    let revision: UInt64
}

extension LibraryStore {
    // The list needs the chosen copy's attribution, never its rich payload.
    func clipboardCopyMetadata(id: UUID, eventID: UUID) throws -> UsageEvent? {
        try locked {
            let copy = try db.rows("SELECT body FROM events WHERE item=? AND id=?",
                                   [.text(id.uuidString), .text(eventID.uuidString)]) {
                try JSONDecoder().decode(UsageEvent.self, from: $0.data(0))
            }.first
            return copy?.action == .copy ? copy : nil
        }
    }

    func isCurrentClipboardItem(id: UUID, version: Int) throws -> Bool {
        try locked {
            try db.scalar("""
                SELECT EXISTS(SELECT 1 FROM records WHERE id=? AND kind='clipboard'
                AND json_extract(CAST(body AS TEXT),'$.version')=?)
                """, [.text(id.uuidString), .integer(Int64(version))]) != 0
        }
    }

    func clipboardItemID(copyEventID: UUID) throws -> UUID? {
        try locked {
            try db.rows("""
                SELECT e.item FROM events e JOIN records r ON r.id=e.item
                WHERE e.id=? AND r.kind='clipboard' AND json_extract(CAST(e.body AS TEXT),'$.action')='copy'
                """, [.text(copyEventID.uuidString)]) { try $0.uuid(0) }.first
        }
    }

    private func clipboardSelection(_ term: String, category: String, args: inout [SQLValue]) -> String {
        var sql = " FROM records r JOIN ranking k ON k.item=r.id WHERE r.kind='clipboard' "
        switch category {
        case "收藏": sql += " AND json_extract(CAST(r.body AS TEXT),'$.favorite') = 1"
        case "文本": sql += " AND r.fingerprint LIKE 'text:%'"
        case "文件": sql += " AND r.fingerprint LIKE 'files:%'"
        case "图片": sql += " AND r.fingerprint LIKE 'image:%'"
        default: break
        }
        return sql + " " + searchAdapter.predicate(term, parameters: &args)
    }

    /// Freeze menu order independently from the live ranking. Resolve only the
    /// pages being displayed, so opening a menu never reads all rich formats.
    func clipboardIDs(query: String = "", category: String = "全部", history: Bool = false, limit: Int? = nil) throws
        -> [UUID]
    {
        try locked {
            if let limit, limit <= 0 { return [] }
            let term = LibrarySearchText.query(query)
            if let limit, !history, category == "全部", term.isEmpty {
                return try recentClipboardIDs(db, limit: limit)
            }
            var args = [SQLValue]()
            var sql = "SELECT r.id" + clipboardSelection(term, category: category, args: &args)
            sql +=
                history ? " ORDER BY k.pinned DESC,k.used DESC,r.rowid DESC" : " ORDER BY k.used DESC,r.rowid DESC"
            if let limit {
                sql += " LIMIT ?"
                args.append(.integer(Int64(limit)))
            }
            return try db.rows(sql, args) { try $0.uuid(0) }
        }
    }
    func ids(of kind: ItemKind) throws -> [UUID] {
        try locked {
            try db.rows(
                "SELECT id FROM records WHERE kind=? ORDER BY created DESC,rowid DESC", [.text(kind.rawValue)]
            ) { try $0.uuid(0) }
        }
    }

    // Capture the entire scope without materializing rich formats or timelines.
    func clipboardClear(_ scope: ClipboardClear.Scope, query: String, category: String) throws -> ClipboardClear {
        try locked {
            let term = LibrarySearchText.query(query)
            let filtered = category != "全部" || !term.isEmpty
            guard scope == .all || filtered else { throw LibraryError.conflict("请先筛选剪贴板历史。") }
            var args = [SQLValue]()
            let selection = clipboardSelection(scope == .all ? "" : term,
                                               category: scope == .all ? "全部" : category, args: &args)
            // A delayed or same-timestamp copy may append an event without
            // advancing lastUsed. Count index entries, never load the payloads.
            let fields = """
                SELECT r.id, json_extract(CAST(r.body AS TEXT),'$.version'), k.used,
                       json_extract(CAST(r.body AS TEXT),'$.favorite'), k.pinned,
                       (SELECT count(*) FROM events WHERE item=r.id)
                """
            let rows = try db.rows(fields + selection + " ORDER BY r.rowid", args) { row in
                ClipboardClear.Entry(id: try row.uuid(0), version: row.integer(1), lastUsed: row.real(2),
                                     favorite: row.integer(3) != 0, pinned: !row.isNull(4),
                                     eventCount: row.integer(5))
            }
            var outside = 0
            if scope == .all && filtered {
                var params = [SQLValue]()
                let matches = clipboardSelection(term, category: category, args: &params)
                outside = rows.count - Int(try db.scalar("SELECT COUNT(*)" + matches, params))
            }
            return ClipboardClear(scope: scope, query: query, category: category, entries: rows,
                                  ids: Set(rows.lazy.map(\.id)), outside: outside,
                                  favorites: rows.count(where: \.favorite), pinned: rows.count(where: \.pinned),
                                  revision: recordRevision)
        }
    }

    func clearClipboard(_ request: ClipboardClear) throws {
        try locked {
            if request.revision != recordRevision {
                let live = try clipboardClear(request.scope, query: request.query, category: request.category)
                guard live.entries == request.entries, live.outside == request.outside else {
                    throw LibraryError.conflict("剪贴板历史已变化，请重新确认删除范围。")
                }
            }
            try delete(ids: Array(request.ids))
        }
    }
}

// Split by pin state to stream the unpinned side of recently_used and merge
// it with the usually small pinned set. No additional write index is needed.
private func recentClipboardIDs(_ db: LibrarySQLite, limit: Int) throws -> [UUID] {
    let sql = """
        SELECT r.id,k.used,r.rowid FROM ranking k CROSS JOIN records r ON r.id=k.item
        WHERE k.pinned IS NULL AND r.kind='clipboard'
        UNION ALL
        SELECT r.id,k.used,r.rowid FROM ranking k CROSS JOIN records r ON r.id=k.item
        WHERE k.pinned IS NOT NULL AND r.kind='clipboard'
        ORDER BY 2 DESC,3 DESC LIMIT ?
        """
    return try db.rows(sql, [.integer(Int64(max(0, limit)))]) { try $0.uuid(0) }
}

/// The first page and the rest of the menu must use the same ordering, even
/// if a copy arrives between them. Only IDs are frozen. Deletions and actual
/// payloads are always checked against the live catalog.
final class ClipboardMenuOrder {
    let first: [UUID]
    private let queue = DispatchQueue(label: "AndThen.clipboard.menu-order", qos: .userInitiated)
    private var reader: LibrarySQLite?
    private var result: Result<[UUID], Error>?

    init(store: LibraryStore, pageSize: Int) throws {
        let snapshot = try LibrarySQLite(store.db.url, kind: .catalog, readOnly: true)
        try snapshot.run("BEGIN")
        first = try recentClipboardIDs(snapshot, limit: pageSize + 1)
        guard first.count > pageSize else { return }
        reader = snapshot
        // A quick confirmation can drop the snapshot without scanning older
        // entries. If left open, release the WAL reader after collecting the
        // order in the background, not when the user eventually dismisses it.
        queue.asyncAfter(deadline: .now() + .milliseconds(350)) { [weak self] in
            _ = self?.resolve()
        }
    }

    func all() throws -> [UUID] { try queue.sync { try resolve().get() } }

    private func resolve() -> Result<[UUID], Error> {
        if let result { return result }
        guard let reader else { return .success(first) }
        let order = Result {
            try reader.rows("""
                SELECT r.id FROM records r JOIN ranking k ON k.item=r.id
                WHERE r.kind='clipboard' ORDER BY k.used DESC,r.rowid DESC
                """) { try $0.uuid(0) }
        }
        self.reader = nil
        result = order
        return order
    }
}
