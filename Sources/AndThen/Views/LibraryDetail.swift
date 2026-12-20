import AppKit
import SwiftUI

enum ImageTask { case edit, sample, export }

extension LibraryItem {
    // At this handoff the record has been reloaded with exactly the chosen
    // copy. Never fill a missing field from the record's first source.
    func librarySource(_ value: PasteContent) -> ContentSource {
        let copy = recentCopy
        return ContentSource(value: value, item: self, app: sourceApp(for: copy),
                             url: copy == nil ? url : copy?.url, origin: "资料库", copyEventID: copy?.id)
    }
}

private struct MissingOriginals: LocalizedError {
    let numbers: [Int]
    var errorDescription: String? {
        guard !numbers.isEmpty else { return String(localized: "未找到原件位置，请在存储管理中检查图片卷。") }
        return String(localized: "原件离线，请接回图片卷 ") + numbers.map { String(format: "#%03d", $0) }.joined(separator: "、")
    }
}

extension LibraryModel {
    func offlineText(_ id: UUID) -> String? {
        guard let numbers = page.missing[id] else { return nil }
        return MissingOriginals(numbers: numbers).errorDescription
    }
    func revealInspector(_ item: LibraryItem) {
        if preview == item.id { preview = nil }
        if state.chosen != [item.id] { select(item.id) }
        showInfo = true
    }
    func toggleInspector() {
        guard let active, state.chosen == [active.id] else { return }
        if preview == active.id || !showInfo { revealInspector(active) }
        else { showInfo = false }
    }
    func event(_ item: LibraryItem) -> UsageEvent? {
        if let selected = state.selectedCopies[item.id] {
            // Timeline selections carry metadata only. Resolve the format from the full record on demand.
            return item.events.first { $0.id == selected.id && $0.action == .copy } ?? selected
        }
        return state.filter.matchEvent(item) ?? item.recentCopy
    }
    func ocrInput(_ item: LibraryItem, text: String) -> AIInput {
        let copy = event(item)
        return AIInput(
            text: text, origin: "OCR", app: item.sourceApp(for: copy), url: copy == nil ? item.url : copy?.url,
            ocr: text, sourceRecordID: item.id, sourceVersion: item.version)
    }

    func batchItems() -> [LibraryItem] {
        selected.map { item in
            var frozen = item
            if let copy = event(item) { frozen.events = [copy] }
            return frozen
        }
    }

