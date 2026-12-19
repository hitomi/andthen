import AVFoundation
import AppKit
import ScreenCaptureKit

enum RecordingKind: String, CaseIterable, Identifiable {
    case display = "显示器"
    case window = "窗口"
    case region = "区域"
    var id: String { rawValue }
    var symbol: String {
        switch self {
        case .display: return "display"
        case .window: return "macwindow"
        case .region: return "rectangle.dashed"
        }
    }
}

struct RecordingAudio: Equatable {
    var system = false
    var mic = false
    var label: String {
        switch (system, mic) {
        case (true, true): return String(localized: "系统 + 麦克风")
        case (true, false): return String(localized: "系统声音")
        case (false, true): return String(localized: "麦克风")
        case (false, false): return String(localized: "静音")
        }
    }
}

enum RecordingIssue: LocalizedError {
    case missing, moved, area, mic, target, folder, stream, privacy, busy, reference, snapshotTimeout
    var errorDescription: String? {
        switch self {
        case .busy: return String(localized: "已有录屏任务，请先完成当前录屏。")
        case .reference: return String(localized: "贴窗不能作为独立录制窗口，请拖动框选区域。")
        case .missing: return String(localized: "目标显示器已断开或显示参数已变化。")
        case .moved: return String(localized: "窗口已移出原录制范围。")
        case .area: return String(localized: "请在一块屏幕内选择至少 16 × 16 点的区域。")
        case .mic: return String(localized: "未获麦克风权限，已关闭麦克风，仍可使用系统声音或静音录制。")
        case .target: return String(localized: "窗口已关闭、最小化或无法访问。")
        case .folder: return String(localized: "无法写入录屏目录，请在「设置 → 截取」中选择可用目录。")
        case .stream: return String(localized: "无法完成录制，请检查磁盘空间和屏幕录制权限。")
        case .snapshotTimeout: return String(localized: "获取画面超时，请重试。")
        case .privacy: return String(localized: "无法确认录屏中应包含的窗口，请重新选择录制范围。")
        }
    }
}

struct RecordingPlan {
    var screen: CaptureScreen
    var kind: RecordingKind
    var bounds: CGRect
    var windowID: CGWindowID?
    var audio = RecordingAudio()
    var includePins = true
    var showsCursor = true
    var windowOwner: pid_t?
    var checkedDirectory: StorageSelection?

    private static let codec: AVVideoCodecType = {
        let types = SCRecordingOutputConfiguration().availableVideoCodecTypes
        return types.contains(.hevc) ? .hevc : .h264
    }()

    func recordingOutput(at url: URL) throws -> SCRecordingOutputConfiguration {
        let config = SCRecordingOutputConfiguration()
        guard config.availableOutputFileTypes.contains(.mp4),
            config.availableVideoCodecTypes.contains(Self.codec)
        else { throw RecordingIssue.stream }
        config.outputURL = url
        config.outputFileType = .mp4
        config.videoCodecType = Self.codec
        return config
    }

    var sourceRect: CGRect {
        let bounds = screen.alignedFrame(self.bounds)
        return CGRect(
            x: bounds.minX - screen.frame.minX, y: screen.frame.maxY - bounds.maxY, width: bounds.width,
            height: bounds.height)
    }

    func validate(screens: [CaptureScreen]) throws {
        guard screen.scale.isFinite, screen.scale > 0, screen.rotation.isFinite,
            screens.contains(screen), screens.filter({ $0.id == screen.id }).count == 1
        else {
            throw RecordingIssue.missing
        }
        guard bounds.size.width >= 16, bounds.size.height >= 16,
            (bounds.width * screen.scale).isFinite, (bounds.height * screen.scale).isFinite,
            screen.frame.contains(bounds)
        else {
            throw RecordingIssue.area
        }
        if kind == .display && bounds != screen.frame { throw RecordingIssue.area }
        if (kind == .window) != (windowID != nil) { throw RecordingIssue.target }
    }

    @discardableResult func validateWindow(
        _ metadata: [String: Any]?, primaryTop: CGFloat, beforeStart: Bool = false
    ) throws -> CGRect {
        guard let id = windowID else { return bounds }
        guard let metadata, (metadata[kCGWindowNumber as String] as? NSNumber)?.uint32Value == id,
            metadata[kCGWindowIsOnscreen as String] as? Bool == true
        else { throw RecordingIssue.target }
        if let windowOwner, (metadata[kCGWindowOwnerPID as String] as? NSNumber)?.int32Value != windowOwner {
            throw RecordingIssue.target
        }
        guard let values = metadata[kCGWindowBounds as String] as? [String: Any],
            let rect = CGRect(dictionaryRepresentation: values as CFDictionary), !rect.isEmpty
        else { throw RecordingIssue.target }
        let actual = CGRect(x: rect.minX, y: primaryTop - rect.maxY, width: rect.width, height: rect.height)
        guard actual.width >= 16, actual.height >= 16, screen.frame.contains(actual),
            (!includePins && !beforeStart) || actual == bounds
        else {
            throw RecordingIssue.moved
        }
        return actual
    }

