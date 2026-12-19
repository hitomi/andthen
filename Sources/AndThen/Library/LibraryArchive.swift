import Foundation

/// Bind confirmation to the actual directory or file selected in the panel,
/// including when another device has since appeared at the same path.
struct StorageSelection: Sendable {
    let url: URL
    private let device: dev_t
    private let inode: ino_t
    private let modified: timespec?
    private let changed: timespec?
    private let length: off_t?

    // A removable volume's device number may change across mounts. Retain
    // the file number, size and modification time for restored video pins.
    struct FileStamp: Codable, Equatable {
        let inode: ino_t
        let length: off_t
        let seconds: Int
        let nanos: Int
    }
    var fileStamp: FileStamp? {
        guard let modified, let length else { return nil }
        return FileStamp(inode: inode, length: length, seconds: modified.tv_sec, nanos: modified.tv_nsec)
    }
    init(_ url: URL, directory: Bool) throws {
        var info = stat()
        guard url.isFileURL, stat(url.path, &info) == 0,
              (info.st_mode & S_IFMT) == (directory ? S_IFDIR : S_IFREG)
        else { throw LibraryError.conflict("所选位置无法访问，请接回磁盘后重试。") }
        self.init(url, info: info, directory: directory)
    }

    fileprivate init(_ url: URL, info: stat, directory: Bool) {
        self.url = url.standardizedFileURL
        device = info.st_dev
        inode = info.st_ino
        modified = directory ? nil : info.st_mtimespec
        changed = directory ? nil : info.st_ctimespec
        length = directory ? nil : info.st_size
    }

    func check() throws {
        let live = try Self(url, directory: modified == nil)
        guard device == live.device, inode == live.inode, length == live.length,
              changed?.tv_sec == live.changed?.tv_sec, changed?.tv_nsec == live.changed?.tv_nsec,
              modified?.tv_sec == live.modified?.tv_sec, modified?.tv_nsec == live.modified?.tv_nsec
        else { throw LibraryError.conflict("所选位置已变化，请重新选择。") }
    }
}

struct VolumeMoveFiles: Sendable {
    let source: StorageSelection
    let folder: StorageSelection
    let destination: StorageSelection
}

extension LibraryStore {
    private struct VerifiedCopy {
        let file: URL
        let status: stat
    }

    // Keep the identity observed *before* hashing. Comparing two stats taken
    // after verification misses same-length edits made while other volumes copy.
    @discardableResult
    private func recheck(_ checked: VerifiedCopy, renamedTo destination: URL? = nil) throws -> VerifiedCopy {
        let file = destination ?? checked.file
        try LibrarySQLite.requireNoJournals(at: file)
        let now = try requirePrivateFile(file)
        let old = checked.status
        guard now.st_dev == old.st_dev, now.st_ino == old.st_ino, now.st_size == old.st_size,
              now.st_mtimespec.tv_sec == old.st_mtimespec.tv_sec,
              now.st_mtimespec.tv_nsec == old.st_mtimespec.tv_nsec,
              destination != nil || (now.st_ctimespec.tv_sec == old.st_ctimespec.tv_sec &&
                                      now.st_ctimespec.tv_nsec == old.st_ctimespec.tv_nsec) else {
            throw LibraryError.conflict("\(file.lastPathComponent) 在校验期间发生变化。请核对文件并重试。")
        }
        return VerifiedCopy(file: file, status: now)
    }

    func hasOtherCatalog(in folder: URL) -> Bool {
        let catalog = folder.appendingPathComponent("AndThen.sqlite")
        return catalog != db.url && FileManager.default.fileExists(atPath: catalog.path)
            && catalog.resolvingSymlinksInPath() != db.url.resolvingSymlinksInPath()
    }

    // A byte-for-byte match proves integrity, not ownership. In particular, a
    // hard link or a backup's own copy must never become a writable live volume.
    @discardableResult
    func requirePrivateFile(_ file: URL) throws -> stat {
        guard !hasOtherCatalog(in: file.deletingLastPathComponent()) else {
            throw LibraryError.conflict("此目录属于另一资料库或备份，请选择独立目录。")
        }
        guard let info = try LibrarySQLite.fileStatus(file) else { throw LibraryError.offline(file.lastPathComponent) }
        guard info.st_nlink == 1 else {
            throw LibraryError.conflict("图片卷不是独立文件。请将原件复制到独立位置后再操作。")
        }
        return info
    }