    func read(
        _ item: LibraryItem, copyID: UUID? = nil, _ action: @escaping (LibraryItem, CaptureDocument?) throws -> Void
    ) {
        flush(item.id)
        guard draftNotes[item.id] == nil else { return }
        Task {
            do {
                let (record, doc) = try await Task.detached(priority: .userInitiated) {
                    [store] () throws -> (LibraryItem, CaptureDocument?) in
                    guard var fresh = try store.item(id: item.id, withEvents: false),
                          LibraryPictureRequest(fresh) == LibraryPictureRequest(item) else {
                        throw InputFailure.deleted
                    }
                    if let copyID {
                        guard let copy = try store.copyEvent(id: item.id, eventID: copyID) else {
                            throw InputFailure.deleted
                        }
                        fresh.events = [copy]
                    }
                    guard fresh.imageID != nil else { return (fresh, nil) }
                    let request = LibraryPictureRequest(item)
                    let document: CaptureDocument
                    do { document = try fresh.document(in: store) }
                    catch InputFailure.unavailable {
                        try request.checkAvailability(in: store)
                        throw InputFailure.unavailable
                    }
                    try request.checkRevision(in: store)
                    return (fresh, document)
                }.value
                try action(record, doc)
            } catch { self.error = error.localizedDescription }
        }
    }
    func perform(_ action: ContentAction, _ item: LibraryItem, plain: Bool = false) {
        if case .pin = action, item.isVideo {
            pinVideo(item)
            return
        }
        let eventID = event(item)?.id
        if action.usesAI, item.imageID != nil {
            workspace.perform {
                guard var live = try store.item(id: item.id, withEvents: false),
                      LibraryPictureRequest(live) == LibraryPictureRequest(item) else {
                    throw InputFailure.deleted
                }
                if let eventID {
                    guard let copy = try store.copyEvent(id: live.id, eventID: eventID) else {
                        throw InputFailure.deleted
                    }
                    live.events = [copy]
                }
                workspace.process(action, source: live.librarySource(PasteContent()))
            }
            return
        }
        read(item, copyID: eventID) { [workspace] current, doc in
            let e = current.recentCopy
            if case .pin = action, let doc {
                workspace.pins.pin(document: doc, sourceID: item.id)
                return
            }
            let value: PasteContent
            if let doc {
                value = PasteContent(image: doc.composite, masks: try doc.flattenedMarkup())
            } else {
                value = try PasteContent(current, store: workspace.store, event: e,
                                         plain: plain || !action.needsOriginalFormat)
            }
            if case .copy = action, current.kind == .clipboard {
                try workspace.clipboard.send(value, from: current, to: nil)
                workspace.notice.show(String(localized: "已复制"))
                return
            }
            workspace.process(action, source: current.librarySource(value))
        }
    }
    func imageAction(_ item: LibraryItem, _ action: ImageTask, presentEditor: Bool = true) {
        read(item) { [workspace] current, image in
            guard var doc = image else { throw InputFailure.unavailable }
            switch action {
            case .edit:
                if current.kind == .capture { doc.editOrigin = CaptureEditRevision(current) }
                else { doc.id = UUID() }
                doc.source = .application(current.source)
                workspace.capture.edit(doc, present: presentEditor)
            case .sample: workspace.pins.sample(document: doc, sourceID: current.id)
            case .export:
                do {
                    try ImageExport.png(
                        CaptureBitmap.png(CaptureBitmap.image(doc.composite)),
                        name: MediaFilename.imagePrefix(for: current))
                } catch is CancellationError {}
            }
        }
    }
    func copyText(_ text: String) {
        workspace.process(.copyText(text), source: .init(value: PasteContent(text: text), origin: "资料库"))
    }
    func withOCR(_ item: LibraryItem, _ text: String, perform action: () -> Void) {
        guard let active, LibraryPictureRequest(active) == LibraryPictureRequest(item),
              active.ocr?.utf8.elementsEqual(text.utf8) == true else { return }
        do {
            try LibraryPictureRequest(item).checkRevision(in: store, ocr: text)
            action()
        } catch { self.error = error.localizedDescription }
    }
}

/// A single probe for the selected image, shared by the inspector and both
/// toolbars. Scrolling through a grid never starts one job per thumbnail.
@MainActor @Observable final class LibraryQRHint {
    private(set) var match: LibraryPictureRequest?

    func inspect(_ request: LibraryPictureRequest?, in store: LibraryStore, reader: any CaptureImageReading) async {
        guard !Task.isCancelled else { return }
        match = nil
        guard let request else { return }
        do {
            try await Task.sleep(for: .milliseconds(400))
            guard try await request.containsCode(in: store, reader: reader), !Task.isCancelled else { return }
            match = request
        } catch { /* Missing or offline images never produce a hint. */ }
    }
}