    var outputPixels: (width: Int, height: Int) {
        let pixels = sourceRect.size.applying(CGAffineTransform(scaleX: screen.scale, y: screen.scale))
        // Keep the preview and the actual encoder within the same codec limits.
        let hevc = Self.codec == .hevc
        let longSide: CGFloat = hevc ? 7680 : 4096
        let shortSide: CGFloat = hevc ? 4320 : 2304
        let multiplier = min(
            1, longSide / max(pixels.width, pixels.height), shortSide / min(pixels.width, pixels.height))
        func even(_ extent: CGFloat) -> Int {
            // The multiply-back can undershoot an exact codec limit by one
            // representable step. Preserve the last pair without rounding up odd dimensions.
            let pairs = extent * multiplier / 2
            return max(2, Int(pairs.nextUp) * 2)
        }
        return (even(pixels.width), even(pixels.height))
    }

    func settings() -> SCStreamConfiguration {
        let settings = SCStreamConfiguration()
        let size = outputPixels
        settings.width = size.width
        settings.height = size.height
        settings.captureResolution = .best
        settings.minimumFrameInterval = CMTime(value: 1, timescale: 30)
        settings.queueDepth = 5
        settings.showsCursor = showsCursor
        settings.capturesAudio = audio.system
        settings.captureMicrophone = audio.mic
        settings.excludesCurrentProcessAudio = true
        settings.sampleRate = 48000
        settings.channelCount = 2
        settings.streamName = "AndThen · " + L10n.text(kind.rawValue)
        if kind == .region || (kind == .window && includePins) { settings.sourceRect = sourceRect }
        if kind == .window {
            settings.ignoreShadowsSingleWindow = true
            settings.ignoreShadowsDisplay = true
            settings.includeChildWindows = false
        }
        return settings
    }

    func snapshotSettings(windowBounds: CGRect?) -> SCStreamConfiguration {
        let config = settings()
        // Stills keep the selection's native pixels, including odd edges that
        // would otherwise be rounded down for the video encoder.
        let frame = screen.alignedFrame(windowBounds ?? bounds)
        config.width = Int((frame.width * screen.scale).rounded())
        config.height = Int((frame.height * screen.scale).rounded())
        config.capturesAudio = false
        config.captureMicrophone = false
        return config
    }

    // A numeric window ID may be reused between obtaining the pin list and the
    // asynchronous ScreenCaptureKit snapshot. Never add a foreign window by ID alone.
    func allowsPin(_ id: CGWindowID, owner: pid_t?, pins: Set<CGWindowID>, control: CGWindowID?) -> Bool {
        includePins && owner == ProcessInfo.processInfo.processIdentifier && pins.contains(id)
            && id != windowID && id != control
    }

    func pinLayers(in content: SCShareableContent, pins: Set<CGWindowID>, control: CGWindowID?) -> [SCWindow]
    {
        content.windows.filter {
            $0.isOnScreen
                && allowsPin(
                    $0.windowID, owner: $0.owningApplication?.processID,
                    pins: pins, control: control)
        }
    }

    func allowsOwnWindow(_ id: CGWindowID, layer: Int, pins: Set<CGWindowID>, control: CGWindowID?) -> Bool {
        guard id != control, id != windowID else { return false }
        if pins.contains(id) { return includePins }
        return kind != .window && layer == NSWindow.Level.normal.rawValue
    }

