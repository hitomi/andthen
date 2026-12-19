import Foundation

extension Notification.Name {
    static let libraryStoreChanged = Notification.Name("AndThen.LibraryStoreChanged")
}

extension Notification {
    var deletedLibraryIDs: Set<UUID> { userInfo?["deletedLibraryIDs"] as? Set<UUID> ?? [] }
}

/// Synchronous API. The app runs work off the main actor. The lock covers a
/// complete logical operation, including both sides of each volume commit.
final class LibraryStore: @unchecked Sendable {
    typealias MaskMerger = @Sendable (Data?, Data?) throws -> Data?
    let root: URL
    let db: LibrarySQLite
    let volumeAdapter: any ImageVolumeAdapter
    let searchAdapter: any LibrarySearchAdapter
    private let mutex = NSRecursiveLock()
    private var revision: UInt64 = 0
    var recordRevision: UInt64 { locked { revision } }
    private var target: Int64
    private var invalidTarget = false
    private var issues = [String]()
    // Keep the catalog available while a sealed volume is copied or verified.
    // Only access this set under locked().
    var reservedVolumes = Set<UUID>()
    @MainActor var storageJobs = 0
    @MainActor var hasActiveMaintenance: Bool { storageJobs > 0 }
    private var maskMerger: MaskMerger?
    var mergeMasks: MaskMerger? {
        get { locked { maskMerger } }
        set { locked { maskMerger = newValue } }
    }
    var recoveryIssues: [String] {
        locked { invalidTarget ? issues + [String(localized: "新卷目标容量无效，暂用默认值。请在存储管理中重新选择容量。")] : issues }
    }
    var volumeTargetBytes: Int64 { locked { target } }

    func setVolumeTargetBytes(_ bytes: Int64) throws {
        guard bytes > 0 else { throw LibraryError.invalid(String(localized: "新卷目标容量必须大于零。")) }
        try locked {
            try db.run("""
                INSERT INTO properties VALUES('volumeBytes',?)
                ON CONFLICT(name) DO UPDATE SET value=excluded.value WHERE value<>excluded.value
                """, [.text(String(bytes))])
            target = bytes
            invalidTarget = false
        }
    }

    init(root: URL, volumeTargetBytes: Int64 = 4_294_967_296,
         mergeMasks: MaskMerger? = nil,
         volumeAdapter: any ImageVolumeAdapter = SQLiteImageVolume(),
         searchAdapter: any LibrarySearchAdapter = AdjacentScalarIndex(),
         requireExisting: Bool = false) throws {
        self.root = root.standardizedFileURL
        self.target = max(1, volumeTargetBytes)
        self.maskMerger = mergeMasks
        self.volumeAdapter = volumeAdapter
        self.searchAdapter = searchAdapter
        let fm = FileManager.default
        let file = root.appendingPathComponent("AndThen.sqlite")
        if !requireExisting {
            try fm.createDirectory(at: root, withIntermediateDirectories: true,
                                   attributes: [.posixPermissions: 0o700])
        }
        let create = try LibrarySQLite.fileStatus(file) == nil
        if create {
            guard !requireExisting else {
                throw LibraryError.conflict(String(localized: "找不到原有主库。请接回磁盘或核对位置，未创建空库。"))
            }
            let entries = try fm.contentsOfDirectory(atPath: root.path)
            guard !entries.contains(where: {
                $0.hasPrefix("Images-") || $0.hasPrefix("AndThen.sqlite-") || $0.hasSuffix(".sqlite")
            }) else { throw LibraryError.incompatible(String(localized: "未找到主库，目录内存在其他资料文件。请选择空目录或从备份恢复。")) }
        }
        db = try LibrarySQLite(file, kind: .catalog, create: create)
        try db.transaction {
            if create { try installSchema() }
            // Older catalogs may only have the launcher's legacy default.
            // Explicit changes belong to this catalog and its backups.
            let capacity = try db.rows("SELECT value FROM properties WHERE name='volumeBytes'") { $0.string(0) }
            if let saved = capacity.first {
                if let bytes = Int64(saved), bytes > 0 { target = bytes }
                else { invalidTarget = true }
            }
            // The primary key starts with digest. Every volume lookup also
            // counts its pending originals, including during clipboard reuse.
            try db.run("CREATE INDEX IF NOT EXISTS pending_by_volume ON pending_deletion(volume)")
            try searchAdapter.install(in: db)
        }
        try recoverPendingWrites()
    }