    private func transferable(_ id: UUID) throws -> LibraryVolume {
        guard !reservedVolumes.contains(id) else { throw LibraryError.conflict("此卷正在复制或校验，请稍后重试。") }
        let volume = try catalogVolume(id, checkFile: false)
        guard volume.sealed, volume.checksum != nil else {
            throw LibraryError.conflict("请先封卷并完成独立校验。")
        }
        guard try db.scalar("SELECT count(*) FROM operations WHERE volume=?", [.text(id.uuidString)]) == 0 else {
            throw LibraryError.conflict("图片卷尚有未完成的维护操作。")
        }
        return volume
    }

    /// Validate the copy before publishing its final name. Never replace a file
    /// with the same name; an earlier verified copy may be reused.
    private func copyVerified(_ volume: LibraryVolume, from source: URL, to folder: URL,
                              approved: VerifiedCopy? = nil) throws -> VerifiedCopy {
        let fm = FileManager.default
        try LibrarySQLite.requireNoJournals(at: source)
        let final = folder.appendingPathComponent(volume.name).standardizedFileURL
        guard final.resolvingSymlinksInPath() != source.resolvingSymlinksInPath() else {
            throw LibraryError.conflict("请选择与源卷不同的位置。")
        }
        if approved != nil || fm.fileExists(atPath: final.path) {
            try LibrarySQLite.requireNoJournals(at: final)
            let copy = try approved.map { try recheck($0) }
                ?? VerifiedCopy(file: final, status: requirePrivateFile(final))
            let sourceID = try source.resourceValues(forKeys: [.fileResourceIdentifierKey]).fileResourceIdentifier
            let finalID = try final.resourceValues(forKeys: [.fileResourceIdentifierKey]).fileResourceIdentifier
            if let sourceID, let finalID, sourceID.isEqual(finalID) {
                throw LibraryError.conflict("目标与源卷指向同一文件。请选择其他目录。")
            }
            try verify(volume, file: final)
            return try recheck(copy)
        }
        let temporary = folder.appendingPathComponent(".AndThen-\(UUID().uuidString).partial")
        defer { try? fm.removeItem(at: temporary) }
        try fm.copyItem(at: source, to: temporary)
        let copy = try VerifiedCopy(file: temporary, status: requirePrivateFile(temporary))
        try verify(volume, file: temporary)
        try recheck(copy)
        try LibrarySQLite.requireNoJournals(at: final)
        try fm.moveItem(at: temporary, to: final)
        return try recheck(copy, renamedTo: final)
    }

    @discardableResult
    func copyVolume(id: UUID, to directory: URL, existingDirectory: Bool = false) throws -> URL {
        try transfer(id: id, to: directory, move: false, existingDirectory: existingDirectory).file
    }

    func prepareVolumeMove(_ volume: LibraryVolume, to folder: StorageSelection) throws -> VolumeMoveFiles {
        let source = try StorageSelection(volume.file, directory: false)
        try folder.check()
        let target = try transfer(id: volume.id, to: folder.url, move: false, existingDirectory: true)
        // Keep the identity returned by verification, not a later path lookup.
        let destination = StorageSelection(target.file, info: target.status, directory: false)
        try source.check()
        try folder.check()
        try destination.check()
        return VolumeMoveFiles(source: source, folder: folder, destination: destination)
    }