    func filter(content: SCShareableContent, pins: Set<CGWindowID>, control: CGWindowID?) throws
        -> SCContentFilter
    {
        guard let display = content.displays.first(where: { $0.displayID == screen.id }) else {
            throw RecordingIssue.missing
        }
        let result: SCContentFilter
        if kind == .window {
            guard let id = windowID, id != control, !pins.contains(id),
                let window = content.windows.first(where: { $0.windowID == id && $0.isOnScreen })
            else { throw RecordingIssue.target }
            if let windowOwner, window.owningApplication?.processID != windowOwner {
                throw RecordingIssue.target
            }
            if includePins {
                let included = pinLayers(in: content, pins: pins, control: control)
                result = SCContentFilter(display: display, including: [window] + included)
            } else {
                result = SCContentFilter(desktopIndependentWindow: window)
            }
        } else {
            // Explicitly re-admit normal app windows and the reference surfaces.
            // A newly opened loupe or toolbar must stay out even between polls.
            guard
                let own = content.applications.first(where: {
                    $0.processID == ProcessInfo.processInfo.processIdentifier
                })
            else { throw RecordingIssue.privacy }
            let allowed = content.windows.filter {
                $0.owningApplication?.processID == own.processID && $0.isOnScreen
                    && allowsOwnWindow($0.windowID, layer: Int($0.windowLayer), pins: pins, control: control)
            }
            result = SCContentFilter(
                display: display, excludingApplications: [own], exceptingWindows: allowed)
        }
        result.includeMenuBar = false
        return result
    }
}

struct RecordingLocation: Sendable {
    static let key = "recording.directory"
    static var defaultFolder: URL {
        (FileManager.default.urls(for: .moviesDirectory, in: .userDomainMask).first
            ?? FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Movies"))
            .appendingPathComponent("AndThen", isDirectory: true)
    }
    let folder: URL
    private let createDefault: Bool

    init(existing folder: URL) {
        self.folder = folder
        createDefault = false
    }

    init(defaults: UserDefaults, defaultFolder: URL?) throws {
        // An unavailable or malformed override must never redirect a private
        // recording into the default library or the current working directory.
        let saved = defaults.object(forKey: Self.key)
        guard saved == nil || saved is String else { throw RecordingIssue.folder }
        if let path = saved as? String, !path.isEmpty {
            guard path.hasPrefix("/"), !path.utf8.contains(0) else { throw RecordingIssue.folder }
            folder = URL(fileURLWithPath: path, isDirectory: true)
            createDefault = false
        } else {
            folder = defaultFolder ?? Self.defaultFolder
            createDefault = defaultFolder == nil
        }
    }

    func prepareFile(in destination: URL) throws -> URL {
        // Only ~/Movies/AndThen is managed by the app. In particular, neither a
        // vanished trial library nor an ejected custom volume may be recreated.
        if createDefault && destination == folder {
            try FileManager.default.createDirectory(at: destination, withIntermediateDirectories: true)
        }
        return try Self.nextFile(in: destination)
    }

    static func requireDirectDirectory(_ directory: URL) throws {
        guard directory.isFileURL, directory.host?.isEmpty != false, !directory.path(percentEncoded: false).utf8.contains(0),
              directory.query == nil, directory.fragment == nil
        else { throw RecordingIssue.folder }
        // Do not follow a link swapped in for a vanished trial or chosen directory.
        // Intermediate aliases such as the system /var -> /private/var remain valid.
        var info = stat()
        guard lstat(directory.path, &info) == 0, info.st_mode & S_IFMT == S_IFDIR
        else { throw RecordingIssue.folder }
    }

    static func validate(_ directory: URL) throws {
        try requireDirectDirectory(directory)
        let fs = FileManager.default
        guard fs.isWritableFile(atPath: directory.path), fs.isExecutableFile(atPath: directory.path)
        else { throw RecordingIssue.folder }
    }

    static func nextFile(in directory: URL) throws -> URL {
        try validate(directory)
        let date = DateFormatter()
        date.locale = Locale(identifier: "en_US_POSIX")
        date.dateFormat = "yyyy-MM-dd HH.mm.ss"
        return directory.appendingPathComponent(
            "AndThen " + date.string(from: Date()) + " " + UUID().uuidString.prefix(6) + ".mp4")
    }
}

/// ScreenCaptureKit can report a stream failure even after writing usable frames.
/// Only a verified playable video may produce a library entry.
struct RecordingArtifact: Sendable {
    let duration: TimeInterval
    let thumbnail: Data?
    let videoRange: CMTimeRange
    let audioRanges: [CMTimeRange]
    enum AudioIssue { case gap, unavailable }
    var audioIssue: AudioIssue?

    private static let tolerance = CMTime(value: 1, timescale: 4)

    private static func usable(_ range: CMTimeRange) -> Bool {
        range.isValid && range.start.isNumeric && range.end.isNumeric
            && range.duration.isNumeric && range.duration > .zero
    }

