import AppKit
import Combine
import SwiftUI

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
            throw LibraryError.conflict("卷状态已变化，请刷新并重新核对。")
        }
    }
    static func read(_ store: LibraryStore) throws -> Self {
        try store.locked {
            let bytes = try store.db.scalar("PRAGMA page_size") * store.db.scalar("PRAGMA page_count")
            let pending = try store.db.scalar(
                "SELECT (SELECT count(*) FROM operations) + (SELECT count(*) FROM pending_writes)")
            var issues = store.recoveryIssues
            // An interrupted seal can leave a durable intent before the first recovery pass.
            if pending > 0 && issues.isEmpty {
                issues.append("图片写入或卷维护尚未完成。若操作已中断，请重新核对。")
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
        return metrics.map { "\($0.0) · \(ByteCountFormatter.string(fromByteCount: $0.1, countStyle: .binary))" }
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
                throw LibraryError.conflict("待清理原件已变化，请刷新后重新选择。")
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
                throw LibraryError.invalid("发现重复的图片卷标识，请核对卷目录。")
            }
        }
        return result
    }

    init(_ url: URL) throws {
        file = try StorageSelection(url, directory: false)
        let db = try LibrarySQLite(url, kind: .catalog, readOnly: true)
        let kind = try db.rows("SELECT value FROM properties WHERE name='snapshot-kind'") { $0.string(0) }.first
        guard kind == "full" || kind == "catalog" else {
            throw LibraryError.conflict("请选择备份生成的 AndThen.sqlite 快照，当前资料库不能作为备份。")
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
                if !source.online { state = "离线或待核对" }
                else if source.version != volume.version || source.checksum != volume.checksum {
                    state = "在线 · 版本已变"
                } else if source.count != volume.count || source.bytes != volume.bytes {
                    state = "在线 · 内容已变"
                } else { state = "在线" }
            } else { state = sources == nil ? "无法核对" : "未关联" }
            rows.append(.init(volume: volume, source: state, result: full ? outcome : "仅主库快照 · 等待接回"))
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
                throw LibraryError.conflict("新库卷目录已变化，请重新核对。")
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
            throw LibraryError.conflict("恢复报告已变化，请重新选择要接回的卷。")
        }
        // Keep the restored library independent even when the selected file
        // belongs to the current library or to another backup.
        let linked = try store.attachVolume(selection, copyToLibrary: true, confirmed: volume)
        var updated = rows
        updated[index].volume = linked
        updated[index].result = "另选原件校验通过 · 已复制到新库"
        return try Self(store: store, rows: updated, missingLocations: missingLocations)
    }
}

/// Owned by the library model, so leaving this pane cannot start a second job
/// or discard a completed transfer while waiting for explicit removal approval.
@MainActor final class StorageActivity: ObservableObject {
    @Published var section = 0
    @Published private(set) var summary = StorageSummary()
    @Published private(set) var loaded = false
    @Published private(set) var refreshing = false
    @Published private(set) var busy = false
    @Published var status = ""
    @Published var error = ""
    @Published var latestBackup: URL?
    @Published private(set) var transfer: StorageTransfer?
    @Published private(set) var destinationUnavailable = false
    @Published var restoration: StorageRestoration?
    private var refreshAgain = false
    private var verifiedFiles: VolumeMoveFiles?
    @Published private var sourceUnavailable = false

    var transferReady: Bool {
        guard loaded, !sourceUnavailable, !destinationUnavailable, let transfer, verifiedFiles != nil,
              let current = summary.volumes.first(where: { $0.id == transfer.volume.id }) else { return false }
        return current.online && !current.externalSource && current.file == transfer.volume.file
            && current.checksum == transfer.volume.checksum
    }

    func startTransfer(_ plan: StorageTransfer, store: LibraryStore) {
        guard transfer == nil else { return }
        perform("正在核对卷号、大小和摘要…", store: store, work: { store in
            try plan.copy(store)
        }) { files in
            self.verifiedFiles = files
            self.sourceUnavailable = false
            self.destinationUnavailable = false
            self.transfer = plan
        }
    }

