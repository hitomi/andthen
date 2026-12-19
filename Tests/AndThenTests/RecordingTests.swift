import AVFoundation
import ScreenCaptureKit
import XCTest

@testable import AndThen

final class RecordingTests: XCTestCase {
    let portrait = CaptureScreen(
        id: 7, frame: CGRect(x: -2160, y: -1680, width: 2160, height: 3840), scale: 1, rotation: 90)
    let display = CaptureScreen(id: 4, frame: CGRect(x: 0, y: 0, width: 3840, height: 2160), scale: 1)
    func testPreviewShowsEvenEncodedDimensionsWithoutChangingSourceSelection() {
        let plan = RecordingPlan(
            screen: display, kind: .region, bounds: CGRect(x: 30, y: 40, width: 667, height: 382))
        XCTAssertEqual(plan.outputPixels.width, 666)
        XCTAssertEqual(plan.outputPixels.height, 382)
        XCTAssertEqual(plan.settings().width, plan.outputPixels.width)
        XCTAssertEqual(plan.settings().height, plan.outputPixels.height)
        XCTAssertEqual(plan.settings().sourceRect.width, 667)
    }
    func testScreenCoordinatesAndRejectCrossScreenSelection() throws {
        var plan = RecordingPlan(
            screen: portrait, kind: .region, bounds: CGRect(x: -2050, y: 160, width: 1200, height: 900))
        try plan.validate(screens: [display, portrait])
        XCTAssertEqual(plan.sourceRect, CGRect(x: 110, y: 1100, width: 1200, height: 900))
        XCTAssertThrowsError(try plan.validate(screens: [display]))
        plan.bounds.origin.x = -400
        XCTAssertThrowsError(try plan.validate(screens: [display, portrait]))
        plan.bounds = portrait.frame
        plan.kind = .window
        XCTAssertThrowsError(try plan.validate(screens: [portrait]))
        plan.windowID = 56
        try plan.validate(screens: [portrait])
    }

    func testIndependentAudioAndEvenRecordingDimensions() throws {
        var plan = RecordingPlan(
            screen: display, kind: .region, bounds: CGRect(x: 200, y: 150, width: 765, height: 409))
        XCTAssertTrue(plan.includePins)
        XCTAssertFalse(plan.audio.mic)
        XCTAssertFalse(plan.audio.system)
        for mic in [false, true] {
            for system in [false, true] {
                plan.audio = RecordingAudio(system: system, mic: mic)
                let config = plan.settings()
                XCTAssertEqual(config.capturesAudio, system)
                XCTAssertEqual(config.captureMicrophone, mic)
                XCTAssertEqual(config.width % 2, 0)
                XCTAssertEqual(config.height % 2, 0)
                XCTAssertEqual(config.sourceRect, plan.sourceRect)
            }
        }
        plan.kind = .window
        plan.windowID = 10
        plan.includePins = false
        XCTAssertEqual(plan.settings().sourceRect, .zero)
    }

    func testDestinationDoesNotOverwriteOrRecreateAMissingExternalDrive() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(
            UUID().uuidString, isDirectory: true)
        XCTAssertThrowsError(try RecordingLocation.nextFile(in: root))
        XCTAssertFalse(FileManager.default.fileExists(atPath: root.path))
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let a = try RecordingLocation.nextFile(in: root)
        let b = try RecordingLocation.nextFile(in: root)
        XCTAssertNotEqual(a, b)
        XCTAssertEqual(a.pathExtension, "mp4")
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: root.path), [])
    }
}

