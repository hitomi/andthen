import AVKit
import ImageIO
import SwiftUI
import Synchronization
import UniformTypeIdentifiers

enum LibraryMediaError: LocalizedError {
    case notLocal, missingRecording, invalidRecording
    case recordingOffline, recordingChanged, reviewTimedOut
    var errorDescription: String? {
        switch self {
        case .notLocal: return "请选择本机文件。"
        case .missingRecording: return "找不到视频原件。请重新关联移动后的视频文件。"
        case .invalidRecording: return "视频暂时无法读取或没有可播放的画面，请检查文件后重试。"
        case .recordingOffline: return "视频所在目录已断开或无法访问。请接回磁盘后重试。"
        case .recordingChanged: return "视频文件已被替换或修改，请重新核对。"
        case .reviewTimedOut: return "视频检查超时。请检查磁盘连接后重试。"
        }
    }
}

extension LibraryItem {
    var videoFile: URL? { kind == .clipboard ? PinController.singleVideo(in: filePaths) : nil }
    var isVideo: Bool { kind == .recording || videoFile != nil }
}

enum LibraryMedia {
    static func readImage(_ url: URL) throws -> CaptureDocument {
        guard url.isFileURL else { throw LibraryMediaError.notLocal }
        let scoped = url.startAccessingSecurityScopedResource()
        defer { if scoped { url.stopAccessingSecurityScopedResource() } }
        guard try url.resourceValues(forKeys: [.isRegularFileKey]).isRegularFile == true,
            let source = CGImageSourceCreateWithURL(url as CFURL, nil),
            let properties = CGImageSourceCopyPropertiesAtIndex(source, 0, nil) as? [CFString: Any],
            let width = properties[kCGImagePropertyPixelWidth] as? Int,
            let height = properties[kCGImagePropertyPixelHeight] as? Int,
            width > 0, height > 0
        else { throw CaptureError.invalidImage }
        guard width <= 32768, height <= 32768, width * height <= 96_000_000 else { throw CaptureError.tooLarge }
        let bytes = try Data(contentsOf: url)
        // Preserve the original file, including its color profile. The catalog generates OCR and thumbnails.
        return CaptureDocument(original: bytes, composite: bytes)
    }

    typealias ReadMovie = @Sendable (URL) async -> RecordingArtifact?

    static func recordingLocation(_ item: LibraryItem) throws -> URL {
        guard item.kind == .recording, item.text.hasPrefix("/"), !item.text.utf8.contains(0)
        else { throw LibraryMediaError.invalidRecording }
        return URL(fileURLWithPath: item.text, isDirectory: false)
    }

    static func matches(_ item: LibraryItem, _ current: LibraryItem?) -> Bool {
        guard let current, item.kind == current.kind, item.id == current.id, item.created == current.created,
              item.version == current.version else { return false }
        if item.kind == .recording { return item.text.utf8.elementsEqual(current.text.utf8) }
        guard let file = item.videoFile, let latest = current.videoFile else { return false }
        return file.path.utf8.elementsEqual(latest.path.utf8)
    }

    private static func currentVideo(_ item: LibraryItem, in store: LibraryStore) throws -> LibraryItem {
        guard let latest = try store.item(id: item.id, withEvents: false), latest.isVideo
        else { throw LibraryError.missingRecord }
        guard matches(item, latest) else { throw LibraryError.conflict("视频记录已更新，请重新选择视频。") }
        return latest
    }

    private static func check(_ file: StorageSelection) throws {
        do { try file.check() }
        catch {
            guard RecordingReviewResult.directoryAvailable(for: file.url)
            else { throw LibraryMediaError.recordingOffline }
            guard FileManager.default.fileExists(atPath: file.url.path)
            else { throw LibraryMediaError.missingRecording }
            throw LibraryMediaError.recordingChanged
        }
    }

    /// Finder can reveal an unreadable movie, but opening a player always
    /// requires the exact file whose frame was decoded for this detail view.
    enum Destination: Sendable {
        case player(StorageSelection)
        case pin(StorageSelection)
        case finder(StorageSelection?)
    }

