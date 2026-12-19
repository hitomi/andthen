import Foundation

protocol LibrarySearchAdapter {
    func install(in db: LibrarySQLite) throws
    func setFields(_ fields: [String]?, id: Int64, in db: LibrarySQLite) throws
    func predicate(_ query: String, parameters: inout [SQLValue]) -> String
    func rebuild(in db: LibrarySQLite) throws
}

/// Preserve the original query for the editor. Only outside whitespace
/// is ignored for lookup, including when a query came from a pasted line.
enum LibrarySearchText {
    static func query(_ input: String) -> String {
        input.trimmingCharacters(in: .whitespacesAndNewlines)
    }

    static func normalized(_ value: String) -> String {
        value.folding(options: [.caseInsensitive, .widthInsensitive], locale: Locale(identifier: "en_US_POSIX"))
            .precomposedStringWithCanonicalMapping
    }
}

enum SearchCache {
    static let table = """
        CREATE TABLE IF NOT EXISTS searchable(
            id INTEGER PRIMARY KEY REFERENCES records(rowid) ON DELETE CASCADE,
            fields BLOB NOT NULL, long_document INTEGER NOT NULL
        )
        """
    static let longDocuments = "CREATE INDEX IF NOT EXISTS large_documents ON searchable(id) WHERE long_document=1"
}

/// FTS only narrows candidates. Exact UTF-8 comparison happens before SQL LIMIT,
/// including punctuation, one-character queries and repeated or overlapping pairs.
struct AdjacentScalarIndex: LibrarySearchAdapter {
    private let version = "adjacent-1"
    private let limit = 256 * 1024

    private func encode(_ fields: [String]) -> Data {
        // 0xff cannot occur in valid UTF-8. A match cannot straddle two fields.
        var result = Data()
        for field in fields where !field.isEmpty {
            if !result.isEmpty { result.append(0xff) }
            result.append(contentsOf: LibrarySearchText.normalized(field).utf8)
        }
        return result
    }

    private func encodedTokens(_ fields: Data) -> String {
        var result = Set<String>()
        for part in fields.split(separator: 0xff) {
            var previous: String?
            for scalar in String(decoding: part, as: UTF8.self).unicodeScalars {
                let current = String(scalar.value, radix: 16)
                result.insert(current)
                if let previous { result.insert(previous + "z" + current) }
                previous = current
            }
        }
        return result.joined(separator: " ")
    }

    func install(in db: LibrarySQLite) throws {
        let stored = try db.rows("SELECT value FROM properties WHERE name='search'") { $0.string(0) }.first
        let present = try db.scalar("""
            SELECT count(*) FROM sqlite_master WHERE type='table' AND name IN ('search_fts','searchable')
            """)
        // Do not traverse the full text or the event history at startup. Rebuild
        // both derived structures after an adapter change or an empty cache.
        if try stored != version || present != 2 || db.scalar("""
            SELECT NOT EXISTS(SELECT 1 FROM searchable) AND EXISTS(SELECT 1 FROM records)
            """) != 0 {
            try LibraryStore.rebuildSearchIndex(in: db, using: self)
        } else {
            // A missing partial index otherwise makes every long-text fallback
            // scan short documents as well. IF NOT EXISTS leaves healthy data alone.
            try db.run(SearchCache.longDocuments)
        }
    }

    func rebuild(in db: LibrarySQLite) throws {
        try db.run("DROP TABLE IF EXISTS search_fts")
        try db.run("""
            CREATE VIRTUAL TABLE search_fts USING fts5(
                terms, content='', detail=none, tokenize='ascii', columnsize=0
            )
            """)
        var cursor: Int64 = 0
        while true {
            let batch = try db.rows("""
                SELECT id,fields FROM searchable WHERE id>? AND length(fields)<=? ORDER BY id LIMIT 100
                """, [.integer(cursor), .integer(Int64(limit))]) { ($0.integer(0), $0.data(1)) }
            if batch.isEmpty { break }
            for (id, fields) in batch {
                try addTerms(id, fields, db)
                cursor = id
            }
        }
        try db.run("INSERT OR REPLACE INTO properties VALUES('search',?)", [.text(version)])
    }

    private func addTerms(_ id: Int64, _ fields: Data, _ db: LibrarySQLite) throws {
        try db.run("INSERT INTO search_fts(rowid,terms) VALUES(?,?)", [.integer(id), .text(encodedTokens(fields))])
    }

    func setFields(_ fields: [String]?, id: Int64, in db: LibrarySQLite) throws {
        let old = try db.rows("SELECT fields FROM searchable WHERE id=?", [.integer(id)]) { $0.data(0) }.first
        let new = fields.map(encode)
        if old == new { return }
        if let old, old.count <= limit {
            try db.run("INSERT INTO search_fts(search_fts,rowid,terms) VALUES('delete',?,?)",
                       [.integer(id), .text(encodedTokens(old))])
        }
        guard let new else {
            try db.run("DELETE FROM searchable WHERE id=?", [.integer(id)])
            return
        }
        try db.run("INSERT OR REPLACE INTO searchable VALUES(?,?,?)",
                   [.integer(id), .blob(new), .integer(new.count > limit ? 1 : 0)])
        if new.count <= limit { try addTerms(id, new, db) }
    }

    private func candidateTerms(_ needle: String) -> String {
        // A shared header is often followed by the only distinguishing text.
        // Keep the 32-pair budget but sample both ends, never joining the gap.
        let scalars = needle.unicodeScalars
        var pairs = Set<String>()
        func collect(_ part: String.UnicodeScalarView.SubSequence) {
            let tokens = part.map { String($0.value, radix: 16) }
            if tokens.count == 1 { pairs.insert(tokens[0]) }
            for (a, b) in zip(tokens, tokens.dropFirst()) { pairs.insert(a + "z" + b) }
        }
        let head = scalars.prefix(17)
        collect(head)
        if head.endIndex != scalars.endIndex { collect(scalars.suffix(17)) }
        return pairs.joined(separator: " AND ")
    }

    func predicate(_ query: String, parameters: inout [SQLValue]) -> String {
        let needle = LibrarySearchText.normalized(query)
        guard !needle.isEmpty else { return "" }
        let exact = Data(needle.utf8)
        func match() -> String {
            guard exact.count >= 1024 else {
                parameters.append(.blob(exact))
                return "instr(fields,?)>0"
            }
            // SQLite compares the full needle at every equal leading byte.
            // For pasted blocks with repeated lines, locate a short suffix
            // first. No hit can start before that position minus its offset.
            // NULL skips absent suffixes; an early false suffix clamps to 1.
            let tail = exact.suffix(32)
            parameters += [.integer(Int64(exact.count)), .blob(tail),
                           .integer(Int64(exact.count - tail.count)), .blob(exact)]
            return """
                length(fields)>=? AND
                instr(substr(fields,max(1,nullif(instr(fields,?),0)-?)),?)>0
                """
        }
        if exact.count > limit {
            return "AND r.rowid IN (SELECT id FROM searchable WHERE long_document=1 AND \(match()))"
        }
        parameters.append(.text(candidateTerms(needle)))
        // Recheck each FTS hit in place. Avoid materializing a second, possibly
        // very large IN list of unverified hits for common Chinese fragments.
        // Large documents bypass the token expansion, never the exact match.
        return """
            AND r.rowid IN (
                SELECT s.id FROM search_fts CROSS JOIN searchable s ON s.id=search_fts.rowid
                WHERE search_fts MATCH ? AND \(match())
                UNION ALL
                SELECT id FROM searchable WHERE long_document=1 AND \(match())
            )
            """
    }
}