extension RecordingTests {
    func testTargetDisappearsMovesOrCrossesOriginalDisplay() throws {
        var plan = RecordingPlan(
            screen: portrait, kind: .window, bounds: CGRect(x: -2100, y: 1000, width: 720, height: 520),
            windowID: 21)
        XCTAssertThrowsError(try plan.validateWindow(nil, primaryTop: 2160))
        var metadata: [String: Any] = [
            kCGWindowNumber as String: NSNumber(value: 21),
            kCGWindowIsOnscreen as String: true,
            kCGWindowBounds as String: CGRect(x: -2100, y: 640, width: 720, height: 520)
                .dictionaryRepresentation,
        ]
        try plan.validateWindow(metadata, primaryTop: 2160)
        metadata[kCGWindowIsOnscreen as String] = false
        XCTAssertThrowsError(try plan.validateWindow(metadata, primaryTop: 2160))
        metadata[kCGWindowIsOnscreen as String] = true
        metadata[kCGWindowBounds as String] =
            CGRect(x: -2000, y: 640, width: 720, height: 520).dictionaryRepresentation
        XCTAssertThrowsError(try plan.validateWindow(metadata, primaryTop: 2160))
        plan.includePins = false
        try plan.validateWindow(metadata, primaryTop: 2160)
        metadata[kCGWindowBounds as String] =
            CGRect(x: 20, y: 640, width: 720, height: 520).dictionaryRepresentation
        XCTAssertThrowsError(try plan.validateWindow(metadata, primaryTop: 2160))
    }

    func testFailedVideoDoesNotBecomeALibraryItemOrErasePartialData() async throws {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString + ".mp4")
        let missing = await RecordingArtifact.read(url)
        XCTAssertNil(missing)
        let bytes = Data([0, 0, 0, 0, 0, 0, 0, 1, 2])
        try bytes.write(to: url, options: .withoutOverwriting)
        defer { try? FileManager.default.removeItem(at: url) }
        let incomplete = await RecordingArtifact.read(url)
        XCTAssertNil(incomplete)
        XCTAssertEqual(try Data(contentsOf: url), bytes)
    }
}

extension RecordingTests {
    func testSyntheticMP4ProducesThumbnailAndDurationWithoutDuplicatingMedia() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = try RecordingLocation.nextFile(in: directory)
        try await writeSilentRecording(to: url)
        let value = await RecordingArtifact.read(url)
        let result = try XCTUnwrap(value)
        XCTAssertNil(result.audioWarning(RecordingAudio()))
        XCTAssertNotNil(result.audioWarning(RecordingAudio(system: true)))
        XCTAssertEqual(result.duration, 1, accuracy: 0.02)
        let image = try CaptureBitmap.image(XCTUnwrap(result.thumbnail))
        XCTAssertEqual(image.captureSize, CGSize(width: 160, height: 96))
        XCTAssertEqual(
            try FileManager.default.contentsOfDirectory(atPath: directory.path), [url.lastPathComponent])
    }
}

extension RecordingTests {
    func testStopDuringStartupAndFinalizationNeverRestartsMonitoring() {
        var phase = RecordingPhase.preparing
        XCTAssertFalse(phase.requestStop())
        XCTAssertTrue(phase.stopRequested)
        XCTAssertFalse(phase.requestStop())
        XCTAssertTrue(phase.captureStarted())
        XCTAssertEqual(phase, .stopping)
        XCTAssertFalse(phase.requestStop())
        phase = .preparing
        XCTAssertFalse(phase.captureStarted())
        XCTAssertTrue(phase.requestStop())
        XCTAssertFalse(phase.requestStop())
        phase = .checking
        XCTAssertTrue(phase.captureStarted())
        XCTAssertEqual(phase, .checking)
    }

    func testIncompleteAudioTrackWarnsWithoutDiscardingVideo() {
        let second = CMTime(value: 1, timescale: 1)
        let video = CMTimeRange(start: .zero, duration: second + second)
        for audio in [
            CMTimeRange(start: second, duration: second), CMTimeRange(start: .zero, duration: second),
        ] {
            let result = RecordingArtifact(
                duration: 2, thumbnail: nil, videoRange: video, audioRanges: [audio])
            XCTAssertNotNil(result.audioWarning(RecordingAudio(mic: true)))
        }
    }

    func testDisplayAndWindowTargetsCannotBeSubstituted() throws {
        var target = RecordingPlan(screen: display, kind: .display, bounds: display.frame)
        try target.validate(screens: [display])
        var replacement = display
        replacement.identity = "replacement"
        XCTAssertThrowsError(try target.validate(screens: [replacement]))
        XCTAssertThrowsError(try target.validate(screens: [display, replacement]))
        target.bounds.size.width -= 10
        XCTAssertThrowsError(try target.validate(screens: [display]))
        target.kind = .region
        target.windowID = 32
        XCTAssertThrowsError(try target.validate(screens: [display]))
        target.kind = .window
        target.windowOwner = 123
        var metadata: [String: Any] = [
            kCGWindowNumber as String: NSNumber(value: 32),
            kCGWindowOwnerPID as String: NSNumber(value: 123),
            kCGWindowIsOnscreen as String: true,
            kCGWindowBounds as String: target.sourceRect.dictionaryRepresentation,
        ]
        try target.validateWindow(metadata, primaryTop: display.frame.maxY)
        metadata[kCGWindowOwnerPID as String] = NSNumber(value: 456)
        XCTAssertThrowsError(try target.validateWindow(metadata, primaryTop: display.frame.maxY))
        XCTAssertFalse(target.settings().includeChildWindows)
        XCTAssertEqual(target.settings().sourceRect, target.sourceRect)
    }

