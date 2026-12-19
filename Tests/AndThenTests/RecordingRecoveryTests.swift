import AVFoundation
import SwiftUI
import XCTest

@testable import AndThen

final class RecordingRecoveryTests: XCTestCase {
    private func folder() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(
            UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: false)
        addTeardownBlock { try? FileManager.default.removeItem(at: url) }
        return url
    }

    private func windowMetadata(for plan: RecordingPlan, bounds: CGRect) throws -> [String: Any] {
        [
            kCGWindowNumber as String: NSNumber(value: try XCTUnwrap(plan.windowID)),
            kCGWindowOwnerPID as String: NSNumber(value: try XCTUnwrap(plan.windowOwner)),
            kCGWindowIsOnscreen as String: true,
            kCGWindowBounds as String: bounds.dictionaryRepresentation,
        ]
    }

    func testDetachedWindowCannotStartWithCollapsedOrUnverifiedGeometry() throws {
        let screen = CaptureScreen(id: 8, frame: CGRect(x: -540, y: -200, width: 540, height: 960), scale: 2)
        let target = RecordingPlan(
            screen: screen, kind: .window, bounds: CGRect(x: -360, y: 0, width: 160, height: 210),
            windowID: 42, includePins: false, windowOwner: 180)
        let metadata = try windowMetadata(for: target, bounds: CGRect(x: -360, y: 842, width: 1, height: 1))
        XCTAssertThrowsError(try target.validateWindow(metadata, primaryTop: 960)) {
            XCTAssertEqual($0 as? RecordingIssue, .moved)
        }
    }

    func testRecordingRejectsNonFileLocationsBeforeOpeningMedia() throws {
        let dir = try folder()
        let remote = try XCTUnwrap(URL(string: "https://example.invalid" + dir.path))
        XCTAssertThrowsError(try RecordingLocation.nextFile(in: remote))
    }
}

extension RecordingRecoveryTests {
    func testChangedWindowCanMoveDuringRecordingButCannotReplaceChosenFrameAtStart() throws {
        let screen = CaptureScreen(id: 7, frame: CGRect(x: -640, y: -400, width: 640, height: 1100), scale: 2)
        let plan = RecordingPlan(
            screen: screen, kind: .window,
            bounds: CGRect(x: -560, y: 0, width: 140, height: 120), windowID: 12, includePins: false,
            windowOwner: 178)
        let metadata = try windowMetadata(for: plan, bounds: CGRect(x: -550, y: 840, width: 180, height: 120))
        XCTAssertThrowsError(try plan.validateWindow(metadata, primaryTop: 960, beforeStart: true)) {
            XCTAssertEqual($0 as? RecordingIssue, .moved)
        }
        XCTAssertEqual(try plan.validateWindow(metadata, primaryTop: 960), CGRect(x: -550, y: 0, width: 180, height: 120))
    }

    func testReviewDistinguishesOfflineMissingAndPartialVideoAndDoesNotEraseBytes() async throws {
        let dir = try folder()
        let url = dir.appendingPathComponent("中断.mp4")
        guard case .missing = await RecordingReviewResult.inspect(url, delays: []) else {
            return XCTFail("Expected a connected drive without output")
        }
        let partial = Data("incomplete".utf8)
        try partial.write(to: url)
        guard case .unreadable = await RecordingReviewResult.inspect(url, delays: []) else {
            return XCTFail("Expected an unreadable video")
        }
        XCTAssertEqual(try Data(contentsOf: url), partial)
        let offline = dir.appendingPathComponent("offline/file.mp4")
        let result = await RecordingReviewResult.inspect(offline, delays: [])
        guard case .offline = result else {
            return XCTFail("Missing external directory must be distinguished")
        }
        XCTAssertTrue(result.message(at: offline)?.contains(offline.path) == true)
    }

