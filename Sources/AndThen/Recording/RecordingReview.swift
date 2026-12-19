import Foundation

/// The stream and file writer can stop in either order. Reopen the file on each
/// attempt so an AVAsset created before the MP4 header was committed isn't reused.
enum RecordingReviewResult: Sendable {
    case playable(RecordingArtifact)
    case missing, offline, unreadable, timedOut

    func message(at url: URL) -> String? {
        switch self {
        case .playable: return nil
        case .missing: return "在保存位置找不到视频文件。请检查 " + url.path
        case .offline: return "录屏目录已断开或无法访问。请接回磁盘后检查 " + url.path
        case .unreadable: return "暂时无法确认录屏文件可播放，原文件未删除。请检查 " + url.path
        case .timedOut: return "视频检查超时。请稍后检查 " + url.path
        }
    }

    static func inspect(_ url: URL, delays: [Duration]) async -> Self {
        await inspect(url, delays: delays, deadline: .seconds(8))
    }

    static func inspect(
        _ url: URL, delays: [Duration], deadline: Duration,
        read: @escaping @Sendable (URL) async -> RecordingArtifact? = { await finalized($0) }
    ) async -> Self {
        guard !Task.isCancelled, deadline > .zero else { return .timedOut }
        guard url.isFileURL else { return .offline }
        let expires = ContinuousClock.now.advanced(by: deadline)
        let result = await RecordingDeadline.run(until: expires) {
            await probeFile(url, delays: delays, read: read)
        }
        return result ?? .timedOut
    }

    // A container can already yield a thumbnail while its writer is still
    // appending samples. Reopen changed files on the next bounded attempt.
    static func finalized(
        _ url: URL, validateFile: @Sendable (URL) throws -> Void = { _ in }
    ) async -> RecordingArtifact? {
        do {
            try Task.checkCancellation()
            // A missing path can still appear on retry. Only submit an
            // existing file to the writer's sticky identity check.
            let file = try StorageSelection(url, directory: false)
            try Task.checkCancellation()
            try validateFile(url)
            guard let artifact = await RecordingArtifact.read(url) else { return nil }
            try Task.checkCancellation()
            try validateFile(url)
            try Task.checkCancellation()
            try file.check()
            return artifact
        } catch { return nil }
    }

    static func directoryAvailable(for url: URL) -> Bool {
        let folder = url.deletingLastPathComponent().path
        let manager = FileManager.default
        var directory: ObjCBool = false
        return manager.fileExists(atPath: folder, isDirectory: &directory) && directory.boolValue
            && manager.isReadableFile(atPath: folder) && manager.isExecutableFile(atPath: folder)
    }

    private static func probeFile(
        _ url: URL, delays: [Duration], read: @Sendable (URL) async -> RecordingArtifact?
    ) async -> Self {
        for delay in [.zero] + delays {
            if delay != .zero { try? await Task.sleep(for: delay) }
            guard !Task.isCancelled else { return .timedOut }
            let artifact = await read(url)
            guard !Task.isCancelled else { return .timedOut }
            if let artifact { return .playable(artifact) }
        }
        guard directoryAvailable(for: url) else { return .offline }
        return FileManager.default.fileExists(atPath: url.path) ? .unreadable : .missing
    }
}

@MainActor final class RecordingReview {
    private var probe: Task<Void, Never>?

    deinit { probe?.cancel() }

    func start(
        _ url: URL, deadline: Duration = .seconds(8),
        delays: [Duration] = [.milliseconds(160), .milliseconds(500), .seconds(1)],
        validateFile: @escaping @Sendable (URL) throws -> Void = { _ in },
        completion: @escaping @MainActor (RecordingReviewResult) async -> Void
    ) {
        cancel()
        let expires = ContinuousClock.now.advanced(by: deadline)
        probe = Task { [weak self] in
            let result = await RecordingReviewResult.inspect(
                url, delays: delays, deadline: ContinuousClock.now.duration(to: expires)
            ) { location in
                await RecordingReviewResult.finalized(location, validateFile: validateFile)
            }
            guard let self, !Task.isCancelled else { return }
            probe = nil
            await completion(result)
        }
    }

    func cancel() {
        probe?.cancel()
        probe = nil
    }
}