    func testOnlyVerifiedPinWindowsCanJoinAWindowRecording() {
        var target = RecordingPlan(screen: display, kind: .window, bounds: display.frame, windowID: 1)
        let pid = ProcessInfo.processInfo.processIdentifier
        let ids: Set<CGWindowID> = [1, 2, 3]
        XCTAssertTrue(target.allowsPin(2, owner: pid, pins: ids, control: 3))
        XCTAssertFalse(target.allowsPin(2, owner: pid + 1, pins: ids, control: 3))
        XCTAssertFalse(target.allowsPin(2, owner: nil, pins: ids, control: 3))
        XCTAssertFalse(target.allowsPin(1, owner: pid, pins: ids, control: 3))
        XCTAssertFalse(target.allowsPin(3, owner: pid, pins: ids, control: 3))
        XCTAssertFalse(target.allowsPin(4, owner: pid, pins: ids, control: 3))
        target.includePins = false
        XCTAssertFalse(target.allowsPin(2, owner: pid, pins: ids, control: 3))
    }

    // A 100 ms burst of 1 kHz at 400 ms coincides with a single white video frame.
    private func makeAudio(frame: Int, format: CMAudioFormatDescription) throws -> CMSampleBuffer {
        let count = 4800
        let bytes = count * MemoryLayout<Int16>.size * 2
        var block: CMBlockBuffer?
        XCTAssertEqual(
            CMBlockBufferCreateWithMemoryBlock(
                allocator: nil, memoryBlock: nil, blockLength: bytes, blockAllocator: nil,
                customBlockSource: nil, offsetToData: 0, dataLength: bytes, flags: 0,
                blockBufferOut: &block), noErr)
        let data = try XCTUnwrap(block)
        var samples = [Int16](repeating: 0, count: count * 2)
        if frame == 4 {
            for index in 0..<count {
                let signal = Int16(sin(Double(index) * 2.0 * Double.pi / 48.0) * 15000)
                samples[index * 2] = signal
                samples[index * 2 + 1] = signal
            }
        }
        let status = samples.withUnsafeBytes { raw in
            CMBlockBufferReplaceDataBytes(
                with: raw.baseAddress!, blockBuffer: data, offsetIntoDestination: 0,
                dataLength: bytes)
        }
        XCTAssertEqual(status, noErr)
        var audio: CMSampleBuffer?
        XCTAssertEqual(
            CMAudioSampleBufferCreateReadyWithPacketDescriptions(
                allocator: nil, dataBuffer: data, formatDescription: format, sampleCount: count,
                presentationTimeStamp: CMTime(value: Int64(frame), timescale: 10), packetDescriptions: nil,
                sampleBufferOut: &audio), noErr)
        return try XCTUnwrap(audio)
    }