    func testReviewReopensLateFinalizedOutputAndKeepsOneFile() async throws {
        let dir = try folder()
        let staging = dir.appendingPathComponent("staging.mov")
        let destination = dir.appendingPathComponent("result.mov")
        let writer = try AVAssetWriter(outputURL: staging, fileType: .mov)
        let input = AVAssetWriterInput(
            mediaType: .video,
            outputSettings: [
                AVVideoCodecKey: AVVideoCodecType.jpeg, AVVideoWidthKey: 64, AVVideoHeightKey: 64,
            ])
        let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input)
        writer.add(input)
        guard writer.startWriting() else { throw writer.error ?? RecordingIssue.stream }
        writer.startSession(atSourceTime: .zero)
        var pixels: CVPixelBuffer?
        XCTAssertEqual(
            CVPixelBufferCreate(nil, 64, 64, kCVPixelFormatType_32BGRA, nil, &pixels), kCVReturnSuccess)
        let frame = try XCTUnwrap(pixels)
        CVPixelBufferLockBaseAddress(frame, [])
        memset(try XCTUnwrap(CVPixelBufferGetBaseAddress(frame)), 77, CVPixelBufferGetDataSize(frame))
        CVPixelBufferUnlockBaseAddress(frame, [])
        XCTAssertTrue(adaptor.append(frame, withPresentationTime: .zero))
        writer.endSession(atSourceTime: CMTime(value: 1, timescale: 1))
        input.markAsFinished()
        await writer.finishWriting()
        XCTAssertEqual(writer.status, .completed)
        try Data([0, 1, 2]).write(to: destination)
        let immediate = await RecordingArtifact.read(destination)
        XCTAssertNil(immediate)
        let finish = Task {
            try await Task.sleep(for: .milliseconds(40))
            try FileManager.default.removeItem(at: destination)
            try FileManager.default.moveItem(at: staging, to: destination)
        }
        let result = await RecordingReviewResult.inspect(
            destination, delays: [.milliseconds(100), .milliseconds(200)])
        try await finish.value
        guard case .playable(let media) = result else { return XCTFail("迟到的成片被误判") }
        XCTAssertEqual(media.duration, 1, accuracy: 0.05)
        XCTAssertNotNil(media.thumbnail)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: dir.path), ["result.mov"])
    }

    @MainActor func testReviewDeadlineAndReplacementPublishOnlyOnce() async throws {
        let review = RecordingReview()
        let url = try folder().appendingPathComponent("pending.mp4")
        var replies = [String]()
        review.start(url, deadline: .milliseconds(30), delays: [.seconds(1)]) { result in
            if case .timedOut = result { replies.append("timeout") } else { XCTFail("Expected timeout") }
        }
        try await waitUntil { !replies.isEmpty }
        XCTAssertEqual(replies, ["timeout"])
        review.start(url, deadline: .milliseconds(20)) { _ in XCTFail("Replaced request was published") }
        review.start(url, delays: []) { result in
            if case .missing = result { replies.append("missing") } else { XCTFail("Expected missing") }
        }
        try await waitUntil { replies.count >= 2 }
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(replies, ["timeout", "missing"])
    }

    @MainActor func testRecordingChooserCompactPortraitPreview() throws {
        _ = NSApplication.shared
        let folder = try folder()
        let screen = CaptureScreen(id: 7, frame: CGRect(x: -640, y: -400, width: 640, height: 1100), scale: 1)
        let context = try CaptureBitmap.context(screen.frame.size)
        context.setFillColor(CGColor(red: 0.11, green: 0.33, blue: 0.55, alpha: 1))
        context.fill(CGRect(origin: .zero, size: screen.frame.size))
        let desktop = FrozenDesktop(
            displays: [FrozenDisplay(screen: screen, image: try XCTUnwrap(context.makeImage()))], windows: [])
        let chooser = RecordingChooser(
            desktop: desktop, windowOwners: [:], windowNames: [:], cursor: CGPoint(x: -400, y: 0),
            folder: folder, onCancel: { XCTFail("Unexpected cancellation") },
            onStart: { _, _ in XCTFail("No real capture should start") })
        let panel = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 560, height: 410),
            styleMask: [.borderless], backing: .buffered, defer: false)
        let host = NSHostingView(rootView: chooser)
        panel.contentView = host
        host.layoutSubtreeIfNeeded()
        XCTAssertEqual(host.bounds.size, NSSize(width: 560, height: 410))
        XCTAssertFalse(panel.isVisible)
        try saveSnapshot(host, name: "recording-portrait-minimum")
    }
}

extension RecordingRecoveryTests {
    func testInvalidRelinkKeepsLastKnownPathCoverAndDamagedFile() async throws {
        let dir = try folder()
        let store = try LibraryStore(root: dir.appendingPathComponent("library"))
        let source = dir.appendingPathComponent("missing.mov")
        let broken = dir.appendingPathComponent("partial.mov")
        let data = Data("damaged".utf8)
        try data.write(to: broken)
        let retained = try store.save(
            LibraryItem(kind: .recording, title: "我的录屏", text: source.path, thumbnail: Data([1, 2, 3])))
        do {
            try await LibraryMedia.relink(retained, to: broken, store: store)
            XCTFail("Cannot relink to unplayable output")
        } catch LibraryMediaError.invalidRecording {}
        let saved = try XCTUnwrap(store.item(id: retained.id))
        XCTAssertEqual(saved.text, source.path)
        XCTAssertEqual(saved.thumbnail, retained.thumbnail)
        XCTAssertEqual(saved.title, retained.title)
        XCTAssertEqual(try Data(contentsOf: broken), data)
    }
}

@MainActor private struct DelayedRecordingPreview: DesktopFreezing {
    func freeze(pinWindowIDs: [CGWindowID], includingPins: Bool) async throws -> FrozenDesktop {
        try? await Task.sleep(for: .milliseconds(500))
        return FrozenDesktop(displays: [], windows: [])
    }
}

extension RecordingRecoveryTests {
    @MainActor func testPreviewTimeoutReleasesBusyStateAndDiscardsLateFreezeReply() async throws {
        let controller = RecordingController(freezer: DelayedRecordingPreview())
        var messages = [String]()
        controller.onMessage = { messages.append($0) }
        controller.onSetupFailure = { _ in XCTFail("Stale preview cannot request another setup") }
        controller.onFinish = { _, _, _ in XCTFail("No recording was started") }
        controller.start(previous: nil, previewTimeout: .milliseconds(20))
        XCTAssertTrue(controller.isActive)
        try await waitUntil { !controller.isActive }
        XCTAssertFalse(controller.isActive)
        XCTAssertFalse(controller.isSaving)
        XCTAssertFalse(controller.isRecording)
        XCTAssertTrue(messages.first?.contains("超时") == true)
        controller.start(previous: nil, previewTimeout: .seconds(1))
        controller.stop()
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertFalse(controller.isActive)
        XCTAssertEqual(messages.count, 1)
    }
}
