import AVKit
import ImageIO
import Synchronization
import UniformTypeIdentifiers

enum LibraryMediaError: LocalizedError {
    case notLocal, missingRecording, invalidRecording
    case recordingOffline, recordingChanged, reviewTimedOut
    var errorDescription: String? {
        switch self {
        case .notLocal: return String(localized: "请选择本机文件。")
        case .missingRecording: return String(localized: "找不到视频原件。请重新关联移动后的视频文件。")
        case .invalidRecording: return String(localized: "视频暂时无法读取或没有可播放的画面，请检查文件后重试。")
        case .recordingOffline: return String(localized: "视频所在目录已断开或无法访问。请接回磁盘后重试。")
        case .recordingChanged: return String(localized: "视频文件已被替换或修改，请重新核对。")
        case .reviewTimedOut: return String(localized: "视频检查超时。请检查磁盘连接后重试。")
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
        guard matches(item, latest) else { throw LibraryError.conflict(String(localized: "视频记录已更新，请重新选择视频。")) }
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
            else { throw LibraryError.conflict(String(localized: "录屏记录已更新，请重新选择视频。")) }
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
