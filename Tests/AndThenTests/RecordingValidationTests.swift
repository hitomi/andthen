import AVFoundation
import Synchronization
import XCTest
@testable import AndThen

final class RecordingValidationTests: XCTestCase {
    private let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private var url: URL { folder.appendingPathComponent("check.mp4") }

    override func setUpWithError() throws {
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try FileManager.default.removeItem(at: folder)
    }

    private func composition(_ edits: [Range<Int64>], disabledLead: Bool = false) async throws -> URL {
        try await writeSilentRecording(to: url)
        let sound = folder.appendingPathComponent("silence.caf")
        let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 1))
        let file = try AVAudioFile(forWriting: sound, settings: format.settings)
        let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 48000))
        buffer.frameLength = buffer.frameCapacity
        memset(try XCTUnwrap(buffer.floatChannelData?[0]), 0, 48000 * MemoryLayout<Float>.size)
        try file.write(from: buffer)
        file.close()

        let movie = AVMutableComposition()
        let video = AVURLAsset(url: url)
        let audio = AVURLAsset(url: sound)
        func track(_ type: AVMediaType) throws -> AVMutableCompositionTrack {
            try XCTUnwrap(movie.addMutableTrack(withMediaType: type, preferredTrackID: kCMPersistentTrackID_Invalid))
        }
        let images = try await video.loadTracks(withMediaType: .video)
        let input = try XCTUnwrap(images.first)
        if disabledLead {
            let lead = try track(.video)
            try lead.insertTimeRange(CMTimeRange(start: .zero, duration: CMTime(value: 1, timescale: 4)),
                                     of: input, at: .zero)
            lead.isEnabled = false
        }
        try track(.video).insertTimeRange(CMTimeRange(start: .zero, duration: CMTime(value: 1, timescale: 1)),
                                          of: input, at: .zero)
        let tracks = try await audio.loadTracks(withMediaType: .audio)
        let samples = try XCTUnwrap(tracks.first)
        let output = try track(.audio)
        for edit in edits {
            let start = CMTime(value: edit.lowerBound, timescale: 10)
            let end = CMTime(value: edit.upperBound, timescale: 10)
            try output.insertTimeRange(CMTimeRange(start: start, end: end), of: samples, at: start)
        }
        let export = try XCTUnwrap(AVAssetExportSession(asset: movie, presetName: AVAssetExportPresetPassthrough))
        let result = folder.appendingPathComponent("validation.mov")
        try await export.export(to: result, as: .mov)
        return result
    }

    func testShortInternalAudioGapIsNotStartupDelay() async throws {
        let movie = try await composition([0..<4, 5..<10])
        let found = await RecordingArtifact.read(movie)
        let artifact = try XCTUnwrap(found)
        XCTAssertEqual(artifact.audioIssue, .gap)
        XCTAssertNotNil(artifact.audioWarning(.init(mic: true)))
    }

    func testShortStartupOffsetAndRecordedSilenceDoNotImplyMissingAudio() async throws {
        let movie = try await composition([1..<10])
        let artifact = await RecordingArtifact.read(movie)
        XCTAssertNil(try XCTUnwrap(artifact).audioWarning(.init(mic: true)))
    }

    func testDisabledLeadingVideoDoesNotDetermineAudioSync() async throws {
        let movie = try await composition([0..<10], disabledLead: true)
        let found = await RecordingArtifact.read(movie)
        let artifact = try XCTUnwrap(found)
        XCTAssertEqual(artifact.videoRange.duration.seconds, 1, accuracy: 0.05)
        XCTAssertNil(artifact.audioWarning(.init(system: true)))
    }

    func testMissingAudioPayloadWarnsWithoutRejectingThePlayableVideo() async throws {
        let movie = try await composition([0..<10])
        var bytes = try Data(contentsOf: movie)
        // Simulate a writer interruption. Keep the timeline and video intact,
        // but make the audio chunk point just past the end of this synthetic MOV.
        let sound = try XCTUnwrap(bytes.range(of: Data("soun".utf8), options: .backwards))
        let table = try XCTUnwrap(bytes.range(of: Data("stco".utf8), in: sound.upperBound..<bytes.count))
        let firstOffset = table.upperBound + 8
        let outside = UInt32(bytes.count + 64).bigEndian
        bytes.replaceSubrange(firstOffset..<(firstOffset + 4), with: withUnsafeBytes(of: outside) { Data($0) })
        try bytes.write(to: movie)
        let found = await RecordingArtifact.read(movie)
        let artifact = try XCTUnwrap(found)
        XCTAssertNotNil(artifact.thumbnail)
        XCTAssertNotNil(artifact.audioWarning(.init(system: true)))
        XCTAssertEqual(try Data(contentsOf: movie), bytes)
    }

    @MainActor
    private func review(delays: [Duration] = [], deadline: Duration = .seconds(3),
                        validate: @escaping @Sendable (URL) throws -> Void) async -> RecordingReviewResult {
        let task = RecordingReview()
        defer { task.cancel() }
        return await withCheckedContinuation { continuation in
            task.start(url, deadline: deadline, delays: delays, validateFile: validate) {
                continuation.resume(returning: $0)
            }
        }
    }

    func testReplacedFileCannotUsePreviousThumbnailEvenWithIdenticalBytes() async throws {
        try await writeSilentRecording(to: url)
        let original = try Data(contentsOf: url)
        let count = Mutex(0)
        let result = await review { location in
            XCTAssertFalse(Thread.isMainThread)
            let pass = count.withLock { $0 += 1; return $0 }
            if pass == 2 { try original.write(to: location, options: .atomic) }
        }
        guard case .unreadable = result else { return XCTFail("已替换的视频不能沿用旧封面") }
        XCTAssertEqual(try Data(contentsOf: url), original)
    }

    func testLateContainerWriteReopensTheFileAndWaitsForAStableDecode() async throws {
        try await writeSilentRecording(to: url)
        var expected = try Data(contentsOf: url)
        let freeBox = Data([0, 0, 0, 8, 102, 114, 101, 101])
        expected.append(freeBox)
        let count = Mutex(0)
        let result = await review(delays: [.milliseconds(20)]) { location in
            let pass = count.withLock { $0 += 1; return $0 }
            if pass == 2 {
                let file = try FileHandle(forWritingTo: location)
                defer { try? file.close() }
                try file.seekToEnd()
                try file.write(contentsOf: freeBox)
            }
        }
        guard case .playable(let movie) = result else { return XCTFail("容器追加写入完成后应重新检查") }
        XCTAssertNotNil(movie.thumbnail)
        XCTAssertEqual(count.withLock { $0 }, 4)
        XCTAssertEqual(try Data(contentsOf: url), expected)
    }

    func testMovedAfterFrameDecodeIsMissingAndNeverRecreated() async throws {
        try await writeSilentRecording(to: url)
        let moved = folder.appendingPathComponent("moved.mp4")
        let count = Mutex(0)
        let result = await review { location in
            let pass = count.withLock { $0 += 1; return $0 }
            if pass == 2 { try FileManager.default.moveItem(at: location, to: moved) }
        }
        guard case .missing = result else { return XCTFail("移走后不能登记空路径") }
        XCTAssertTrue(result.message(at: url)?.contains(url.path) == true)
        XCTAssertTrue(FileManager.default.fileExists(atPath: moved.path))
        XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
    }

    func testOwnershipRejectionInsideDeadlineNeverDeletesTheMovie() async throws {
        try await writeSilentRecording(to: url)
        let original = try Data(contentsOf: url)
        let result = await review { _ in throw RecordingIssue.folder }
        guard case .unreadable = result else { return XCTFail("目录校验失败不可登记") }
        XCTAssertEqual(try Data(contentsOf: url), original)
        let wait = DispatchSemaphore(value: 0)
        defer { wait.signal() }
        let timeout = await review(deadline: .milliseconds(50)) { _ in
            _ = wait.wait(timeout: .now() + 2)
        }
        guard case .timedOut = timeout else { return XCTFail("文件身份验证也须受截止时间限制") }
    }

    func testMissingOrOfflineDestinationDoesNotInvalidateTheWriterIdentity() async throws {
        let missing = await review { _ in XCTFail("尚未生成文件时不能判为身份冲突") }
        guard case .missing = missing else { return XCTFail("文件尚未生成") }
        try FileManager.default.removeItem(at: folder)
        let offline = await review { _ in XCTFail("目录离线时不能判为身份冲突") }
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        guard case .offline = offline else { return XCTFail("目录已离线") }
    }
}