    private func transfer(id: UUID, to directory: URL, move: Bool, confirmed: LibraryVolume? = nil,
                          existingDirectory: Bool = false, verified: VolumeMoveFiles? = nil) throws -> VerifiedCopy {
        // A slow catalog lock or source verification may outlive a mount.
        // Confirmation authorizes one existing copy, never a replacement.
        let folder = try (confirmed != nil || existingDirectory) ? StorageSelection(directory, directory: true) : nil
        let approved = try confirmed.map { volume in
            let file = directory.appendingPathComponent(volume.name).standardizedFileURL
            return try (
                source: VerifiedCopy(file: volume.file, status: requirePrivateFile(volume.file)),
                target: VerifiedCopy(file: file, status: requirePrivateFile(file))
            )
        }
        if let verified {
            guard verified.source.url == approved?.source.file.standardizedFileURL,
                  verified.destination.url == approved?.target.file, verified.folder.url == folder?.url else {
                throw LibraryError.conflict("迁移位置已变化，请重新核对。")
            }
            try verified.source.check()
            try verified.folder.check()
            try verified.destination.check()
        }
        let volume = try locked {
            let volume = try transferable(id)
            if move && volume.externalSource {
                throw LibraryError.conflict("接回的源卷仅供读取。请先复制到本机再迁移。")
            }
            if let confirmed, confirmed.id != volume.id || confirmed.number != volume.number
                || confirmed.file != volume.file || confirmed.checksum != volume.checksum {
                throw LibraryError.conflict("确认后原卷已变化，请重新选择。")
            }
            reservedVolumes.insert(id)
            return volume
        }
        defer { _ = locked { reservedVolumes.remove(id) } }
        guard !hasOtherCatalog(in: directory) else {
            throw LibraryError.conflict("目标目录属于另一资料库或备份，请选择独立目录。")
        }
        if folder == nil {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        }
        let original = try move
            ? (approved?.source ?? VerifiedCopy(file: volume.file, status: requirePrivateFile(volume.file))) : nil
        try verify(volume, file: volume.file)
        try folder?.check()
        let target = try copyVerified(volume, from: volume.file, to: directory, approved: approved?.target)
        try folder?.check()
        let newFile = target.file
        if let original {
            let output = try FileHandle(forReadingFrom: newFile)
            defer { try? output.close() }
            try output.synchronize()
            guard try LibraryDigest.file(volume.file) == volume.checksum else {
                throw LibraryError.conflict("原文件发生变化，已保留两份文件。")
            }
            try locked {
                let current = try catalogVolume(id, checkFile: false)
                guard current.file == volume.file, current.number == volume.number, current.checksum == volume.checksum else {
                    throw LibraryError.conflict("卷状态已变化，已保留两份文件。")
                }
                try recheck(original)
                try folder?.check()
                try recheck(target)
                var verified = stat()
                guard fstat(output.fileDescriptor, &verified) == 0,
                      verified.st_dev == target.status.st_dev, verified.st_ino == target.status.st_ino,
                      verified.st_size == volume.bytes else {
                    throw LibraryError.conflict("目标卷已断连或被替换，原卷已保留。")
                }
                try db.run("UPDATE volumes SET path=? WHERE id=?", [.text(newFile.path), .text(id.uuidString)])
                // A slow catalog commit can straddle a disconnect. Return to
                // the original only if it is still the same verified file.
                try recheck(original)
                do {
                    try folder?.check()
                    try recheck(target)
                } catch {
                    try db.run("UPDATE volumes SET path=? WHERE id=?", [.text(original.file.path), .text(id.uuidString)])
                    throw error
                }
                guard unlink(volume.file.path) == 0 else {
                    throw LibraryError.conflict("已关联目标卷。源文件未能移除，请核对两份副本。")
                }
            }
        }
        return target
    }

    /// The caller has confirmed removal of the verified original. If a crash
    /// occurs after registering the destination, both files may remain.
    @discardableResult
    func moveVolume(id: UUID, to directory: URL, confirmed: LibraryVolume? = nil,
                    verified: VolumeMoveFiles? = nil) throws -> URL {
        try transfer(id: id, to: directory, move: true, confirmed: confirmed, verified: verified).file
    }

    @discardableResult
    func attachVolume(at file: URL, copyToLibrary: Bool = false) throws -> LibraryVolume {
        try attachVolume(StorageSelection(file, directory: false), copyToLibrary: copyToLibrary, confirmed: nil)
    }

    func attachVolume(_ selection: StorageSelection, copyToLibrary: Bool, confirmed: LibraryVolume?) throws -> LibraryVolume {
        try selection.check()
        let location = selection.url
        let header = try volumeAdapter.inspect(location, recovering: false)
        let expected = try locked {
            if let confirmed {
                guard header.id == confirmed.id, try catalogVolume(header.id) == confirmed else {
                    throw LibraryError.conflict("卷状态已变化，请重新选择。")
                }
            }
            guard !reservedVolumes.contains(header.id) else {
                throw LibraryError.conflict("此卷正在复制或校验，请稍后重试。")
            }
            let volume = try catalogVolume(header.id, checkFile: false)
            if volume.sealed { reservedVolumes.insert(header.id) }
            return volume
        }

        // Sealed volumes cannot receive more photos. Reserve just this volume
        // while reading it, then publish the verified location in a short commit.
        if expected.sealed {
            defer { _ = locked { reservedVolumes.remove(header.id) } }
            return try linkVolume(expected, selection: selection, copyToLibrary: copyToLibrary)
        }
        // Active volumes can change while we are looking up the selected file.
        return try locked {
            guard !reservedVolumes.contains(header.id), try catalogVolume(header.id, checkFile: false) == expected else {
                throw LibraryError.conflict("卷状态已变化，请重新选择。")
            }
            try selection.check()
            if expected.externalSource && (location != root.appendingPathComponent(expected.name) || header.sealed) {
                return try restoreActiveVolume(expected, from: location)
            }
            return try linkVolume(expected, selection: selection, copyToLibrary: copyToLibrary)
        }
    }

