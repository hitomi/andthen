import AppKit
import SwiftUI
import UniformTypeIdentifiers

enum BatchMode: String, CaseIterable, Sendable {
    case tag = "添加标签"
    case export = "导出图片"
    case merge = "合并文本"
    case ai = "多图发送"

    func problem(_ item: LibraryItem) -> String? {
        switch self {
        case .tag: return item.kind == .recording ? "录屏不支持标签" : nil
        case .merge:
            guard item.kind != .recording, item.imageID == nil, item.filePaths.isEmpty, !item.text.isEmpty else {
                return "没有可合并的纯文本"
            }
            return nil
        case .export, .ai: return item.imageID?.isEmpty == false ? nil : "不是图片记录"
        }
    }
}

/// A batch contains one snapshot per record. Live updates only affect writes
/// to the current tag set, never the source order or the material being sent.
struct BatchSelection: Sendable {
    var items: [LibraryItem]

    init(_ snapshot: [LibraryItem]) {
        var seen = Set<UUID>()
        items = snapshot.filter { seen.insert($0.id).inserted }
    }

    mutating func move(_ id: UUID, by delta: Int) {
        guard delta == -1 || delta == 1, let index = items.firstIndex(where: { $0.id == id }),
            items.indices.contains(index + delta) else {
            return
        }
        items.swapAt(index, index + delta)
    }

    var sources: [String] {
        items.compactMap { item in
            if let copy = item.events.first(where: { $0.action == .copy }) { return copy.app }
            return item.source
        }
    }

    func merged(separator: String) throws -> String {
        guard !items.isEmpty, items.allSatisfy({ BatchMode.merge.problem($0) == nil }) else {
            throw LibraryError.invalid("请先移除没有纯文本的记录。")
        }
        return items.map(\.text).joined(separator: separator)
    }

    func images() throws -> [AIImage] {
        guard !items.isEmpty else { throw LibraryError.invalid("请先选择图片记录。") }
        return try items.map { item in
            guard let id = item.imageID, !id.isEmpty else { throw LibraryError.invalid("请先移除非图片记录。") }
            return AIImage(
                id: id, title: item.title.isEmpty ? "图片" : item.title,
                sourceRecordID: item.id, sourceVersion: item.version, sourceMarkup: item.markup)
        }
    }

    static func offline(_ id: String, store: LibraryStore) throws -> String {
        let volumes = try store.volumeNumbers(imageID: id)
        return volumes.isEmpty ? "原图缺失" : "原图离线，请接回卷 " + volumes.map(String.init).joined(separator: "、")
    }

    /// An old composite can remain readable after a redaction, particularly
    /// if another clipboard entry refers to the same image bytes.
    private static func check(_ snapshot: LibraryItem, against latest: LibraryItem?) throws {
        guard let latest else { throw LibraryError.missingRecord }
        guard latest.kind == snapshot.kind, latest.version == snapshot.version,
              latest.imageID == snapshot.imageID, latest.markup == snapshot.markup else {
            throw LibraryError.conflict("图片已修改，请重新选择后再处理。")
        }
    }

    func inspect(for mode: BatchMode, in store: LibraryStore, excluding completed: Set<UUID>) -> [UUID: String] {
        guard mode == .ai || mode == .export else { return [:] }
        var issues = [UUID: String]()
        var availability = BrowseAvailability()
        for item in items where !completed.contains(item.id) {
            guard let id = item.imageID, !id.isEmpty else { continue }
            do {
                try Self.check(item, against: store.item(id: item.id, withEvents: false))
                if let numbers = try availability.missingVolumes(for: [id], in: store) {
                    issues[item.id] = numbers.isEmpty ? "原图缺失" : "原图离线，请接回卷 " + numbers.map(String.init).joined(separator: "、")
                }
            } catch { issues[item.id] = error.localizedDescription }
        }
        return issues
    }

    static func add(_ tags: [String], to id: UUID, store: LibraryStore) throws {
        try store.updateDetails(id: id) { item in
            if let problem = BatchMode.tag.problem(item) { throw LibraryError.invalid(problem) }
            for tag in tags where !item.tags.contains(tag) { item.tags.append(tag) }
        }
    }

