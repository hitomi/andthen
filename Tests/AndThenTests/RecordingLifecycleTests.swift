import AppKit
import SwiftUI
import XCTest

@testable import AndThen

/// Deliberately ignore cancellation until the test releases the system operation.
@MainActor private final class RecordingGate {
    private var resume: CheckedContinuation<Void, Never>?
    var waiting: Bool { resume != nil }
    func wait() async { await withCheckedContinuation { resume = $0 } }
    func release() {
        resume?.resume()
        resume = nil
    }
}

@MainActor private final class TestRecordingStream: RecordingStream {
    var elapsed: TimeInterval = 0
    var startGate: RecordingGate?
    var startError: Error?
    var writer: RecordingDestination?
    var sendsWriterStart = true
    var refreshGate: RecordingGate?
    var starts = 0
    var stops = 0
    var checks = 0
    var refreshes = 0
    var moved = false

    func start() async throws {
        starts += 1
        if sendsWriterStart && startError == nil { writer?.writerStarted() }
        await startGate?.wait()
        if let startError { throw startError }
    }
    func stop() async throws { stops += 1 }
    func snapshot() async throws -> CGImage { throw RecordingIssue.stream }
    func validateTarget() throws {
        checks += 1
        if moved { throw RecordingIssue.moved }
    }
    var needsPinUpdate: Bool { refreshGate != nil }
    func updatePins() async throws {
        refreshes += 1
        await refreshGate?.wait()
    }
}

@MainActor private final class RecordingFixture {
    var stream = TestRecordingStream()
    var prepareGate: RecordingGate?
    var events = [RecordingEventHandler]()
    var status = [String?]()
    var messages = [String]()
    var completed = [URL]()
    var saved = [URL]()
    var timing = RecordingController.Timing(
        startup: .seconds(3), finish: .seconds(2), poll: .milliseconds(8))
    var target = RecordingPlan(
        screen: CaptureScreen(id: 7, frame: CGRect(x: -520, y: 50, width: 520, height: 720), scale: 2),
        kind: .region, bounds: CGRect(x: -500, y: 70, width: 80, height: 48))

    lazy var controller: RecordingController = {
        let controller = RecordingController(freezer: ScreenKitFreezer(), timing: timing) {
            [unowned self] _, destination, _, _, receive in
            let capture = stream
            capture.writer = destination
            events.append(receive)
            await prepareGate?.wait()
            return capture
        }
        controller.onStatus = { [weak self] in self?.status.append($0) }
        controller.onMessage = { [weak self] in self?.messages.append($0) }
        controller.onResult = { [weak self] result in
            switch result {
            case .saved(let url): self?.completed.append(url)
            case .warning(let warning): self?.messages.append(warning.fullMessage)
            }
        }
        controller.onFinish = { [weak self] output, thumbnail, duration in
            XCTAssertNotNil(thumbnail)
            XCTAssertEqual(duration, 1, accuracy: 0.05)
            self?.saved.append(output.file)
        }
        return controller
    }()
}

@MainActor final class RecordingLifecycleTests: XCTestCase {
    private func destination() throws -> URL {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        addTeardownBlock { try FileManager.default.removeItem(at: folder) }
        return try RecordingLocation.nextFile(in: folder)
    }