    private func linkVolume(_ expected: LibraryVolume, selection: StorageSelection,
                            copyToLibrary: Bool) throws -> LibraryVolume {
        let location = selection.url
        let id = expected.id
        let local = location == root.appendingPathComponent(expected.name).standardizedFileURL
        try verify(expected, file: location)
        try selection.check()
        let copy = try copyToLibrary && !local ? copyVerified(expected, from: location, to: root) : nil
        let linked = copy?.file ?? location
        return try locked {
            guard try catalogVolume(id, checkFile: false) == expected else {
                throw LibraryError.conflict("卷状态已变化，请重新选择。")
            }
            try selection.check()
            if let copy { try recheck(copy) }
            if copyToLibrary || local { try requirePrivateFile(linked) }
            let foreign = hasOtherCatalog(in: linked.deletingLastPathComponent())
            try db.transaction {
                try db.run("UPDATE volumes SET path=? WHERE id=?", [.text(linked.path), .text(id.uuidString)])
                if copyToLibrary || local { try markPrivate(id) }
                else if foreign || expected.externalSource {
                    try db.run("INSERT OR REPLACE INTO properties VALUES(?,'readonly')",
                               [.text("restore-source:" + id.uuidString)])
                }
            }
            try recoverPendingWrites()
            return try catalogVolume(id)
        }
    }

    private func markPrivate(_ id: UUID) throws {
        try db.run("DELETE FROM properties WHERE name=?", [.text("restore-source:" + id.uuidString)])
    }

    /// The original active volume may have received later images or been sealed.
    /// Copy only the digests recorded in this catalog, never edit the source file.
    private func restoreActiveVolume(_ volume: LibraryVolume, from source: URL) throws -> LibraryVolume {
        let fm = FileManager.default
        let destination = root.appendingPathComponent(volume.name)
        try LibrarySQLite.requireNoJournals(at: destination)
        let resuming = fm.fileExists(atPath: destination.path)
        let key: [SQLValue] = [.text(volume.id.uuidString)]
        var ids = try db.rows("SELECT digest FROM locations WHERE volume=?", key) { $0.string(0) }
        guard ids.count == volume.count else { throw LibraryError.damaged(volume.name) }
        // A catalog-only snapshot can straddle the image commit and the
        // locations commit. Recover only that receipt, never unrelated later writes.
        let pending = try db.rows("SELECT id,digest,size FROM operations WHERE volume=? AND action='append'", key) {
            ImageWriteReceipt(operationID: try $0.uuid(0), imageID: $0.string(1), bytes: $0.integer(2))
        }.first
        if let pending, try volumeAdapter.contents(source).contains(pending) {
            ids.append(pending.imageID)
        }
        let staging = root.appendingPathComponent(".AndThen-\(UUID().uuidString).partial")
        defer { LibrarySQLite.discardStagingFiles(at: staging) }
        if !resuming {
            try volumeAdapter.create(staging, id: volume.id, target: volume.targetBytes)
            for id in ids {
                guard let bytes = try volumeAdapter.read(source, volume: volume.id, imageID: id),
                      LibraryDigest.hash(bytes) == id else {
                    throw LibraryError.damaged("\(volume.name) 缺少原件 \(id.prefix(12))。")
                }
                let operation = pending?.imageID == id ? pending?.operationID : nil
                _ = try volumeAdapter.append(staging, volume: volume.id, operation: operation ?? UUID(), imageID: id, bytes: bytes)
            }
            let staged = try volumeAdapter.inspect(staging, recovering: false)
            try volumeAdapter.seal(staging, volume: volume.id, version: staged.version)
        }
        // Publishing the file and registering the catalog are separate commits.
        // Retry only when the entire local inventory matches this snapshot.
        let candidate = resuming ? destination : staging
        let checked = try VerifiedCopy(file: candidate, status: requirePrivateFile(candidate))
        let info = try volumeAdapter.inspect(candidate, recovering: false)
        guard info.id == volume.id, info.target == volume.targetBytes, info.sealed, info.count == ids.count,
              try Set(volumeAdapter.contents(candidate).map(\.imageID)) == Set(ids) else {
            throw LibraryError.conflict("恢复目录中的卷与主库不一致，未覆盖文件。")
        }
        try volumeAdapter.verify(candidate, volume: volume.id)
        let checksum = try LibraryDigest.file(candidate)
        try recheck(checked)
        if !resuming {
            try LibrarySQLite.requireNoJournals(at: destination)
            try fm.moveItem(at: staging, to: destination)
            try recheck(checked, renamedTo: destination)
        }
        try db.transaction {
            if let pending, ids.contains(pending.imageID) {
                try db.run("INSERT OR IGNORE INTO locations VALUES(?,?)",
                           [.text(pending.imageID), .text(volume.id.uuidString)])
            }
            try register(volume, info, checksum: checksum)
            try markPrivate(volume.id)
        }
        try recoverPendingWrites()
        return try catalogVolume(volume.id)
    }

