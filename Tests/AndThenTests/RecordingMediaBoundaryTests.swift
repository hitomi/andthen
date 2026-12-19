import AVFoundation
import XCTest

@testable import AndThen

final class RecordingMediaBoundaryTests: XCTestCase {
    private let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    override func setUpWithError() throws {
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    }
    override func tearDownWithError() throws { try FileManager.default.removeItem(at: folder) }

    private func movie(videoStart: Int64 = 0, audioStart: Int64 = 0, audioEnd: Int64 = 10) async throws -> URL {
        let frameURL = folder.appendingPathComponent("frames.mp4")
        try await writeSilentRecording(to: frameURL)
        let sound = folder.appendingPathComponent("silence.m4a")
        let audio = try AVAudioFile(
            forWriting: sound,
            settings: [
                AVFormatIDKey: kAudioFormatMPEG4AAC, AVSampleRateKey: 48000, AVNumberOfChannelsKey: 1,
                AVEncoderBitRateKey: 64000,
            ])
        let silence = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: audio.processingFormat, frameCapacity: 48000))
        silence.frameLength = silence.frameCapacity
        memset(try XCTUnwrap(silence.floatChannelData?[0]), 0, 48000 * MemoryLayout<Float>.size)
        try audio.write(from: silence)
        audio.close()
        let movie = AVMutableComposition()
        func insert(_ source: URL, type: AVMediaType, at offset: Int64, end: Int64) async throws {
            let asset = AVURLAsset(url: source)
            let tracks = try await asset.loadTracks(withMediaType: type)
            let track = try XCTUnwrap(
                movie.addMutableTrack(withMediaType: type, preferredTrackID: kCMPersistentTrackID_Invalid))
            let length = CMTime(value: end - offset, timescale: 10)
            try track.insertTimeRange(
                CMTimeRange(start: .zero, duration: length), of: XCTUnwrap(tracks.first),
                at: CMTime(value: offset, timescale: 10))
        }
        try await insert(frameURL, type: .video, at: videoStart, end: 10)
        try await insert(sound, type: .audio, at: audioStart, end: audioEnd)
        let output = folder.appendingPathComponent("sample.mp4")
        let exporter = try XCTUnwrap(
            AVAssetExportSession(asset: movie, presetName: AVAssetExportPresetPassthrough))
        try await exporter.export(to: output, as: .mp4)
        return output
    }

    private func inspect(_ url: URL) async throws -> RecordingArtifact {
        let found = await RecordingArtifact.read(url)
        return try XCTUnwrap(found)
    }

    func testDelayedVideoCannotBeReportedAsSynchronized() async throws {
        let artifact = try await inspect(movie(videoStart: 4))
        XCTAssertEqual(artifact.videoRange.start.seconds, 0.4, accuracy: 0.02)
        XCTAssertNotNil(artifact.audioWarning(.init(system: true)))
    }

    func testAlignedDelayedTracksExcludeMatchingEmptyEdits() async throws {
        let artifact = try await inspect(movie(videoStart: 4, audioStart: 4))
        XCTAssertEqual(artifact.videoRange.start.seconds, 0.4, accuracy: 0.02)
        XCTAssertNil(artifact.audioWarning(.init(system: true)))
    }

    func testShortAudioCannotBeReportedAsSynchronized() async throws {
        let file = try await movie(audioEnd: 6)
        let artifact = try await inspect(file)
        // AAC priming can shift the exported boundary relative to the requested edit.
        let tracks = try await AVURLAsset(url: file).loadTracks(withMediaType: .audio)
        let segments = try await XCTUnwrap(tracks.first).load(.segments)
        let last = try XCTUnwrap(segments.last(where: { !$0.isEmpty }))
        let end = try XCTUnwrap(artifact.audioRanges.first).end
        XCTAssertEqual(end, last.timeMapping.target.end)
        XCTAssertLessThan(end.seconds, 0.65)
        XCTAssertNotNil(artifact.audioWarning(.init(mic: true)))
    }

    func testIntactAACTrackCoversBothEnds() async throws {
        let artifact = try await inspect(movie())
        XCTAssertNil(artifact.audioWarning(.init(system: true)))
    }

    private func damageFinalSample(_ url: URL, track: String) throws {
        var bytes = try Data(contentsOf: url)
        let handler = try XCTUnwrap(bytes.range(of: Data(track.utf8)))
        let entry = try XCTUnwrap(bytes.range(of: Data("stsz".utf8), in: handler.upperBound..<bytes.count))
            .upperBound
        func read(_ index: Int) -> Int {
            Int(bytes.withUnsafeBytes { $0.loadUnaligned(fromByteOffset: index, as: UInt32.self).bigEndian })
        }
        let count = read(entry + 8)
        let last = entry + 12 + 4 * (count - 1)
        // Keep the MP4 index, timing and early frames, only make the last
        // declared sample extend past EOF. Validate the fixture before editing.
        guard count > 1, last + 4 <= bytes.count, read(entry + 4) == 0 else { throw RecordingIssue.stream }
        let oversized = UInt32(bytes.count + 128).bigEndian
        bytes.replaceSubrange(last..<(last + 4), with: withUnsafeBytes(of: oversized) { Data($0) })
        try bytes.write(to: url)
    }

    func testUnreadableLastAACPacketTriggersWarning() async throws {
        let file = try await movie()
        try damageFinalSample(file, track: "soun")
        let original = try Data(contentsOf: file)
        let artifact = try await inspect(file)
        XCTAssertNotNil(artifact.thumbnail)
        XCTAssertEqual(artifact.audioIssue, .unavailable)
        XCTAssertNotNil(artifact.audioWarning(.init(mic: true)))
        XCTAssertEqual(try Data(contentsOf: file), original)
    }

    func testUnreadableLastVideoPacketCannotConfirmPlayback() async throws {
        let file = try await movie()
        try damageFinalSample(file, track: "vide")
        let original = try Data(contentsOf: file)
        let playable = try await AVURLAsset(url: file).load(.isPlayable)
        XCTAssertTrue(playable)
        guard case .unreadable = await RecordingReviewResult.inspect(file, delays: []) else {
            return XCTFail("An intact cover cannot confirm the rest of the movie")
        }
        XCTAssertEqual(try Data(contentsOf: file), original)
    }

    func testLongHeldFramesDoNotRequireFreshFramesNearEnd() async throws {
        let file = folder.appendingPathComponent("slide.mp4")
        let writer = try AVAssetWriter(outputURL: file, fileType: .mp4)
        let track = AVAssetWriterInput(
            mediaType: .video,
            outputSettings: [
                AVVideoCodecKey: AVVideoCodecType.h264, AVVideoWidthKey: 160, AVVideoHeightKey: 96,
            ])
        let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: track)
        writer.add(track)
        guard writer.startWriting() else { throw writer.error ?? RecordingIssue.stream }
        writer.startSession(atSourceTime: .zero)
        var pixels: CVPixelBuffer?
        XCTAssertEqual(
            CVPixelBufferCreate(nil, 160, 96, kCVPixelFormatType_32BGRA, nil, &pixels), kCVReturnSuccess)
        let frame = try XCTUnwrap(pixels)
        CVPixelBufferLockBaseAddress(frame, [])
        memset(CVPixelBufferGetBaseAddress(frame)!, 128, CVPixelBufferGetDataSize(frame))
        CVPixelBufferUnlockBaseAddress(frame, [])
        XCTAssertTrue(adaptor.append(frame, withPresentationTime: .zero))
        writer.endSession(atSourceTime: CMTime(value: 1800, timescale: 1))
        track.markAsFinished()
        await writer.finishWriting()
        guard writer.status == .completed else { throw writer.error ?? RecordingIssue.stream }
        let artifact = try await inspect(file)
        XCTAssertEqual(artifact.duration, 1800, accuracy: 0.02)
        XCTAssertNotNil(artifact.thumbnail)
        XCTAssertNil(artifact.audioWarning(.init()))
    }
}
