import Foundation

extension LibraryStore {
    private static let volumeColumns = """
        SELECT v.id,v.number,v.path,v.sealed,v.count,v.bytes,v.reusable,v.target,v.version,
               v.checksum,v.created,v.modified,(SELECT count(*) FROM pending_deletion WHERE volume=v.id),
               (SELECT value FROM properties WHERE name='restore-source:'||v.id)
        FROM volumes v
        """

    // After the seal transaction, only the verified catalog commit remains.
    // Individual reads still validate their digest. Writes skip the open intent.
    private func versionMatches(_ info: ImageVolumeHeader, version: Int, sealed: Bool) -> Bool {
        if info.sealed == sealed { return info.version == version }
        return !sealed && info.sealed && reservedVolumes.contains(info.id)
            && version < Int.max && info.version == version + 1
    }

    func catalogVolumes(_ condition: String = "", _ args: [SQLValue] = [], checkFiles: Bool = true) throws -> [LibraryVolume] {
        try db.rows(Self.volumeColumns + " " + condition, args) { row in
            let id = try row.uuid(0)
            let url = URL(fileURLWithPath: row.string(2))
            let version = Int(row.integer(8))
            var issue: String?
            switch row.string(13) {
            case "awaiting": issue = String(localized: "缺卷，待接回核对")
            case "rejected": issue = String(localized: "恢复副本未通过校验，待重新关联")
            default: break
            }
            let sealed = row.integer(3) != 0
            if checkFiles && issue == nil {
                do {
                    let info = try volumeAdapter.inspect(url, recovering: false)
                    if info.id != id { issue = String(localized: "卷标识不匹配") }
                    else if !versionMatches(info, version: version, sealed: sealed) || info.target != row.integer(7) { issue = String(localized: "卷版本不匹配") }
                    else if info.count != row.integer(4) || info.bytes != row.integer(5) { issue = String(localized: "卷内容已变化，请核对") }
                } catch LibraryError.offline { issue = String(localized: "离线") }
                catch { issue = error.localizedDescription }
            }
            return LibraryVolume(
                id: id, number: Int(row.integer(1)), file: url, sealed: sealed,
                online: checkFiles && issue == nil, count: Int(row.integer(4)),
                bytes: row.integer(5), reusableBytes: row.integer(6), targetBytes: row.integer(7),
                version: version, checksum: row.isNull(9) ? nil : row.string(9),
                created: Date(timeIntervalSince1970: row.real(10)), lastWrite: Date(timeIntervalSince1970: row.real(11)),
                pendingDeletionCount: Int(row.integer(12)), issue: issue, externalSource: !row.isNull(13)
            )
        }
    }

    func volumes() throws -> [LibraryVolume] {
        try locked { try catalogVolumes("ORDER BY v.number") }
    }

    // Use the same checked inventory as the restore report. One online copy is
    // enough. Unlocated originals and unreferenced copies are reported separately.
    func missingOriginalCount(in inventory: some Sequence<LibraryVolume>) throws -> Int {
        let offline = inventory.filter { !$0.online }.map(\.id)
        guard !offline.isEmpty else { return 0 }
        let ids = String(decoding: try JSONEncoder().encode(offline), as: UTF8.self)
        return try locked {
            Int(try db.scalar("""
                WITH offline(id) AS (SELECT value FROM json_each(?))
                SELECT count(DISTINCT l.digest) FROM locations l
                WHERE l.volume IN offline
                  AND EXISTS(SELECT 1 FROM image_refs WHERE digest=l.digest)
                  AND NOT EXISTS(SELECT 1 FROM locations WHERE digest=l.digest AND volume NOT IN offline)
                """, [.text(ids)]))
        }
    }

    func catalogVolume(_ id: UUID, checkFile: Bool = true) throws -> LibraryVolume {
        guard let result = try catalogVolumes("WHERE v.id=?", [.text(id.uuidString)], checkFiles: checkFile).first else {
            throw LibraryError.invalid(String(localized: "找不到图片卷。"))
        }
        return result
    }