    func locked<T>(_ work: () throws -> T) rethrows -> T {
        mutex.lock()
        defer { mutex.unlock() }
        return try work()
    }

    // Allow deadline-bound callers to wait asynchronously between attempts.
    func tryLocked(_ work: () throws -> Void) rethrows -> Bool {
        guard mutex.try() else { return false }
        defer { mutex.unlock() }
        try work()
        return true
    }

    func reportIssue(_ text: String) {
        locked { if !issues.contains(text) { issues.append(text) } }
    }

    func clearRecoveryIssues() { locked { issues.removeAll() } }

    func recordTransaction<T>(deleting ids: Set<UUID> = [], _ work: () throws -> T) throws -> T {
        let result = try db.transaction(work)
        revision &+= 1
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            NotificationCenter.default.post(name: .libraryStoreChanged, object: self,
                                            userInfo: ids.isEmpty ? nil : ["deletedLibraryIDs": ids])
        }
        return result
    }

    private func installSchema() throws {
        let statements = [
            "CREATE TABLE properties(name TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID",
            "INSERT INTO properties VALUES('format','\(LibrarySQLite.catalogFormat)')",
            "CREATE TABLE pending_writes(id TEXT PRIMARY KEY, intent BLOB NOT NULL) WITHOUT ROWID",
            """
            CREATE TABLE records(
                rowid INTEGER PRIMARY KEY, id TEXT UNIQUE NOT NULL, kind TEXT NOT NULL,
                created REAL NOT NULL, fingerprint TEXT UNIQUE, body BLOB NOT NULL
            )
            """,
            "CREATE INDEX chronological ON records(kind,created DESC)",
            """
            CREATE TABLE ranking(
                item TEXT PRIMARY KEY REFERENCES records(id) ON DELETE CASCADE,
                used REAL NOT NULL, pinned REAL
            ) WITHOUT ROWID
            """,
            "CREATE INDEX recently_used ON ranking(pinned DESC,used DESC)",
            SearchCache.table,
            SearchCache.longDocuments,
            """
            CREATE TABLE attachments(
                item TEXT REFERENCES records(id) ON DELETE CASCADE,
                slot INTEGER, bytes BLOB NOT NULL, PRIMARY KEY(item,slot)
            ) WITHOUT ROWID
            """,
            "CREATE TABLE formats(hash TEXT PRIMARY KEY, bytes BLOB NOT NULL) WITHOUT ROWID",
            """
            CREATE TABLE events(
                serial INTEGER PRIMARY KEY, id TEXT UNIQUE NOT NULL,
                item TEXT REFERENCES records(id) ON DELETE CASCADE, stamp REAL NOT NULL,
                body BLOB NOT NULL, format_hash TEXT REFERENCES formats(hash)
            )
            """,
            "CREATE INDEX event_order ON events(item,stamp DESC,serial DESC)",
            "CREATE INDEX format_refs ON events(format_hash) WHERE format_hash IS NOT NULL",
            """
            CREATE TABLE preferences(
                namespace TEXT, key TEXT, value BLOB NOT NULL, PRIMARY KEY(namespace,key)
            ) WITHOUT ROWID
            """,
            """
            CREATE TABLE image_refs(
                owner TEXT, digest TEXT, PRIMARY KEY(owner,digest)
            ) WITHOUT ROWID
            """,
            "CREATE INDEX by_image ON image_refs(digest)",
            """
            CREATE TABLE volumes(
                id TEXT PRIMARY KEY, number INTEGER UNIQUE NOT NULL, path TEXT UNIQUE NOT NULL,
                sealed INTEGER NOT NULL DEFAULT 0, version INTEGER NOT NULL DEFAULT 1,
                created REAL NOT NULL, modified REAL NOT NULL, count INTEGER NOT NULL DEFAULT 0,
                bytes INTEGER NOT NULL DEFAULT 0, reusable INTEGER NOT NULL DEFAULT 0,
                target INTEGER NOT NULL, checksum TEXT
            )
            """,
            """
            CREATE TABLE locations(
                digest TEXT, volume TEXT REFERENCES volumes(id), PRIMARY KEY(digest,volume)
            ) WITHOUT ROWID
            """,
            "CREATE INDEX volume_inventory ON locations(volume)",
            """
            CREATE TABLE pending_deletion(
                digest TEXT, volume TEXT, PRIMARY KEY(digest,volume),
                FOREIGN KEY(digest,volume) REFERENCES locations(digest,volume) ON DELETE CASCADE
            ) WITHOUT ROWID
            """,
            """
            CREATE TABLE operations(
                volume TEXT PRIMARY KEY REFERENCES volumes(id), id TEXT NOT NULL,
                action TEXT NOT NULL, digest TEXT, size INTEGER
            ) WITHOUT ROWID
            """
        ]
        for statement in statements { try db.run(statement) }
    }

    func value(namespace: String, key: String) throws -> Data? {
        try locked {
            try db.rows("SELECT value FROM preferences WHERE namespace=? AND key=?",
                        [.text(namespace), .text(key)]) { $0.data(0) }.first
        }
    }

    func values(namespace: String) throws -> [String: Data] {
        try locked {
            let pairs = try db.rows("SELECT key,value FROM preferences WHERE namespace=?", [.text(namespace)]) {
                ($0.string(0), $0.data(1))
            }
            return Dictionary(pairs, uniquingKeysWith: { _, latest in latest })
        }
    }

    func setValue(_ data: Data?, namespace: String, key: String, imageIDs: [String] = []) throws {
        try setValues([(namespace, key, data)], imageIDs: imageIDs)
    }

    /// Recovery records keep small changing window state separate from image
    /// bytes, but create or remove the pair in a single commit.
    func setValues(_ changes: [(namespace: String, key: String, data: Data?)], imageIDs: [String] = []) throws {
        try locked {
            try db.transaction {
              for (namespace, key, data) in changes {
                let whereKey: [SQLValue] = [.text(namespace), .text(key)]
                if let data {
                    try db.run("""
                        INSERT INTO preferences VALUES(?,?,?)
                        ON CONFLICT(namespace,key) DO UPDATE SET value=excluded.value WHERE value<>excluded.value
                        """, whereKey + [.blob(data)])
                } else {
                    try db.run("DELETE FROM preferences WHERE namespace=? AND key=?", whereKey)
                }
                try setReferences(owner: "kv:\(namespace.utf8.count):\(namespace):\(key)", ids: data == nil ? [] : imageIDs)
              }
            }
        }
    }

    func setReferences(owner: String, ids: [String]) throws {
        let prior = Set(try db.rows("SELECT digest FROM image_refs WHERE owner=?", [.text(owner)]) { $0.string(0) })
        let next = Set(ids)
        for id in next.subtracting(prior) {
            guard try db.scalar("SELECT EXISTS(SELECT 1 FROM locations WHERE digest=?)", [.text(id)]) > 0 else {
                throw LibraryError.invalid(String(localized: "未登记的图片原件，记录没有保存。"))
            }
            try db.run("INSERT INTO image_refs VALUES(?,?)", [.text(owner), .text(id)])
            try db.run("DELETE FROM pending_deletion WHERE digest=?", [.text(id)])
        }
        for id in prior.subtracting(next) {
            try db.run("DELETE FROM image_refs WHERE owner=? AND digest=?", [.text(owner), .text(id)])
            try db.run("""
                INSERT OR IGNORE INTO pending_deletion SELECT digest,volume FROM locations
                WHERE digest=? AND NOT EXISTS(SELECT 1 FROM image_refs WHERE digest=?)
                """, [.text(id), .text(id)])
        }
    }

}