    func keepBoth() {
        guard !busy, transfer != nil else { return }
        transfer = nil
        verifiedFiles = nil
        sourceUnavailable = false
        destinationUnavailable = false
        status = "已结束迁移，未移除源卷。"
    }

    func finishTransfer(_ plan: StorageTransfer, store: LibraryStore, onChange: @escaping () -> Void) {
        guard transfer?.id == plan.id, let files = verifiedFiles else { return }
        perform("正在重新校验并登记位置…", store: store, work: { store in
            try plan.commit(store, verified: files)
        }) { _ in
            self.transfer = nil
            self.verifiedFiles = nil
            self.sourceUnavailable = false
            self.destinationUnavailable = false
            self.status = "已迁移至 \(plan.destination.path)。"
            onChange()
        }
    }

    func refresh(_ store: LibraryStore, includeRestoration: Bool = true) {
        guard !busy && !refreshing else { refreshAgain = true; return }
        refreshing = true
        let pending = transfer
        let files = verifiedFiles
        let report = includeRestoration ? restoration : nil
        Task {
            let result = await Task.detached(priority: .utility) {
                let next = try StorageSummary.read(store)
                let updated = report.map { prior in Result { try prior.refreshed() } }
                guard let files else { return (next, false, false, updated) }
                let sourceChanged = (try? files.source.check()) == nil
                let copyChanged = (try? files.folder.check()) == nil || (try? files.destination.check()) == nil
                return (next, sourceChanged, copyChanged, updated)
            }.result
            refreshing = false
            if refreshAgain {
                refreshAgain = false
                refresh(store)
                return
            }
            guard !busy else { refreshAgain = true; return }
            switch result {
            case .success(let (next, sourceChanged, copyChanged, updated)):
                summary = next
                if let updated, report?.store === restoration?.store {
                    do { restoration = try updated.get() }
                    catch {
                        if self.error.isEmpty { self.error = "无法更新新库的卷状态。\(error.localizedDescription)" }
                    }
                }
                if pending?.id == transfer?.id {
                    sourceUnavailable = sourceChanged
                    destinationUnavailable = copyChanged
                }
                loaded = true
            case .failure(let failure):
                loaded = false
                error = failure.localizedDescription
            }
        }
    }

    func perform<T: Sendable>(
        _ progress: String, store: LibraryStore, refreshAfter: Bool = true,
        work: @escaping @Sendable (LibraryStore) throws -> T,
        completion: @escaping (T) -> Void
    ) {
        guard !busy, !store.hasActiveMaintenance else { return }
        busy = true
        status = progress
        error = ""
        store.storageJobs += 1
        Task {
            let result = await Task.detached(priority: .userInitiated) { try work(store) }.result
            store.storageJobs -= 1
            busy = false
            status = ""
            switch result {
            case .success(let value): completion(value)
            case .failure(let failure):
                error = failure.localizedDescription
                refreshAgain = true
            }
            if refreshAfter || refreshAgain {
                refreshAgain = false
                refresh(store)
            }
        }
    }
}

@MainActor
struct StorageManagementView: View {
    let store: LibraryStore
    @ObservedObject var activity: StorageActivity
    let onChange: () -> Void
    let onRestore: (LibraryStore) -> Void
    var beforeBackup: () throws -> Void = {}

    private var summary: StorageSummary { activity.summary }
    @State private var action: Confirmation?

    private struct Confirmation: Identifiable {
        let id = UUID()
        let title: String
        let detail: String
        let button: String
        var destructive = false
        let operation: () -> Void
    }