    func volumeNumbers(imageID: String) throws -> [Int] {
        try locked {
            try db.rows("SELECT number FROM volumes JOIN locations ON volume=id WHERE digest=? ORDER BY number",
                        [.text(imageID)]) { Int($0.integer(0)) }
        }
    }

    private func copies(of id: String) throws -> [LibraryVolume] {
        try catalogVolumes("JOIN locations l ON v.id=l.volume WHERE l.digest=? ORDER BY v.number DESC",
                           [.text(id)], checkFiles: false)
    }

    /// Missing/offline originals return nil. Corruption and permission errors are surfaced
    /// when no healthy copy exists. A thumbnail is never returned here.
    func image(id: String) throws -> Data? {
        try withImageCopy(id: id, receivingOriginal: false) { copy in
            try volumeAdapter.read(copy.file, volume: copy.id, imageID: id)
        }
    }

    func verifyImageCopy(id: String, receivingOriginal: Bool) throws -> Bool {
        try withImageCopy(id: id, receivingOriginal: receivingOriginal) { copy in
            try volumeAdapter.verifyImage(copy.file, volume: copy.id, imageID: id) ? true : nil
        } ?? false
    }

    /// A bad existing copy must still fail on read. If the caller has new full
    /// bytes, allow saving them elsewhere without overwriting the damaged file.
    private func withImageCopy<T>(id: String, receivingOriginal: Bool,
                                  read: (LibraryVolume) throws -> T?) throws -> T? {
        try locked {
            var issue: Error?
            for copy in try copies(of: id) where copy.issue == nil {
                do {
                    let header = try volumeAdapter.inspect(copy.file, recovering: false)
                    guard header.id == copy.id, versionMatches(header, version: copy.version, sealed: copy.sealed),
                          header.target == copy.targetBytes else {
                        throw LibraryError.conflict(String(localized: "\(copy.name) 的标识或版本不匹配。"))
                    }
                    if let result = try read(copy) { return result }
                    issue = LibraryError.damaged(copy.name)
                } catch LibraryError.offline {
                    continue
                } catch { issue = error }
            }
            if let issue {
                guard receivingOriginal else { throw issue }
                reportIssue(String(localized: "原件 \(id.prefix(12)) 的旧副本暂不可用。\(issue.localizedDescription)"))
            }
            return nil
        }
    }

    func register(_ volume: LibraryVolume, _ info: ImageVolumeHeader, checksum: String?) throws {
        guard info.id == volume.id, info.target == volume.targetBytes else { throw LibraryError.conflict(String(localized: "卷标识与资料库不一致。")) }
        try db.run("""
            UPDATE volumes SET sealed=?,version=?,created=?,modified=?,count=?,bytes=?,reusable=?,target=?,checksum=?
            WHERE id=?
            """, [.integer(info.sealed ? 1 : 0), .integer(Int64(info.version)), SQLValue(info.created),
                  SQLValue(info.modified), .integer(Int64(info.count)), .integer(info.bytes), .integer(info.reusable),
                  .integer(info.target), SQLValue(checksum), .text(volume.id.uuidString)])
        try db.run("DELETE FROM operations WHERE volume=?", [.text(volume.id.uuidString)])
    }

    // A purge may commit on disk before the catalog transaction. A later
    // reimport can change pending_deletion, so bind the exact approved set to
    // the intent without writing a second copy of the entire list.
    private func deletionDigest(_ sortedIDs: [String]) -> String {
        LibraryDigest.hash(Data(sortedIDs.joined(separator: "\n").utf8))
    }

    private func intent(_ volume: UUID, _ action: String, _ receipt: ImageWriteReceipt? = nil,
                        removing: [String] = []) throws {
        let digest = removing.isEmpty ? receipt?.imageID : deletionDigest(removing)
        let size = removing.isEmpty ? receipt?.bytes : Int64(removing.count)
        try db.run("INSERT INTO operations VALUES(?,?,?,?,?)", [
            .text(volume.uuidString), .text((receipt?.operationID ?? UUID()).uuidString), .text(action),
            SQLValue(digest), size.map(SQLValue.integer) ?? .null
        ])
    }