    static func export(_ item: LibraryItem, into folder: URL, store: LibraryStore) throws -> URL {
        var suffixes = [String: Int]()
        // Standalone callers can supply an image volume reference without a
        // catalog row. A gallery batch always requires the live row.
        return try export(item, into: StorageSelection(folder, directory: true), store: store,
                          requireRecord: false, suffixes: &suffixes)
    }

    fileprivate static func export(_ item: LibraryItem, into folder: StorageSelection, store: LibraryStore,
                                   requireRecord: Bool, suffixes: inout [String: Int]) throws -> URL {
        try Task.checkCancellation()
        try folder.check()
        guard let id = item.imageID else { throw LibraryError.invalid("不是图片记录。") }
        let data = try store.locked {
            let current = try store.item(id: item.id, withEvents: false)
            if requireRecord || current != nil { try check(item, against: current) }
            guard let bytes = try store.image(id: id) else {
                throw LibraryError.invalid(try offline(id, store: store))
            }
            return bytes
        }
        guard let fileType = CaptureBitmap.readableType(of: data),
            let preferred = fileType.preferredFilenameExtension
        else { throw LibraryError.invalid("无法识别图片格式。") }
        let forbidden = CharacterSet(charactersIn: "/:").union(.controlCharacters)
        var name = item.title.components(separatedBy: forbidden).joined(separator: "-")
            .trimmingCharacters(in: .whitespacesAndNewlines.union(CharacterSet(charactersIn: ".")))
        let supplied = (name as NSString).pathExtension.lowercased()
        let ext: String
        if !supplied.isEmpty, UTType(filenameExtension: supplied) == fileType {
            name = (name as NSString).deletingPathExtension
            ext = supplied
        } else {
            ext = preferred
        }
        name = String(name.prefix(70))
        while name.utf8.count > 215 { name.removeLast() }
        if name.isEmpty { name = "图片" }
        let key = name + "." + ext
        var number = suffixes[key] ?? 1
        while number <= 100_000 {
            try Task.checkCancellation()
            let suffix = number == 1 ? "" : " (\(number))"
            let url = folder.url.appendingPathComponent("\(name)\(suffix).\(ext)", isDirectory: false)
            try folder.check()
            do {
                try data.write(to: url, options: .withoutOverwriting)
                suffixes[key] = number + 1
                return url
            } catch CocoaError.fileWriteFileExists { number += 1 }
        }
        throw LibraryError.invalid("同名文件过多，请改选目录。")
    }
}

/// Scope collision counters to one destination and one attempt. The exclusive
/// create still checks every chosen name against concurrent filesystem changes.
actor BatchExporter {
    nonisolated let destination: Result<StorageSelection, Error>
    let store: LibraryStore
    private var suffixes = [String: Int]()

    init(folder: URL, store: LibraryStore) {
        destination = Result { try StorageSelection(folder, directory: true) }
        self.store = store
    }

    func write(_ item: LibraryItem) throws -> URL {
        try BatchSelection.export(item, into: destination.get(), store: store, requireRecord: true, suffixes: &suffixes)
    }
}

struct LibraryBatch: View {
    let workspace: Workspace
    let mode: BatchMode
    @State private var selection: BatchSelection
    @State private var issues: [UUID: String] = [:]
    @State private var results: [UUID: String] = [:]
    @State private var busy = true
    @State private var noteSaved = false
    @State private var tags = ""
    @State private var separator = "\n\n"
    @State private var merged: String?
    @State private var message = ""
    @State private var directory: StorageSelection?
    @Environment(\.dismiss) private var dismiss

    init(workspace: Workspace, items: [LibraryItem], mode: BatchMode) {
        self.workspace = workspace
        self.mode = mode
        _selection = State(initialValue: BatchSelection(items))
    }