    var body: some View {
        Form {
            if !activity.status.isEmpty {
                Section {
                    Text(activity.status).font(.callout).textSelection(.enabled)
                }
            }
            if !summary.issues.isEmpty {
                Section("需要核对") {
                    ForEach(Array(summary.issues.enumerated()), id: \.offset) { _, issue in
                        Text(issue).foregroundStyle(.secondary)
                    }
                    Button("重新核对未完成的写入") {
                        perform("正在核对图片与记录…") { store in
                            try store.recoverPendingWrites()
                            return store.recoveryIssues.isEmpty ? "已完成核对。" : "部分项目仍需处理，请查看核对结果。"
                        }
                    }
                }
            }
            if activity.section == 0, let transfer = activity.transfer { transferSection(transfer) }
            if activity.section == 1, let report = activity.restoration { restorationSection(report) }
            if activity.loaded {
                if activity.section == 0 { librarySection } else { backups }
            } else if !activity.refreshing {
                Section { Text("暂时无法读取卷目录，请重试。").foregroundStyle(.secondary) }
            }
        }
        .formStyle(.grouped).disabled(activity.busy)
        // A confirmation can be launched from the bottom of a long, scrolled list.
        // Start at the report when its verified result becomes available.
        .id(activity.section == 0 ? activity.transfer?.id.uuidString ?? "volumes"
                : activity.restoration?.store.root.path ?? "backups")
        .toolbar {
            ToolbarItem(placement: .automatic) {
                Picker("存储管理", selection: $activity.section) {
                    Text("图片卷").tag(0)
                    Text("备份与恢复").tag(1)
                }.labelsHidden().pickerStyle(.segmented).fixedSize()
            }
            ToolbarItem(placement: .automatic) {
                if activity.busy || activity.refreshing {
                    ProgressView().controlSize(.small).accessibilityLabel("正在核对存储状态")
                } else {
                    Button(action: refresh) { Label("更新卷状态", systemImage: "arrow.clockwise") }
                        .help("更新卷状态")
                }
            }
        }
        .onAppear { refresh() }
        .onReceive(NSWorkspace.shared.notificationCenter.publisher(for: NSWorkspace.didMountNotification)) { _ in refresh() }
        .onReceive(NSWorkspace.shared.notificationCenter.publisher(for: NSWorkspace.didUnmountNotification)) { _ in refresh() }
        .onReceive(NotificationCenter.default.publisher(for: .libraryStoreChanged)
            .filter { ($0.object as? LibraryStore) === store }
            .debounce(for: .milliseconds(400), scheduler: RunLoop.main)) { _ in
                activity.refresh(store, includeRestoration: false)
            }
        .alert(action?.title ?? "", isPresented: Binding(get: { action != nil }, set: { if !$0 { action = nil } }),
            presenting: action) { choice in
            Button(choice.button, role: choice.destructive ? .destructive : nil, action: choice.operation)
            Button("取消", role: .cancel) {}
        } message: { choice in Text(choice.detail) }
        .alert("存储操作未完成", isPresented: Binding(get: { !activity.error.isEmpty }, set: { if !$0 { activity.error = "" } })) {
            Button("好", role: .cancel) {}
        } message: { Text(activity.error) }
    }

    @ViewBuilder private var librarySection: some View {
        Section("本机主库") {
            LabeledContent("文字、索引和恢复副本", value: size(summary.catalog))
            LabeledContent("记录", value: "\(summary.records) 条")
            Button("统计主库各项占用") {
                perform("正在统计主库空间…") { try StorageSummary.allocation($0) }
            }
            HStack {
                Text(store.root.path).lineLimit(1).truncationMode(.middle).textSelection(.enabled)
                Spacer()
                Button("在访达显示") { NSWorkspace.shared.open(store.root) }
            }
            Picker("新卷目标容量", selection: Binding(get: { summary.targetBytes }, set: { bytes in
                activity.perform("正在更新新卷容量…", store: store, work: { try $0.setVolumeTargetBytes(bytes) }) { _ in
                    activity.status = "下一个新卷采用 \(size(bytes))。现有卷不变。"
                }
            })) {
                if ![1, 2, 4, 8, 16, 32, 64].map({ Int64($0) << 30 }).contains(summary.targetBytes) {
                    Text(size(summary.targetBytes)).tag(summary.targetBytes)
                }
                ForEach([1, 2, 4, 8, 16, 32, 64], id: \.self) { amount in
                    Text("\(amount) GiB").tag(Int64(amount) << 30)
                }
            }
            HStack {
                Button("关联现有卷…") { attach() }
                Button("重建检索索引") {
                    perform("正在重建索引…") { store in
                        try store.rebuildSearchIndex()
                        return "检索索引已更新。没有重新识别图片。"
                    }
                }
            }
        }
        Section {
            if summary.volumes.isEmpty { Text("保存第一张图片时将自动创建图片卷。").foregroundStyle(.secondary) }
            ForEach(summary.volumes) { volume in
                volumeRow(volume)
            }
        } header: {
            Text("图片卷")
        } footer: {
            Text("删除记录只解除引用。确认清理后，空页可在卷内复用。选择回收空间可进一步缩小文件。不会自动删除图片或历史。")
        }
    }