    private func createVolume() throws -> LibraryVolume {
        let id = UUID()
        let number = try db.scalar("SELECT coalesce(max(number),0)+1 FROM volumes")
        let file = root.appendingPathComponent(String(format: "Images-%04lld.sqlite", number))
        let now = Date()
        var status = stat()
        guard lstat(file.path, &status) != 0, errno == ENOENT else {
            throw LibraryError.conflict(String(localized: "卷文件已存在，请先核对并关联。"))
        }
        try LibrarySQLite.requireNoJournals(at: file)
        try db.transaction {
            try db.run("INSERT INTO volumes(id,number,path,created,modified,target) VALUES(?,?,?,?,?,?)",
                       [.text(id.uuidString), .integer(number), .text(file.path), SQLValue(now), SQLValue(now),
                        .integer(volumeTargetBytes)])
            try intent(id, "create")
        }
        try volumeAdapter.create(file, id: id, target: volumeTargetBytes)
        let current = try catalogVolume(id, checkFile: false)
        let header = try volumeAdapter.inspect(file, recovering: false)
        guard header.count == 0, header.version == current.version, !header.sealed else {
            throw LibraryError.damaged(current.name)
        }
        try db.transaction { try register(current, header, checksum: nil) }
        return try catalogVolume(id)
    }

    private func activeVolume(excluding digest: String) throws -> LibraryVolume? {
        try catalogVolumes("""
            WHERE v.sealed=0 AND NOT EXISTS(SELECT 1 FROM operations WHERE volume=v.id)
             AND NOT EXISTS(SELECT 1 FROM locations WHERE volume=v.id AND digest=?)
            ORDER BY v.number DESC
            """, [.text(digest)]).first {
                !reservedVolumes.contains($0.id) && !$0.externalSource && $0.online
                    && $0.file.deletingLastPathComponent().standardizedFileURL.path == root.path
            }
    }

    @discardableResult
    func putImage(_ data: Data) throws -> String {
        guard !data.isEmpty else { throw LibraryError.invalid(String(localized: "不能保存空图片。")) }
        let id = LibraryDigest.hash(data)
        return try locked {
            if try verifyImageCopy(id: id, receivingOriginal: true) { return id }
            return try putImage(data, digest: id)
        }
    }

    /// For the ingest path that already computed this digest and checked all
    /// existing copies while holding the store lock.
    @discardableResult
    func putImage(_ data: Data, digest id: String) throws -> String {
        try locked {
            let count = Int64(data.count)
            let estimate = volumeAdapter.estimatedBytes(for: count)
            var current = try activeVolume(excluding: id)
            if let active = current {
                do { try requirePrivateFile(active.file) }
                catch {
                    reportIssue(String(localized: "\(active.name) 已停止写入，将使用新卷。\(error.localizedDescription)"))
                    current = nil
                }
            }
            if let active = current, active.count > 0,
               active.bytes - active.reusableBytes + estimate > active.targetBytes {
                _ = try seal(active)
                current = nil
            }
            let volume = try current ?? createVolume()
            let receipt = ImageWriteReceipt(operationID: UUID(), imageID: id, bytes: count)
            try intent(volume.id, "append", receipt)
            let stored = try volumeAdapter.append(volume.file, volume: volume.id, operation: receipt.operationID,
                                                  imageID: id, bytes: data)
            guard stored == receipt else { throw LibraryError.damaged(volume.name) }
            let header = try volumeAdapter.inspect(volume.file, recovering: false)
            guard header.count == volume.count + 1, header.version == volume.version, !header.sealed else {
                throw LibraryError.damaged(volume.name)
            }
            try db.transaction {
                try db.run("INSERT INTO locations VALUES(?,?)", [.text(id), .text(volume.id.uuidString)])
                try register(volume, header, checksum: nil)
            }
            if count > header.target { _ = try seal(catalogVolume(volume.id)) }
            return id
        }
    }

