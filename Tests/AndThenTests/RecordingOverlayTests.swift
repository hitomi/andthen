import AppKit
import ScreenCaptureKit
import SwiftUI
import XCTest
@testable import AndThen

@MainActor final class RecordingOverlayTests: XCTestCase {
    func testBarPrefersBelowAndAvoidsTheCaptureOnPortraitDisplay() {
        let area = CGRect(x: -1080, y: -390, width: 1080, height: 1880)
        let size = CGSize(width: 360, height: 40)
        let center = CGRect(x: -930, y: -20, width: 700, height: 230)
        let low = CGRect(x: -1080, y: -389, width: 500, height: 280)
        let tall = CGRect(x: -440, y: area.minY, width: 440, height: area.height)
        for rect in [center, low, tall, area] {
            let frame = RecordingPlacement.toolbar(size, around: rect, in: area)
            XCTAssertTrue(area.contains(frame))
            if rect != area { XCTAssertFalse(frame.intersects(rect)) }
            if rect == center { XCTAssertLessThan(frame.maxY, rect.minY) }
            if rect == low { XCTAssertGreaterThan(frame.minY, rect.maxY) }
        }
    }

    func testDeniedMicOpensSettingsAndReturningNeverEnablesSound() async {
        let draft = RecordingDraft(folder: FileManager.default.temporaryDirectory)
        draft.system = true
        draft.setMic(true) { false }
        await draft.requesting?.value
        XCTAssertTrue(draft.denied)
        var settingsCount = 0
        draft.toggleInlineMic(openSettings: { settingsCount += 1; return true }, onMessage: { XCTFail($0) })
        XCTAssertEqual(settingsCount, 1)
        XCTAssertNil(draft.requesting)
        XCTAssertFalse(draft.mic)
        draft.checkMic(status: .authorized)
        XCTAssertFalse(draft.denied)
        XCTAssertFalse(draft.mic)
        XCTAssertTrue(draft.system)

        draft.checkMic(status: .denied)
        var message: String?
        draft.toggleInlineMic(openSettings: { false }, onMessage: { message = $0 })
        XCTAssertTrue(draft.denied)
        XCTAssertTrue(message?.contains("麦克风设置") == true)
        XCTAssertNil(draft.requesting)
        draft.checkMic(status: .notDetermined)
        XCTAssertFalse(draft.denied)
        XCTAssertFalse(draft.mic)
    }