    static func actionLocation(
        for item: LibraryItem, destination: Destination, store: LibraryStore, deadline: Duration = .seconds(8)
    ) async throws -> URL {
        let url = try item.videoFile ?? recordingLocation(item)
        let result = await RecordingDeadline.run(until: .now.advanced(by: deadline)) {
            Result<URL, Error> {
                _ = try currentVideo(item, in: store)
                try Task.checkCancellation()
                switch destination {
                case .player(let file), .pin(let file), .finder(.some(let file)):
                    guard file.url.path.utf8.elementsEqual(url.standardizedFileURL.path.utf8)
                    else { throw LibraryMediaError.recordingChanged }
                    try check(file)
                case .finder(nil):
                    guard RecordingReviewResult.directoryAvailable(for: url)
                    else { throw LibraryMediaError.recordingOffline }
                    guard FileManager.default.fileExists(atPath: url.path) else { throw LibraryMediaError.missingRecording }
                    guard (try? StorageSelection(url, directory: false)) != nil else { throw LibraryMediaError.invalidRecording }
                }
                _ = try currentVideo(item, in: store)
                return url
            }
        }
        try Task.checkCancellation()
        guard let result else { throw LibraryMediaError.reviewTimedOut }
        return try result.get()
    }

    // A disconnected disk can stall even a stat call. Keep both file identity
    // checks inside the same deadline as frame decoding.
    private actor FileReview {
        private(set) var verification: Result<StorageSelection, Error>?

        func inspect(_ url: URL, read: ReadMovie) async -> RecordingArtifact? {
            guard let file = try? StorageSelection(url, directory: false), !Task.isCancelled else { return nil }
            let movie = await read(url)
            guard !Task.isCancelled else { return nil }
            verification = Result {
                try LibraryMedia.check(file)
                return file
            }
            return movie
        }
    }

    // Both preview and relink require a decodable frame from the same file
    // before and after review. Track metadata alone can survive a partial write.
    private static func review(_ url: URL, deadline: Duration, read: @escaping ReadMovie) async throws
        -> (file: StorageSelection, movie: RecordingArtifact) {
        try Task.checkCancellation()
        guard url.isFileURL else { throw LibraryMediaError.notLocal }
        guard !url.path.utf8.contains(0) else { throw LibraryMediaError.invalidRecording }
        let review = FileReview()
        let result = await RecordingReviewResult.inspect(url, delays: [], deadline: deadline) { location in
            await review.inspect(location, read: read)
        }
        try Task.checkCancellation()
        switch result {
        case .playable(let movie):
            guard let file = try await review.verification?.get() else { throw LibraryMediaError.invalidRecording }
            return (file, movie)
        case .missing: throw LibraryMediaError.missingRecording
        case .offline: throw LibraryMediaError.recordingOffline
        case .unreadable:
            // A failed decoder may be reading a replacement, not a damaged original.
            _ = try await review.verification?.get()
            throw LibraryMediaError.invalidRecording
        case .timedOut: throw LibraryMediaError.reviewTimedOut
        }
    }

    static func recording(_ url: URL, deadline: Duration = .seconds(8),
                          read: @escaping ReadMovie = { await RecordingArtifact.read($0) }) async throws
        -> (asset: AVURLAsset, duration: Double, file: StorageSelection) {
        let checked = try await review(url, deadline: deadline, read: read)
        let asset = AVURLAsset(url: url, options: [
            AVURLAssetReferenceRestrictionsKey: AVAssetReferenceRestrictions.forbidAll.rawValue
        ])
        return (asset, checked.movie.duration, checked.file)
    }

    // A catalogue refresh can be delayed while a frame is decoding. Check the
    // stored version before reading and again before publishing the player.
    static func recording(_ item: LibraryItem, store: LibraryStore, deadline: Duration = .seconds(8),
                          read: @escaping ReadMovie = { await RecordingArtifact.read($0) }) async throws
        -> (asset: AVURLAsset, duration: Double, file: StorageSelection) {
        let expires = ContinuousClock.now.advanced(by: deadline)
        let url = try item.videoFile ?? recordingLocation(item)
        try await withCatalog(store, until: expires) { _ = try currentVideo(item, in: store) }
        let movie = try await recording(url, deadline: ContinuousClock.now.duration(to: expires), read: read)
        _ = try await actionLocation(for: item, destination: .player(movie.file), store: store,
                                     deadline: ContinuousClock.now.duration(to: expires))
        return movie
    }