    func verifyVolume(id: UUID) throws {
        let sealed = try locked { () -> LibraryVolume? in
            let volume = try catalogVolume(id, checkFile: false)
            guard !reservedVolumes.contains(id) else {
                throw LibraryError.conflict(String(localized: "此卷仍有未完成的操作，请稍后重试。"))
            }
            guard volume.sealed else {
                // An open volume can change during verification.
                try verify(volume, file: volume.file)
                return nil
            }
            guard try db.scalar("SELECT count(*) FROM operations WHERE volume=?", [.text(id.uuidString)]) == 0
            else { throw LibraryError.conflict(String(localized: "此卷仍有未完成的操作，请稍后重试。")) }
            reservedVolumes.insert(id)
            return volume
        }
        guard let sealed else { return }
        defer { _ = locked { reservedVolumes.remove(id) } }
        try verify(sealed, file: sealed.file)
    }

    func verify(_ volume: LibraryVolume, file: URL) throws {
        let info = try volumeAdapter.inspect(file, recovering: false)
        guard info.id == volume.id, info.version == volume.version, info.sealed == volume.sealed,
              info.target == volume.targetBytes else {
            throw LibraryError.conflict(String(localized: "卷标识或版本不匹配。"))
        }
        guard info.count == volume.count, info.bytes == volume.bytes,
              !volume.sealed || volume.checksum != nil else {
            throw LibraryError.damaged(String(localized: "卷大小、图片数量或封卷校验值与主库不符。"))
        }
        try volumeAdapter.verify(file, volume: volume.id)
        let known = try knownImages(volume)
        guard known == Set(try volumeAdapter.contents(file).map(\.imageID)) else {
            throw LibraryError.damaged(String(localized: "卷目录与主库不一致。"))
        }
        if let digest = volume.checksum, try LibraryDigest.file(file) != digest {
            throw LibraryError.damaged(volume.name)
        }
    }

    private func knownImages(_ volume: LibraryVolume) throws -> Set<String> {
        let ids = try locked {
            Set(try db.rows("SELECT digest FROM locations WHERE volume=?", [.text(volume.id.uuidString)]) {
                $0.string(0)
            })
        }
        guard ids.count == volume.count else { throw LibraryError.damaged(volume.name) }
        return ids
    }

    private func beginSeal(_ volume: LibraryVolume) throws {
        try requirePrivateFile(volume.file)
        try intent(volume.id, "seal")
        try volumeAdapter.seal(volume.file, volume: volume.id, version: volume.version)
    }

    private func seal(_ volume: LibraryVolume) throws -> LibraryVolume {
        try beginSeal(volume)
        try finishMaintenance(volume)
        return try catalogVolume(volume.id)
    }

    @discardableResult
    func sealVolume(id: UUID, confirmed: LibraryVolume? = nil) throws -> LibraryVolume {
        let volume = try locked {
            let volume = try catalogVolume(id)
            guard confirmed == nil || confirmed == volume, !reservedVolumes.contains(id),
                  volume.online, !volume.sealed, !volume.externalSource, volume.count > 0,
                  volume.file.deletingLastPathComponent().standardizedFileURL.path == root.path else {
                throw LibraryError.conflict(String(localized: "所选卷当前无法封存，请刷新后核对。"))
            }
            try beginSeal(volume)
            reservedVolumes.insert(id)
            return volume
        }
        defer { _ = locked { reservedVolumes.remove(id) } }
        try finishMaintenance(volume)
        return try locked { try catalogVolume(id) }
    }