    // Track timeRange can include an empty edit at either end. Compare the
    // actual presentation spans of the audio and video on the movie timeline.
    private static func mediaRange(_ segments: [AVAssetTrackSegment]) -> CMTimeRange? {
        guard let first = segments.first(where: { !$0.isEmpty }),
              let last = segments.last(where: { !$0.isEmpty }) else { return nil }
        let range = CMTimeRange(start: first.timeMapping.target.start, end: last.timeMapping.target.end)
        return usable(range) ? range : nil
    }

    // A decoder can conceal a missing final frame by returning a nearby image.
    // Check the length-prefixed units of each AVC/HEVC boundary sample before
    // trusting the cover. Only compressed bytes are needed, even for long GOPs.
    private static func validVideoSample(_ cursor: AVSampleCursor, using reader: AVSampleBufferGenerator) throws -> Bool {
        guard let width = cursor.copyCurrentSampleFormatDescription().nalUnitHeaderLength else { return true }
        let sample = try reader.makeSampleBuffer(for: AVSampleBufferRequest(start: cursor))
        guard (1...4).contains(width), let bytes = sample.dataBuffer, bytes.dataLength > 0 else { return false }
        var offset = 0
        while offset < bytes.dataLength {
            try Task.checkCancellation()
            var header: UInt32 = 0
            guard width <= bytes.dataLength - offset,
                  CMBlockBufferCopyDataBytes(bytes, atOffset: offset, dataLength: width,
                                             destination: &header) == kCMBlockBufferNoErr else { return false }
            let length = Int(UInt32(bigEndian: header) >> (8 * (4 - width)))
            offset += width
            guard length > 0, length <= bytes.dataLength - offset else { return false }
            offset += length
        }
        return true
    }

    private static func withinFile(
        _ track: AVAssetTrack, size: Int64, videoReader: AVSampleBufferGenerator? = nil
    ) async throws -> Bool {
        guard try await track.load(.canProvideSampleCursors) else { return true }
        try Task.checkCancellation()
        for cursor in [track.makeSampleCursorAtFirstSampleInDecodeOrder(),
                       track.makeSampleCursorAtLastSampleInDecodeOrder()] {
            guard let cursor else { continue }
            let extent = cursor.currentSampleStorageRange
            if extent.offset != -1 {
                guard extent.offset >= 0, extent.length >= 0, extent.offset <= size,
                      extent.length <= size - extent.offset else { return false }
            }
            if let videoReader, try !validVideoSample(cursor, using: videoReader) { return false }
        }
        return true
    }

    private static func videoTiming(_ asset: AVURLAsset, size: Int64) async throws -> CMTimeRange? {
        // A disabled alternate track can precede the active video in a MOV.
        // Neither the thumbnail seek nor the sync comparison should use it.
        let reader = AVSampleBufferGenerator(asset: asset, timebase: nil)
        for video in try await asset.loadTracks(withMediaType: .video) {
            try Task.checkCancellation()
            if let (enabled, playable, segments) = try? await video.load(.isEnabled, .isPlayable, .segments),
               enabled, playable, let range = mediaRange(segments),
               try await withinFile(video, size: size, videoReader: reader) { return range }
        }
        return nil
    }

    // An interrupted file can have a complete edit list but point outside
    // the media payload. Read both small boundary windows to completion.
    // Decode to PCM, where recorded silence counts as real audio.
    private static func hasAudio(
        _ asset: AVURLAsset, track: AVAssetTrack, range: CMTimeRange, size: Int64
    ) async throws -> Bool {
        guard try await withinFile(track, size: size) else { return false }
        let length = CMTimeMinimum(range.duration, CMTime(value: 1, timescale: 10))
        let tail = range.end - length
        for start in tail > range.start ? [range.start, tail] : [range.start] {
            try Task.checkCancellation()
            let reader = try AVAssetReader(asset: asset)
            reader.timeRange = CMTimeRange(start: start, duration: length)
            let output = AVAssetReaderTrackOutput(
                track: track, outputSettings: [AVFormatIDKey: kAudioFormatLinearPCM])
            guard reader.canAdd(output) else { return false }
            let samples = reader.outputProvider(for: output)
            let found = try await withTaskCancellationHandler {
                try Task.checkCancellation()
                try reader.start()
                defer { reader.cancelReading() }
                var hasSamples = false
                while let chunk = try await samples.next() {
                    try Task.checkCancellation()
                    if chunk.sampleCount > 0 && chunk.totalSampleSize > 0 { hasSamples = true }
                }
                return hasSamples
            } onCancel: { reader.cancelReading() }
            if !found { return false }
        }
        return true
    }