    func testWindowModeChangeKeepsControlsInPlaceIncludingNarrowScreens() async throws {
        _ = NSApplication.shared
        for width in [CGFloat(640), 320] {
            let screen = CaptureScreen(id: 10, frame: CGRect(x: -width, y: -180, width: width, height: 1440),
                                       scale: 2, rotation: 90)
            let draft = RecordingDraft(folder: FileManager.default.temporaryDirectory, screen: screen)
            draft.kind = .window
            let rect = screen.frame.insetBy(dx: 8, dy: 40)
            draft.window = CaptureWindow(id: 3, frame: rect, isPin: false, ownerPID: 100)
            let setup = RecordingSetupBar(draft: draft, screen: screen, bounds: rect, ownerPID: 100,
                                          onMessage: { _ in }, onCancel: {}, onStart: { _, _ in XCTFail() })
            let panel = ToolPanel()
            let host = NSHostingView(rootView: setup.fixedSize())
            let initial = host.fittingSize
            panel.contentView = host
            panel.setContentSize(initial)
            defer {
                panel.contentView = nil
                panel.close()
            }
            XCTAssertLessThanOrEqual(initial.width, width)
            XCTAssertLessThanOrEqual(initial.height, width > 320 ? 42 : 78)
            for include in [true, false] {
                draft.include = include
                host.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(150))
                XCTAssertEqual(host.fittingSize, initial)
                XCTAssertEqual(host.bounds.size, initial)
                XCTAssertFalse(panel.isVisible)
                let mode = include ? "fixed" : "follow"
                try saveSnapshot(host, name: "recording-window-\(Int(width))-\(mode)")
            }
        }
    }

    func testOnlyLiveWriterCanBindDelayedFileAndNeverRebindReplacement() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }
        let file = root.appendingPathComponent("delayed.mp4")
        let writer = try RecordingDestination(file)
        writer.observeWriterStart()
        try await Task.sleep(for: .milliseconds(12))
        try Data([1]).write(to: file)
        try await Task.sleep(for: .milliseconds(110))
        writer.endCreationWatch()
        try writer.validateOutput(file)
        try writer.checkBeforeRegistration()
        try Data([2]).write(to: file, options: .atomic)
        XCTAssertThrowsError(try writer.validateOutput(file))

        let other = try RecordingDestination(root.appendingPathComponent("late.mp4"))
        other.observeWriterStart()
        other.endCreationWatch()
        try Data([3]).write(to: other.file)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertThrowsError(try other.validateOutput(other.file))
    }

    private func click(_ window: ToolPanel, at point: CGPoint) throws {
        for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
            let event = try XCTUnwrap(NSEvent.mouseEvent(with: type, location: point, modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
                context: nil, eventNumber: 1, clickCount: 1, pressure: 1))
            window.sendEvent(event)
        }
    }

    private func snapshot(_ panel: ToolPanel, _ name: String) async throws {
        guard let folder = ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"] else { return }
        let windows = try await SCShareableContent.currentProcess.windows
        let window = try XCTUnwrap(windows.first { Int($0.windowID) == panel.windowNumber })
        let config = SCStreamConfiguration()
        config.width = Int(panel.frame.width * panel.backingScaleFactor)
        config.height = Int(panel.frame.height * panel.backingScaleFactor)
        config.ignoreShadowsSingleWindow = true
        config.showsCursor = false
        config.shouldBeOpaque = false
        let image = try await SCScreenshotManager.captureImage(
            contentFilter: SCContentFilter(desktopIndependentWindow: window), configuration: config)
        try CaptureBitmap.png(image).write(to: URL(fileURLWithPath: folder).appendingPathComponent(name + ".png"))
    }

    // Real ScreenCaptureKit, restricted to one synthetic window in this process.
    func testSilentWindowRecordingFromSelectionReachesLibrary() async throws {
        guard ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" else { return }
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = try LibraryStore(root: root)
        let id = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: id))
        defer { defaults.removePersistentDomain(forName: id) }
        var controlID: CGWindowID?
        let recorder = RecordingController(freezer: ScreenKitFreezer(), defaults: defaults, defaultFolder: root) {
            target, destination, control, pins, receive in
            controlID = control
            XCTAssertFalse(target.settings().showsCursor)
            guard !target.includePins, target.kind == .window, target.windowOwner == getpid(),
                  target.audio == RecordingAudio() else { throw RecordingIssue.privacy }
            return try await ScreenRecordingStream(target, destination, control, pins, receive)
        }
        let panel = NSWindow(contentRect: CGRect(x: 0, y: 0, width: 566, height: 308),
                             styleMask: .borderless, backing: .buffered, defer: false)
        panel.isReleasedWhenClosed = false
        panel.ignoresMouseEvents = true
        panel.center()
        let label = NSTextField(labelWithString: "AndThen")
        label.frame = CGRect(x: 64, y: 122, width: 380, height: 52)
        label.font = .systemFont(ofSize: 22)
        panel.contentView?.addSubview(label)
        panel.orderFrontRegardless()
        defer { recorder.stop(); panel.close() }
        try await Task.sleep(for: .milliseconds(200))
        let screen = try XCTUnwrap(CaptureScreen.current.first { $0.frame.contains(panel.frame) })
        let window = CaptureWindow(id: CGWindowID(panel.windowNumber), frame: panel.frame, isPin: false, ownerPID: getpid())
        let bitmap = try XCTUnwrap(CaptureBitmap.context(panel.frame.size).makeImage())
        let scene = FrozenDesktop(displays: [FrozenDisplay(screen: screen, image: bitmap)], windows: [window])
        var statuses = [String]()
        var messages = [String]()
        recorder.onMessage = { messages.append($0) }
        recorder.onStatus = { if let status = $0 { statuses.append(status) } }
        recorder.onFinish = { output, cover, duration in
            XCTAssertGreaterThan(duration, 0)
            try await LibraryMedia.register(output, cover: cover, store: store)
        }
        var accepted = false
        try recorder.chooseFromCapture(scene, region: panel.frame, window: window) { accepted = $0 }
        try await Task.sleep(for: .milliseconds(230))
        let setup = try XCTUnwrap(NSApp.keyWindow as? ToolPanel)
        try await snapshot(setup, "recording-inline")
        // Turn off pins so the stream can only ever see this process's test window.
        let width = setup.frame.width
        try click(setup, at: CGPoint(x: width - 186, y: 20))
        try click(setup, at: CGPoint(x: width - 153, y: 20))
        try await Task.sleep(for: .milliseconds(110))
        try await snapshot(setup, "recording-inline-follow")
        try click(setup, at: CGPoint(x: width - 46, y: 20))
        for _ in 0..<100 where !accepted { try await Task.sleep(for: .milliseconds(25)) }
        XCTAssertTrue(accepted)
        for i in 0..<22 where recorder.isActive {
            label.stringValue = "AndThen · 录屏测试  \(i)"
            try await Task.sleep(for: .milliseconds(100))
        }
        XCTAssertTrue(statuses.contains { $0.hasPrefix("00:") }, messages.joined())
        let number = Int(try XCTUnwrap(controlID))
        let active = try XCTUnwrap(NSApp.window(withWindowNumber: number) as? ToolPanel)
        XCTAssertTrue(active.isVisible)
        XCTAssertFalse(active.canBecomeKey)
        try await snapshot(active, "recording-stop")
        try click(active, at: CGPoint(x: active.frame.width - 37, y: 20))
        XCTAssertTrue(recorder.isSaving || !recorder.isActive)
        for _ in 0..<150 where recorder.isActive { try await Task.sleep(for: .milliseconds(100)) }
        XCTAssertFalse(recorder.isActive)
        XCTAssertNil(recorder.warning)
        let item = try XCTUnwrap(store.items(kind: .recording).first, messages.joined())
        XCTAssertNotNil(item.thumbnail)
        let movie = try await LibraryMedia.recording(item, store: store)
        XCTAssertGreaterThan(movie.duration, 0)
    }
}