    @ViewBuilder private func volumeRow(_ volume: LibraryVolume) -> some View {
        let awaitingTransfer = activity.transfer?.volume.id == volume.id
        VStack(alignment: .leading, spacing: 7) {
            HStack {
                Image(systemName: volume.online ? "externaldrive" : "externaldrive.badge.exclamationmark")
                    .foregroundStyle(volume.online ? Color.secondary : .orange)
                Text(volume.name).fontWeight(.medium).lineLimit(1).truncationMode(.middle)
                if volume.online {
                    Text(volume.externalSource ? "只读源卷" : volume.sealed ? "已封卷" : "写入中")
                        .font(.caption).foregroundStyle(.secondary).fixedSize()
                }
                Spacer()
                if !volume.online {
                    Button("接回…") { attach(volume) }.controlSize(.small).fixedSize().disabled(awaitingTransfer)
                        .accessibilityLabel("为当前资料库接回 \(volume.name)")
                }
                Text(size(volume.bytes)).monospacedDigit().fixedSize()
                Menu {
                    if volume.online {
                        Button("校验原件") {
                            perform("正在核对卷及图片摘要…") { store in
                                try store.verifyVolume(id: volume.id)
                                return "\(volume.name) 已通过校验。"
                            }
                        }
                        if volume.externalSource || volume.file.deletingLastPathComponent().standardizedFileURL.path != store.root.path {
                            Button("复制到本机…") { attach(volume, copyToLibrary: true, source: volume.file) }
                                .disabled(awaitingTransfer)
                        }
                        if !volume.externalSource && volume.sealed {
                            Button("迁移到其他目录…") { migrate(volume) }.disabled(activity.transfer != nil)
                        } else if !volume.externalSource {
                            Button("提前封卷…") {
                                action = Confirmation(title: "提前封存 \(volume.name)？",
                                    detail: "将校验 \(volume.count) 张原件。新内容将写入其他卷，现有文件不会迁移。",
                                    button: "封卷") {
                                    perform("正在封卷并校验…") { store in
                                        let sealed = try store.sealVolume(id: volume.id, confirmed: volume)
                                        return "\(sealed.name) 已封卷。"
                                    }
                                }
                            }.disabled(volume.count == 0)
                        }
                        Divider()
                        Button("清理待删除原件…", role: .destructive) { purge(volume) }
                            .disabled(volume.pendingDeletionCount == 0 || volume.externalSource || awaitingTransfer)
                        Button("回收空间…") {
                            action = Confirmation(title: "缩小 \(volume.name) 文件？",
                                detail: "卷内可复用 \(size(volume.reusableBytes))，实际缩小量以完成后的文件为准。未确认删除的图片不会移除。",
                                button: "回收空间") {
                                perform("正在回收空页…") { store in
                                    let bytes = try store.locked {
                                        try StorageSummary.requireCurrent(volume, in: store)
                                        return try store.compactVolume(id: volume.id)
                                    }
                                    guard bytes > 0 else { return "回收已完成，卷文件大小未变。" }
                                    return "卷文件缩小了 \(ByteCountFormatter.string(fromByteCount: bytes, countStyle: .binary))。"
                                }
                            }
                        }.disabled(volume.reusableBytes == 0 || volume.externalSource || awaitingTransfer)
                    }
                    Button("重新定位…") { attach(volume) }.disabled(awaitingTransfer)
                } label: { Image(systemName: "ellipsis.circle") }
                .menuStyle(.borderlessButton).fixedSize().accessibilityLabel("\(volume.name) 的操作")
            }
            if let issue = volume.issue {
                Text(issue).font(.callout).fixedSize(horizontal: false, vertical: true)
            }
            let first = volume.created.formatted(date: .numeric, time: .omitted)
            let last = volume.lastWrite.formatted(date: .numeric, time: .omitted)
            Text("\(first == last ? first : first + " – " + last) · \(volume.count) 张 · 版本 \(volume.version)")
                .font(.caption).foregroundStyle(.secondary)
            Text(volume.file.path).font(.caption).foregroundStyle(.secondary)
                .lineLimit(1).truncationMode(.middle).help(volume.file.path).textSelection(.enabled)
            if volume.pendingDeletionCount > 0 || volume.reusableBytes > 0 {
                let pending = volume.pendingDeletionCount > 0 ? "待确认删除 \(volume.pendingDeletionCount) 张" : nil
                let free = volume.reusableBytes > 0 ? "卷内可复用 \(size(volume.reusableBytes))" : nil
                Text([pending, free].compactMap { $0 }.joined(separator: " · "))
                    .font(.caption).foregroundStyle(.secondary)
            }
        }.padding(.vertical, 4)
    }