struct LibraryActions: View {
    @ObservedObject var model: LibraryModel
    var item: LibraryItem
    var plain = false
    var previewUnavailable = false
    private var unavailable: Bool {
        previewUnavailable || (picture && model.page.missing[item.id] != nil)
    }
    private var picture: Bool { item.imageID != nil }
    private var files: Bool { !item.filePaths.isEmpty }
    private var readable: Bool { item.kind != .conversation && item.kind != .recording }
    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 3) { actions }
                .fixedSize()
            Menu("操作") { actions }.fixedSize()
        }.controlSize(.regular).labelStyle(.iconOnly).buttonStyle(.borderless)
    }
    @ViewBuilder private var actions: some View {
        if model.section.gallery && item.isVideo && model.quickVideo == nil {
            icon(String(localized: "快速播放"), "play.fill") { model.playVideo(item) }
        }
        if picture && unavailable {
            icon(String(localized: "查看详情"), "info.circle") { model.revealInspector(item) }
            icon(String(localized: "AI 模板"), "sparkles") { model.perform(.chooseAI, item) }
        } else if readable {
            icon(String(localized: "复制"), "doc.on.doc") { model.perform(.copy, item, plain: plain) }
            if !files {
                icon(String(localized: "贴屏"), "pin") { model.perform(.pin, item) }
                if picture {
                    icon(String(localized: "编辑标注"), "pencil.tip") { model.imageAction(item, .edit) }
                    icon(String(localized: "取色"), "eyedropper") { model.imageAction(item, .sample) }
                }
                if picture {
                    icon(String(localized: "识别文字"), "text.viewfinder") { model.recognize(item, force: false) }
                    QRButton(detected: model.qrHint.match == LibraryPictureRequest(item)) { model.perform(.qr, item) }
                    icon(String(localized: "AI 模板"), "sparkles") { model.perform(.chooseAI, item) }
                } else {
                    icon(String(localized: "生成二维码"), "qrcode") { model.perform(.qr, item) }
                }
            } else {
                if PinController.singleVideo(in: item.filePaths) != nil {
                    icon(String(localized: "贴视频"), "pin") { model.perform(.pin, item) }
                }
                icon(String(localized: "复制路径"), "link") { model.copyText(item.filePaths.joined(separator: "\n")) }
            }
        } else {
            if item.kind == .recording { icon(String(localized: "贴屏"), "pin") { model.perform(.pin, item) } }
            icon(String(localized: "打开"), "arrow.up.right.square") { model.open(item) }
        }
        Divider().frame(height: 16).padding(.horizontal, 4)
        if item.kind != .recording {
            icon(item.favorite ? String(localized: "取消收藏") : String(localized: "收藏"), item.favorite ? "star.fill" : "star") {
                model.mutate(item.id) { $0.favorite.toggle() }
            }
        }
        ToolbarMenu(String(localized: "更多操作")) {
            if picture && !unavailable {
                Button("导出 PNG…") { model.imageAction(item, .export) }
                Button("重新识别文字") { model.recognize(item) }
            } else if !picture && readable && !files {
                if item.kind != .note { Button("保存为笔记") { model.perform(.note, item) } }
            }
            if item.kind == .clipboard {
                Button("在剪贴板历史中显示") {
                    model.workspace.input.history(item.id, eventID: model.event(item)?.id)
                }
            }
            if !unavailable { Button("显示详情") { model.revealInspector(item) } }
            Divider()
            Button("删除…", role: .destructive) { model.requestDelete([item]) }
        }
    }
    private func icon(_ title: String, _ icon: String, _ fn: @escaping () -> Void) -> some View {
        ToolbarIconButton(title, icon, action: fn)
    }
}

extension LibraryModel {
    func recognize(_ item: LibraryItem, force: Bool = true) {
        let request = LibraryPictureRequest(item)
        guard active.map(LibraryPictureRequest.init) == request else { return }
        let reading = OCRResult()
        workspace.showRecognition(.ocr(reading), item: item)
        guard let panel = workspace.scanHost.window else { return }
        workspace.catalog.recognize(item, force: force) { [weak self, weak panel] result in
            guard let self, let panel, workspace.scanHost.window === panel else { return }
            guard active.map(LibraryPictureRequest.init) == request else { panel.close(); return }
            switch result {
            case .success(let text):
                reading.state = text.isEmpty ? .error(String(localized: "没有识别到文字")) : .text(text, copied: false)
            case .failure(is CancellationError): panel.close()
            case .failure(let e): reading.state = .error(e.localizedDescription)
            }
        }
    }
}

