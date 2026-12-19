import AVFoundation
import XCTest

@testable import AndThen

final class RecordingArtifactTests: XCTestCase {
    private func directory() throws -> URL {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        addTeardownBlock { try FileManager.default.removeItem(at: root) }
        return root
    }

    private func portraitMovie(in root: URL) async throws -> URL {
        let url = root.appendingPathComponent("rotated.mov")
        let writer = try AVAssetWriter(outputURL: url, fileType: .mov)
        let video = AVAssetWriterInput(
            mediaType: .video,
            outputSettings: [
                AVVideoCodecKey: AVVideoCodecType.jpeg, AVVideoWidthKey: 160, AVVideoHeightKey: 96,
            ])
        video.transform = CGAffineTransform(a: 0, b: 1, c: -1, d: 0, tx: 96, ty: 0)
        let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: video)
        writer.add(video)
        guard writer.startWriting() else { throw writer.error ?? RecordingIssue.stream }
        writer.startSession(atSourceTime: .zero)
        var buffer: CVPixelBuffer?
        XCTAssertEqual(
            CVPixelBufferCreate(nil, 160, 96, kCVPixelFormatType_32BGRA, nil, &buffer), kCVReturnSuccess)
        let frame = try XCTUnwrap(buffer)
        CVPixelBufferLockBaseAddress(frame, [])
        let ptr = try XCTUnwrap(CVPixelBufferGetBaseAddress(frame))
        for row in 0..<96 {
            let offset = row * CVPixelBufferGetBytesPerRow(frame)
            memset(ptr.advanced(by: offset), 255, 80 * 4)
            memset(ptr.advanced(by: offset + 80 * 4), 0, 80 * 4)
        }
        CVPixelBufferUnlockBaseAddress(frame, [])
        XCTAssertTrue(adaptor.append(frame, withPresentationTime: .zero))
        writer.endSession(atSourceTime: CMTime(value: 1, timescale: 1))
        video.markAsFinished()
        await writer.finishWriting()
        guard writer.status == .completed else { throw writer.error ?? RecordingIssue.stream }
        return url
    }

    private func sound(in root: URL) throws -> URL {
        let url = root.appendingPathComponent("audio.caf")
        let format = try XCTUnwrap(AVAudioFormat(standardFormatWithSampleRate: 48000, channels: 1))
        let file = try AVAudioFile(forWriting: url, settings: format.settings)
        let buffer = try XCTUnwrap(AVAudioPCMBuffer(pcmFormat: format, frameCapacity: 48000))
        buffer.frameLength = buffer.frameCapacity
        let samples = try XCTUnwrap(buffer.floatChannelData?[0])
        for index in 0..<48000 { samples[index] = Float(index % 100) / 100 - 0.5 }
        try file.write(from: buffer)
        file.close()
        return url
    }

    private func movieWithSound(_ tracks: [[Range<Int64>]], audioEnabled: Bool = true, videoEnabled: Bool = true)
        async throws -> URL
    {
        let root = try directory()
        let video = AVURLAsset(url: try await portraitMovie(in: root))
        let audio = AVURLAsset(url: try sound(in: root))
        let composition = AVMutableComposition()
        try await composition.insertTimeRange(
            CMTimeRange(start: .zero, duration: CMTime(value: 1, timescale: 1)), of: video, at: .zero)
        let videoTracks = try await composition.loadTracks(withMediaType: .video)
        try XCTUnwrap(videoTracks.first).isEnabled = videoEnabled
        let audioTracks = try await audio.loadTracks(withMediaType: .audio)
        let source = try XCTUnwrap(audioTracks.first)
        for edits in tracks {
            let track = try XCTUnwrap(
                composition.addMutableTrack(withMediaType: .audio, preferredTrackID: kCMPersistentTrackID_Invalid))
            track.isEnabled = audioEnabled
            for edit in edits {
                let start = CMTime(value: edit.lowerBound, timescale: 10)
                let end = CMTime(value: edit.upperBound, timescale: 10)
                try track.insertTimeRange(CMTimeRange(start: start, end: end), of: source, at: start)
            }
        }
        let exporter = try XCTUnwrap(
            AVAssetExportSession(asset: composition, presetName: AVAssetExportPresetPassthrough))
        let url = root.appendingPathComponent("cut.mov")
        try await exporter.export(to: url, as: .mov)
        return url
    }

    func testTrackWithInternalMissingAudioIsNotReportedAsSynchronized() async throws {
        let url = try await movieWithSound([[0..<3, 7..<10]])
        let result = await RecordingArtifact.read(url)
        let artifact = try XCTUnwrap(result)
        XCTAssertEqual(artifact.audioRanges.count, 1)
        let range = try XCTUnwrap(artifact.audioRanges.first)
        XCTAssertEqual(range.start.seconds, 0, accuracy: 0.01)
        XCTAssertEqual(range.end.seconds, 1, accuracy: 0.01)
        XCTAssertEqual(artifact.audioIssue, .gap)
        XCTAssertNotNil(artifact.audioWarning(.init(mic: true)))
    }

    func testIntactTrackCannotHideGapInSecondAudioTrack() async throws {
        let url = try await movieWithSound([[0..<10], [0..<3, 7..<10]])
        let result = await RecordingArtifact.read(url)
        let artifact = try XCTUnwrap(result)
        XCTAssertEqual(artifact.audioRanges.count, 2)
        XCTAssertEqual(artifact.audioIssue, .gap)
        XCTAssertNotNil(artifact.audioWarning(.init(system: true, mic: true)))
    }

    func testDisabledAudioTrackDoesNotConfirmSound() async throws {
        let url = try await movieWithSound([[0..<10]], audioEnabled: false)
        let media = AVURLAsset(url: url)
        let tracks = try await media.loadTracks(withMediaType: .audio)
        let audio = try XCTUnwrap(tracks.first)
        let enabled = try await audio.load(.isEnabled)
        XCTAssertFalse(enabled)
        let result = await RecordingArtifact.read(url)
        let artifact = try XCTUnwrap(result)
        XCTAssertNotNil(artifact.audioWarning(.init(system: true)))
        XCTAssertNotNil(artifact.audioWarning(.init()))
    }

    func testAudioWithOnlyDisabledVideoTrackIsNotAPlayableRecording() async throws {
        let url = try await movieWithSound([[0..<10]], videoEnabled: false)
        let result = await RecordingArtifact.read(url)
        XCTAssertNil(result)
    }

    func testRotationChangesBothDimensionsAndPixelOrientation() async throws {
        let url = try await portraitMovie(in: directory())
        let result = await RecordingArtifact.read(url)
        let movie = try XCTUnwrap(result)
        let image = try CaptureBitmap.image(XCTUnwrap(movie.thumbnail))
        XCTAssertEqual(image.captureSize, CGSize(width: 96, height: 160))
        XCTAssertGreaterThan(try XCTUnwrap(CaptureBitmap.pixel(image, x: 40, yFromTop: 20)).red, 0.9)
        XCTAssertLessThan(try XCTUnwrap(CaptureBitmap.pixel(image, x: 40, yFromTop: 140)).red, 0.1)
    }

    func testCancelledReadCannotDeliverAPlayableFile() async throws {
        let url = try await portraitMovie(in: directory())
        let canceled = Task {
            withUnsafeCurrentTask { $0?.cancel() }
            return await RecordingArtifact.read(url)
        }
        let old = await canceled.value
        XCTAssertNil(old)
    }

    func testAudioTimingToleranceAndIndefiniteTimestamp() {
        let duration = CMTime(value: 1, timescale: 1)
        let video = CMTimeRange(start: CMTime(value: 3, timescale: 10), duration: duration)
        func warning(_ start: CMTime) -> String? {
            let audio = CMTimeRange(start: start, duration: duration)
            return RecordingArtifact(duration: 2, thumbnail: nil, videoRange: video, audioRanges: [audio])
                .audioWarning(.init(system: true))
        }
        XCTAssertNil(warning(CMTime(value: 550, timescale: 1000)))
        XCTAssertNotNil(warning(CMTime(value: 551, timescale: 1000)))
        XCTAssertNotNil(warning(.indefinite))
    }

    func testAudioOnlyAndMovieWithNoDecodableSamplesCannotBecomeRecordings() async throws {
        let root = try directory()
        let audio = try sound(in: root)
        let audioOnly = await RecordingArtifact.read(audio)
        XCTAssertNil(audioOnly)
        let url = try await portraitMovie(in: root)
        // Leave movie metadata intact and erase only the synthetic JPEG sample.
        var bytes = try Data(contentsOf: url)
        let start = try XCTUnwrap(bytes.range(of: Data([0xff, 0xd8, 0xff]))).lowerBound
        let end = try XCTUnwrap(bytes.range(of: Data([0xff, 0xd9]), in: start..<bytes.count)).upperBound
        bytes.resetBytes(in: start..<end)
        try bytes.write(to: url)
        let asset = AVURLAsset(url: url)
        let (playable, duration) = try await asset.load(.isPlayable, .duration)
        XCTAssertTrue(playable)
        XCTAssertEqual(duration.seconds, 1, accuracy: 0.01)
        guard case .unreadable = await RecordingReviewResult.inspect(url, delays: []) else {
            return XCTFail("Container metadata alone cannot verify decodability")
        }
        XCTAssertEqual(try Data(contentsOf: url), bytes)
    }

    func testReviewDoesNotWaitForAnUncooperativeReaderAfterDeadline() async throws {
        let url = try directory().appendingPathComponent("pending.mov")
        // Awaiting another task's value ignores the probe's cancellation.
        let blocked = Task { try? await Task.sleep(for: .seconds(3)) }
        defer { blocked.cancel() }
        let start = ContinuousClock.now
        let result = await RecordingReviewResult.inspect(url, delays: [], deadline: .milliseconds(40)) { _ in
            _ = await blocked.value
            return nil
        }
        guard case .timedOut = result else { return XCTFail("Expected timeout") }
        XCTAssertLessThan(start.duration(to: .now), .seconds(1))
    }

    func testCancelInterruptsPendingReviewBeforeDeadline() async throws {
        let url = try directory().appendingPathComponent("pending.mov")
        let (started, signal) = AsyncStream<Void>.makeStream()
        let blocked = Task { try? await Task.sleep(for: .seconds(3)) }
        defer { blocked.cancel() }
        let probe = Task {
            defer { signal.finish() }
            return await RecordingReviewResult.inspect(url, delays: [], deadline: .seconds(2)) { _ in
                signal.yield()
                _ = await blocked.value
                return nil
            }
        }
        var iterator = started.makeAsyncIterator()
        _ = await iterator.next()
        let start = ContinuousClock.now
        probe.cancel()
        guard case .timedOut = await probe.value else { return XCTFail("Expected canceled review") }
        XCTAssertLessThan(start.duration(to: .now), .seconds(1))
    }
}