    @ViewBuilder private var backups: some View {
        Section {
            Button("备份主库…") { backup(full: false) }
            Button("封卷并完整备份…") { backup(full: true) }.disabled(!summary.canBackUpFully)
            if summary.pendingWrites > 0 {
                Text("完整备份前请先核对未完成的图片写入和维护。").foregroundStyle(.secondary)
            }
            if !missing.isEmpty {
                Text("当前资料库仍需接回 \(missing)。仍可单独备份文字和目录。").foregroundStyle(.secondary)
                Button("接回缺失的图片卷…") { attach() }
            }
            if let latestBackup = activity.latestBackup {
                Text(latestBackup.path).font(.caption).textSelection(.enabled)
                Button("在访达中查看刚才的备份") {
                    NSWorkspace.shared.activateFileViewerSelecting([latestBackup])
                }
            }
        } header: {
            Text("备份当前资料库")
        } footer: {
            Text("完整备份逐卷核对图片。主库含文字、时间线、缩略图与未关闭贴窗的副本。两种方式都不包含录屏视频文件、导出文件或钥匙串凭据。")
        }
        Section {
            Button("从快照恢复到新目录…") { restore() }
            Button("为当前资料库接回图片卷…") { attach() }
            Button("从备份复制图片卷到本机…") { attach(copyToLibrary: true) }
        } header: {
            Text("恢复")
        } footer: {
            Text("选取备份中的 AndThen.sqlite。完整备份逐卷校验并复制到新库。缺卷不影响其他卷和文本检索。接回原库的封存卷后只读，未封卷的原件按快照目录复制到本机。")
        }
    }

    private var missing: String {
        summary.missing
            .map { "\($0.name)（\($0.count) 张）" }.joined(separator: "、")
    }

    private func size(_ bytes: Int64) -> String {
        ByteCountFormatter.string(fromByteCount: bytes, countStyle: .binary)
    }

    private func choose(_ title: String, directory: Bool) -> URL? {
        let panel = NSOpenPanel()
        panel.title = title
        panel.canCreateDirectories = directory
        panel.canChooseDirectories = directory
        panel.canChooseFiles = !directory
        panel.allowsMultipleSelection = false
        return panel.runModal() == .OK ? panel.url : nil
    }

    private func refresh() { activity.refresh(store) }

    private func perform(_ progress: String, _ work: @escaping @Sendable (LibraryStore) throws -> String) {
        activity.perform(progress, store: store, work: work) { message in
            activity.status = message
            onChange()
        }
    }

