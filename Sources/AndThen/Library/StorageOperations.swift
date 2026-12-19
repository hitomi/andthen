import Foundation

struct StorageSummary: Sendable {
    var volumes = [LibraryVolume]()
    var catalog: Int64 = 0
    var records: Int64 = 0
    var issues = [String]()
    var targetBytes: Int64 = 4 << 30
    var pendingWrites: Int64 = 0
    var missing: [LibraryVolume] { volumes.filter { !$0.online && $0.count > 0 } }
    var canBackUpFully: Bool { missing.isEmpty && pendingWrites == 0 }
    var imageCount: Int { volumes.reduce(0) { $0 + $1.count } }

    static func requireCurrent(_ volume: LibraryVolume, in store: LibraryStore) throws {
        guard volume.online, try store.catalogVolume(volume.id) == volume else {
            throw LibraryError.conflict(String(localized: "卷状态已变化，请刷新并重新核对。"))
        }
    }
    static func compact(_ volume: LibraryVolume, in store: LibraryStore) throws -> Int64 {
        try store.locked {
            try requireCurrent(volume, in: store)
            return try store.compactVolume(id: volume.id)
        }
    }

    static func inspect(_ file: URL, in store: LibraryStore, expected: LibraryVolume?,
                        moving: UUID?) throws -> (StorageSelection, LibraryVolume) {
        let selection = try StorageSelection(file, directory: false)
        let header = try store.volumeAdapter.inspect(file, recovering: false)
        guard header.id != moving else {
            throw LibraryError.conflict(String(localized: "请先完成或结束该卷的迁移，再重新关联。"))
        }
        if let expected, header.id != expected.id { throw LibraryError.conflict(String(localized: "选择的文件与所需卷号不一致。")) }
        let volume = try store.locked { try store.catalogVolume(header.id) }
        return (selection, volume)
    }

    static func read(_ store: LibraryStore) throws -> Self {
        try store.locked {
            let bytes = try store.db.scalar("PRAGMA page_size") * store.db.scalar("PRAGMA page_count")
            let pending = try store.db.scalar(
                "SELECT (SELECT count(*) FROM operations) + (SELECT count(*) FROM pending_writes)")
            var issues = store.recoveryIssues
            // An interrupted seal can leave a durable intent before the first recovery pass.
            if pending > 0 && issues.isEmpty {
                issues.append(String(localized: "图片写入或卷维护尚未完成。若操作已中断，请重新核对。"))
            }
            return Self(volumes: try store.volumes(), catalog: bytes,
                        records: try store.db.scalar("SELECT count(*) FROM records"), issues: issues,
                        targetBytes: store.volumeTargetBytes, pendingWrites: pending)
        }
    }

    static func allocation(_ store: LibraryStore) throws -> String {
        let reader = try LibrarySQLite(store.root.appendingPathComponent("AndThen.sqlite"), kind: .catalog, readOnly: true)
        let metrics = try reader.rows("""
            SELECT CASE
                WHEN name = 'attachments' THEN '缩略图、标注与记录附件'
                WHEN name = 'preferences' THEN '贴窗恢复副本与偏好'
                WHEN name = 'searchable' OR name LIKE 'search_fts%' THEN '检索索引'
                WHEN name IN ('events','formats') THEN '使用时间线与格式'
                ELSE '记录、卷目录及其他索引'
            END AS category, sum(pgsize)
            FROM dbstat GROUP BY category ORDER BY sum(pgsize) DESC
            """) { ($0.string(0), $0.integer(1)) }
        return metrics.map { "\(L10n.text($0.0)) · \(ByteCountFormatter.string(fromByteCount: $0.1, countStyle: .binary))" }
            .joined(separator: "\n")
    }
}

struct StorageTransfer: Sendable {
    let id = UUID()
    let volume: LibraryVolume
    let folder: StorageSelection
    var destination: URL { folder.url.appendingPathComponent(volume.name) }

    @discardableResult
    func copy(_ store: LibraryStore) throws -> VolumeMoveFiles {
        try folder.check()
        try store.locked { try StorageSummary.requireCurrent(volume, in: store) }
        return try store.prepareVolumeMove(volume, to: folder)
    }

    func commit(_ store: LibraryStore, verified: VolumeMoveFiles? = nil) throws {
        try folder.check()
        try store.moveVolume(id: volume.id, to: folder.url, confirmed: volume, verified: verified)
    }
}