struct LibraryDetail: View {
    @ObservedObject var model: LibraryModel
    let item: LibraryItem
    @State private var loadedCopy: UsageEvent?
    @State private var plainCopyID: UUID?
    private var colors: [String] {
        let input = String(item.text.prefix(10000))
        var seen = Set<String>()
        return input.matches(of: #/#[a-fA-F0-9]{6}\b/#).map { String($0.output) }.filter {
            seen.insert($0.uppercased()).inserted
        }
    }
    var body: some View {
        let copy = model.event(item)
        let plain = plainCopyID != nil && plainCopyID == copy?.id
        let preview = loadedCopy?.id == copy?.id ? loadedCopy : copy
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                if item.kind == .note { Spacer() }
                if let copy {
                    VStack(alignment: .leading, spacing: 3) {
                        if let app = copy.app { Text(verbatim: app).lineLimit(1) }
                        Text(copy.date.formatted(date: .abbreviated, time: .standard))
                            .font(.callout).foregroundStyle(.secondary)
                    }
                } else {
                    Text(item.created.formatted(date: .abbreviated, time: .shortened)).foregroundStyle(.secondary)
                        .font(item.kind == .note ? .callout : .body)
                }
                Spacer()
                if preview?.hasOriginalFormat == true {
                    Toggle("纯文本", isOn: Binding(get: { plain }, set: { plainCopyID = $0 ? copy?.id : nil }))
                        .toggleStyle(.button).controlSize(.small)
                }
            }
            if item.imageID == nil, item.filePaths.isEmpty {
                FollowUpStrip(input: model.workspace.input, text: item.text) { action in
                    { model.perform(action, item) }
                }
            }
            if item.kind == .note {
                NoteEditor(model: model, item: item)
            } else {
                ScrollView {
                    VStack(alignment: .leading, spacing: 18) {
                        let colors = item.imageID == nil ? self.colors : []
                        if !colors.isEmpty {
                            LazyVGrid(columns: [GridItem(.adaptive(minimum: 86), spacing: 8)], spacing: 8) {
                                ForEach(colors, id: \.self) { hex in
                                    if let color = ContentSuggestion.hexColor(hex) {
                                        Button {
                                            model.copyText(hex)
                                        } label: {
                                            VStack {
                                                RoundedRectangle(cornerRadius: 9).fill(Color(nsColor: color))
                                                    .frame(height: 62)
                                                Text(hex).font(.system(.caption, design: .monospaced))
                                            }
                                        }.buttonStyle(.plain).help(String(localized: "复制 ") + hex)
                                    }
                                }
                            }
                        }
                        if item.imageID != nil, let message = model.offlineText(item.id) {
                            if let bytes = item.thumbnail {
                                LibraryThumbnail(bytes: bytes, maxPixels: 640)
                                    .frame(maxWidth: .infinity, maxHeight: 400)
                                    .accessibilityLabel("目录缩略图")
                            }
                            Label(message, systemImage: "externaldrive.badge.exclamationmark")
                                .foregroundStyle(.secondary)
                            Button("重新检查") { model.volumesChanged() }
                        } else if item.imageID != nil && model.preview == item.id {
                            // Do not read the volume and run Vision again behind the full preview.
                            Color.clear.frame(height: 1)
                        } else {
                            ClipboardPreview(
                                item: item, store: model.store, reader: model.workspace.catalog.reader,
                                event: loadedCopy?.id == copy?.id ? loadedCopy : nil,
                                plain: plain
                            )
                            .id(item.imageID == nil ? 0 : model.volumeGeneration)
                            .frame(maxWidth: .infinity, alignment: item.imageID == nil ? .leading : .center)
                        }
                        if item.imageID != nil { Button("预览大图") { model.open(item) } }
                        if let ocr = item.ocr, !ocr.isEmpty {
                            Divider()
                            Text("识别文字").font(.headline)
                            Text(ocr).textSelection(.enabled)
                        }
                    }.frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            HStack {
                Spacer()
                LibraryActions(model: model, item: item, plain: plain)
                    .padding(.horizontal, 10).padding(.vertical, 5).floatingToolbar(radius: 20)
                Spacer()
            }
        }.padding(20)
            .task(id: copy?.id) { [store = model.store] in
                guard let id = copy?.id, item.imageID == nil, item.filePaths.isEmpty else { return }
                let updated = await Task.detached { try? store.copyEvent(id: item.id, eventID: id) }.value
                if !Task.isCancelled { loadedCopy = updated }
            }
    }
}