    func testCommandsUseLiveSelectionWithoutMountingControls() async throws {
        let target = RecordingFixture().target
        let draft = RecordingDraft(folder: try destination().deletingLastPathComponent(), screen: target.screen)
        draft.kind = .region
        let image = try XCTUnwrap(CaptureBitmap.context(CGSize(width: 1, height: 1)).makeImage())
        let desktop = FrozenDesktop(displays: [FrozenDisplay(screen: target.screen, image: image)], windows: [])
        let setup = RecordingSetup(draft: draft, desktop: desktop, owners: [:], initial: 0)
        var started = [CGRect]()
        var snapshots = [CGRect]()
        let commands = RecordingCommands(.preview(setup, start: { plan, _ in
            started.append(plan.bounds)
        }, snapshot: { plan in
            snapshots.append(plan.bounds)
            return true
        }))
        XCTAssertFalse(commands.canToggle)
        XCTAssertFalse(commands.canSnapshot)
        draft.region = target.bounds
        commands.choosing = true
        commands.toggleRecording()
        commands.takeSnapshot()
        XCTAssertNil(draft.checking)
        XCTAssertTrue(snapshots.isEmpty)
        commands.choosing = false
        commands.takeSnapshot()
        try await waitUntil { commands.saved }
        XCTAssertEqual(snapshots, [target.bounds])
        let changed = target.bounds.offsetBy(dx: 10, dy: 8)
        draft.region = changed
        commands.toggleRecording()
        commands.toggleRecording()
        XCTAssertFalse(commands.canToggle)
        XCTAssertFalse(commands.canSnapshot)
        await draft.checking?.value
        XCTAssertEqual(started, [changed])
        commands.invalidate()
        commands.toggleRecording()
        commands.takeSnapshot()
        XCTAssertNil(draft.checking)
        XCTAssertEqual(snapshots.count, 1)
    }

    func testStopDoesNotCancelAcquiredSnapshotOrAcceptStaleCommands() async throws {
        let progress = RecordingProgress()
        let gate = RecordingGate()
        var stops = 0, reads = 0, saved = 0
        let commands = RecordingCommands(.recording(progress, stop: {
            progress.saving = true
            stops += 1
        }, snapshot: {
            reads += 1
            await gate.wait()
            saved += 1
            return true
        }))
        XCTAssertFalse(commands.canSnapshot)
        progress.canSnapshot = true
        commands.takeSnapshot()
        try await waitUntil { gate.waiting }
        commands.takeSnapshot()
        commands.toggleRecording()
        commands.toggleRecording()
        commands.invalidate()
        progress.saving = false
        commands.toggleRecording()
        commands.takeSnapshot()
        gate.release()
        try await waitUntil { saved == 1 }
        XCTAssertEqual(reads, 1)
        XCTAssertEqual(stops, 1)
        XCTAssertFalse(commands.saved)
    }

    func testWriterStartupDeadlineStillAppliesAfterStreamStarts() async throws {
        let fixture = RecordingFixture()
        fixture.stream.sendsWriterStart = false
        fixture.stream.elapsed = 15
        fixture.timing.startup = .milliseconds(180)
        fixture.timing.finish = .milliseconds(60)
        let url = try destination()
        fixture.controller.begin(fixture.target, url: url)
        try await waitUntil { fixture.stream.checks > 1 }
        XCTAssertFalse(fixture.status.contains("00:15 · 静音"))
        // Even a playable file cannot take the place of a missing writer callback.
        try await writeSilentRecording(to: url)
        let before = try Data(contentsOf: url)
        try await waitUntil { !fixture.controller.isActive }
        XCTAssertFalse(fixture.controller.isActive)
        XCTAssertEqual(fixture.stream.stops, 1)
        XCTAssertTrue(fixture.controller.warning?.fullMessage.contains("写入超时") == true)
        XCTAssertTrue(fixture.controller.warning?.fullMessage.contains(url.path) == true)
        XCTAssertEqual(try Data(contentsOf: url), before)
        XCTAssertTrue(fixture.saved.isEmpty)
        fixture.controller.stop()
        fixture.events.first?(.writerFinished)
    }

    func testDelayedWriterKeepsPreparingStatusAndStartsClockBeforeDeadline() async throws {
        let fixture = RecordingFixture()
        fixture.stream.sendsWriterStart = false
        fixture.stream.elapsed = 7
        fixture.timing.startup = .milliseconds(280)
        let url = try destination()
        try await writeSilentRecording(to: url)
        fixture.controller.begin(fixture.target, url: url)
        try await waitUntil { fixture.stream.checks > 2 }
        XCTAssertEqual(fixture.status.last, "准备录制…")
        fixture.stream.writer?.writerStarted()
        try await waitUntil { fixture.status.contains("00:07 · 静音") }
        try await Task.sleep(for: .milliseconds(320))
        XCTAssertEqual(fixture.stream.stops, 0)
        XCTAssertEqual(fixture.status.filter { $0 == "00:07 · 静音" }.count, 1)
        fixture.controller.stop()
        fixture.events.first?(.writerFinished)
        try await waitUntil { !fixture.controller.isActive }
        XCTAssertEqual(fixture.saved, [url])
        XCTAssertNil(fixture.controller.warning)
    }

