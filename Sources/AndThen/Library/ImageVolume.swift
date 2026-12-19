import Foundation
import CryptoKit

struct LibraryVolume: Identifiable, Equatable, Sendable {
    let id: UUID
    let number: Int
    let file: URL
    let sealed: Bool
    let online: Bool
    let count: Int
    let bytes: Int64
    let reusableBytes: Int64
    let targetBytes: Int64
    let version: Int
    let checksum: String?
    let created: Date
    let lastWrite: Date
    let pendingDeletionCount: Int
    var issue: String?
    var externalSource = false
    var name: String { String(format: "Images-%04d.sqlite", number) }
}

struct ImageVolumeHeader {
    let id: UUID
    let version: Int
    let sealed: Bool
    let target: Int64
    let created: Date
    let modified: Date
    let count: Int
    let bytes: Int64
    let reusable: Int64
}

struct ImageWriteReceipt: Equatable {
    let operationID: UUID
    let imageID: String
    let bytes: Int64
}

/// Adapters manage a single file. Reference checks, archival decisions and the
/// cross-file recovery log belong to LibraryStore.
protocol ImageVolumeAdapter {
    func create(_ file: URL, id: UUID, target: Int64) throws
    func inspect(_ file: URL, recovering: Bool) throws -> ImageVolumeHeader
    func estimatedBytes(for count: Int64) -> Int64
    func append(_ file: URL, volume: UUID, operation: UUID, imageID: String, bytes: Data) throws -> ImageWriteReceipt
    func read(_ file: URL, volume: UUID, imageID: String) throws -> Data?
    func verifyImage(_ file: URL, volume: UUID, imageID: String) throws -> Bool
    func contents(_ file: URL) throws -> [ImageWriteReceipt]
    func seal(_ file: URL, volume: UUID, version: Int) throws
    func maintain(_ file: URL, volume: UUID, version: Int, removing: [String], compact: Bool) throws
    func verify(_ file: URL, volume: UUID) throws
}

extension ImageVolumeAdapter {
    func verifyImage(_ file: URL, volume: UUID, imageID: String) throws -> Bool {
        try read(file, volume: volume, imageID: imageID) != nil
    }
}

struct SQLiteImageVolume: ImageVolumeAdapter {
    private static let chunkSize = 4 * 1024 * 1024

    func create(_ file: URL, id: UUID, target: Int64) throws {
        // Publish only after the empty database and its manifest have closed.
        // An interrupted schema write must not occupy the final volume name.
        let staging = file.deletingLastPathComponent().appendingPathComponent(".AndThen-\(UUID().uuidString).partial")
        defer { LibrarySQLite.discardStagingFiles(at: staging) }
        try initialize(staging, id: id, target: target)
        try LibrarySQLite.requireNoJournals(at: file)
        try FileManager.default.moveItem(at: staging, to: file)
    }

    private func initialize(_ file: URL, id: UUID, target: Int64) throws {
        let db = try LibrarySQLite(file, kind: .volume, create: true)
        let now = Date()
        try db.transaction {
            try db.run("""
                CREATE TABLE manifest (
                    singleton INTEGER PRIMARY KEY CHECK(singleton = 1), id TEXT NOT NULL,
                    revision INTEGER NOT NULL, sealed INTEGER NOT NULL, target INTEGER NOT NULL,
                    created REAL NOT NULL, modified REAL NOT NULL
                )
                """)
            try db.run("INSERT INTO manifest VALUES(1,?,1,0,?,?,?)", [
                .text(id.uuidString), .integer(target), SQLValue(now), SQLValue(now)
            ])
            try db.run("""
                CREATE TABLE images (
                    digest TEXT PRIMARY KEY, operation TEXT UNIQUE NOT NULL,
                    size INTEGER NOT NULL, format TEXT NOT NULL
                ) WITHOUT ROWID
                """)
            try db.run("""
                CREATE TABLE chunks (
                    digest TEXT REFERENCES images(digest) ON DELETE CASCADE,
                    part INTEGER NOT NULL, bytes BLOB NOT NULL, PRIMARY KEY(digest, part)
                ) WITHOUT ROWID
                """)
        }
    }

    private func header(_ db: LibrarySQLite) throws -> ImageVolumeHeader {
        let page = try db.scalar("PRAGMA page_size")
        let bytes = try db.scalar("PRAGMA page_count") * page
        let free = try db.scalar("PRAGMA freelist_count") * page
        let record = try db.rows("""
            SELECT id, revision, sealed, target, created, modified, (SELECT count(*) FROM images)
            FROM manifest WHERE singleton=1
            """) { row in
            guard row.integer(1) > 0, (0...1).contains(row.integer(2)), row.integer(3) > 0 else {
                throw LibraryError.damaged(db.url.lastPathComponent)
            }
            return ImageVolumeHeader(
                id: try row.uuid(0), version: Int(row.integer(1)), sealed: row.integer(2) != 0,
                target: row.integer(3), created: Date(timeIntervalSince1970: row.real(4)),
                modified: Date(timeIntervalSince1970: row.real(5)), count: Int(row.integer(6)),
                bytes: bytes, reusable: free
            )
        }
        guard let result = record.first else { throw LibraryError.damaged(db.url.lastPathComponent) }
        return result
    }

    func inspect(_ file: URL, recovering: Bool = false) throws -> ImageVolumeHeader {
        let db = try LibrarySQLite(file, kind: .volume, readOnly: !recovering)
        return try header(db)
    }

    func estimatedBytes(for count: Int64) -> Int64 {
        // One directory entry and B-tree/overflow-page overhead, not another image copy.
        count + (count / 4088 + 1) * 8 + 4096
    }