    private func prepare<T: Sendable>(
        _ work: @escaping @Sendable (LibraryStore) throws -> T,
        _ ready: @escaping (T) -> Void
    ) {
        activity.perform("正在核对所选内容…", store: store, refreshAfter: false, work: work, completion: ready)
    }

    private func migrate(_ volume: LibraryVolume) {
        guard activity.transfer == nil, let directory = choose("选取图片卷的目标目录", directory: true) else { return }
        prepare({ _ in StorageTransfer(volume: volume, folder: try StorageSelection(directory, directory: true)) }) { transfer in
            action = Confirmation(title: "复制并校验 \(volume.name)？",
                detail: "从 \(volume.file.path)\n到 \(transfer.destination.path)\n目标约需 \(size(volume.bytes))。若迁往另一磁盘，移除源卷后原盘预计释放同等空间。校验后再决定是否移除。现有同名文件不会被覆盖。",
                button: "复制并校验") {
                activity.startTransfer(transfer, store: store)
            }
        }
    }

    private func transferSection(_ transfer: StorageTransfer) -> some View {
        let ready = activity.transferReady
        return Section(ready ? "副本已校验 · 仍使用源卷" : "迁移待核对") {
            Text(transfer.destination.path).textSelection(.enabled)
            if activity.destinationUnavailable {
                Label("目标副本已离线或发生变化。请接回原盘后刷新，或结束迁移并重新选择。", systemImage: "externaldrive.badge.exclamationmark")
                    .fixedSize(horizontal: false, vertical: true)
            } else if !ready {
                Text("源卷已离线或状态发生变化。请刷新核对，或结束本次迁移后重新选择。").foregroundStyle(.secondary)
            }
            HStack {
                Button(ready ? "保留两份" : "结束迁移") {
                    activity.keepBoth()
                }
                Spacer()
                Button("切换并移除源卷…") {
                    action = Confirmation(title: "切换到新位置并移除源卷？",
                        detail: "保留 \(transfer.destination.path)\n移除 \(transfer.volume.file.path)\n源文件大小为 \(size(transfer.volume.bytes))。移除后可能只剩这一份原件。",
                        button: "移除源卷", destructive: true) {
                        activity.finishTransfer(transfer, store: store, onChange: onChange)
                    }
                }.disabled(!ready)
            }
        }
    }

    private func purge(_ volume: LibraryVolume) {
        prepare({ try StoragePurge(volume, store: $0) }) { request in
            action = Confirmation(title: "从 \(volume.name) 移除 \(request.originals.count) 张无引用原件？",
                detail: "\(volume.file.path)\n此操作无法撤销。仍被引用的图片、其他卷中的副本与备份均保留。清理后的空页可在卷内复用，文件不会立即缩小。",
                button: "确认清理", destructive: true) {
                perform("正在重新核对原件与引用…") { store in
                    let count = try request.confirm(store)
                    return "已清理 \(count) 张原件。空页可复用，选择「回收空间」可进一步缩小文件。"
                }
            }
        }
    }

    private func attach(_ expected: LibraryVolume? = nil, copyToLibrary: Bool = false, source: URL? = nil) {
        guard let file = source ?? choose("选取要核对的图片卷文件", directory: false) else { return }
        let moving = activity.transfer?.volume.id
        prepare({ store -> (StorageSelection, LibraryVolume) in
            let selection = try StorageSelection(file, directory: false)
            let header = try store.volumeAdapter.inspect(file, recovering: false)
            guard header.id != moving else {
                throw LibraryError.conflict("请先完成或结束该卷的迁移，再重新关联。")
            }
            if let expected, header.id != expected.id { throw LibraryError.conflict("选择的文件与所需卷号不一致。") }
            let volume = try store.locked { try store.catalogVolume(header.id) }
            return (selection, volume)
        }) { selection, volume in
            let local = copyToLibrary || (volume.externalSource && !volume.sealed)
            let detail = local
                ? "复制到 \(store.root.appendingPathComponent(volume.name).path)\n预计需要 \(size(volume.bytes))。源文件保持不变。"
                : "将更新此卷在当前资料库中的关联位置。原位置的文件不会被移除。"
            action = Confirmation(title: "\(local ? "接回到本机" : "重新关联") \(volume.name)？",
                detail: "\(selection.url.path)\n\(volume.count) 张原件 · 版本 \(volume.version)\n\(detail)",
                button: local ? "校验并复制" : "校验并关联") {
                perform("正在核对图片卷…") { store in
                    let linked = try store.attachVolume(selection, copyToLibrary: copyToLibrary, confirmed: volume)
                    let mode = linked.externalSource ? "只读接回" : linked.file != selection.url ? "复制到本机" : "关联"
                    return "已\(mode) \(linked.name)，可使用 \(linked.count) 张图片。"
                }
            }
        }
    }