    /// Creates a new, standalone catalog snapshot. Full backups are independent
    /// copies, not references to source paths. Existing user files are never overwritten.
    @discardableResult
    func backup(to directory: URL, includeImages: Bool, existingParent: Bool = false) throws -> URL {
        let fm = FileManager.default
        try fm.createDirectory(at: directory, withIntermediateDirectories: !existingParent,
                               attributes: [.posixPermissions: 0o700])
        let snapshot = directory.appendingPathComponent("AndThen.sqlite")
        guard !fm.fileExists(atPath: snapshot.path) else {
            throw LibraryError.conflict("备份目录已含主库。请选择空目录。")
        }
        let staging = directory.appendingPathComponent(".AndThen-\(UUID().uuidString).sqlite")
        defer { LibrarySQLite.discardStagingFiles(at: staging) }
        let (reader, inventory) = try locked {
            var copies = [LibraryVolume]()
            if includeImages {
                guard try db.scalar("SELECT (SELECT count(*) FROM operations)+(SELECT count(*) FROM pending_writes)") == 0 else {
                    throw LibraryError.conflict("仍有未完成的图片写入或维护。请先核对，或仅备份主库。")
                }
                // Empty volumes are omitted, so they never reach verify(_:file:).
                // Check the indexed inventory before accepting a cached zero.
                guard try db.scalar("""
                    SELECT EXISTS(SELECT 1 FROM volumes v WHERE v.count <= 0
                        AND EXISTS(SELECT 1 FROM locations WHERE volume=v.id))
                    """) == 0 else {
                    throw LibraryError.damaged("图片卷计数与主库目录不符，无法创建完整备份。请先核对或仅备份主库。")
                }
                copies = try volumes().filter { $0.count > 0 }
                let missing = copies.filter { !$0.online || (!$0.sealed && $0.externalSource) }
                guard missing.isEmpty else {
                    throw LibraryError.conflict("尚缺 \(missing.map(\.name).joined(separator: "、"))。请接回或仅备份主库。")
                }
                guard reservedVolumes.isDisjoint(with: copies.map(\.id)) else {
                    throw LibraryError.conflict("图片卷正在复制或校验，请稍后重试。")
                }
                for copy in copies where copy.sealed { _ = try transferable(copy.id) }
            }
            let reader = try db.snapshotReader()
            reservedVolumes.formUnion(copies.map(\.id))
            return (reader, copies)
        }
        defer { locked { reservedVolumes.subtract(inventory.map(\.id)) } }
        // Release the read transaction as soon as the catalog is copied.
        // A long volume scan must not hold back WAL checkpoints either.
        try reader.snapshot(to: staging)
        try reader.run("ROLLBACK")
        let frozen = try StorageSelection(staging, directory: false)
        var volumesToCopy = inventory
        var sealed = [LibraryVolume]()
        for index in inventory.indices where !inventory[index].sealed {
            let volume = try sealForBackup(inventory[index])
            volumesToCopy[index] = volume
            sealed.append(volume)
        }
        try frozen.check()
        try Self.prepareSnapshot(staging, root: directory, includeImages: includeImages, newlySealed: sealed)
        let stagedCatalog = try StorageSelection(staging, directory: false)
        let copies = try volumesToCopy.map { try copyVerified($0, from: $0.file, to: directory) }
        for copy in copies { try recheck(copy) }
        try stagedCatalog.check()
        try LibrarySQLite.requireNoJournals(at: snapshot)
        try fm.moveItem(at: staging, to: snapshot)
        return snapshot
    }