    /// The backup already reserved all its volumes together. Keep that
    /// reservation through publication, but leave the writer free during I/O.
    func sealForBackup(_ volume: LibraryVolume) throws -> LibraryVolume {
        try locked {
            guard reservedVolumes.contains(volume.id), !volume.sealed, !volume.externalSource,
                  volume.file.deletingLastPathComponent().standardizedFileURL.path == root.path else {
                throw LibraryError.conflict(String(localized: "所选卷当前无法封存，请刷新后核对。"))
            }
            try beginSeal(volume)
        }
        try finishMaintenance(volume)
        return try locked { try catalogVolume(volume.id) }
    }

    // An owner row can be missing even when SQLite and every volume pass
    // integrity checks. Inspect only the three image fields, never thumbnails,
    // event payloads or image bytes. Run only at backup, restore and purge.
    static let unindexedImages = """
        SELECT r.id AS owner, image.atom AS digest
        FROM records r, json_tree(json_extract(CAST(r.body AS TEXT),
            '$.imageID', '$.originalID', '$.attachments')) image
        WHERE image.type='text' AND NOT EXISTS (
            SELECT 1 FROM image_refs WHERE owner=r.id AND digest=image.atom
        )
        """

    func pendingDeletionIDs(volumeID: UUID) throws -> Set<String> {
        try locked {
            Set(try db.rows("""
                SELECT digest FROM pending_deletion p WHERE volume=?
                AND NOT EXISTS(SELECT 1 FROM image_refs WHERE digest=p.digest)
                """, [.text(volumeID.uuidString)]) { $0.string(0) })
        }
    }

    /// Recheck the actual digests, since a new reference can replace a pending
    /// deletion with a different one without changing the count.
    @discardableResult
    func purgePending(volumeID: UUID, confirmed: Set<String>? = nil, confirmedVolume: LibraryVolume? = nil) throws -> Int {
        let (ids, version) = try locked {
            guard !reservedVolumes.contains(volumeID) else {
                throw LibraryError.conflict(String(localized: "正在复制或校验此卷，请稍后维护。"))
            }
            _ = try catalogVolume(volumeID, checkFile: false)
            let ids = try pendingDeletionIDs(volumeID: volumeID)
            if let confirmed, ids != confirmed {
                throw LibraryError.conflict(String(localized: "待清理的图片已变化，请重新确认。"))
            }
            return (ids, try db.scalar("PRAGMA data_version"))
        }
        guard !ids.isEmpty else { return 0 }
        // One read-only pass per confirmed batch, outside the writer lock.
        // Normal writes update image_refs and pending_deletion atomically.
        // Recheck the exact set, and reject writes from other connections.
        let reader = try LibrarySQLite(db.url, kind: .catalog, readOnly: true)
        guard try reader.scalar("""
            SELECT EXISTS(SELECT 1 FROM (\(Self.unindexedImages)) missing
                WHERE EXISTS(SELECT 1 FROM pending_deletion p WHERE p.volume=? AND p.digest=missing.digest))
            """, [.text(volumeID.uuidString)]) == 0 else {
            throw LibraryError.damaged(String(localized: "待清理的原件仍有记录引用，已停止清理。请仅备份主库并恢复到独立目录核对。"))
        }
        return try locked {
            let volume = try catalogVolume(volumeID, checkFile: confirmedVolume != nil)
            guard confirmedVolume == nil || confirmedVolume == volume,
                  try db.scalar("PRAGMA data_version") == version,
                  try pendingDeletionIDs(volumeID: volumeID) == ids else {
                throw LibraryError.conflict(String(localized: "卷或待清理的图片已变化，请重新确认。"))
            }
            guard try ids.isDisjoint(with: pendingImageIDs()) else {
                throw LibraryError.conflict(String(localized: "尚未完成的记录仍需这些原件，请先恢复图片写入。"))
            }
            try maintain(volume, removing: ids.sorted(), compact: false)
            return ids.count
        }
    }

    @discardableResult
    func compactVolume(id: UUID) throws -> Int64 {
        try locked {
            let volume = try catalogVolume(id, checkFile: false)
            guard volume.reusableBytes > 0 else { return 0 }
            try maintain(volume, removing: [], compact: true)
            return max(0, volume.bytes - (try catalogVolume(id, checkFile: false)).bytes)
        }
    }