    private func backup(full: Bool) {
        guard let directory = choose("选取备份存放位置", directory: true) else { return }
        prepare({ _ in try StorageSelection(directory, directory: true) }) { folder in
            let stamp = Date().formatted(.iso8601).replacingOccurrences(of: ":", with: "-")
            let name = "AndThen \(stamp) \(UUID().uuidString.prefix(6))"
            let destination = folder.url.appendingPathComponent(name, isDirectory: true)
            let estimate = full ? summary.volumes.reduce(summary.catalog) { $0 + $1.bytes } : summary.catalog
            let description = full
                ? "将封存写入中的图片卷，逐卷复制并校验。新图片写入新卷。"
                : "仅备份主库，当前 \(summary.imageCount) 份图片原件需保留对应图片卷。"
            action = Confirmation(title: full ? "封卷并创建完整备份？" : "创建主库快照？",
                detail: "\(destination.path)\n预计占用 \(size(estimate))。\(description)\n备份未加密，包含本机文字和贴窗恢复副本，不含视频文件、导出文件和 API Key。",
                button: "创建备份") {
                do { try beforeBackup() } catch {
                    activity.error = "贴窗副本尚未保存，备份未开始。\(error.localizedDescription)"
                    return
                }
                activity.perform("正在生成独立备份…", store: store, work: { store in
                    try folder.check()
                    let url = try store.backup(to: destination, includeImages: full, existingParent: true)
                    return try StorageSnapshot(url)
                }) { snapshot in
                    activity.latestBackup = destination
                    activity.status = snapshot.full
                        ? "完整备份已完成 · \(snapshot.records) 条记录、\(snapshot.count) 份图片原件。"
                        : "主库快照已完成 · \(snapshot.records) 条记录，不含 \(snapshot.count) 份图片原件。恢复后需接回对应图片卷。"
                    onChange()
                }
            }
        }
    }

    private func restore() {
        guard let file = choose("选取主库快照 AndThen.sqlite", directory: false),
              let directory = choose("选取恢复位置，应用将在此新建目录", directory: true) else { return }
        prepare({ _ in
            (try StorageSnapshot(file), try StorageSelection(directory, directory: true))
        }) { snapshot, folder in
            let name = "AndThen-Restored-\(UUID().uuidString.prefix(8))"
            let detail = snapshot.full ? "逐卷校验并复制可用副本，缺卷不影响文字恢复。" : "不含图片原件，恢复后需接回原卷。"
            action = Confirmation(title: "从\(snapshot.full ? "完整备份" : "主库快照")恢复？",
                detail: "\(file.path)\n恢复到 \(folder.url.appendingPathComponent(name).path)\n\(snapshot.records) 条记录 · \(snapshot.count) 份图片原件。\(detail)当前资料库保持不变，恢复后自行决定是否切换。",
                button: "恢复到新目录") {
                activity.perform("正在恢复主库并逐卷校验…", store: store, work: { store in
                    try snapshot.restore(in: folder, name: name, current: store)
                }) { report in
                    activity.restoration = report
                }
            }
        }
    }