    func testLateSystemEndAfterReviewPreventsDoubleStopWhenStartReturns() async throws {
        let fixture = RecordingFixture()
        let url = try destination()
        try await writeSilentRecording(to: url)
        let gate = RecordingGate()
        defer { gate.release() }
        fixture.stream.startGate = gate
        let first = fixture.stream
        fixture.controller.begin(fixture.target, url: url)
        try await waitUntil { gate.waiting }
        let late = try XCTUnwrap(fixture.events.first)
        late(.writerFinished)
        try await waitUntil { !fixture.controller.isActive }
        fixture.stream = TestRecordingStream()
        let next = try destination()
        try await writeSilentRecording(to: next)
        fixture.controller.begin(fixture.target, url: next)
        try await waitUntil { fixture.stream.checks > 0 }
        late(.streamStopped("前一段系统已停止"))
        gate.release()
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertEqual(first.stops, 0)
        XCTAssertEqual(fixture.stream.stops, 0)
        XCTAssertFalse(fixture.controller.isSaving)
        fixture.controller.stop()
        fixture.events.last?(.writerFinished)
        try await waitUntil { !fixture.controller.isActive }
        XCTAssertEqual(fixture.saved, [url, next])
        XCTAssertEqual(fixture.stream.stops, 1)
    }

    func testReplacedFolderAfterSuccessfulPreflightNeverReachesStream() async throws {
        let fixture = RecordingFixture()
        let url = try destination()
        let folder = url.deletingLastPathComponent().appendingPathComponent("外置", isDirectory: true)
        let manager = FileManager.default
        try manager.createDirectory(at: folder, withIntermediateDirectories: false)
        fixture.target.checkedDirectory = try StorageSelection(folder, directory: true)
        let output = try RecordingLocation.nextFile(in: folder)
        try manager.moveItem(at: folder, to: url.deletingLastPathComponent().appendingPathComponent("旧盘"))
        try manager.createDirectory(at: folder, withIntermediateDirectories: false)
        fixture.controller.begin(fixture.target, url: output)
        try await waitUntil { !fixture.controller.isActive || !fixture.events.isEmpty }
        XCTAssertTrue(fixture.events.isEmpty)
        XCTAssertEqual(fixture.stream.starts, 0)
        XCTAssertFalse(fixture.controller.isActive)
        XCTAssertFalse(manager.fileExists(atPath: output.path))
        fixture.controller.stop()
        fixture.events.first?(.writerFinished)
    }

    func testDirectoryCannotBeReplacedWithAnAliasToTheOriginalBeforeWriting() async throws {
        let root = try destination().deletingLastPathComponent()
        let folder = root.appendingPathComponent("本次位置", isDirectory: true)
        let relocated = root.appendingPathComponent("已移动", isDirectory: true)
        let manager = FileManager.default
        try manager.createDirectory(at: folder, withIntermediateDirectories: false)
        let checked = try StorageSelection(folder, directory: true)
        let file = try RecordingLocation.nextFile(in: folder)
        let output = try RecordingDestination(file, checkedDirectory: checked)
        XCTAssertNoThrow(try output.check())
        try manager.moveItem(at: folder, to: relocated)
        try manager.createSymbolicLink(at: folder, withDestinationURL: relocated)
        XCTAssertThrowsError(try output.check())
        XCTAssertTrue(try manager.contentsOfDirectory(atPath: relocated.path).isEmpty)
    }