    // A blocked lock must not pin the task past the deadline. Do not race a
    // detached write against a timer: the losing write could still commit.
    private static func withCatalog(_ store: LibraryStore, until expires: ContinuousClock.Instant,
                                    _ work: () throws -> Void) async throws {
        while true {
            try Task.checkCancellation()
            guard ContinuousClock.now < expires else { throw LibraryMediaError.reviewTimedOut }
            if try store.tryLocked({
                try Task.checkCancellation()
                guard ContinuousClock.now < expires else { throw LibraryMediaError.reviewTimedOut }
                try work()
            }) { return }
            try await Task.sleep(until: min(expires, .now.advanced(by: .milliseconds(25))), clock: .continuous)
        }
    }

    static func register(_ output: RecordingDestination, cover: Data?, store: LibraryStore) async throws {
        let expires = ContinuousClock.now.advanced(by: .seconds(8))
        let url = output.file
        let item = LibraryItem(kind: .recording, title: url.lastPathComponent, text: url.path, thumbnail: cover)
        try await withCatalog(store, until: expires) {
            try recheckBeforeCommit(until: expires) { try output.checkBeforeRegistration() }
            try Task.checkCancellation()
            try store.save(item)
        }
    }

    static func relink(_ item: LibraryItem, to location: URL, store: LibraryStore,
                       deadline: Duration = .seconds(8),
                       read: @escaping ReadMovie = { await RecordingArtifact.read($0) }) async throws {
        let expires = ContinuousClock.now.advanced(by: deadline)
        guard item.kind == .recording else { throw LibraryMediaError.invalidRecording }
        let (file, movie) = try await review(location, deadline: deadline, read: read)
        guard let thumbnail = movie.thumbnail else { throw LibraryMediaError.invalidRecording }
        try await withCatalog(store, until: expires) {
            var latest = try currentVideo(item, in: store)
            guard latest.version < Int.max
            else { throw LibraryError.conflict("录屏记录已更新，请重新选择视频。") }
            if latest.title == URL(fileURLWithPath: latest.text, isDirectory: false).lastPathComponent {
                latest.title = location.lastPathComponent
            }
            latest.text = location.path
            latest.thumbnail = thumbnail
            // Older builds cached duration. Read it from the selected video instead.
            latest.metadata = nil
            latest.version += 1
            try recheckBeforeCommit(until: expires) { try check(file) }
            try Task.checkCancellation()
            try store.save(latest)
        }
    }

    // Never wait indefinitely for an unplugged volume while holding the
    // catalog lock. Only the final stat can outlive the wait, never the write.
    static func recheckBeforeCommit(
        until expires: ContinuousClock.Instant, _ verify: @escaping @Sendable () throws -> Void
    ) throws {
        let remaining = ContinuousClock.now.duration(to: expires)
        guard remaining > .zero else { throw LibraryMediaError.reviewTimedOut }
        let completion = Mutex<Result<Void, Error>?>(nil)
        let stat = DispatchWorkItem {
            let result = Result { try verify() }
            completion.withLock { $0 = result }
        }
        DispatchQueue.global(qos: .userInitiated).async(execute: stat)
        let limit = min(remaining / .seconds(1), 0.5)
        guard stat.wait(timeout: .now() + limit) == .success, ContinuousClock.now < expires,
              let result = completion.withLock({ $0 }) else { throw LibraryMediaError.reviewTimedOut }
        try result.get()
    }
}

extension LibraryModel {
    func importImages() {
        let panel = NSOpenPanel()
        panel.title = "导入图片"
        panel.prompt = "导入"
        panel.allowedContentTypes = [.image]
        panel.allowsMultipleSelection = true
        panel.canChooseDirectories = false
        panel.begin { [weak self] response in
            if response == .OK { self?.importImages(panel.urls) }
        }
    }