    private func reconnect(_ volume: LibraryVolume, to report: StorageRestoration) {
        guard let file = choose("为恢复的新库选择 \(volume.name)", directory: false) else { return }
        prepare({ _ in
            let selection = try StorageSelection(file, directory: false)
            guard try report.store.volumeAdapter.inspect(file, recovering: false).id == volume.id else {
                throw LibraryError.conflict("所选文件与新库缺少的卷号不一致。请核对 \(volume.name)。")
            }
            return selection
        }) { selection in
            action = Confirmation(title: "为恢复的新库接回 \(volume.name)？",
                detail: "从 \(selection.url.path)\n复制到 \(volume.file.path)\n将核对 \(volume.count) 张原件，预计需要 \(size(volume.bytes))。当前资料库和源文件保持不变。",
                button: "校验并复制到新库") {
                guard activity.restoration?.store === report.store else {
                    activity.error = "恢复的资料库已变化，请重新选择。"
                    return
                }
                activity.perform("正在为新库接回原件…", store: store, work: { _ in
                    try report.reconnect(selection, confirmed: volume)
                }) { updated in
                    activity.restoration = updated
                    activity.status = "已为新库接回 \(volume.name)。当前资料库未切换。"
                }
            }
        }
    }

    private func restorationResult(_ row: StorageRestoration.Row, in report: StorageRestoration) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            Text(row.result).fixedSize(horizontal: false, vertical: true)
            if !row.volume.online {
                if !row.volume.externalSource, let issue = row.volume.issue {
                    Text("新库原件：\(issue)").foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
                Button("为新库接回…") { reconnect(row.volume, to: report) }
                    .controlSize(.small).accessibilityLabel("为新库接回 \(row.volume.name)")
            }
        }.frame(maxWidth: .infinity, alignment: .leading)
    }

    private func restorationSection(_ report: StorageRestoration) -> some View {
        Section("已恢复到独立资料库") {
            Text(report.store.root.path).textSelection(.enabled)
            if let warning = report.missingLocations {
                Label(warning, systemImage: "exclamationmark.triangle")
                    .font(.callout).fixedSize(horizontal: false, vertical: true)
            }
            if report.missingOriginals > 0 {
                Label("新库仍有 \(report.missingOriginals) 张图片原件待接回", systemImage: "externaldrive.badge.exclamationmark")
                    .font(.callout).fixedSize(horizontal: false, vertical: true)
            }
            let offline = report.rows.filter { !$0.volume.online }
            if !offline.isEmpty {
                Text("尚未接回 \(offline.count) 个卷，共 \(offline.reduce(0) { $0 + $1.volume.count }) 份副本。其他卷已有的原件不计为缺失。")
                    .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }
            if !report.rows.isEmpty {
                ViewThatFits(in: .horizontal) {
                    Grid(alignment: .leading, horizontalSpacing: 16, verticalSpacing: 10) {
                        GridRow {
                            Text("图片卷")
                            Text("恢复时源卷")
                            Text("备份副本与恢复位置")
                        }.font(.caption).foregroundStyle(.secondary)
                        ForEach(report.rows, id: \.volume.id) { row in
                            GridRow {
                                Text("\(row.volume.name)\n\(row.volume.count) 张").fixedSize()
                                Text(row.source).fixedSize(horizontal: false, vertical: true)
                                restorationResult(row, in: report)
                            }
                        }
                    }.frame(minWidth: 340)
                    VStack(alignment: .leading, spacing: 10) {
                        ForEach(report.rows, id: \.volume.id) { row in
                            if row.volume.id != report.rows.first?.volume.id { Divider() }
                            VStack(alignment: .leading, spacing: 5) {
                                Text("\(row.volume.name) · \(row.volume.count) 张").fontWeight(.medium)
                                Text("恢复时源卷 · \(row.source)").foregroundStyle(.secondary)
                                restorationResult(row, in: report)
                            }
                        }
                    }
                }.font(.callout).textSelection(.enabled)
            }
            HStack {
                Button("在访达中显示") { NSWorkspace.shared.open(report.store.root) }
                Spacer()
                Button("切换资料库…") { onRestore(report.store) }.buttonStyle(.borderedProminent)
            }
        }
    }
}