    func testPreflightBindsToOnlyOneDirectoryAndLocalMoviePath() async throws {
        let url = try destination()
        let folder = url.deletingLastPathComponent()
        let draft = RecordingDraft(folder: folder, screen: RecordingFixture().target.screen)
        let screen = try XCTUnwrap(draft.screen)
        let plan = try XCTUnwrap(draft.plan(for: screen, bounds: screen.frame, owners: [:]))
        var selection: StorageSelection?
        var prepared: URL?
        draft.prepare(plan) { confirmed, file in
            selection = confirmed.checkedDirectory
            prepared = file
        }
        await draft.checking?.value
        let file = try XCTUnwrap(prepared)
        let checked = try XCTUnwrap(selection)
        let output = try RecordingDestination(file, checkedDirectory: checked)
        try output.check()
        let other = try destination()
        XCTAssertThrowsError(try RecordingDestination(other, checkedDirectory: checked))
        for suffix in ["?copy=1", "#section", "%00other"] {
            let invalid = try XCTUnwrap(URL(string: file.absoluteString + suffix))
            XCTAssertThrowsError(try RecordingDestination(invalid, checkedDirectory: checked))
        }
        try await writeSilentRecording(to: file)
        output.writerStarted()
        try output.validateOutput(file)
        try output.checkBeforeRegistration()
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: folder.path), [file.lastPathComponent])
    }

    func testDoubleStopDuringStartupAndOldCallbacksDuringNextCapture() async throws {
        let fixture = RecordingFixture()
        let first = try destination()
        let second = try destination()
        try await writeSilentRecording(to: first)
        try await writeSilentRecording(to: second)
        let gate = RecordingGate()
        defer { gate.release() }
        fixture.stream.startGate = gate
        let recorder = fixture.controller
        recorder.begin(fixture.target, url: first)
        try await waitUntil { gate.waiting }
        let old = try XCTUnwrap(fixture.events.first)
        let oldStop = recorder.stopAction
        recorder.stop()
        recorder.stop()
        XCTAssertTrue(recorder.isSaving)
        XCTAssertEqual(fixture.stream.stops, 0)
        gate.release()
        try await waitUntil { fixture.stream.stops == 1 }
        old(.writerFinished)
        old(.writerFinished)
        try await waitUntil { !recorder.isActive }
        XCTAssertEqual(fixture.stream.stops, 1)
        XCTAssertEqual(fixture.saved, [first])
        XCTAssertNil(fixture.status.last ?? nil)

        fixture.stream = TestRecordingStream()
        recorder.begin(fixture.target, url: second)
        try await waitUntil { fixture.stream.checks > 0 }
        oldStop()
        old(.streamStopped("上一段已停止"))
        old(.writerFailed("上一段写入失败"))
        XCTAssertFalse(recorder.isSaving)
        XCTAssertEqual(fixture.completed, [first])
        XCTAssertTrue(fixture.messages.isEmpty)
        recorder.stop()
        try await waitUntil { fixture.stream.stops == 1 }
        fixture.events.last?(.writerFinished)
        try await waitUntil { !recorder.isActive }
        XCTAssertEqual(fixture.saved, [first, second])
        XCTAssertNil(recorder.warning)
        XCTAssertEqual(fixture.completed, [first, second])
        XCTAssertTrue(fixture.messages.isEmpty)
    }

    func testLateStartAfterEarlyWriterFinishStillStopsAndDoesNotRestartTimer() async throws {
        let fixture = RecordingFixture()
        let url = try destination()
        try await writeSilentRecording(to: url)
        let gate = RecordingGate()
        defer { gate.release() }
        fixture.stream.startGate = gate
        fixture.controller.begin(fixture.target, url: url)
        try await waitUntil { gate.waiting }
        fixture.events.first?(.writerFinished)
        try await waitUntil { !fixture.controller.isActive }
        gate.release()
        try await waitUntil { fixture.stream.stops == 1 }
        XCTAssertEqual(fixture.stream.checks, 0)
        XCTAssertEqual(fixture.saved, [url])
        XCTAssertTrue(fixture.messages.first?.contains("意外中断") == true)
    }

    func testSystemStopDuringStartupIsNotRequestedAgainAfterFinalization() async throws {
        let fixture = RecordingFixture()
        let url = try destination()
        try await writeSilentRecording(to: url)
        let gate = RecordingGate()
        defer { gate.release() }
        fixture.stream.startGate = gate
        fixture.controller.begin(fixture.target, url: url)
        try await waitUntil { gate.waiting }
        let event = try XCTUnwrap(fixture.events.first)
        event(.streamStopped("目标关闭"))
        event(.writerFinished)
        try await waitUntil { !fixture.controller.isActive }
        gate.release()
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertEqual(fixture.stream.stops, 0)
        XCTAssertEqual(fixture.saved, [url])
        XCTAssertTrue(fixture.messages.first?.contains("目标关闭") == true)
    }

    func testWriterFailureStopsRunningStreamAndReviewsPlayablePartOnlyOnce() async throws {
        let fixture = RecordingFixture()
        let url = try destination()
        try await writeSilentRecording(to: url)
        fixture.controller.begin(fixture.target, url: url)
        try await waitUntil { fixture.stream.checks > 0 }
        let event = try XCTUnwrap(fixture.events.first)
        event(.writerFailed("空间不足"))
        event(.writerFinished)
        try await waitUntil { !fixture.controller.isActive && fixture.stream.stops == 1 }
        XCTAssertEqual(fixture.saved, [url])
        XCTAssertEqual(fixture.messages.count, 1)
        XCTAssertTrue(fixture.messages.first?.contains("空间不足") == true)
    }

    func testStreamInterruptionWaitsForWriterAndReportsCatalogAndAudioFailures() async throws {
        let fixture = RecordingFixture()
        let url = try destination()
        try await writeSilentRecording(to: url)
        let original = try Data(contentsOf: url)
        fixture.target.audio.system = true
        fixture.controller.onFinish = { _, _, _ in throw LibraryError.conflict("目录已更改") }
        fixture.controller.begin(fixture.target, url: url)
        try await waitUntil { fixture.stream.checks > 0 }
        let event = try XCTUnwrap(fixture.events.first)
        event(.streamStopped("显示器断开"))
        XCTAssertTrue(fixture.controller.isSaving)
        XCTAssertTrue(fixture.messages.isEmpty)
        event(.writerFinished)
        try await waitUntil { !fixture.controller.isActive }
        XCTAssertEqual(fixture.stream.stops, 0)
        let report = try XCTUnwrap(fixture.messages.first)
        for part in ["显示器断开", "保留", "音轨", "目录已更改", url.path] {
            XCTAssertTrue(report.contains(part), report)
        }
        XCTAssertEqual(try Data(contentsOf: url), original)
        let warning = try XCTUnwrap(fixture.controller.warning)
        XCTAssertTrue(warning.title.contains("未能加入资料库"))
        XCTAssertTrue(warning.fullMessage.contains(url.path))
        XCTAssertTrue(warning.fullMessage.contains("音轨"))
        fixture.controller.dismissWarning()
        XCTAssertNil(fixture.controller.warning)
        XCTAssertEqual(try Data(contentsOf: url), original)
    }

    func testStalledPinRefreshDoesNotBlockClockOrTargetChecks() async throws {
        let fixture = RecordingFixture()
        let url = try destination()
        try await writeSilentRecording(to: url)
        let gate = RecordingGate()
        defer { gate.release() }
        let stream = fixture.stream
        stream.refreshGate = gate
        stream.elapsed = .nan
        fixture.controller.begin(fixture.target, url: url)
        try await waitUntil { gate.waiting }
        XCTAssertEqual(fixture.status.last, "00:00 · 静音")
        stream.elapsed = 61.8
        let before = stream.checks
        try await waitUntil { stream.checks >= before + 3 }
        XCTAssertEqual(fixture.status.filter { $0 == "01:01 · 静音" }.count, 1)
        stream.elapsed = .infinity
        stream.moved = true
        try await waitUntil { stream.stops == 1 }
        XCTAssertEqual(stream.refreshes, 1)
        gate.release()
        fixture.events.last?(.writerFinished)
        try await waitUntil { !fixture.controller.isActive }
        XCTAssertEqual(fixture.saved, [url])
        XCTAssertTrue(fixture.messages.first?.contains("移出") == true)
    }

    func testMissingWriterCallbackReviewsOnceAndLateFailureIsIgnored() async throws {
        let fixture = RecordingFixture()
        fixture.timing.finish = .milliseconds(40)
        let url = try destination()
        try await writeSilentRecording(to: url)
        fixture.controller.begin(fixture.target, url: url)
        try await waitUntil { fixture.stream.checks > 0 }
        fixture.controller.stop()
        try await waitUntil { !fixture.controller.isActive }
        fixture.events.last?(.writerFailed("迟到"))
        XCTAssertEqual(fixture.stream.stops, 1)
        XCTAssertEqual(fixture.saved, [url])
        XCTAssertEqual(fixture.messages.count, 1)
        XCTAssertTrue(fixture.messages.first?.contains("保留") == true)
    }

    func testTimeoutDoesNotStartLateStreamOrInspectUnownedFile() async throws {
        let fixture = RecordingFixture()
        let gate = RecordingGate()
        defer { gate.release() }
        fixture.timing.startup = .milliseconds(80)
        fixture.prepareGate = gate
        let url = try destination()
        try await writeSilentRecording(to: url)
        fixture.controller.begin(fixture.target, url: url)
        try await waitUntil { gate.waiting }
        try await waitUntil { !fixture.controller.isActive }
        gate.release()
        await Task.yield()
        XCTAssertEqual(fixture.stream.starts, 0)
        XCTAssertTrue(fixture.saved.isEmpty)
        XCTAssertTrue(fixture.messages.first?.contains("超时") == true)
    }

    func testImmediateCancellationSkipsPreparingStream() async throws {
        let fixture = RecordingFixture()
        fixture.controller.begin(fixture.target, url: try destination())
        fixture.controller.stop()
        try await Task.sleep(for: .milliseconds(30))
        XCTAssertFalse(fixture.controller.isActive)
        XCTAssertTrue(fixture.events.isEmpty)
    }

    func testBusyUntilRegistrationAndRejectsRevisionAfterReview() async throws {
        let fixture = RecordingFixture()
        let url = try destination()
        try await writeSilentRecording(to: url)
        let store = try LibraryStore(root: url.deletingLastPathComponent().appendingPathComponent("library"))
        let gate = RecordingGate()
        defer { gate.release() }
        fixture.controller.onFinish = { output, cover, _ in
            await gate.wait()
            try await LibraryMedia.register(output, cover: cover, store: store)
        }
        fixture.controller.begin(fixture.target, url: url)
        try await waitUntil { fixture.stream.checks > 0 }
        fixture.controller.stop()
        fixture.events.first?(.writerFinished)
        try await waitUntil { gate.waiting }
        XCTAssertTrue(fixture.controller.isActive)
        XCTAssertTrue(fixture.controller.isSaving)
        fixture.controller.begin(fixture.target, url: try destination())
        fixture.controller.stop()
        XCTAssertEqual(fixture.events.count, 1)
        let handle = try FileHandle(forWritingTo: url)
        try handle.seekToEnd()
        try handle.write(contentsOf: Data([0]))
        try handle.close()
        gate.release()
        try await waitUntil { !fixture.controller.isActive }
        XCTAssertTrue(try store.items(kind: .recording).isEmpty)
        XCTAssertTrue(fixture.controller.warning?.title.contains("已变化") == true)
        XCTAssertEqual(fixture.stream.stops, 1)
        XCTAssertTrue(fixture.completed.isEmpty)
        XCTAssertTrue(FileManager.default.fileExists(atPath: url.path))
    }

    func testStalledDirectoryLookupCanBeRetriedWithoutLosingSelectionOrStartingTwice() async throws {
        let gate = RecordingGate()
        defer { gate.release() }
        let first = try destination()
        let next = try destination()
        let plan = RecordingFixture().target
        let draft = RecordingDraft(folder: first.deletingLastPathComponent(), screen: plan.screen)
        draft.kind = .region
        draft.region = plan.bounds
        var submitted: [URL] = []
        draft.prepare(plan, deadline: .milliseconds(100), resolve: { _ in
            await gate.wait()
            return first
        }) { _, url in submitted.append(url) }
        try await waitUntil { gate.waiting }
        try await waitUntil { draft.checking == nil }
        XCTAssertTrue(draft.folderError?.contains("超时") == true)
        XCTAssertTrue(submitted.isEmpty)
        XCTAssertEqual(draft.region, plan.bounds)
        draft.destination = next.deletingLastPathComponent()
        draft.prepare(plan, resolve: { _ in next }) { _, url in submitted.append(url) }
        await draft.checking?.value
        gate.release()
        try await Task.sleep(for: .milliseconds(25))
        XCTAssertEqual(submitted, [next])
        XCTAssertNil(draft.folderError)
    }

    func testRejectedStartupCannotClaimAnExistingMovieAtTheRequestedURL() async throws {
        let fixture = RecordingFixture()
        let url = try destination()
        let gate = RecordingGate()
        defer { gate.release() }
        fixture.stream.startGate = gate
        fixture.stream.startError = RecordingIssue.target
        var rejected = false
        fixture.controller.onSetupFailure = { _ in rejected = true }
        fixture.controller.begin(fixture.target, url: url)
        try await waitUntil { gate.waiting }
        try await writeSilentRecording(to: url)
        let other = try Data(contentsOf: url)
        gate.release()
        try await waitUntil { !fixture.controller.isActive }
        XCTAssertTrue(rejected)
        XCTAssertTrue(fixture.saved.isEmpty)
        XCTAssertTrue(fixture.completed.isEmpty)
        XCTAssertEqual(try Data(contentsOf: url), other)
    }

    func testDisconnectedFolderReplacedAtSamePathCannotSupplyTheMovie() async throws {
        let fixture = RecordingFixture()
        let root = try destination().deletingLastPathComponent()
        let folder = root.appendingPathComponent("外置目录", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
        let url = try RecordingLocation.nextFile(in: folder)
        try await writeSilentRecording(to: url)
        fixture.controller.begin(fixture.target, url: url)
        try await waitUntil { fixture.stream.checks > 0 }
        try FileManager.default.moveItem(at: folder, to: root.appendingPathComponent("原目录"))
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
        try await writeSilentRecording(to: url)
        fixture.controller.stop()
        fixture.events.first?(.writerFinished)
        try await waitUntil { !fixture.controller.isActive }
        XCTAssertTrue(fixture.saved.isEmpty)
        XCTAssertTrue(fixture.completed.isEmpty)
        XCTAssertTrue(fixture.messages.first?.contains(url.path) == true)
        XCTAssertTrue(FileManager.default.fileExists(atPath: url.path))
    }

    func testNoWriterNotificationCannotClaimAnUnrelatedMovieOnTimeout() async throws {
        let fixture = RecordingFixture()
        fixture.stream.sendsWriterStart = false
        fixture.timing.finish = .milliseconds(40)
        let url = try destination()
        fixture.controller.begin(fixture.target, url: url)
        try await waitUntil { fixture.stream.checks > 0 }
        try await writeSilentRecording(to: url)
        fixture.controller.stopAction()
        try await waitUntil { !fixture.controller.isActive }
        fixture.events.first?(.writerFinished)
        XCTAssertEqual(fixture.stream.stops, 1)
        XCTAssertTrue(fixture.saved.isEmpty)
        XCTAssertTrue(fixture.controller.warning?.fullMessage.contains(url.path) == true)
    }

    func testOutputCheckAcceptsGrowthButNotReplacementEvenWhenBytesMatch() throws {
        let url = try destination()
        let output = try RecordingDestination(url)
        try output.check()
        try Data([0]).write(to: url)
        output.writerStarted()
        try Data([1, 2]).write(to: url)
        try output.validateOutput(url)
        let moved = url.deletingLastPathComponent().appendingPathComponent("moved.mp4")
        try FileManager.default.moveItem(at: url, to: moved)
        try FileManager.default.copyItem(at: moved, to: url)
        output.writerStarted()
        XCTAssertThrowsError(try output.validateOutput(url))
        XCTAssertTrue(output.outputChanged)
        XCTAssertEqual(try Data(contentsOf: moved), try Data(contentsOf: url))
    }

    func testUnidentifiedOutputCannotBeReboundToLateFileOrSymlink() throws {
        let url = try destination()
        let output = try RecordingDestination(url)
        output.writerStarted()
        try Data([0]).write(to: url)
        XCTAssertThrowsError(try output.validateOutput(url))
        let alias = url.deletingLastPathComponent().appendingPathComponent("alias.mp4")
        let linked = try RecordingDestination(alias)
        try FileManager.default.createSymbolicLink(at: alias, withDestinationURL: url)
        linked.writerStarted()
        XCTAssertThrowsError(try linked.validateOutput(alias))
        XCTAssertEqual(try Data(contentsOf: url), Data([0]))
    }

    func testWarningFitsNarrowLibraryWithSelectableLongPath() async throws {
        _ = NSApplication.shared
        let sample = URL(fileURLWithPath: "/Volumes/海岸资料/" + String(repeating: "海边的研究手稿/", count: 10)
                         + "AndThen 2026-12-19 11.45.33 D92A77.mp4")
        let issue = RecordingWarning(title: "视频已保存，未能加入资料库", detail: "资料库暂时不可写。", file: sample)
        XCTAssertTrue(issue.fullMessage.hasSuffix(sample.path))
        for expanded in [false, true] {
            let host = NSHostingController(rootView: RecordingWarningView(issue: issue, dismiss: {}, expanded: expanded))
            let panel = NSPanel(contentRect: .zero, styleMask: [.borderless], backing: .buffered, defer: false)
            panel.isReleasedWhenClosed = false
            defer { panel.close() }
            panel.appearance = NSAppearance(named: expanded ? .darkAqua : .aqua)
            host.sizingOptions = []
            panel.contentViewController = host
            let size = CGSize(width: 348, height: expanded ? 196 : 60)
            panel.setContentSize(size)
            host.view.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(40))
            host.view.layoutSubtreeIfNeeded()
            let fit = host.sizeThatFits(in: size)
            XCTAssertLessThanOrEqual(fit.width, size.width)
            XCTAssertLessThanOrEqual(fit.height, size.height)
            XCTAssertFalse(panel.isVisible)
            try saveSnapshot(host.view, name: expanded ? "recording-warning-detail" : "recording-warning")
        }
    }

    func testDestinationRejectsCollisionDanglingSymlinkAndReplacedDirectory() async throws {
        let root = try destination().deletingLastPathComponent()
        let directory = root.appendingPathComponent("Movies")
        let manager = FileManager.default
        try manager.createDirectory(at: directory, withIntermediateDirectories: false)
        let url = try RecordingLocation.nextFile(in: directory)
        let destination = try RecordingDestination(url)
        try destination.check()
        try Data("existing".utf8).write(to: url)
        XCTAssertThrowsError(try destination.check())
        try manager.removeItem(at: url)
        try manager.createSymbolicLink(at: url, withDestinationURL: root.appendingPathComponent("absent"))
        XCTAssertThrowsError(try destination.check())
        try manager.moveItem(at: directory, to: root.appendingPathComponent("old"))
        try manager.createDirectory(at: directory, withIntermediateDirectories: false)
        XCTAssertThrowsError(try destination.check())
    }
}