/// Only this section observes in-flight OCR. The gallery and inspector drafts
/// don't need to refresh when a background reader starts or fails.
private struct RecognitionSection: View {
    let model: LibraryModel
    let item: LibraryItem

    var body: some View {
        let status = model.workspace.catalog.recognitionStatus(for: item)
        HStack {
            Text("识别文字").font(.headline)
            Spacer()
            if model.page.missing[item.id] != nil {
                Text("原件离线").font(.caption).foregroundStyle(.secondary)
            } else {
                recognitionActions(status)
            }
        }
        switch status {
        case .failed(let reason):
            Text("识别失败。\(reason)").foregroundStyle(.secondary).textSelection(.enabled)
        case .empty:
            Text("没有识别到文字").foregroundStyle(.secondary)
        case .pending:
            Text("尚未识别").foregroundStyle(.secondary)
        default: EmptyView()
        }
        if let ocr = item.ocr, !ocr.isEmpty {
            Text(ocr).textSelection(.enabled)
            HStack {
                Button("复制") { model.withOCR(item, ocr) { model.copyText(ocr) } }
                Button("二维码") { model.withOCR(item, ocr) { model.workspace.generate(ocr) } }
                Button("AI") {
                    model.withOCR(item, ocr) {
                        model.workspace.ai.start(model.ocrInput(item, text: ocr), offerActions: true)
                    }
                }
            }
        }
    }
    @ViewBuilder private func recognitionActions(_ status: ImageCatalog.RecognitionStatus) -> some View {
        switch status {
        case .queued:
            Text("等待识别…").foregroundStyle(.secondary)
        case .recognizing:
            ProgressView().controlSize(.small)
            Text("正在识别…").foregroundStyle(.secondary)
        case .failed:
            Button("重试") { model.recognize(item) }
        default:
            Button(status == .pending ? "开始识别" : "重新识别") { model.recognize(item) }
        }
    }
}

