import CryptoKit
import Foundation
import SQLite3

enum LibraryError: LocalizedError {
    case sqlite(Int32, String)
    case incompatible(String)
    case offline(String)
    case damaged(String)
    case readOnly(String)
    case missingRecord
    case invalid(String)
    case conflict(String)

    var errorDescription: String? {
        switch self {
        case let .sqlite(code, detail):
            switch code & 255 {
            case SQLITE_FULL: return String(localized: "存储空间不足。本次写入未完成。")
            case SQLITE_READONLY, SQLITE_PERM, SQLITE_AUTH: return String(localized: "没有写入权限。\(detail)")
            case SQLITE_BUSY, SQLITE_LOCKED: return String(localized: "资料库正被使用，请稍后重试。")
            case SQLITE_CORRUPT, SQLITE_NOTADB: return String(localized: "数据损坏或文件不是有效资料库。\(detail)")
            default: return String(localized: "资料库操作失败（\(code)）。\(detail)")
            }
        case .incompatible(let name): return String(localized: "不兼容的资料格式。\(name)")
        case .offline(let name): return String(localized: "图片卷离线，请接回 \(name)。")
        case .damaged(let name): return String(localized: "数据校验失败。\(name)")
        case .readOnly(let name): return String(localized: "只读或无权访问。\(name)")
        case .missingRecord: return String(localized: "该记录已不存在。")
        case .invalid(let reason), .conflict(let reason): return reason
        }
    }
}

enum SQLValue {
    case integer(Int64), real(Double), text(String), blob(Data), null

    init(_ string: String?) { self = string.map(Self.text) ?? .null }
    init(_ date: Date?) { self = date.map { .real($0.timeIntervalSince1970) } ?? .null }
}

struct SQLRow {
    fileprivate let statement: OpaquePointer

    func integer(_ i: Int32) -> Int64 { sqlite3_column_int64(statement, i) }
    func real(_ i: Int32) -> Double { sqlite3_column_double(statement, i) }
    func isNull(_ i: Int32) -> Bool { sqlite3_column_type(statement, i) == SQLITE_NULL }

    func string(_ i: Int32) -> String {
        guard let bytes = sqlite3_column_text(statement, i) else { return "" }
        let count = Int(sqlite3_column_bytes(statement, i))
        return String(decoding: UnsafeBufferPointer(start: bytes, count: count), as: UTF8.self)
    }

    func uuid(_ i: Int32) throws -> UUID {
        guard let value = UUID(uuidString: string(i)) else { throw LibraryError.damaged(String(localized: "无效的记录标识")) }
        return value
    }

    func data(_ i: Int32) -> Data {
        guard let pointer = sqlite3_column_blob(statement, i) else { return Data() }
        return Data(bytes: pointer, count: Int(sqlite3_column_bytes(statement, i)))
    }

    /// Borrow only until the query advances. Callers must consume the bytes
    /// synchronously and never store the pointer.
    func withBlob(_ i: Int32, _ consume: (UnsafeRawBufferPointer) throws -> Void) rethrows {
        let bytes = sqlite3_column_blob(statement, i)
        try consume(UnsafeRawBufferPointer(start: bytes, count: Int(sqlite3_column_bytes(statement, i))))
    }
}

/// Only used under LibraryStore's lock. A file is never created on a read path.
final class LibrarySQLite {
    enum FileKind: Int32 {
        case catalog = 0x41544C42
        case volume = 0x4154494D
    }

    private let handle: OpaquePointer
    let url: URL
    private static let transient = unsafeBitCast(-1, to: sqlite3_destructor_type.self)
    private static let schemaVersion = 1
    static let catalogFormat = "AndThen-1"

    private static let journalSuffixes = ["-journal", "-wal", "-shm"]

    // A stale rollback journal or WAL at the final name belongs to a different
    // database. Never let SQLite replay it against a freshly verified copy.
    static func requireNoJournals(at file: URL) throws {
        for suffix in journalSuffixes {
            var info = stat()
            guard lstat(file.path + suffix, &info) != 0, errno == ENOENT else {
                throw LibraryError.conflict(String(localized: "\(file.lastPathComponent) 旁有残留日志或无法核对。请检查文件所在目录。"))
            }
        }
    }

    // Even a successful WAL -> DELETE backup can leave its temporary -shm.
    // Only unlink names derived from a private staging URL, never the final name.
    static func discardStagingFiles(at file: URL) {
        guard file.lastPathComponent.hasPrefix(".AndThen-") else { return }
        for suffix in journalSuffixes { _ = unlink(file.path + suffix) }
        _ = unlink(file.path)
    }