    private func writePulseMovie(plan: RecordingPlan, url: URL) async throws {
        // SCRecordingOutput cannot consume injected sample buffers. Exercise the
        // production codec/container/size and verification with an offline encoder.
        let config = try plan.recordingOutput(at: url)
        let settings = plan.settings()
        let writer = try AVAssetWriter(outputURL: config.outputURL, fileType: config.outputFileType)
        let video = AVAssetWriterInput(
            mediaType: .video,
            outputSettings: [
                AVVideoCodecKey: config.videoCodecType, AVVideoWidthKey: settings.width,
                AVVideoHeightKey: settings.height,
                AVVideoCompressionPropertiesKey: [AVVideoAllowFrameReorderingKey: false],
            ])
        let adaptor = AVAssetWriterInputPixelBufferAdaptor(
            assetWriterInput: video,
            sourcePixelBufferAttributes: [
                kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
                kCVPixelBufferWidthKey as String: settings.width,
                kCVPixelBufferHeightKey as String: settings.height,
            ])
        let format = try XCTUnwrap(
            AVAudioFormat(
                commonFormat: .pcmFormatInt16, sampleRate: 48_000, channels: 2,
                interleaved: true)
        ).formatDescription
        let audio = AVAssetWriterInput(
            mediaType: .audio,
            outputSettings: [
                AVFormatIDKey: kAudioFormatMPEG4AAC, AVSampleRateKey: settings.sampleRate,
                AVNumberOfChannelsKey: settings.channelCount, AVEncoderBitRateKey: 128_000,
            ], sourceFormatHint: format)
        guard writer.canAdd(video) else { throw RecordingIssue.stream }
        writer.add(video)
        guard writer.canAdd(audio) else { throw RecordingIssue.stream }
        writer.add(audio)
        guard writer.startWriting() else { throw writer.error ?? RecordingIssue.stream }
        writer.startSession(atSourceTime: .zero)
        let pool = try XCTUnwrap(adaptor.pixelBufferPool)
        for frame in 0..<10 {
            for _ in 0..<1000 where !video.isReadyForMoreMediaData || !audio.isReadyForMoreMediaData {
                try await Task.sleep(for: .milliseconds(2))
            }
            guard video.isReadyForMoreMediaData && audio.isReadyForMoreMediaData else {
                throw writer.error ?? RecordingIssue.stream
            }
            var pixels: CVPixelBuffer?
            XCTAssertEqual(CVPixelBufferPoolCreatePixelBuffer(nil, pool, &pixels), kCVReturnSuccess)
            let buffer = try XCTUnwrap(pixels)
            CVPixelBufferLockBaseAddress(buffer, [])
            memset(
                CVPixelBufferGetBaseAddress(buffer)!, frame == 4 ? 255 : 0, CVPixelBufferGetDataSize(buffer))
            CVPixelBufferUnlockBaseAddress(buffer, [])
            guard adaptor.append(buffer, withPresentationTime: CMTime(value: Int64(frame), timescale: 10)),
                audio.append(try makeAudio(frame: frame, format: format))
            else {
                throw writer.error ?? RecordingIssue.stream
            }
        }
        writer.endSession(atSourceTime: CMTime(value: 1, timescale: 1))
        video.markAsFinished()
        audio.markAsFinished()
        await writer.finishWriting()
        guard writer.status == .completed else { throw writer.error ?? RecordingIssue.stream }
    }

    private func firstPulse(in asset: AVAsset, audio: AVAssetTrack) throws -> TimeInterval {
        let reader = try AVAssetReader(asset: asset)
        let output = AVAssetReaderTrackOutput(
            track: audio,
            outputSettings: [
                AVFormatIDKey: kAudioFormatLinearPCM, AVLinearPCMBitDepthKey: 16,
                AVLinearPCMIsFloatKey: false, AVLinearPCMIsBigEndianKey: false,
                AVLinearPCMIsNonInterleaved: false,
            ])
        guard reader.canAdd(output) else { throw RecordingIssue.stream }
        reader.add(output)
        guard reader.startReading() else { throw reader.error ?? RecordingIssue.stream }
        defer { reader.cancelReading() }
        while let buffer = output.copyNextSampleBuffer() {
            let data = try XCTUnwrap(CMSampleBufferGetDataBuffer(buffer))
            let bytes = CMBlockBufferGetDataLength(data)
            var samples = [Int16](repeating: 0, count: bytes / 2)
            let status = samples.withUnsafeMutableBytes { raw in
                CMBlockBufferCopyDataBytes(
                    data, atOffset: 0, dataLength: bytes, destination: raw.baseAddress!)
            }
            XCTAssertEqual(status, noErr)
            if let index = samples.firstIndex(where: { abs(Int($0)) > 6000 }) {
                return CMSampleBufferGetPresentationTimeStamp(buffer).seconds + Double(index / 2) / 48_000
            }
        }
        throw reader.error ?? RecordingIssue.stream
    }