    // Even a text-only restore with no volume rows is a self-contained
    // library. Device preferences must not silently fill gaps in old snapshots.
    var restoredFromSnapshot: Bool {
        get throws {
            try locked { try db.scalar("SELECT count(*) FROM properties WHERE name='restored-from'") != 0 }
        }
    }

    // Never open an absolute volume path from another library. Placeholders
    // resolve inside the destination even if the source library is still mounted.
    private static func prepareSnapshot(_ snapshot: URL, root: URL, includeImages: Bool? = nil,
                                        newlySealed: [LibraryVolume] = []) throws {
        let copy = try LibrarySQLite(snapshot, kind: .catalog, preparingSnapshot: true)
        try copy.checkIntegrity()
        if includeImages == true, try copy.scalar("SELECT EXISTS(\(unindexedImages))") != 0 {
            throw LibraryError.damaged("图片引用与主库目录不符，无法创建完整备份。请仅备份主库并恢复到独立目录核对。")
        }
        // A reference may have lost *all* its locations. No individual volume
        // check can detect that. Check the frozen catalog outside the live lock.
        if includeImages == true, try copy.scalar("""
            SELECT EXISTS(SELECT 1 FROM image_refs r
                WHERE NOT EXISTS(SELECT 1 FROM locations WHERE digest=r.digest))
            """) != 0 {
            throw LibraryError.damaged("有图片引用缺少卷位置，无法创建完整备份。请先核对或仅备份主库。")
        }
        try copy.transaction {
            // Only seal metadata may cross the snapshot boundary. Keep the
            // original records, locations, references and deletion queue.
            for volume in newlySealed {
                guard volume.online, volume.sealed, let checksum = volume.checksum else {
                    throw LibraryError.damaged(volume.name)
                }
                try copy.run("""
                    UPDATE volumes SET sealed=1,version=?,bytes=?,reusable=?,created=?,modified=?,checksum=?
                    WHERE id=? AND sealed=0 AND version=? AND count=? AND target=?
                    """, [.integer(Int64(volume.version)), .integer(volume.bytes), .integer(volume.reusableBytes),
                          SQLValue(volume.created), SQLValue(volume.lastWrite), .text(checksum),
                          .text(volume.id.uuidString), .integer(Int64(volume.version - 1)),
                          .integer(Int64(volume.count)), .integer(volume.targetBytes)])
                guard try copy.scalar("SELECT changes()") == 1 else { throw LibraryError.damaged(volume.name) }
            }
            if let includeImages {
                try copy.run("INSERT OR REPLACE INTO properties VALUES('snapshot-kind',?)",
                             [.text(includeImages ? "full" : "catalog")])
            } else {
                try copy.run("INSERT OR REPLACE INTO properties SELECT 'restored-from',value FROM properties WHERE name='snapshot-kind'")
                // Only repair the isolated copy. Preserve independent preference
                // owners and never let a stale cleanup request remove a live image.
                try copy.run("INSERT OR IGNORE INTO image_refs(owner,digest) \(unindexedImages)")
                try copy.run("""
                    DELETE FROM pending_deletion WHERE EXISTS (
                        SELECT 1 FROM image_refs WHERE digest=pending_deletion.digest
                    )
                    """)
                try copy.run("DELETE FROM properties WHERE name='snapshot-kind'")
                try copy.run("INSERT OR REPLACE INTO properties SELECT 'restore-source:'||id,'awaiting' FROM volumes")
            }
            // Recover stale empty counters in the copy only, including snapshots
            // made by older versions. Reconnection still verifies the inventory.
            if includeImages != true {
                try copy.run("""
                    UPDATE volumes SET count=(SELECT count(*) FROM locations WHERE volume=volumes.id)
                    WHERE count<=0 AND EXISTS(SELECT 1 FROM locations WHERE volume=volumes.id)
                    """)
            }
            try copy.run("UPDATE volumes SET path='pending:'||id")
            let rows = try copy.rows("SELECT id,number FROM volumes") { (try $0.uuid(0), $0.integer(1)) }
            for (id, number) in rows {
                let name = String(format: "Images-%04lld.sqlite", number)
                try copy.run("UPDATE volumes SET path=? WHERE id=?",
                             [.text(root.appendingPathComponent(name).path), .text(id.uuidString)])
            }
        }
        try copy.run("PRAGMA wal_checkpoint(TRUNCATE)")
        try copy.run("PRAGMA journal_mode=DELETE")
    }

