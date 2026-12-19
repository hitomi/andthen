import AVFoundation
import SwiftUI
import XCTest

@testable import AndThen
@testable import struct AndThen.LibraryItem

@MainActor private final class RecordingTestBoard: PasteboardAccess {
    let count = 0
    let denied = true
    let sourceMarker: String? = nil
    func read() throws -> PasteContent { throw LibraryMediaError.invalidRecording }
    func write(_ content: PasteContent) throws { throw LibraryMediaError.invalidRecording }
}

final class RecordingLibraryInteractionTests: XCTestCase {
    private let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func setUpWithError() throws {
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws { try FileManager.default.removeItem(at: folder) }

    private func catalog() throws -> (LibraryStore, LibraryItem) {
        let store = try LibraryStore(root: folder.appendingPathComponent("库"))
        let item = try store.save(
            LibraryItem(
                kind: .recording, title: "场景", text: folder.appendingPathComponent("旧.mov").path,
                thumbnail: Data([1, 2]), tags: ["参考"], comment: "保留"))
        return (store, item)
    }

    private func movie() async throws -> URL {
        let url = folder.appendingPathComponent("新.mov")
        let writer = try AVAssetWriter(outputURL: url, fileType: .mov)
        let track = AVAssetWriterInput(
            mediaType: .video,
            outputSettings: [
                AVVideoCodecKey: AVVideoCodecType.jpeg, AVVideoWidthKey: 96, AVVideoHeightKey: 64,
            ])
        let input = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: track)
        writer.add(track)
        guard writer.startWriting() else { throw writer.error ?? RecordingIssue.stream }
        writer.startSession(atSourceTime: .zero)
        var pixel: CVPixelBuffer?
        XCTAssertEqual(CVPixelBufferCreate(nil, 96, 64, kCVPixelFormatType_32BGRA, nil, &pixel), kCVReturnSuccess)
        let frame = try XCTUnwrap(pixel)
        CVPixelBufferLockBaseAddress(frame, [])
        if let address = CVPixelBufferGetBaseAddress(frame) {
            memset(address, 190, CVPixelBufferGetBytesPerRow(frame) * CVPixelBufferGetHeight(frame))
        }
        CVPixelBufferUnlockBaseAddress(frame, [])
        XCTAssertTrue(input.append(frame, withPresentationTime: .zero))
        writer.endSession(atSourceTime: CMTime(value: 1, timescale: 1))
        track.markAsFinished()
        await writer.finishWriting()
        guard writer.status == .completed else { throw writer.error ?? RecordingIssue.stream }
        return url
    }

    func testReplacedMovieRemainsDistinguishableFromUnreadableMovieWhenDecodeFails() async throws {
        let (store, row) = try catalog()
        let url = try await movie()
        let replacement = Data("incomplete".utf8)
        do {
            try await LibraryMedia.relink(row, to: url, store: store) { file in
                do { try replacement.write(to: file, options: .atomic) } catch {
                    XCTFail(error.localizedDescription)
                }
                return await RecordingArtifact.read(file)
            }
            XCTFail("不应关联替换文件")
        } catch LibraryMediaError.recordingChanged {}
        let saved = try XCTUnwrap(store.item(id: row.id))
        XCTAssertEqual(saved.thumbnail, row.thumbnail)
        XCTAssertEqual(saved.text, row.text)
        XCTAssertEqual(try Data(contentsOf: url), replacement)
        do {
            _ = try await LibraryMedia.recording(url)
            XCTFail("损坏视频不能打开")
        } catch LibraryMediaError.invalidRecording {}
    }