struct LibraryInspector: View {
    @ObservedObject var model: LibraryModel
    let item: LibraryItem
    @State private var events: [UsageEvent] = []
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 13) {
                HStack {
                    Text("详情").font(.headline)
                    Spacer()
                    Button {
                        model.showInfo = false
                    } label: {
                        Image(systemName: "xmark.circle")
                    }.buttonStyle(.plain)
                }
                if item.kind != .clipboard { Text(item.caption).lineLimit(3).font(.title3.bold()) }
                if let source = item.sourceApp(for: model.event(item)) { Text(source).textSelection(.enabled) }
                Text(String(localized: "首次创建  ") + item.created.formatted())
                Text(String(localized: "上次使用  ") + item.lastUsed.formatted())
                if let message = model.offlineText(item.id) {
                    Label(message, systemImage: "externaldrive.badge.exclamationmark")
                    Button("重新检查") { model.volumesChanged() }
                }
                if item.kind != .recording {
                    Divider()
                    let edits = model.inspectorDrafts
                    TextField("标签，用逗号分隔", text: edits.tagField(item))
                    TextField("添加备注", text: edits.commentField(item), axis: .vertical).lineLimit(3...9)
                    HStack {
                        Button("保存标签与备注") {
                            do { try edits.save(item.id, in: model.store) }
                            catch { model.error = error.localizedDescription }
                        }.disabled(!edits.contains(item.id))
                        if edits.contains(item.id) {
                            Button("撤销改动") { edits.discard(item.id) }
                        }
                    }
                }
                if item.imageID != nil {
                    Divider()
                    RecognitionSection(model: model, item: item)
                }
                if !events.isEmpty {
                    Divider()
                    HStack {
                        Text("使用时间线").font(.headline)
                        Spacer()
                        if model.state.selectedCopies[item.id] != nil {
                            Button(model.state.filter.byDate || !model.state.filter.source.isEmpty ? "恢复筛选" : "最近复制") {
                                model.selectCopy(nil, for: item.id)
                            }
                        }
                    }
                    Text("选择一次复制，使用当时的格式和 AI 来源。").foregroundStyle(.secondary)
                    LazyVStack(alignment: .leading, spacing: 12) {
                        ForEach(events) { event in
                            Button {
                                model.selectCopy(event, for: item.id)
                            } label: {
                                HStack(alignment: .top) {
                                    Image(
                                        systemName: event.action == .paste
                                            ? "clipboard"
                                            : event.id == effectiveID ? "checkmark.circle.fill" : "circle")
                                    VStack(alignment: .leading, spacing: 3) {
                                        Text((event.action == .paste ? String(localized: "粘贴") : String(localized: "复制")) + "  " + (event.app ?? ""))
                                        Text(event.date.formatted(date: .numeric, time: .standard))
                                            .foregroundStyle(.secondary)
                                        if let url = event.url { Text(url).lineLimit(3).font(.caption) }
                                    }
                                }
                            }.buttonStyle(.plain).disabled(event.action == .paste)
                        }
                    }
                }
            }.controlSize(.small).padding(16).frame(maxWidth: .infinity, alignment: .leading)
        }
        .task(id: TimelineRevision(lastUsed: item.lastUsed, copy: item.recentCopy?.id)) { [store = model.store] in
            guard item.kind == .clipboard else { return }
            let rows = await Task.detached { try? store.usageMetadata(id: item.id) }.value
            if !Task.isCancelled { events = rows ?? [] }
        }
    }
    private struct TimelineRevision: Equatable {
        let lastUsed: Date
        let copy: UUID?
    }
    private var effectiveID: UUID? {
        model.event(item)?.id
    }
}

/// A composite may be shared across records or outlive its editable original.
struct LibraryPictureRequest: Hashable, Sendable {
    private let record: UUID
    private let version: Int
    let image: String?
    private let original: String?
    private let attachments: [String]
    private let markup: Data?

    init(_ item: LibraryItem) {
        record = item.id
        version = item.version
        image = item.imageID
        original = item.originalID
        attachments = item.attachments
        markup = item.markup
    }

    @concurrent func containsCode(in store: LibraryStore, reader: any CaptureImageReading) async throws -> Bool {
        try checkRevision(in: store)
        guard let image, let data = try store.image(id: image) else { return false }
        let doc = CaptureDocument(original: data, composite: data, markup: markup)
        let codes = try await reader.detectQR(doc)
        try checkRevision(in: store)
        return codes.contains { !$0.payload.isEmpty }
    }

    func checkRevision(in store: LibraryStore, ocr: String? = nil) throws {
        try Task.checkCancellation()
        guard let current = try store.item(id: record, withEvents: false),
              LibraryPictureRequest(current) == self else { throw InputFailure.deleted }
        if let ocr, current.ocr?.utf8.elementsEqual(ocr.utf8) != true { throw InputFailure.deleted }
    }

    func checkAvailability(in store: LibraryStore) throws {
        var availability = BrowseAvailability()
        let ids = Set(attachments + [image, original].compactMap { $0 })
        if let numbers = try availability.missingVolumes(for: ids, in: store) {
            throw MissingOriginals(numbers: numbers)
        }
    }
}

extension ThumbnailDecoder {
    // Keep gallery work serial and separate from the grid's small thumbnails.
    static let gallery = ThumbnailDecoder()