    /// Restoring always creates a separate library. Each valid adjacent backup
    /// volume can be restored even if another is missing or fails verification.
    static func restore(from snapshot: URL, to root: URL, existingParent: Bool = false,
                        report: ((LibraryVolume, String) -> Void)? = nil) throws -> LibraryStore {
        try restoreWithReport(from: snapshot, to: root, existingParent: existingParent, report: report).store
    }

    static func restoreWithReport(from snapshot: URL, to root: URL, existingParent: Bool,
                                  report: ((LibraryVolume, String) -> Void)?) throws
        -> (store: LibraryStore, missingLocations: String?) {
        let fm = FileManager.default
        let input = try LibrarySQLite(snapshot, kind: .catalog, readOnly: true)
        let kind = try input.rows("SELECT value FROM properties WHERE name='snapshot-kind'") { $0.string(0) }.first
        guard kind == "full" || kind == "catalog" else {
            throw LibraryError.conflict("无法确认备份范围。请选择由备份生成的主库快照。")
        }
        try input.checkIntegrity()
        if fm.fileExists(atPath: root.path) {
            guard try fm.contentsOfDirectory(atPath: root.path).isEmpty else {
                throw LibraryError.conflict("恢复仅支持空目录。当前资料库不会被覆盖。")
            }
        } else {
            try fm.createDirectory(at: root, withIntermediateDirectories: !existingParent, attributes: [.posixPermissions: 0o700])
        }
        let staging = root.appendingPathComponent(".AndThen-\(UUID().uuidString).sqlite")
        defer { LibrarySQLite.discardStagingFiles(at: staging) }
        try input.snapshot(to: staging)
        try prepareSnapshot(staging, root: root)
        let catalog = root.appendingPathComponent("AndThen.sqlite")
        try LibrarySQLite.requireNoJournals(at: catalog)
        try fm.moveItem(at: staging, to: catalog)
        let restored = try LibraryStore(root: root, requireExisting: true)
        var problems: [String] = []
        let source = snapshot.deletingLastPathComponent()
        for volume in try restored.volumes() where volume.count > 0 {
            let file = source.appendingPathComponent(volume.name)
            guard kind == "full", fm.fileExists(atPath: file.path) else {
                problems.append("\(volume.name) 缺少 \(volume.count) 张原件，接回后可关联。")
                report?(volume, "未备份或缺卷 · 等待接回")
                continue
            }
            do {
                guard volume.sealed, volume.checksum != nil else {
                    throw LibraryError.damaged("完整备份中的图片卷缺少封卷标记或校验值。")
                }
                _ = try restored.copyVerified(volume, from: file, to: root)
                try restored.markPrivate(volume.id)
                report?(volume, "独立副本校验通过 · 已复制到新库")
            } catch {
                try restored.db.run("UPDATE properties SET value='rejected' WHERE name=?",
                                    [.text("restore-source:" + volume.id.uuidString)])
                problems.append("\(volume.name) 的 \(volume.count) 张原件未恢复。\(error.localizedDescription)")
                report?(volume, "副本未通过校验 · 未关联。\(error.localizedDescription)")
            }
        }
        try restored.recoverPendingWrites()
        // These originals have no volume row, so cannot appear in per-volume reports.
        let unlocated = try restored.db.scalar("""
            SELECT count(DISTINCT r.digest) FROM image_refs r
            WHERE NOT EXISTS(SELECT 1 FROM locations WHERE digest=r.digest)
            """)
        let warning = unlocated > 0 ? "有 \(unlocated) 张图片缺少卷位置，未能恢复原件。请核对其他备份。" : nil
        if let warning { problems.append(warning) }
        for problem in problems { restored.reportIssue(problem) }
        return (restored, warning)
    }
}