    func testRelinkCannotCommitAfterDeadlineWhileWaitingForLibrary() async throws {
        let (store, row) = try catalog()
        let url = try await movie()
        let movie = await RecordingArtifact.read(url)
        let cover = try XCTUnwrap(movie)
        let locked = DispatchSemaphore(value: 0)
        let done = DispatchSemaphore(value: 0)
        DispatchQueue.global().async {
            store.locked {
                locked.signal()
                Thread.sleep(forTimeInterval: 0.35)
            }
            done.signal()
        }
        XCTAssertEqual(locked.wait(timeout: .now() + 1), .success)
        do {
            try await LibraryMedia.relink(row, to: url, store: store, deadline: .milliseconds(75)) { _ in cover }
            XCTFail("超时后不能补写路径")
        } catch LibraryMediaError.reviewTimedOut {}
        XCTAssertEqual(done.wait(timeout: .now() + 1), .success)
        let latest = try XCTUnwrap(store.item(id: row.id))
        XCTAssertEqual(latest.version, row.version)
        XCTAssertEqual(latest.text, row.text)
        XCTAssertEqual(latest.thumbnail, row.thumbnail)
    }

    func testExternalActionsRequireTheCheckedMovieAndTheCurrentLibraryRecord() async throws {
        let (store, original) = try catalog()
        let url = try await movie()
        try await LibraryMedia.relink(original, to: url, store: store)
        let item = try XCTUnwrap(store.item(id: original.id))
        let preview = try await LibraryMedia.recording(url)
        let bytes = try Data(contentsOf: url)
        let open = LibraryMedia.Destination.player(preview.file)
        let reveal = LibraryMedia.Destination.finder(preview.file)
        for action in [open, reveal] {
            let checked = try await LibraryMedia.actionLocation(for: item, destination: action, store: store)
            XCTAssertEqual(checked.path, url.path)
        }
        let other = folder.appendingPathComponent("同内容.mov")
        try bytes.write(to: other)
        let different = try StorageSelection(other, directory: false)
        do {
            _ = try await LibraryMedia.actionLocation(for: item, destination: .player(different), store: store)
            XCTFail("不能使用另一个路径的已核对文件")
        } catch LibraryMediaError.recordingChanged {}
        try bytes.write(to: url, options: .atomic)
        for action in [open, reveal] {
            do {
                _ = try await LibraryMedia.actionLocation(for: item, destination: action, store: store)
                XCTFail("不能沿用替换前的播放器或访达目标")
            } catch LibraryMediaError.recordingChanged {}
        }
        let refreshed = try await LibraryMedia.recording(url)
        try await LibraryMedia.relink(item, to: other, store: store)
        do {
            _ = try await LibraryMedia.actionLocation(
                for: item, destination: .player(refreshed.file), store: store)
            XCTFail("已经重新关联的记录不能打开旧文件")
        } catch LibraryError.conflict {}
        XCTAssertEqual(try Data(contentsOf: url), bytes)
        XCTAssertEqual(try Data(contentsOf: other), bytes)
    }