    func preview(_ request: LibraryPictureRequest, in store: LibraryStore, maxPixels: Int) throws -> CGImage {
        // Reject superseded selections and missing editable bases before reading
        // a potentially very large composite. Recheck after ImageIO has finished.
        try request.checkRevision(in: store)
        try request.checkAvailability(in: store)
        try Task.checkCancellation()
        guard let id = request.image, let bytes = try store.image(id: id) else {
            try request.checkRevision(in: store)
            try request.checkAvailability(in: store)
            throw InputFailure.unavailable
        }
        try Task.checkCancellation()
        let decoded = decodeOriginal(bytes, maxPixels: maxPixels)
        try request.checkRevision(in: store)
        try request.checkAvailability(in: store)
        guard let decoded else { throw LibraryError.invalid(String(localized: "原图无法解码，请检查图片文件。")) }
        return decoded
    }
}

struct GalleryFrame {
    let request: LibraryPictureRequest
    let image: CGImage
    let requestedPixels: Int

    private func covers(_ pixels: Int) -> Bool {
        pixels <= requestedPixels || max(image.width, image.height) < requestedPixels
    }

    static func load(
        _ request: LibraryPictureRequest, in store: LibraryStore, maxPixels: Int,
        retaining frame: GalleryFrame?, delay: Duration = .milliseconds(75)
    ) async throws -> GalleryFrame {
        // Let keyboard repeats and window resizes settle before touching the disk.
        try await Task.sleep(for: delay)
        if let frame, frame.request == request, frame.covers(maxPixels) {
            try request.checkRevision(in: store)
            try request.checkAvailability(in: store)
            return frame
        }
        let image = try await ThumbnailDecoder.gallery.preview(request, in: store, maxPixels: maxPixels)
        try Task.checkCancellation()
        return GalleryFrame(request: request, image: image, requestedPixels: maxPixels)
    }
}

/// Give the title, pixels and actions one identity. A late read cannot put
/// pixels from a previous version under the current record's controls.
private struct GalleryPicture: View {
    @ObservedObject var model: LibraryModel
    let item: LibraryItem
    let request: LibraryPictureRequest
    @Environment(\.displayScale) private var scale
    @State private var frame: GalleryFrame?
    @State private var failure: String?
    @State private var stale = false

    var body: some View {
        GeometryReader { proxy in
            // Round up in steps to avoid a new disk read for each resize event.
            let side = max(proxy.size.width, proxy.size.height) * scale
            let pixels = min(8192, max(1024, Int(ceil(side / 512)) * 512))
            let message = failure ?? model.offlineText(item.id)
            VStack(spacing: 12) {
                Group {
                    if let frame, frame.request == request, message == nil {
                        Image(decorative: frame.image, scale: 1).resizable().scaledToFit()
                            .shadow(color: .black.opacity(0.16), radius: 6, y: 2)
                            .accessibilityLabel(item.caption)
                    } else if let thumbnail = item.thumbnail, !stale {
                        LibraryThumbnail(bytes: thumbnail, maxPixels: 960)
                            .accessibilityLabel("目录缩略图")
                    } else if message == nil {
                        ProgressView().controlSize(.small).accessibilityLabel("正在读取原图")
                    } else {
                        Image(systemName: "photo").font(.largeTitle).foregroundStyle(.tertiary)
                    }
                }.frame(maxWidth: .infinity, maxHeight: .infinity)
                    .overlay(alignment: .top) {
                        if let message {
                            FloatingFeedback(text: message, action: String(localized: "重新检查"), perform: model.volumesChanged)
                                .padding(12)
                        }
                    }
                if !stale {
                    LibraryActions(model: model, item: item, previewUnavailable: message != nil)
                        .disabled(message == nil && frame == nil)
                        .padding(.horizontal, 10).padding(.vertical, 6).floatingToolbar(radius: 21)
                }
            }
            .frame(width: proxy.size.width, height: proxy.size.height)
            .task(id: pixels) {
                guard model.page.missing[item.id] == nil, failure == nil else { return }
                do {
                    let result = try await GalleryFrame.load(
                        request, in: model.store, maxPixels: pixels, retaining: frame)
                    try Task.checkCancellation()
                    frame = result
                } catch {
                    guard !Task.isCancelled else { return }
                    frame = nil
                    stale = (error as? InputFailure) == .deleted
                    failure = error.localizedDescription
                }
            }
        }
    }
}

