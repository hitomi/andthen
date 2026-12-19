import XCTest
@testable import AndThen

@MainActor private final class OutputStreamProbe: RecordingStream {
    var startWriter: () throws -> Void = {}
    var stops = 0
    var elapsed: TimeInterval { 1 }
    var needsPinUpdate: Bool { false }
    func start() async throws { try startWriter() }
    func stop() async throws { stops += 1 }
    func snapshot() async throws -> CGImage { throw RecordingIssue.stream }
    func validateTarget() throws {}
    func updatePins() async throws {}
}

/// Alias swaps can leave both the movie inode and the directory reached by stat()
/// unchanged. Only synthetic MP4s in an isolated temporary directory are used.
final class RecordingOutputIdentityTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
    private var folder: URL { root.appendingPathComponent("本次录屏", isDirectory: true) }
    private var moved: URL { root.appendingPathComponent("已移动", isDirectory: true) }
    private let manager = FileManager.default

    override func tearDownWithError() throws {
        if manager.fileExists(atPath: root.path) { try manager.removeItem(at: root) }
    }

    private func movie() async throws -> RecordingDestination {
        try manager.createDirectory(at: folder, withIntermediateDirectories: true)
        let output = try RecordingDestination(RecordingLocation.nextFile(in: folder))
        try output.check()
        try await writeSilentRecording(to: output.file)
        return output
    }

    private func replaceWithLink() throws {
        try manager.moveItem(at: folder, to: moved)
        try manager.createSymbolicLink(at: folder, withDestinationURL: moved)
    }

    @MainActor func testStartWithInvalidDirectoryStopsRatherThanAdvancingClock() async throws {
        let output = try await movie()
        let stream = OutputStreamProbe()
        let domain = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: domain))
        defer { defaults.removePersistentDomain(forName: domain) }
        let controller = RecordingController(freezer: ScreenKitFreezer(), defaults: defaults,
                                              defaultFolder: folder) { _, destination, _, _, _ in
            stream.startWriter = {
                try self.replaceWithLink()
                destination.writerStarted()
            }
            return stream
        }
        let screen = CaptureScreen(id: 3, frame: CGRect(x: 0, y: 0, width: 160, height: 96), scale: 1)
        var clockShown = false
        controller.onStatus = { status in
            if status?.hasPrefix("00:01") == true { clockShown = true }
        }
        controller.begin(RecordingPlan(screen: screen, kind: .display, bounds: screen.frame), url: output.file)
        for _ in 0..<600 where stream.stops == 0 && !clockShown {
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertFalse(clockShown)
        XCTAssertEqual(stream.stops, 1)
        XCTAssertTrue(controller.isSaving)
        controller.stop()
    }

    func testStableIntermediateLinkStillAllowsRegistration() async throws {
        let actual = root.appendingPathComponent("实际位置", isDirectory: true)
        try manager.createDirectory(at: actual, withIntermediateDirectories: true)
        try manager.createSymbolicLink(at: folder, withDestinationURL: actual)
        let direct = folder.appendingPathComponent("影片", isDirectory: true)
        try manager.createDirectory(at: direct, withIntermediateDirectories: false)
        let output = try RecordingDestination(RecordingLocation.nextFile(in: direct))
        try output.check()
        try await writeSilentRecording(to: output.file)
        output.writerStarted()
        let reviewed = await RecordingReviewResult.finalized(output.file) { try output.validateOutput($0) }
        let cover = try XCTUnwrap(reviewed?.thumbnail)
        let catalog = try LibraryStore(root: root.appendingPathComponent("库"))
        try await LibraryMedia.register(output, cover: cover, store: catalog)
        XCTAssertEqual(try catalog.items(kind: .recording).map(\.text), [output.file.path])
    }

    func testStartCannotBindToAliasedDirectoryEvenIfRestoredBeforeReview() async throws {
        let output = try await movie()
        try replaceWithLink()
        output.writerStarted()
        try manager.removeItem(at: folder)
        try manager.moveItem(at: moved, to: folder)
        XCTAssertThrowsError(try output.validateOutput(output.file))
        XCTAssertTrue(output.outputChanged)
    }

    func testReviewDoesNotAcceptSymlinkToOriginalDirectory() async throws {
        let output = try await movie()
        output.writerStarted()
        let bytes = try Data(contentsOf: output.file)
        try replaceWithLink()
        let reviewed = await RecordingReviewResult.finalized(output.file) { try output.validateOutput($0) }
        XCTAssertNil(reviewed)
        XCTAssertTrue(output.outputChanged)
        XCTAssertEqual(try Data(contentsOf: moved.appendingPathComponent(output.file.lastPathComponent)), bytes)
    }

    func testDirectorySwappedAfterReviewCannotRegisterEvenTheSameMovie() async throws {
        let output = try await movie()
        output.writerStarted()
        let reviewed = await RecordingReviewResult.finalized(output.file) { try output.validateOutput($0) }
        let cover = try XCTUnwrap(reviewed?.thumbnail)
        let catalog = try LibraryStore(root: root.appendingPathComponent("库"))
        let bytes = try Data(contentsOf: output.file)
        try replaceWithLink()
        do {
            try await LibraryMedia.register(output, cover: cover, store: catalog)
            XCTFail("目录已改为链接，不应登记该路径")
        } catch LibraryMediaError.recordingChanged {}
        XCTAssertTrue(try catalog.items(kind: .recording).isEmpty)
        XCTAssertEqual(try Data(contentsOf: moved.appendingPathComponent(output.file.lastPathComponent)), bytes)
    }
}