    func importImages(_ urls: [URL]) {
        guard !urls.isEmpty else { return }
        let start = section
        let catalog = workspace.catalog
        workspace.imports += 1
        Task {
            defer { workspace.imports -= 1 }
            var first: UUID?
            var failures: [String] = []
            for url in urls {
                do {
                    let doc = try await Task.detached(priority: .userInitiated) {
                        try LibraryMedia.readImage(url)
                    }.value
                    let item = try await catalog.save(doc, source: "图片导入", title: url.lastPathComponent)
                    if first == nil { first = item.id }
                } catch {
                    failures.append("\(url.lastPathComponent) · \(error.localizedDescription)")
                }
            }
            if let first, start == section { navigate(.images, id: first) }
            let count = urls.count - failures.count
            if failures.isEmpty {
                workspace.notice.show("已导入 \(count) 张图片")
            } else {
                error = (["已导入 \(count) 张，\(failures.count) 张未能导入。"] + failures).joined(separator: "\n")
            }
        }
    }
}

struct RecordingDetail: View {
    @ObservedObject var model: LibraryModel
    let item: LibraryItem
    @State private var looping = false
    @State private var player: AVPlayer?
    @State private var verifiedFile: StorageSelection?
    @State private var pendingPin: LibraryItem?
    @State private var issue: String?
    @State private var fileTask: Task<Void, Never>?
    @State private var chooser: NSOpenPanel?
    @State private var retry = 0

    private var busy: Bool { fileTask != nil || chooser != nil }
    private struct PlaybackRequest: Equatable {
        var path: Data
        var created: Date
        var version: Int
        var retry: Int
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text(item.title).font(.headline).lineLimit(1).truncationMode(.middle)
                Spacer()
                if fileTask != nil { ProgressView().controlSize(.small).accessibilityLabel("正在检查录屏文件") }
            }
            ZStack {
                if let player, let current = player.currentItem {
                    VideoPlayer(player: player)
                        .onReceive(NotificationCenter.default.publisher(
                            for: AVPlayerItem.didPlayToEndTimeNotification, object: current
                        ).receive(on: DispatchQueue.main)) { _ in player.rewindLoopIfNeeded(current) }
                        .onReceive(current.publisher(for: \.status).receive(on: DispatchQueue.main)) { state in
                            if state == .failed { failed(current) }
                        }
                        .onReceive(NotificationCenter.default.publisher(
                            for: AVPlayerItem.failedToPlayToEndTimeNotification, object: current
                        ).receive(on: DispatchQueue.main)) { _ in failed(current) }
                } else if let issue {
                    VStack(spacing: 12) {
                        if let data = item.thumbnail {
                            LibraryThumbnail(bytes: data, maxPixels: 760).frame(maxHeight: 210)
                                .clipShape(RoundedRectangle(cornerRadius: 8))
                        }
                        Label("视频暂不可用", systemImage: "video.slash").font(.headline)
                        Text(issue).foregroundStyle(.secondary).multilineTextAlignment(.center)
                        Button("重试") { retry += 1 }.disabled(busy)
                    }
                } else {
                    ProgressView()
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            // Changing the link must also cancel a pending manual retry.
            .task(id: PlaybackRequest(path: Data(item.text.utf8), created: item.created,
                                      version: item.version, retry: retry)) { await load() }
            .onReceive(model.pinDisplayedRecording) { requested in
                guard LibraryMedia.matches(item, requested), !busy else { return }
                if verifiedFile != nil { pin() }
                else if issue == nil { pendingPin = requested }
            }
            .onDisappear {
                pendingPin = nil
                player?.pause()
                cancelFileAction()
            }
            Text(item.text).lineLimit(2).truncationMode(.middle).foregroundStyle(.secondary)
                .textSelection(.enabled).help(item.text)
            ViewThatFits(in: .horizontal) {
                HStack { actions }
                VStack(alignment: .leading) { actions }
            }.disabled(busy)
        }
        .padding(18)
    }