struct LibraryPreview: View {
    @ObservedObject var model: LibraryModel
    // A failed read may be the only evidence of a brief disconnect: after
    // reconnection both the previous and current page can report no missing volumes.
    struct PictureKey: Hashable {
        let request: LibraryPictureRequest
        let missing: [Int]?
        let volumeGeneration: UInt64
    }
    @FocusState private var focused: Bool

    private func control(_ title: String, _ symbol: String, run: @escaping () -> Void) -> some View {
        ToolbarIconButton(title, symbol, action: run).floatingToolbar(radius: 15)
    }

    var body: some View {
        ZStack {
            Rectangle().fill(.thickMaterial).onTapGesture { model.preview = nil }
            if let item = model.active, item.id == model.preview {
                VStack(spacing: 14) {
                    HStack {
                        control(String(localized: "关闭预览"), "xmark") { model.preview = nil }
                        Text(item.caption).font(.headline).lineLimit(1).truncationMode(.middle)
                        Spacer()
                        HStack(spacing: 8) {
                            control(String(localized: "上一张"), "chevron.left") { model.stepPreview(-1) }
                            control(String(localized: "下一张"), "chevron.right") { model.stepPreview(1) }
                        }
                    }
                    let request = LibraryPictureRequest(item)
                    GalleryPicture(model: model, item: item, request: request)
                        .id(PictureKey(request: request, missing: model.page.missing[item.id],
                                       volumeGeneration: model.volumeGeneration))
                }.padding(18)
            }
        }.panelKeyboardFocus($focused).onAppear { focused = true }
            .onKeyPress(.escape) {
                model.preview = nil
                return .handled
            }
            .onKeyPress(.space) {
                model.preview = nil
                return .handled
            }
            .onKeyPress(.leftArrow) {
                model.stepPreview(-1)
                return .handled
            }
            .onKeyPress(.rightArrow) {
                model.stepPreview(1)
                return .handled
            }
    }
}

struct LibraryRemoval: Identifiable {
    let id = UUID()
    let records: [UUID]
    let description: String
    let clipboard: ClipboardClear?

    var title: String {
        clipboard == nil ? String(localized: "删除 \(records.count) 条记录？") : String(localized: "清空全部 \(records.count) 条剪贴板历史？")
    }
}

struct RemovalView: View {
    @ObservedObject var model: LibraryModel
    let request: LibraryRemoval
    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text(request.title).font(.title2.bold())
            if let clipboard = request.clipboard {
                Text("不受当前筛选限制，含收藏 \(clipboard.favorites) 条，置顶 \(clipboard.pinned) 条。")
            }
            Text("将同时移除这些记录的标签、收藏与使用时间线。无法撤销。").foregroundStyle(.secondary)
            List(request.records, id: \.self) { id in
                RemovalRow(store: model.store, id: id)
            }.listStyle(.inset).clipShape(.rect(cornerRadius: 8))
            ScrollView { Text(request.description).frame(maxWidth: .infinity, alignment: .leading) }.frame(
                maxHeight: 100)
            HStack {
                Spacer()
                Button("取消") { model.removal = nil }.keyboardShortcut(.cancelAction)
                Button(request.clipboard == nil ? "删除" : "清空全部", role: .destructive) {
                    model.delete(request.records, requestID: request.id)
                }
            }
        }.padding(24).frame(width: 480, height: 425)
    }
    struct RemovalRow: View {
        let store: LibraryStore
        let id: UUID
        @State private var caption = ""
        var body: some View {
            Text(caption).lineLimit(1).task(id: id) {
                caption = await Task.detached {
                    guard let item = try? store.item(id: id) else { return String(localized: "记录已移除") }
                    return String(item.caption.prefix(110)) + " · " + item.created.formatted()
                }.value
            }
        }
    }
}