    private var ordered: Bool { mode == .merge || mode == .ai }
    private var items: [LibraryItem] { selection.items }
    private var tagList: [String] {
        tags.components(separatedBy: CharacterSet(charactersIn: ",，\n")).map(\.aiTrimmed).filter { !$0.isEmpty }
    }
    private var pending: [LibraryItem] { items.filter { results[$0.id] == nil && mode.problem($0) == nil } }
    private var ready: Bool {
        !busy && !pending.isEmpty && (!ordered || (pending.count == items.count && issues.isEmpty))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text(mode.rawValue).font(.title2.bold())
                Text("\(items.count) 条").foregroundStyle(.secondary)
                Spacer()
                if busy { ProgressView().controlSize(.small) }
                if mode == .export || mode == .ai {
                    Button {
                        recheck()
                    } label: {
                        Image(systemName: "arrow.clockwise")
                    }
                    .help("重新检查图片卷").buttonStyle(.borderless).disabled(busy)
                }
            }
            if mode == .tag {
                TextField("添加标签，多个标签用逗号分隔", text: $tags)
                    .disabled(busy || !results.isEmpty)
            }
            if mode == .ai {
                let settings = workspace.ai.settings
                if let target = settings.target(settings.defaultModelID) {
                    Text("默认目标  \(target.label)  ·  \(target.model.capability)").lineLimit(1)
                }
                Text("在对话中选择模板和模型，核对全部图片后一次发送。").foregroundStyle(.secondary)
            }
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(Array(items.enumerated()), id: \.element.id) { index, item in
                        row(item, index: index)
                        if index + 1 < items.count { Divider() }
                    }
                }.padding(.horizontal, 10)
            }.background(.background, in: RoundedRectangle(cornerRadius: 9))
                .overlay(RoundedRectangle(cornerRadius: 9).stroke(.quaternary))
                .disabled(busy)
            if mode == .merge {
                Picker("分隔符", selection: $separator) {
                    Text("空一行").tag("\n\n")
                    Text("换行").tag("\n")
                    Text("空格").tag(" ")
                    Text("无").tag("")
                }.pickerStyle(.segmented).disabled(busy)
                if let merged {
                    ScrollView {
                        Text(verbatim: merged).frame(maxWidth: .infinity, alignment: .leading).textSelection(.enabled)
                            .padding(10)
                    }
                    .frame(height: 118).background(.background, in: RoundedRectangle(cornerRadius: 8))
                }
            }
            if !message.isEmpty {
                Text(message).textSelection(.enabled).font(.callout)
            } else if pending.count < items.count && results.isEmpty {
                Text(ordered ? "请先移除不适用的条目。" : "将跳过不适用的记录，结果逐条显示。").foregroundStyle(.secondary)
            }
            HStack {
                Button("关闭") { dismiss() }.keyboardShortcut(.cancelAction).disabled(busy)
                Spacer()
                actions
            }
        }.padding(20).frame(width: 558, height: mode == .merge ? 555 : 450)
            .task { await inspect() }.interactiveDismissDisabled(busy)
            .onChange(of: separator) { updatePreview() }
    }

    private func row(_ item: LibraryItem, index: Int) -> some View {
        let problem = mode.problem(item) ?? issues[item.id]
        let title = item.title.isEmpty ? String(item.text.prefix(56)) : item.title
        return HStack(spacing: 10) {
            Text("\(index+1)").font(.caption.monospacedDigit()).foregroundStyle(.secondary).frame(minWidth: 18)
            if let bytes = item.thumbnail {
                LibraryThumbnail(bytes: bytes, maxPixels: 92).frame(width: 46, height: 40)
            }
            VStack(alignment: .leading, spacing: 3) {
                Text(verbatim: title.isEmpty ? (item.imageID == nil ? "无标题" : "图片") : title).lineLimit(1)
                if let result = results[item.id] {
                    Text(result).foregroundStyle(.green).lineLimit(2).help(result)
                } else if let problem {
                    Text(problem).foregroundStyle(.orange).lineLimit(2).help(problem)
                } else if mode == .tag && !item.tags.isEmpty {
                    Text(item.tags.joined(separator: " · ")).foregroundStyle(.secondary).lineLimit(1)
                }
            }
            Spacer()
            if ordered {
                Button {
                    selection.move(item.id, by: -1)
                    updatePreview()
                } label: {
                    Image(systemName: "chevron.up")
                }.disabled(index == 0).help("上移")
                Button {
                    selection.move(item.id, by: 1)
                    updatePreview()
                } label: {
                    Image(systemName: "chevron.down")
                }.disabled(index + 1 == items.count).help("下移")
            }
            if results[item.id] == nil {
                Button {
                    selection.items.removeAll { $0.id == item.id }
                    issues[item.id] = nil
                    updatePreview()
                } label: {
                    Image(systemName: "xmark.circle")
                }.help("从本批移除")
            }
        }.buttonStyle(.borderless).padding(.vertical, 9)
    }

    private func updatePreview() {
        if mode == .merge { merged = try? selection.merged(separator: separator) }
        message = ""
        noteSaved = false
    }

    @ViewBuilder private var actions: some View {
        switch mode {
        case .tag:
            Button("添加至 \(pending.count) 条") { write(to: nil) }.keyboardShortcut(.defaultAction).disabled(
                !ready || tagList.isEmpty)
        case .export:
            if let directory {
                Button("显示目录") {
                    do {
                        try directory.check()
                        if !NSWorkspace.shared.open(directory.url) { message = "无法显示导出目录。" }
                    } catch { message = error.localizedDescription }
                }.disabled(busy)
            }
            Button("选择导出目录…") {
                let panel = NSOpenPanel()
                panel.canChooseDirectories = true
                panel.canChooseFiles = false
                panel.canCreateDirectories = true
                panel.allowsMultipleSelection = false
                panel.prompt = "导出"
                busy = true
                panel.begin { result in
                    busy = false
                    if result == .OK, let url = panel.url {
                        write(to: url)
                    }
                }
            }.keyboardShortcut(.defaultAction).disabled(!ready)
        case .ai:
            Button("继续到 AI…") {
                recheck(continueToAI: true)
            }.keyboardShortcut(.defaultAction).disabled(!ready)
        case .merge:
            Group {
                if let merged {
                    FollowUpStrip(input: workspace.input, text: merged, manage: {
                        dismiss()
                        workspace.openLibrary(.followUps)
                    }) { action in
                        {
                            guard ready, self.merged == merged else { return }
                            let source = ContentSource(value: PasteContent(text: merged), origin: "合并文本",
                                                       sourceApps: selection.sources)
                            dismiss()
                            workspace.process(action, source: source)
                        }
                    }.layoutPriority(-1)
                }
                Button("存笔记") { saveNote() }.disabled(noteSaved)
                Button("复制") {
                    guard let merged else { return }
                    do {
                        try workspace.clipboard.copyText(merged)
                        message = "已复制合并文本。"
                    } catch { message = error.localizedDescription }
                }.keyboardShortcut(.defaultAction)
            }.disabled(!ready || merged == nil)
        }
    }

    private func recheck(continueToAI: Bool = false) {
        guard !busy else { return }
        busy = true
        Task {
            await inspect()
            guard continueToAI, ready else { return }
            do {
                let images = try selection.images()
                let input = AIInput(images: images, origin: "资料库", sourceApps: selection.sources)
                dismiss()
                workspace.ai.start(input)
            } catch { message = error.localizedDescription }
        }
    }

    private func inspect() async {
        busy = true
        defer { busy = false }
        updatePreview()
        guard mode == .ai || mode == .export else { return }
        let store = workspace.store
        let snapshot = selection
        let completed = Set(results.keys)
        let mode = mode
        issues = await Task.detached(priority: .userInitiated) {
            snapshot.inspect(for: mode, in: store, excluding: completed)
        }.value
    }

    private func write(to folder: URL?) {
        guard ready else { return }
        let records = pending
        let store = workspace.store
        let tags = tagList
        let exporter = folder.map { BatchExporter(folder: $0, store: store) }
        busy = true
        Task {
            for (i, item) in records.enumerated() {
                message = "正在处理 \(i+1) / \(records.count)"
                do {
                    let result: String
                    if let exporter {
                        let file = try await exporter.write(item)
                        directory = try exporter.destination.get()
                        result = "已导出 · " + file.lastPathComponent
                    } else {
                        try await Task.detached(priority: .userInitiated) {
                            try BatchSelection.add(tags, to: item.id, store: store)
                        }.value
                        result = "标签已添加"
                    }
                    issues[item.id] = nil
                    results[item.id] = result
                } catch { issues[item.id] = error.localizedDescription }
            }
            message = "成功 \(results.count) 条，失败 \(issues.count) 条，跳过 \(items.count-results.count-issues.count) 条。"
            busy = false
        }
    }

    private func saveNote() {
        guard !busy, !noteSaved, let merged else { return }
        let store = workspace.store
        busy = true
        Task {
            defer { busy = false }
            do {
                try await Task.detached(priority: .userInitiated) {
                    let note = LibraryItem(
                        kind: .note, title: String(merged.prefix { !$0.isNewline }.prefix(48)), text: merged)
                    _ = try store.save(note)
                }.value
                noteSaved = true
                message = "已保存为新笔记。"
            } catch { message = error.localizedDescription }
        }
    }
}