    private func mediaType(_ data: Data) -> String {
        if data.starts(with: [137,80,78,71,13,10,26,10]) { return "image/png" }
        if data.starts(with: [255,216,255]) { return "image/jpeg" }
        if data.starts(with: [71,73,70,56]) { return "image/gif" }
        if data.dropFirst(4).starts(with: "ftyp".utf8) { return "image/heif" }
        if data.dropFirst(8).starts(with: "WEBP".utf8) { return "image/webp" }
        if data.starts(with: [73,73,42,0]) || data.starts(with: [77,77,0,42]) { return "image/tiff" }
        return "application/octet-stream"
    }

    func append(_ file: URL, volume: UUID, operation: UUID, imageID: String, bytes: Data) throws -> ImageWriteReceipt {
        let db = try LibrarySQLite(file, kind: .volume)
        let size = Int64(bytes.count)
        return try db.transaction {
            let info = try header(db)
            guard info.id == volume, !info.sealed else { throw LibraryError.conflict(String(localized: "目标卷无法继续写入。")) }
            try db.run("INSERT INTO images VALUES(?,?,?,?)", [
                .text(imageID), .text(operation.uuidString), .integer(size), .text(mediaType(bytes))
            ])
            for offset in stride(from: 0, to: bytes.count, by: Self.chunkSize) {
                let range = (bytes.startIndex + offset)..<(bytes.startIndex + min(offset + Self.chunkSize, bytes.count))
                try db.run("INSERT INTO chunks VALUES(?,?,?)", [
                    .text(imageID), .integer(Int64(offset / Self.chunkSize)), .blob(bytes[range])
                ])
            }
            try db.run("UPDATE manifest SET modified=?", [SQLValue(Date())])
            return ImageWriteReceipt(operationID: operation, imageID: imageID, bytes: size)
        }
    }

    private func load(_ db: LibrarySQLite, imageID: String, expected: Int64, retain: Bool) throws -> Data {
        var hasher = SHA256(), result = Data(), size: Int64 = 0, next: Int64 = 0
        _ = try db.rows("SELECT part,bytes FROM chunks WHERE digest=? ORDER BY part", [.text(imageID)]) { row in
            guard row.integer(0) == next else { throw LibraryError.damaged(imageID) }
            try row.withBlob(1) { chunk in
                guard !chunk.isEmpty, chunk.count <= Self.chunkSize, expected >= size,
                      Int64(chunk.count) <= expected - size else { throw LibraryError.damaged(imageID) }
                next += 1
                size += Int64(chunk.count)
                hasher.update(bufferPointer: chunk)
                if retain { result.append(contentsOf: chunk.bindMemory(to: UInt8.self)) }
            }
        }
        guard expected > 0, size == expected, LibraryDigest.hex(hasher.finalize()) == imageID else {
            throw LibraryError.damaged(imageID)
        }
        return result
    }

    func read(_ file: URL, volume: UUID, imageID: String) throws -> Data? {
        try load(file, volume: volume, imageID: imageID, retain: true)
    }

    func verifyImage(_ file: URL, volume: UUID, imageID: String) throws -> Bool {
        try load(file, volume: volume, imageID: imageID, retain: false) != nil
    }

    private func load(_ file: URL, volume: UUID, imageID: String, retain: Bool) throws -> Data? {
        let db = try LibrarySQLite(file, kind: .volume, readOnly: true)
        guard try db.rows("SELECT id FROM manifest", [], { $0.string(0) }).first == volume.uuidString else {
            throw LibraryError.conflict(String(localized: "图片卷标识不一致。"))
        }
        let sizes = try db.rows("SELECT size FROM images WHERE digest=?", [.text(imageID)]) { $0.integer(0) }
        guard let size = sizes.first else { return nil }
        return try load(db, imageID: imageID, expected: size, retain: retain)
    }

    private func inventory(_ db: LibrarySQLite) throws -> [ImageWriteReceipt] {
        try db.rows("SELECT operation,digest,size FROM images") {
            ImageWriteReceipt(operationID: try $0.uuid(0), imageID: $0.string(1), bytes: $0.integer(2))
        }
    }

    func contents(_ file: URL) throws -> [ImageWriteReceipt] {
        try inventory(LibrarySQLite(file, kind: .volume, readOnly: true))
    }

    func seal(_ file: URL, volume: UUID, version: Int) throws {
        let db = try LibrarySQLite(file, kind: .volume)
        try db.transaction {
            let info = try header(db)
            guard info.id == volume && info.version == version else { throw LibraryError.conflict(String(localized: "图片卷版本已变化。")) }
            if !info.sealed {
                try db.run("UPDATE manifest SET sealed=1,revision=revision+1")
            }
        }
    }

    func maintain(_ file: URL, volume: UUID, version: Int, removing: [String], compact: Bool) throws {
        let db = try LibrarySQLite(file, kind: .volume)
        try db.transaction {
            let info = try header(db)
            guard info.id == volume && info.version == version else { throw LibraryError.conflict(String(localized: "图片卷版本已变化。")) }
            for image in removing {
                try db.run("DELETE FROM images WHERE digest=?", [.text(image)])
            }
            if compact { try db.run("PRAGMA incremental_vacuum") }
            try db.run("UPDATE manifest SET revision=revision+1")
        }
    }

    func verify(_ file: URL, volume: UUID) throws {
        let db = try LibrarySQLite(file, kind: .volume, readOnly: true)
        guard try header(db).id == volume else { throw LibraryError.conflict(String(localized: "图片卷标识不一致。")) }
        try db.checkIntegrity()
        for object in try inventory(db) {
            _ = try load(db, imageID: object.imageID, expected: object.bytes, retain: false)
        }
    }
}