    func testSyntheticAACPulseMatchesDecodedVideoFlashAndProductionArtifact() async throws {
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let url = try RecordingLocation.nextFile(in: directory)
        let target = RecordingPlan(
            screen: portrait, kind: .region,
            bounds: CGRect(x: -2050, y: 600, width: 320, height: 480),
            audio: RecordingAudio(system: true, mic: true))
        try await writePulseMovie(plan: target, url: url)
        let asset = AVURLAsset(url: url)
        let audioTracks = try await asset.loadTracks(withMediaType: .audio)
        let audio = try XCTUnwrap(audioTracks.first)
        let formats = try await audio.load(.formatDescriptions)
        XCTAssertEqual(CMFormatDescriptionGetMediaSubType(try XCTUnwrap(formats.first)), kAudioFormatMPEG4AAC)
        let pulseTime = try firstPulse(in: asset, audio: audio)
        let frames = AVAssetImageGenerator(asset: asset)
        frames.requestedTimeToleranceBefore = .zero
        frames.requestedTimeToleranceAfter = .zero
        let flash = try await frames.image(at: CMTime(value: 4, timescale: 10))
        XCTAssertEqual(flash.image.captureSize, CGSize(width: 320, height: 480))
        XCTAssertGreaterThan(try XCTUnwrap(CaptureBitmap.pixel(flash.image, x: 10, yFromTop: 10)).red, 0.9)
        let dark = try await frames.image(at: CMTime(value: 3, timescale: 10))
        XCTAssertLessThan(try XCTUnwrap(CaptureBitmap.pixel(dark.image, x: 10, yFromTop: 10)).red, 0.1)
        XCTAssertEqual(pulseTime, flash.actualTime.seconds, accuracy: 0.03)
        let loaded = await RecordingArtifact.read(url)
        let verified = try XCTUnwrap(loaded)
        XCTAssertEqual(verified.duration, 1, accuracy: 0.03)
        XCTAssertEqual(verified.audioRanges.count, 1)
        XCTAssertNil(verified.audioWarning(target.audio))
        XCTAssertNotNil(verified.audioWarning(RecordingAudio()))
        XCTAssertNotNil(verified.thumbnail)
        XCTAssertEqual(
            try FileManager.default.contentsOfDirectory(atPath: directory.path), [url.lastPathComponent])
    }
}

func writeSilentRecording(to url: URL, codec: AVVideoCodecType = .h264) async throws {
    let writer = try AVAssetWriter(outputURL: url, fileType: .mp4)
    let input = AVAssetWriterInput(
        mediaType: .video,
        outputSettings: [
            AVVideoCodecKey: codec, AVVideoWidthKey: 160, AVVideoHeightKey: 96,
        ])
    let adaptor = AVAssetWriterInputPixelBufferAdaptor(
        assetWriterInput: input,
        sourcePixelBufferAttributes: [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
            kCVPixelBufferWidthKey as String: 160, kCVPixelBufferHeightKey as String: 96,
        ])
    guard writer.canAdd(input) else { throw XCTSkip("当前环境缺少 \(codec.rawValue) 编码器") }
    writer.add(input)
    guard writer.startWriting() else { throw writer.error ?? RecordingIssue.stream }
    writer.startSession(atSourceTime: .zero)
    let pool = try XCTUnwrap(adaptor.pixelBufferPool)
    for frame in 0..<4 {
        var pixels: CVPixelBuffer?
        XCTAssertEqual(CVPixelBufferPoolCreatePixelBuffer(nil, pool, &pixels), kCVReturnSuccess)
        let buffer = try XCTUnwrap(pixels)
        CVPixelBufferLockBaseAddress(buffer, [])
        let ptr = CVPixelBufferGetBaseAddress(buffer)!
        memset(ptr, Int32(frame * 50), CVPixelBufferGetDataSize(buffer))
        CVPixelBufferUnlockBaseAddress(buffer, [])
        for _ in 0..<500 where !input.isReadyForMoreMediaData {
            try await Task.sleep(for: .milliseconds(2))
        }
        XCTAssertTrue(
            adaptor.append(buffer, withPresentationTime: CMTime(value: Int64(frame), timescale: 4)))
    }
    writer.endSession(atSourceTime: CMTime(value: 1, timescale: 1))
    input.markAsFinished()
    await writer.finishWriting()
    XCTAssertEqual(writer.status, .completed, writer.error?.localizedDescription ?? "")
}