struct StoragePurge: Sendable {
    let volume: LibraryVolume
    let originals: Set<String>
    init(_ volume: LibraryVolume, store: LibraryStore) throws {
        self.volume = volume
        originals = try store.locked {
            try StorageSummary.requireCurrent(volume, in: store)
            let ids = try store.pendingDeletionIDs(volumeID: volume.id)
            guard !ids.isEmpty, ids.count == volume.pendingDeletionCount else {
                throw LibraryError.conflict(String(localized: "待清理原件已变化，请刷新后重新选择。"))
            }
            return ids
        }
    }
    func confirm(_ store: LibraryStore) throws -> Int {
        try store.purgePending(volumeID: volume.id, confirmed: originals, confirmedVolume: volume)
    }
}

struct StorageSnapshot: Sendable {
    let file: StorageSelection
    let full: Bool
    let count: Int64
    let records: Int64

    fileprivate static func inventory(_ store: LibraryStore) throws -> [UUID: LibraryVolume] {
        var result = [UUID: LibraryVolume]()
        for volume in try store.volumes() {
            guard result.updateValue(volume, forKey: volume.id) == nil else {
                throw LibraryError.invalid(String(localized: "发现重复的图片卷标识，请核对卷目录。"))
            }
        }
        return result
    }

    init(_ url: URL) throws {
        file = try StorageSelection(url, directory: false)
        let db = try LibrarySQLite(url, kind: .catalog, readOnly: true)
        let kind = try db.rows("SELECT value FROM properties WHERE name='snapshot-kind'") { $0.string(0) }.first
        guard kind == "full" || kind == "catalog" else {
            throw LibraryError.conflict(String(localized: "请选择备份生成的 AndThen.sqlite 快照，当前资料库不能作为备份。"))
        }
        full = kind == "full"
        count = try db.scalar("SELECT coalesce(sum(count),0) FROM volumes")
        records = try db.scalar("SELECT count(*) FROM records")
    }

    func restore(in folder: StorageSelection, name: String, current: LibraryStore) throws -> StorageRestoration {
        try folder.check()
        try file.check()
        let sources = try? Self.inventory(current)
        var rows = [StorageRestoration.Row]()
        let destination = folder.url.appendingPathComponent(name, isDirectory: true)
        let (restored, missingLocations) = try LibraryStore.restoreWithReport(
            from: file.url, to: destination, existingParent: true
        ) { volume, outcome in
            let state: String
            if let source = sources?[volume.id] {
                if !source.online { state = String(localized: "离线或待核对") }
                else if source.version != volume.version || source.checksum != volume.checksum {
                    state = String(localized: "在线 · 版本已变")
                } else if source.count != volume.count || source.bytes != volume.bytes {
                    state = String(localized: "在线 · 内容已变")
                } else { state = String(localized: "在线") }
            } else { state = sources == nil ? String(localized: "无法核对") : String(localized: "未关联") }
            rows.append(.init(volume: volume, source: state, result: full ? outcome : String(localized: "仅主库快照 · 等待接回")))
        }
        // The callback receives the catalog placeholder from before verification.
        // Use the published inventory for actions on the newly restored library.
        return try StorageRestoration(store: restored, rows: rows, missingLocations: missingLocations)
    }
}

struct StorageRestoration: Sendable {
    struct Row: Sendable {
        var volume: LibraryVolume
        var source: String
        var result: String
    }
    let store: LibraryStore
    let rows: [Row]
    let missingLocations: String?
    let missingOriginals: Int

    init(store: LibraryStore, rows: [Row], missingLocations: String?) throws {
        self.store = store
        self.missingLocations = missingLocations
        // Source and verification results describe the restore itself. Only
        // availability and the next reconnect confirmation follow the new library.
        let inventory = try StorageSnapshot.inventory(store)
        var updated = rows
        for index in updated.indices {
            guard let current = inventory[updated[index].volume.id] else {
                throw LibraryError.conflict(String(localized: "新库卷目录已变化，请重新核对。"))
            }
            updated[index].volume = current
        }
        self.rows = updated
        missingOriginals = try store.missingOriginalCount(in: inventory.values)
    }

    func refreshed() throws -> Self {
        try Self(store: store, rows: rows, missingLocations: missingLocations)
    }

    func reconnect(_ selection: StorageSelection, confirmed volume: LibraryVolume) throws -> Self {
        guard !volume.online, let index = rows.firstIndex(where: { $0.volume == volume }) else {
            throw LibraryError.conflict(String(localized: "恢复报告已变化，请重新选择要接回的卷。"))
        }
        // Keep the restored library independent even when the selected file
        // belongs to the current library or to another backup.
        let linked = try store.attachVolume(selection, copyToLibrary: true, confirmed: volume)
        var updated = rows
        updated[index].volume = linked
        updated[index].result = String(localized: "另选原件校验通过 · 已复制到新库")
        return try Self(store: store, rows: updated, missingLocations: missingLocations)
    }
}