    // Only a missing path means "offline". A denied lookup or a file
    // occupying the mount directory must not be treated as an empty slot.
    static func fileStatus(_ url: URL) throws -> stat? {
        var info = stat()
        if lstat(url.path, &info) == 0 {
            guard (info.st_mode & S_IFMT) == S_IFREG else {
                throw LibraryError.conflict(String(localized: "\(url.lastPathComponent) 不是普通文件，请核对位置。"))
            }
            return info
        }
        let code = errno
        switch code {
        case ENOENT: return nil
        case EPERM, EACCES: throw LibraryError.readOnly(url.lastPathComponent)
        case ENOTDIR: throw LibraryError.conflict(String(localized: "\(url.lastPathComponent) 的上级路径已被文件占用，请核对位置。"))
        default: throw NSError(domain: NSPOSIXErrorDomain, code: Int(code), userInfo: [NSFilePathErrorKey: url.path])
        }
    }

    // Foundation's resolvingSymlinksInPath() deliberately keeps /var on macOS.
    // SQLite's NOFOLLOW needs the physical parent (/private/var), including for temporary stores.
    private static func physicalPath(_ url: URL) throws -> String {
        guard let parent = realpath(url.deletingLastPathComponent().path, nil) else {
            throw LibraryError.readOnly(url.lastPathComponent)
        }
        defer { free(parent) }
        return String(cString: parent) + "/" + url.lastPathComponent
    }

    init(_ url: URL, kind: FileKind, readOnly: Bool = false, create: Bool = false, preparingSnapshot: Bool = false) throws {
        self.url = url
        let existed = try Self.fileStatus(url) != nil
        guard create || existed else { throw LibraryError.offline(url.lastPathComponent) }
        guard !create || !existed else { throw LibraryError.conflict(String(localized: "已存在同名文件，未覆盖。")) }
        var db: OpaquePointer?
        let flags = readOnly ? SQLITE_OPEN_READONLY : SQLITE_OPEN_READWRITE | (create ? SQLITE_OPEN_CREATE : 0)
        let result = sqlite3_open_v2(try Self.physicalPath(url), &db, flags | SQLITE_OPEN_NOMUTEX | SQLITE_OPEN_NOFOLLOW, nil)
        guard result == SQLITE_OK, let db else {
            let code = db.map { sqlite3_system_errno($0) }
            let error = db.map { String(cString: sqlite3_errmsg($0)) } ?? url.lastPathComponent
            sqlite3_close_v2(db)
            if code == EPERM || code == EACCES { throw LibraryError.readOnly(url.lastPathComponent) }
            throw LibraryError.sqlite(result, error)
        }
        handle = db
        sqlite3_busy_timeout(db, 4000)
        sqlite3_extended_result_codes(db, 1)
        try run("PRAGMA trusted_schema=OFF")
        if !create {
            guard try scalar("PRAGMA application_id") == Int64(kind.rawValue),
                  try scalar("PRAGMA user_version") == Self.schemaVersion else {
                throw LibraryError.incompatible(url.lastPathComponent)
            }
            // Changing journal mode below writes the SQLite header. Check
            // application compatibility before changing even that single page.
            if kind == .catalog {
                let format = try rows("SELECT value FROM properties WHERE name='format'") { $0.string(0) }.first
                guard format == Self.catalogFormat else { throw LibraryError.incompatible(url.lastPathComponent) }
            }
        }
        guard !readOnly else { return }
        if kind == .catalog, !create, !preparingSnapshot,
           try scalar("SELECT count(*) FROM properties WHERE name='snapshot-kind'") != 0 {
            throw LibraryError.incompatible(String(localized: "此文件是备份快照。请从「存储管理」恢复到新目录，避免改写备份。"))
        }
        guard sqlite3_db_readonly(db, "main") == 0 else { throw LibraryError.readOnly(url.lastPathComponent) }
        try run("PRAGMA foreign_keys=ON")
        try run("PRAGMA synchronous=FULL")
        try run("PRAGMA secure_delete=ON")
        if create {
            try run("PRAGMA auto_vacuum=INCREMENTAL")
            try run("PRAGMA application_id=\(kind.rawValue)")
            try run("PRAGMA user_version=\(Self.schemaVersion)")
        }
        if kind == .catalog {
            try run("PRAGMA journal_mode=WAL")
        } else {
            let mode = try rows("PRAGMA journal_mode=DELETE") { $0.string(0) }.first
            guard mode == "delete" else { throw LibraryError.conflict(String(localized: "图片卷仍依赖其他日志文件。")) }
        }
    }

    deinit { sqlite3_close_v2(handle) }

    private func check(_ result: Int32) throws {
        guard result == SQLITE_OK else {
            throw LibraryError.sqlite(result, String(cString: sqlite3_errmsg(handle)))
        }
    }

    func run(_ sql: String, _ parameters: [SQLValue] = []) throws {
        _ = try rows(sql, parameters) { _ in () }
    }

    func scalar(_ sql: String, _ parameters: [SQLValue] = []) throws -> Int64 {
        try rows(sql, parameters) { $0.integer(0) }.first ?? 0
    }