    @ViewBuilder private var actions: some View {
        Toggle("循环播放", systemImage: "repeat", isOn: $looping)
            .toggleStyle(.button).labelStyle(.iconOnly).help("循环播放").disabled(player == nil)
            .onChange(of: looping) { _, enabled in player?.actionAtItemEnd = enabled ? .none : .pause }
        Button("贴屏", systemImage: "pin", action: pin)
            .disabled(player == nil || verifiedFile == nil)
        Button("打开视频") {
            if let verifiedFile { access(.player(verifiedFile)) }
        }.disabled(player == nil || verifiedFile == nil)
        Button("在访达中显示") { access(.finder(verifiedFile)) }
        Button("重新关联…") { reconnect() }
    }

    private func pin() {
        if let verifiedFile { access(.pin(verifiedFile)) }
    }

    private func cancelFileAction() {
        fileTask?.cancel()
        fileTask = nil
        let panel = chooser
        chooser = nil
        panel?.cancel(nil)
    }

    private func access(_ destination: LibraryMedia.Destination) {
        guard !busy, LibraryMedia.matches(item, model.active) else { return }
        let current = player
        fileTask = Task {
            defer { if !Task.isCancelled { fileTask = nil } }
            do {
                let url = try await LibraryMedia.actionLocation(for: item, destination: destination, store: model.store)
                guard !Task.isCancelled, LibraryMedia.matches(item, model.active) else { return }
                switch destination {
                case .pin(let file):
                    guard let current, current === player else { return }
                    model.workspace.pins.pinVideo(file, from: current, sourceID: item.id)
                case .player:
                    guard let current, current === player else { return }
                    if !NSWorkspace.shared.open(url) {
                        model.error = "无法用默认播放器打开，请在访达中检查视频。"
                    }
                case .finder:
                    NSWorkspace.shared.activateFileViewerSelecting([url])
                }
            } catch {
                guard !Task.isCancelled, LibraryMedia.matches(item, model.active) else { return }
                // A different file at this path needs an explicit retry. Do not
                // silently load it as a side effect of an external action.
                player?.pause()
                player = nil
                verifiedFile = nil
                issue = error.localizedDescription
            }
        }
    }

    private func failed(_ current: AVPlayerItem) {
        guard player?.currentItem === current else { return }
        player?.pause()
        player = nil
        verifiedFile = nil
        issue = "播放中断，请检查视频文件及所在磁盘后重试。"
    }

    private func load() async {
        guard !Task.isCancelled else { return }
        cancelFileAction()
        player?.pause()
        player = nil
        verifiedFile = nil
        issue = nil
        do {
            let movie = try await LibraryMedia.recording(item, store: model.store)
            guard !Task.isCancelled, LibraryMedia.matches(item, model.active) else { return }
            verifiedFile = movie.file
            player = AVPlayer(playerItem: AVPlayerItem(asset: movie.asset))
            player?.actionAtItemEnd = looping ? .none : .pause
            let requested = pendingPin
            pendingPin = nil
            if LibraryMedia.matches(item, requested) { pin() }
        } catch {
            if !Task.isCancelled {
                pendingPin = nil
                issue = error.localizedDescription
            }
        }
    }

    private func reconnect() {
        guard !busy, LibraryMedia.matches(item, model.active) else { return }
        let panel = NSOpenPanel()
        panel.title = "重新关联录屏"
        panel.message = "选择移动后的视频。确认后将更新位置和封面，保留原来的标签、备注与收藏。"
        panel.prompt = "重新关联"
        panel.allowedContentTypes = [.movie]
        chooser = panel
        panel.begin { [weak panel] response in
            guard let panel, chooser === panel else { return }
            chooser = nil
            guard response == .OK, let url = panel.url, LibraryMedia.matches(item, model.active) else { return }
            fileTask = Task {
                defer { if !Task.isCancelled { fileTask = nil } }
                do {
                    try await LibraryMedia.relink(item, to: url, store: model.store)
                } catch is CancellationError {
                    return
                } catch {
                    if !Task.isCancelled, LibraryMedia.matches(item, model.active) {
                        model.error = "未能重新关联。\(error.localizedDescription)"
                    }
                }
            }
        }
    }
}
