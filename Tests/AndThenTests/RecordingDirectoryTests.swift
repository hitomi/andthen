import AppKit
import XCTest

@testable import AndThen

@MainActor private struct NoScreenRecordingFreezer: DesktopFreezing {
    func freeze(pinWindowIDs: [CGWindowID], includingPins: Bool) async throws -> FrozenDesktop {
        XCTFail("Directory selection must not capture the desktop.")
        throw RecordingIssue.target
    }
}

@MainActor final class RecordingDirectoryTests: XCTestCase {
    private let screen = CaptureScreen(id: 1, frame: CGRect(x: -500, y: 0, width: 500, height: 320), scale: 2)

    private func folder() throws -> URL {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
        addTeardownBlock { try? FileManager.default.removeItem(at: root) }
        return root
    }

    private func isolated() throws -> UserDefaults {
        let suite = "AndThen.Recording.Tests." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        addTeardownBlock { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        return defaults
    }

    private func prepare(_ draft: RecordingDraft) async throws -> URL? {
        let plan = try XCTUnwrap(draft.plan(for: screen, bounds: screen.frame, owners: [:]))
        var file: URL?
        draft.prepare(plan) { _, output in file = output }
        await draft.checking?.value
        return file
    }

    func testControllerUsesTrialPreferencesWithoutOverridingOtherLibraries() async throws {
        let defaults = try isolated(), other = try isolated()
        let root = try folder(), custom = try folder(), elsewhere = try folder()
        other.set(elsewhere.path, forKey: RecordingLocation.key)
        let controller = RecordingController(
            freezer: NoScreenRecordingFreezer(), defaults: defaults, defaultFolder: root)
        let settings = RecordingDirectorySettings(defaults: defaults, defaultFolder: root)
        XCTAssertEqual(settings.fullPath, root.path)
        XCTAssertEqual(settings.label, "临时资料库")
        let original = try controller.makeDraft(for: screen)
        settings.choose(custom)
        await settings.checking?.value
        XCTAssertNil(settings.error)
        XCTAssertEqual(settings.fullPath, custom.path)
        XCTAssertEqual(defaults.string(forKey: RecordingLocation.key), custom.path)
        XCTAssertEqual(other.string(forKey: RecordingLocation.key), elsewhere.path)
        XCTAssertEqual(original.destination.path, root.path)

        let new = try controller.makeDraft(for: screen)
        let file = try await prepare(new)
        XCTAssertEqual(file?.deletingLastPathComponent().path, custom.path)
        XCTAssertEqual(file?.pathExtension, "mp4")
        let reopened = RecordingDirectorySettings(defaults: defaults, defaultFolder: root)
        XCTAssertEqual(reopened.fullPath, custom.path)
        new.destination = elsewhere
        let once = try await prepare(new)
        XCTAssertEqual(once?.deletingLastPathComponent().path, elsewhere.path)
        XCTAssertEqual(try controller.makeDraft(for: screen).destination.path, custom.path)
        reopened.reset()
        XCTAssertNil(defaults.object(forKey: RecordingLocation.key))
        XCTAssertEqual(try controller.makeDraft(for: screen).destination.path, root.path)
        for directory in [root, custom, elsewhere] {
            XCTAssertTrue(try FileManager.default.contentsOfDirectory(atPath: directory.path).isEmpty)
        }
    }

    func testOnlyExplicitTrialRestartRetainsSelectedDirectory() async throws {
        let root = try folder().appendingPathComponent("AndThen-Trial-" + UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
        let custom = try folder()
        let defaults = try XCTUnwrap(TrialSettings.open(root: root))
        defer { TrialSettings.finish(root: root, resuming: nil) }
        let settings = RecordingDirectorySettings(defaults: defaults, defaultFolder: root)
        settings.choose(custom)
        await settings.checking?.value
        TrialSettings.finish(root: root, resuming: root)
        let resumed = try XCTUnwrap(TrialSettings.open(root: root))
        XCTAssertEqual(try RecordingLocation(defaults: resumed, defaultFolder: root).folder.path, custom.path)
        TrialSettings.finish(root: root, resuming: nil)
        let fresh = try XCTUnwrap(TrialSettings.open(root: root))
        XCTAssertEqual(try RecordingLocation(defaults: fresh, defaultFolder: root).folder.path, root.path)
    }

    func testUnavailableDestinationNeverRecreatedOrRedirected() async throws {
        let defaults = try isolated()
        let root = try folder(), custom = try folder()
        let controller = RecordingController(
            freezer: NoScreenRecordingFreezer(), defaults: defaults, defaultFolder: root)
        let settings = RecordingDirectorySettings(defaults: defaults, defaultFolder: root)
        let file = root.appendingPathComponent("普通文件")
        try Data([42]).write(to: file)
        settings.choose(custom)
        await settings.checking?.value
        settings.choose(file)
        await settings.checking?.value
        XCTAssertNotNil(settings.error)
        XCTAssertEqual(settings.fullPath, custom.path)
        try FileManager.default.removeItem(at: custom)
        let draft = try controller.makeDraft(for: screen)
        let offline = try await prepare(draft)
        XCTAssertNil(offline)
        XCTAssertNotNil(draft.folderError)
        XCTAssertFalse(FileManager.default.fileExists(atPath: custom.path))
        XCTAssertEqual(defaults.string(forKey: RecordingLocation.key), custom.path)
        draft.destination = root
        let once = try await prepare(draft)
        XCTAssertEqual(once?.deletingLastPathComponent().path, root.path)
        XCTAssertNil(draft.folderError)
        XCTAssertEqual(try Data(contentsOf: file), Data([42]))

        settings.reset()
        try FileManager.default.removeItem(at: root)
        let disconnected = try await prepare(controller.makeDraft(for: screen))
        XCTAssertNil(disconnected)
        XCTAssertFalse(FileManager.default.fileExists(atPath: root.path))
    }

    func testTrialRootReplacedByLinkCannotRedirectOutput() async throws {
        let defaults = try isolated()
        let root = try folder(), replacement = try folder()
        let controller = RecordingController(
            freezer: NoScreenRecordingFreezer(), defaults: defaults, defaultFolder: root)
        let draft = try controller.makeDraft(for: screen)
        let proposed = try RecordingLocation.nextFile(in: root)
        try FileManager.default.removeItem(at: root)
        try FileManager.default.createSymbolicLink(at: root, withDestinationURL: replacement)
        XCTAssertThrowsError(try RecordingDestination(proposed))
        let file = try await prepare(draft)
        XCTAssertNil(file)
        XCTAssertNotNil(draft.folderError)
        XCTAssertTrue(try FileManager.default.contentsOfDirectory(atPath: replacement.path).isEmpty)
    }

    func testCancellationTimeoutAndMalformedPathsCannotChangeDestination() async throws {
        let defaults = try isolated()
        let root = try folder(), custom = try folder()
        let settings = RecordingDirectorySettings(defaults: defaults, defaultFolder: root)
        settings.choose(custom, deadline: .zero)
        await settings.checking?.value
        XCTAssertTrue(settings.error?.contains("超时") == true)
        XCTAssertNil(defaults.object(forKey: RecordingLocation.key))
        settings.choose(custom)
        let pending = settings.checking
        settings.reset()
        await pending?.value
        XCTAssertEqual(settings.fullPath, root.path)
        XCTAssertNil(defaults.object(forKey: RecordingLocation.key))
        for path in ["relative", "https://example.invalid", root.path + "\0other"] {
            defaults.set(path, forKey: RecordingLocation.key)
            XCTAssertThrowsError(try RecordingLocation(defaults: defaults, defaultFolder: root))
        }
        defaults.set(42, forKey: RecordingLocation.key)
        let damaged = RecordingDirectorySettings(defaults: defaults, defaultFolder: root)
        XCTAssertNotNil(damaged.error)
        damaged.reset()
        XCTAssertNil(damaged.error)
        XCTAssertEqual(damaged.fullPath, root.path)
        let foreign = try XCTUnwrap(URL(string: "file://unavailable.invalid" + root.path))
        XCTAssertThrowsError(try RecordingLocation.nextFile(in: foreign))
    }
}