    func audioWarning(_ expected: RecordingAudio) -> String? {
        guard expected.mic || expected.system else {
            if !audioRanges.isEmpty { return String(localized: "静音录制中检测到音轨，请检查视频。") }
            return audioIssue == nil ? nil : String(localized: "视频可播放，但无法确认录制是否静音。")
        }
        if audioIssue == .unavailable { return String(localized: "视频可播放，但部分音轨未启用或不可读，请检查声音。") }
        guard !audioRanges.isEmpty else { return String(localized: "视频可播放，但未检测到所选声音的音轨。") }
        if audioIssue == .gap { return String(localized: "视频可播放，但音轨中有缺失片段，请检查声音。") }
        // Compare media timestamps in the shared file timeline, allowing AAC
        // priming and normal capture startup latency. Never trim the original.
        if !Self.usable(videoRange) || audioRanges.contains(where: { range in
            !Self.usable(range)
                || CMTimeAbsoluteValue(range.start - videoRange.start) > Self.tolerance
                || CMTimeAbsoluteValue(range.end - videoRange.end) > Self.tolerance
        }) {
            return String(localized: "视频可播放，但音轨与画面起止时间不一致，请检查同步。")
        }
        return nil
    }

    static func read(_ url: URL) async -> RecordingArtifact? {
        // URL resource values may retain the size of an unfinished file on
        // retry. Measure this attempt's regular file directly.
        var file = stat()
        guard !Task.isCancelled, url.isFileURL,
            lstat(url.path, &file) == 0, file.st_mode & S_IFMT == S_IFREG, file.st_size > 0,
            !Task.isCancelled
        else { return nil }
        let size = file.st_size
        // A recording must be self-contained even when re-linked to another file.
        let asset = AVURLAsset(url: url, options: [
            AVURLAssetReferenceRestrictionsKey: AVAssetReferenceRestrictions.forbidAll.rawValue
        ])
        let generator = AVAssetImageGenerator(asset: asset)
        generator.appliesPreferredTrackTransform = true
        generator.maximumSize = CGSize(width: 760, height: 500)
        return await withTaskCancellationHandler {
            try? await decode(asset, using: generator, fileSize: size)
        } onCancel: {
            asset.cancelLoading()
            generator.cancelAllCGImageGeneration()
        }
    }

    private static func decode(_ asset: AVURLAsset, using generator: AVAssetImageGenerator, fileSize: Int64) async throws
        -> RecordingArtifact?
    {
        try Task.checkCancellation()
        let (playable, duration) = try await asset.load(.isPlayable, .duration)
        guard playable, duration.isNumeric, duration > .zero,
            let range = try await videoTiming(asset, size: fileSize) else { return nil }
        try Task.checkCancellation()
        // A damaged MP4 can carry valid tracks and duration but no decodable frame.
        // Try another key frame before rejecting it and leave the original untouched.
        var frame = try? await generator.image(at: range.start)
        if frame == nil {
            try Task.checkCancellation()
            frame = try? await generator.image(
                at: range.start + CMTimeMultiplyByFloat64(range.duration, multiplier: 0.5))
        }
        guard let frame else { return nil }
        try Task.checkCancellation()
        var audioRanges = [CMTimeRange]()
        let tracks = try? await asset.loadTracks(withMediaType: .audio)
        var issue: AudioIssue? = tracks == nil ? .unavailable : nil
        for audio in tracks ?? [] {
            try Task.checkCancellation()
            guard let (timing, enabled, playable, segments) = try? await audio.load(
                .timeRange, .isEnabled, .isPlayable, .segments)
            else {
                audioRanges.append(.invalid)
                issue = .unavailable
                continue
            }
            guard enabled, playable, usable(timing),
                  let audible = mediaRange(segments) else {
                audioRanges.append(timing)
                issue = .unavailable
                continue
            }
            audioRanges.append(audible)
            // Startup/ending tolerance applies only at the two boundaries.
            // An empty edit between samples is missing audio, even when short.
            if issue == nil && segments.contains(where: {
                $0.isEmpty && usable($0.timeMapping.target.intersection(audible))
            }) {
                issue = .gap
            }
            if issue == nil, (try? await hasAudio(asset, track: audio, range: audible, size: fileSize)) != true {
                issue = .unavailable
            }
        }
        try Task.checkCancellation()
        let thumbnail = try? CaptureBitmap.png(frame.image)
        try Task.checkCancellation()
        return RecordingArtifact(
            duration: duration.seconds, thumbnail: thumbnail,
            videoRange: range, audioRanges: audioRanges, audioIssue: issue)
    }
}