    func testRevealPermitsDamagedFileButRejectsFolderAndMalformedPaths() async throws {
        let (store, original) = try catalog()
        let url = try LibraryMedia.recordingLocation(original)
        for path in ["", "relative.mov", url.path + "\0tail"] {
            var invalid = original
            invalid.text = path
            XCTAssertThrowsError(try LibraryMedia.recordingLocation(invalid))
        }
        try Data([1, 2, 3]).write(to: url)
        let found = try await LibraryMedia.actionLocation(for: original, destination: .finder(nil), store: store)
        XCTAssertEqual(found.path, url.path)
        try FileManager.default.removeItem(at: url)
        do {
            _ = try await LibraryMedia.actionLocation(for: original, destination: .finder(nil), store: store)
            XCTFail("没有原件")
        } catch LibraryMediaError.missingRecording {}
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: false)
        do {
            _ = try await LibraryMedia.actionLocation(for: original, destination: .finder(nil), store: store)
            XCTFail("同名文件夹不是录屏文件")
        } catch LibraryMediaError.invalidRecording {}
        try store.delete(id: original.id)
        do {
            _ = try await LibraryMedia.actionLocation(for: original, destination: .finder(nil), store: store)
            XCTFail("删除的录屏条目不能继续操作")
        } catch LibraryError.missingRecord {}
    }

    func testBlockedFinalFileCheckReturnsBeforeLateRead() throws {
        let signal = DispatchSemaphore(value: 0)
        defer { signal.signal() }
        let start = ContinuousClock.now
        XCTAssertThrowsError(
            try LibraryMedia.recheckBeforeCommit(until: start.advanced(by: .seconds(6))) {
                _ = signal.wait(timeout: .now() + 3)
            }
        ) { error in
            guard case LibraryMediaError.reviewTimedOut = error else { return XCTFail(error.localizedDescription) }
        }
        XCTAssertLessThan(start.duration(to: .now), .seconds(2))
    }

    func testCancelledOrExpiredFinderCheckCannotReturnAnOpenablePath() async throws {
        let (store, item) = try catalog()
        let url = try LibraryMedia.recordingLocation(item)
        try Data([1, 2, 3]).write(to: url)
        let cancelled = Task {
            withUnsafeCurrentTask { $0?.cancel() }
            return try await LibraryMedia.actionLocation(for: item, destination: .finder(nil), store: store)
        }
        do {
            _ = try await cancelled.value
            XCTFail("离开详情后不能继续打开文件")
        } catch is CancellationError {}
        let claimed = DispatchSemaphore(value: 0)
        let release = DispatchSemaphore(value: 0)
        DispatchQueue.global().async {
            store.locked {
                claimed.signal()
                _ = release.wait(timeout: .now() + 3)
            }
        }
        XCTAssertEqual(claimed.wait(timeout: .now() + 1), .success)
        defer { release.signal() }
        let begin = ContinuousClock.now
        do {
            _ = try await LibraryMedia.actionLocation(
                for: item, destination: .finder(nil), store: store, deadline: .milliseconds(40))
            XCTFail("超时不能继续打开访达")
        } catch LibraryMediaError.reviewTimedOut {}
        XCTAssertLessThan(begin.duration(to: .now), .seconds(1))
    }

    @MainActor func testMissingRecordingRetainsCoverAndRecoveryControlsInNarrowDetail() async throws {
        _ = NSApplication.shared
        let (store, original) = try catalog()
        let url = try await movie()
        try await LibraryMedia.relink(original, to: url, store: store)
        let row = try XCTUnwrap(store.item(id: original.id))
        let backup = folder.appendingPathComponent("已移动.mov")
        try FileManager.default.moveItem(at: url, to: backup)
        let name = "RecordingDetail-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        let workspace = Workspace(
            store: store, prefs: Preferences(defaults),
            board: RecordingTestBoard())
        defer { workspace.shutdown() }
        workspace.library.navigate(.recordings, id: row.id)
        for _ in 0..<120 where workspace.library.loading { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertTrue(LibraryMedia.matches(row, workspace.library.active))
        let panel = NSPanel(
            contentRect: .zero, styleMask: [.nonactivatingPanel, .borderless],
            backing: .buffered, defer: false)
        panel.isReleasedWhenClosed = false
        defer {
            panel.contentViewController = nil
            panel.close()
        }
        let host = NSHostingController(rootView: RecordingDetail(model: workspace.library, item: row))
        host.sizingOptions = []
        panel.contentViewController = host
        let size = CGSize(width: 308, height: 395)
        panel.setContentSize(size)
        for _ in 0..<10 {
            host.view.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(25))
        }
        XCTAssertFalse(panel.isVisible || panel.isKeyWindow)
        try saveSnapshot(host.view, name: "recording-unavailable")
        let fit = host.sizeThatFits(in: size)
        XCTAssertLessThanOrEqual(fit.width, size.width)
        XCTAssertLessThanOrEqual(fit.height, size.height)
        XCTAssertEqual(try store.item(id: row.id)?.thumbnail, row.thumbnail)
        XCTAssertTrue(FileManager.default.fileExists(atPath: backup.path))
    }
}