    func rows<T>(_ sql: String, _ parameters: [SQLValue] = [], _ read: (SQLRow) throws -> T) throws -> [T] {
        var query: OpaquePointer?
        try check(sqlite3_prepare_v2(handle, sql, -1, &query, nil))
        guard let query else { throw LibraryError.invalid(String(localized: "资料库查询为空。")) }
        defer { sqlite3_finalize(query) }
        guard sqlite3_bind_parameter_count(query) == parameters.count else {
            throw LibraryError.invalid(String(localized: "资料库查询参数数量不匹配。"))
        }
        for (offset, value) in parameters.enumerated() {
            let i = Int32(offset + 1)
            let result: Int32
            switch value {
            case let .integer(n): result = sqlite3_bind_int64(query, i, n)
            case let .real(n): result = sqlite3_bind_double(query, i, n)
            case let .text(s):
                result = s.withCString { sqlite3_bind_text64(query, i, $0, UInt64(s.utf8.count), Self.transient, UInt8(SQLITE_UTF8)) }
            case let .blob(data):
                result = data.isEmpty ? sqlite3_bind_zeroblob(query, i, 0) : data.withUnsafeBytes {
                    sqlite3_bind_blob64(query, i, $0.baseAddress, UInt64($0.count), Self.transient)
                }
            case .null: result = sqlite3_bind_null(query, i)
            }
            try check(result)
        }
        var records = [T]()
        while true {
            switch sqlite3_step(query) {
            case SQLITE_ROW: records.append(try read(SQLRow(statement: query)))
            case SQLITE_DONE: return records
            default: throw LibraryError.sqlite(sqlite3_extended_errcode(handle), String(cString: sqlite3_errmsg(handle)))
            }
        }
    }

    func transaction<T>(_ operation: () throws -> T) throws -> T {
        try run("BEGIN IMMEDIATE")
        do {
            let result = try operation()
            try run("COMMIT")
            return result
        } catch {
            try? run("ROLLBACK")
            throw error
        }
    }

    func checkIntegrity() throws {
        let rows = try rows("PRAGMA quick_check") { $0.string(0) }
        guard rows == ["ok"], try scalar("SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)") == 0 else {
            throw LibraryError.damaged(url.lastPathComponent)
        }
    }

    /// Pin one WAL read transaction before releasing the library lock. BEGIN
    /// alone is deferred until the first read. Never follow a replacement
    /// catalog at the original pathname into a backup of this library.
    func snapshotReader() throws -> LibrarySQLite {
        func checkIdentity(_ connection: LibrarySQLite) throws {
            var moved: Int32 = 0
            try connection.check(sqlite3_file_control(connection.handle, "main", SQLITE_FCNTL_HAS_MOVED, &moved))
            guard moved == 0 else { throw LibraryError.conflict(String(localized: "主库文件已变化，备份已停止。请核对资料库。")) }
        }
        try checkIdentity(self)
        let reader = try LibrarySQLite(url, kind: .catalog, readOnly: true)
        try reader.run("BEGIN")
        _ = try reader.scalar("SELECT count(*) FROM properties WHERE name='format'")
        try checkIdentity(reader)
        try checkIdentity(self)
        return reader
    }

    /// SQLite's online backup API takes a consistent snapshot, including uncheckpointed WAL pages.
    func snapshot(to destination: URL) throws {
        guard !FileManager.default.fileExists(atPath: destination.path) else {
            throw LibraryError.conflict(String(localized: "目标快照已存在，未覆盖。"))
        }
        var output: OpaquePointer?
        let opened = sqlite3_open_v2(try Self.physicalPath(destination), &output, SQLITE_OPEN_READWRITE | SQLITE_OPEN_CREATE | SQLITE_OPEN_NOFOLLOW, nil)
        defer { sqlite3_close_v2(output) }
        guard opened == SQLITE_OK, let output else { throw LibraryError.sqlite(opened, destination.lastPathComponent) }
        guard let backup = sqlite3_backup_init(output, "main", handle, "main") else {
            throw LibraryError.sqlite(sqlite3_errcode(output), String(cString: sqlite3_errmsg(output)))
        }
        let status = sqlite3_backup_step(backup, -1)
        let finish = sqlite3_backup_finish(backup)
        guard status == SQLITE_DONE && finish == SQLITE_OK else {
            throw LibraryError.sqlite(status == SQLITE_DONE ? finish : status, String(cString: sqlite3_errmsg(output)))
        }
        guard sqlite3_exec(output, "PRAGMA journal_mode=DELETE", nil, nil, nil) == SQLITE_OK else {
            throw LibraryError.sqlite(sqlite3_errcode(output), String(localized: "主库快照未能合为单一文件。"))
        }
    }
}

enum LibraryDigest {
    static func hex(_ digest: SHA256.Digest) -> String {
        digest.map { String(format: "%02x", $0) }.joined()
    }

    static func hash(_ bytes: Data) -> String { hex(SHA256.hash(data: bytes)) }

    static func file(_ url: URL) throws -> String {
        let input = try FileHandle(forReadingFrom: url)
        defer { try? input.close() }
        var hasher = SHA256()
        while let data = try input.read(upToCount: 1 << 20), !data.isEmpty { hasher.update(data: data) }
        return hex(hasher.finalize())
    }
}