    private func maintain(_ volume: LibraryVolume, removing: [String], compact: Bool) throws {
        guard !volume.externalSource else { throw LibraryError.conflict(String(localized: "接回的源卷仅供读取。请先复制到本机再维护。")) }
        guard !reservedVolumes.contains(volume.id) else { throw LibraryError.conflict(String(localized: "正在复制或校验此卷，请稍后维护。")) }
        try verify(volume, file: volume.file)
        try requirePrivateFile(volume.file)
        try intent(volume.id, compact ? "compact" : "purge", removing: removing)
        try volumeAdapter.maintain(volume.file, volume: volume.id, version: volume.version,
                                   removing: removing, compact: compact)
        try finishMaintenance(volume)
    }

    private func finishMaintenance(_ volume: LibraryVolume, recovering: Bool = false) throws {
        let key = [SQLValue.text(volume.id.uuidString)]
        let operation = try locked {
            try db.rows("SELECT action,digest,size FROM operations WHERE volume=?", key) {
                ($0.string(0), $0.isNull(1) ? nil : $0.string(1), $0.isNull(2) ? nil : $0.integer(2))
            }.first
        }
        guard let (action, digest, count) = operation, ["seal", "compact", "purge"].contains(action) else {
            throw LibraryError.damaged(String(localized: "图片卷维护操作不明。"))
        }
        let info = try volumeAdapter.inspect(volume.file, recovering: recovering)
        if recovering && info.version == volume.version {
            // The adapter transaction rolled back. Verify the original state
            // and leave pending deletions for a new explicit confirmation.
            try verify(volume, file: volume.file)
            try db.run("DELETE FROM operations WHERE volume=?", key)
            reportIssue(String(localized: "\(volume.name) 上次维护未完成，已保留原卷。"))
            return
        }
        guard info.id == volume.id, info.target == volume.targetBytes,
              volume.version < Int.max, info.version == volume.version + 1,
              info.sealed == (volume.sealed || action == "seal") else {
            throw LibraryError.conflict(String(localized: "维护时卷标识、版本或封存状态发生意外变化。"))
        }
        let selection = try StorageSelection(volume.file, directory: false)
        let expected = try knownImages(volume)
        let present = Set(try volumeAdapter.contents(volume.file).map(\.imageID))
        guard present.count == info.count, present.isSubset(of: expected) else {
            throw LibraryError.damaged(String(localized: "维护时卷目录发生意外变化。"))
        }
        let removed = expected.subtracting(present)
        if action == "purge" {
            if digest == nil && count == nil {
                // Earlier builds only recorded the action, not a set digest.
                guard !removed.isEmpty, try pendingDeletionIDs(volumeID: volume.id) == removed,
                      try removed.isDisjoint(with: pendingImageIDs()) else {
                    throw LibraryError.conflict(String(localized: "旧清理清单已变化，请核对图片卷。"))
                }
            } else if count != Int64(removed.count) || digest != deletionDigest(removed.sorted()) {
                throw LibraryError.damaged(String(localized: "实际移除的图片与已确认的清理清单不符。"))
            }
        } else if !removed.isEmpty {
            throw LibraryError.damaged(String(localized: "封存或整理空间时不应移除图片。"))
        }
        try volumeAdapter.verify(volume.file, volume: volume.id)
        let checksum = info.sealed ? try LibraryDigest.file(volume.file) : nil
        try locked {
            try selection.check()
            try db.transaction {
                for digest in removed {
                    try db.run("DELETE FROM locations WHERE volume=? AND digest=?", [.text(volume.id.uuidString), .text(digest)])
                }
                try register(volume, info, checksum: checksum)
            }
        }
    }

