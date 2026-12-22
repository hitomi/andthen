import AVFoundation
import AppKit
import CAndThenDesktop
import ScreenCaptureKit

enum RecordingIssue: LocalizedError {
    case missing, moved, area, mic, target, folder, stream, privacy
    var errorDescription: String? {
        switch self {
        case .missing: return String(localized: "目标显示器已断开或显示参数已变化。")
        case .moved: return String(localized: "窗口已移出原录制范围。")
        case .area: return String(localized: "请在一块屏幕内选择至少 16 × 16 点的区域。")
        case .mic: return String(localized: "未获麦克风权限，已关闭麦克风，仍可使用系统声音或静音录制。")
        case .target: return String(localized: "窗口已关闭、最小化或无法访问。")
        case .folder: return String(localized: "无法写入录屏目录，请在「设置 → 截取」中选择可用目录。")
        case .stream: return String(localized: "无法完成录制，请检查磁盘空间和屏幕录制权限。")
        case .privacy: return String(localized: "无法确认录屏中应包含的窗口，请重新选择录制范围。")
        }
    }
}

extension ScreenFeed {

    static let codec: AVVideoCodecType = {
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

}

private extension ATMovieStamp {
    init(_ time: CMTime) {
        self = time.isNumeric ? Self(value: time.value, scale: time.timescale) : Self()
    }
    var time: CMTime { scale > 0 ? CMTime(value: value, timescale: scale) : .invalid }
}

private extension ATMovieSpan {
    init(_ range: CMTimeRange) {
        self.init(start: ATMovieStamp(range.start), end: ATMovieStamp(range.end))
    }
    var time: CMTimeRange {
        guard start.scale > 0, end.scale > 0 else { return .invalid }
        return CMTimeRange(start: start.time, end: end.time)
    }
}

/// AVFoundation exposes segment clocks and decoded samples. Rust applies
/// the same timeline and compressed-payload checks to saves and re-links.
struct RecordingArtifact: Sendable {
    let thumbnail: CGImage
    let video: ATMovieSpan
    let tracks: [ATMovieTrack]
    let loaded: Bool

    private init(thumbnail: CGImage, video: CMTimeRange, tracks: [ATMovieTrack], loaded: Bool) {
        self.thumbnail = thumbnail
        self.video = ATMovieSpan(video)
        self.tracks = tracks
        self.loaded = loaded
    }

    private static func inspect(_ segments: [AVAssetTrackSegment], _ enabled: Bool,
                                _ playable: Bool, audio: CMTimeRange? = nil) -> ATMovieInspection {
        let edits = segments.map { ATMovieEdit(range: ATMovieSpan($0.timeMapping.target), empty: $0.isEmpty) }
        return andthen_movie_track(ATMovieSpan(audio ?? .invalid), enabled, playable,
                                   audio != nil, edits, edits.count)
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
            var sample = ATMovieSample(file: size, offset: extent.offset, length: extent.length, bytes: 0, header: 0)
            guard andthen_movie_boundary(sample, nil, nil) else { return false }
            if let videoReader, let width = cursor.copyCurrentSampleFormatDescription().nalUnitHeaderLength {
                let buffer = try videoReader.makeSampleBuffer(for: AVSampleBufferRequest(start: cursor))
                guard let bytes = buffer.dataBuffer, width > 0 else { return false }
                sample.bytes = bytes.dataLength
                sample.header = width
                let valid = withExtendedLifetime(bytes) {
                    andthen_movie_boundary(sample, Unmanaged.passUnretained(bytes).toOpaque()) { raw, start, count, out in
                        guard !Task.isCancelled, let raw, let out else { return false }
                        let data = Unmanaged<CMBlockBuffer>.fromOpaque(raw).takeUnretainedValue()
                        return CMBlockBufferCopyDataBytes(data, atOffset: start, dataLength: count,
                                                          destination: out) == kCMBlockBufferNoErr
                    }
                }
                if !valid { return false }
            }
        }
        return true
    }

    private static func videoTiming(_ asset: AVURLAsset, size: Int64) async throws -> (CMTimeRange, ATMoviePoster)? {
        // A disabled alternate track can precede the active video in a MOV.
        // Neither the thumbnail seek nor the sync comparison should use it.
        let reader = AVSampleBufferGenerator(asset: asset, timebase: nil)
        for video in try await asset.loadTracks(withMediaType: .video) {
            try Task.checkCancellation()
            guard let (enabled, playable, segments) = try? await video.load(.isEnabled, .isPlayable, .segments)
            else { continue }
            let plan = inspect(segments, enabled, playable)
            if plan.track.valid, try await withinFile(video, size: size, videoReader: reader) {
                return (plan.track.range.time, plan.poster)
            }
        }
        return nil
    }

    // An interrupted file can have a complete edit list but point outside
    // the media payload. Read both small boundary windows to completion.
    // Decode to PCM, where recorded silence counts as real audio.
    private static func hasAudio(
        _ asset: AVURLAsset, track: AVAssetTrack, plan: ATMovieTrack, size: Int64
    ) async throws -> Bool {
        guard try await withinFile(track, size: size) else { return false }
        let range = plan.range.time
        let length = plan.boundaryMS == 0 ? range.duration : CMTime(value: Int64(plan.boundaryMS), timescale: 1000)
        for start in plan.boundaryMS == 0 ? [range.start] : [range.start, range.end - length] {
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
            let (range, poster) = try await videoTiming(asset, size: fileSize) else { return nil }
        generator.maximumSize = CGSize(width: CGFloat(poster.width), height: CGFloat(poster.height))
        try Task.checkCancellation()
        // A damaged MP4 can carry valid tracks and duration but no decodable frame.
        // Try another key frame before rejecting it and leave the original untouched.
        var frame = try? await generator.image(at: range.start)
        if frame == nil {
            try Task.checkCancellation()
            frame = try? await generator.image(
                at: range.start + CMTimeMultiplyByFloat64(range.duration, multiplier: poster.fallback))
        }
        guard let frame else { return nil }
        try Task.checkCancellation()
        var evidence = [ATMovieTrack]()
        let tracks = try? await asset.loadTracks(withMediaType: .audio)
        for audio in tracks ?? [] {
            try Task.checkCancellation()
            guard let (timing, enabled, playable, segments) = try? await audio.load(
                .timeRange, .isEnabled, .isPlayable, .segments)
            else {
                evidence.append(ATMovieTrack())
                continue
            }
            var plan = inspect(segments, enabled, playable, audio: timing).track
            if plan.valid && !plan.gap {
                plan.decoded = (try? await hasAudio(asset, track: audio, plan: plan, size: fileSize)) == true
            }
            evidence.append(plan)
        }
        try Task.checkCancellation()
        return RecordingArtifact(thumbnail: frame.image, video: range,
                                 tracks: evidence, loaded: tracks != nil)
    }
}