    // Only an unpublished, empty reservation can be rolled back. Never delete
    // a file or drop the pending item that still needs its image bytes.
    private func cancelUnpublishedVolume(_ volume: LibraryVolume) throws -> Bool {
        var status = stat()
        guard volume.file.path == root.appendingPathComponent(volume.name).path,
              !volume.sealed, volume.version == 1, volume.checksum == nil,
              volume.count == 0, volume.bytes == 0, volume.reusableBytes == 0,
              lstat(volume.file.path, &status) != 0, errno == ENOENT else { return false }
        try LibrarySQLite.requireNoJournals(at: volume.file)
        let key = [SQLValue.text(volume.id.uuidString)]
        try db.transaction {
            guard try knownImages(volume).isEmpty,
                  try db.scalar("""
                      SELECT count(*) FROM operations WHERE volume=? AND action='create'
                      AND digest IS NULL AND size IS NULL
                      """, key) == 1
            else { throw LibraryError.damaged(volume.name) }
            try db.run("DELETE FROM operations WHERE volume=?", key)
            try db.run("DELETE FROM properties WHERE name='restore-source:'||?", key)
            try db.run("DELETE FROM volumes WHERE id=?", key)
        }
        return true
    }

    /// Only inspect files with durable, unfinished intents. No startup rescan
    /// or rewrite of already archived image bytes.
    func recoverVolumes() throws {
        try locked {
            let jobs = try db.rows("SELECT volume,id,action,digest,size FROM operations") {
                ($0.string(0), $0.string(1), $0.string(2), $0.string(3), $0.integer(4))
            }
            for (volumeKey, operationKey, action, digest, size) in jobs {
                do {
                    guard let id = UUID(uuidString: volumeKey), let op = UUID(uuidString: operationKey) else {
                        throw LibraryError.damaged(String(localized: "图片卷或操作标识无效。"))
                    }
                    guard !reservedVolumes.contains(id) else { continue }
                    let volume = try catalogVolume(id, checkFile: false)
                    if action == "create", try cancelUnpublishedVolume(volume) { continue }
                    guard !volume.externalSource else { throw LibraryError.conflict(String(localized: "请先复制原卷，核对未完成的图片操作。")) }
                    try requirePrivateFile(volume.file)
                    guard action == "append" || action == "create" else {
                        try finishMaintenance(volume, recovering: true)
                        continue
                    }
                    let info = try volumeAdapter.inspect(volume.file, recovering: true)
                    guard info.id == id, info.version == volume.version, info.target == volume.targetBytes,
                          !info.sealed, !volume.sealed else {
                        throw LibraryError.conflict(String(localized: "恢复时卷标识、版本或封存状态不匹配。"))
                    }
                    var known = try knownImages(volume)
                    if action == "append" {
                        let receipt = ImageWriteReceipt(operationID: op, imageID: digest, bytes: size)
                        let rows = try volumeAdapter.contents(volume.file)
                        let completed = rows.contains(receipt)
                        guard size > 0, !digest.isEmpty, !known.contains(digest) else {
                            throw LibraryError.damaged(volume.name)
                        }
                        if completed { known.insert(digest) }
                        guard rows.count == info.count, info.count == known.count, Set(rows.map(\.imageID)) == known else {
                            throw LibraryError.damaged(volume.name)
                        }
                        if completed {
                            guard try volumeAdapter.verifyImage(volume.file, volume: id, imageID: digest) else {
                                throw LibraryError.damaged(volume.name)
                            }
                        } else { reportIssue(String(localized: "\(volume.name) 的上次图片写入未完成，已保留已有数据。")) }
                        try db.transaction {
                            if completed {
                                try db.run("INSERT OR IGNORE INTO locations VALUES(?,?)", [.text(digest), .text(id.uuidString)])
                            }
                            try register(volume, info, checksum: nil)
                        }
                    } else {
                        guard known.isEmpty, info.count == 0 else { throw LibraryError.damaged(volume.name) }
                        try db.transaction { try register(volume, info, checksum: nil) }
                    }
                } catch { reportIssue(String(localized: "未完成的图片操作需要核对。\(error.localizedDescription)")) }
            }
        }
    }
}
