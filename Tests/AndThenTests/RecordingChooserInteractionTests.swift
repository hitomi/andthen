import AppKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor final class RecordingChooserInteractionTests: XCTestCase {
    private let screen = CaptureScreen(id: 7, frame: CGRect(x: -360, y: -140, width: 360, height: 640),
        scale: 2, rotation: 90)
    private var folder: URL { FileManager.default.temporaryDirectory }

    func testChangingAndRestoringVisibleOptionsDoesNotReuseADiskCheck() async throws {
        let draft = RecordingDraft(folder: folder, screen: screen)
        draft.kind = .region
        draft.region = screen.frame.insetBy(dx: 30, dy: 40)
        let plan = try XCTUnwrap(draft.plan(for: screen, bounds: draft.region, owners: [:]))
        draft.prepare(plan, resolve: { url in
            await MainActor.run {
                draft.include = false
                draft.include = true
            }
            return url.appendingPathComponent("stale.mp4")
        }) { _, _ in XCTFail("Changed choices require confirmation again") }
        await draft.checking?.value
        XCTAssertNil(draft.checking)
        var submitted = false
        draft.prepare(plan, resolve: { $0.appendingPathComponent("retry.mp4") }) { _, _ in submitted = true }
        await draft.checking?.value
        XCTAssertTrue(submitted)
    }

    private func render(_ draft: RecordingDraft, windows: [CaptureWindow], name: String) async throws {
        _ = NSApplication.shared
        let size = CGSize(width: 720, height: 1280)
        let context = try CaptureBitmap.context(size)
        context.setFillColor(CGColor(srgbRed: 0.1, green: 0.44, blue: 0.52, alpha: 1))
        context.fill(CGRect(origin: .zero, size: size))
        for window in windows.reversed() {
            context.setFillColor(CGColor(srgbRed: 0.3, green: 0.68, blue: 0.71, alpha: 1))
            let box = window.frame.offsetBy(dx: -screen.frame.minX, dy: -screen.frame.minY)
            context.fill(box.applying(CGAffineTransform(scaleX: 2, y: 2)))
        }
        let frame = CGRect(x: 0, y: 0, width: 560, height: 410)
        let panel = NSPanel(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
        panel.isReleasedWhenClosed = false
        defer {
            panel.contentView = nil
            panel.close()
        }
        let display = FrozenDisplay(screen: screen, image: try XCTUnwrap(context.makeImage()))
        let view = RecordingChooser(desktop: FrozenDesktop(displays: [display], windows: windows),
            windowOwners: [11: 70, 12: 70], windowNames: [11: "预览", 12: "预览"],
            cursor: .zero, draft: draft, onCancel: { XCTFail() }, onStart: { _, _ in XCTFail() })
        let host = NSHostingView(rootView: view)
        panel.contentView = host
        for _ in 0..<4 {
            host.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertFalse(panel.isVisible)
        XCTAssertEqual(host.bounds.size, frame.size)
        try saveSnapshot(host, name: "chooser-" + name)
    }

    func testWindowModeWithNoWindowAndCrossScreenTargetAtMinimumSize() async throws {
        let draft = RecordingDraft(folder: folder, screen: screen)
        draft.kind = .window
        try await render(draft, windows: [], name: "empty")
        let cross = CaptureWindow(id: 11, frame: screen.frame.offsetBy(dx: 30, dy: 0), isPin: false)
        draft.window = cross
        try await render(draft, windows: [cross], name: "cross")
        XCTAssertNil(draft.plan(for: screen, bounds: cross.frame, owners: [11: 70]))
        let item = CaptureWindow(id: 12, frame: screen.frame.insetBy(dx: 50, dy: 90), isPin: false)
        draft.window = item
        try await render(draft, windows: [item, cross], name: "selected")
        XCTAssertNotNil(draft.plan(for: screen, bounds: item.frame, owners: [12: 70]))
    }

    func testMenuRejectsOtherScreensPinsUnverifiedAndJointlyCoveredWindows() throws {
        let bounds = screen.frame
        let windows = [
            CaptureWindow(id: 1, frame: bounds, isPin: true),
            CaptureWindow(id: 2, frame: bounds, isPin: false), // Unverified owner
            CaptureWindow(id: 3, frame: bounds.offsetBy(dx: bounds.width, dy: 0), isPin: false),
            CaptureWindow(id: 4, frame: CGRect(x: -360, y: -140, width: 170, height: 320), isPin: false),
            CaptureWindow(id: 5, frame: CGRect(x: -190, y: -140, width: 190, height: 320), isPin: false),
            CaptureWindow(id: 6, frame: CGRect(x: -330, y: -120, width: 280, height: 250), isPin: false),
            CaptureWindow(id: 7, frame: CGRect(x: -330, y: 120, width: 280, height: 190), isPin: false),
            CaptureWindow(id: 8, frame: CGRect(x: -30, y: 330, width: 60, height: 60), isPin: false),
            CaptureWindow(id: 9, frame: CGRect(x: -180, y: 340, width: 15, height: 35), isPin: false),
        ]
        let owners = Dictionary(uniqueKeysWithValues: windows.filter { $0.id != 2 }.map { ($0.id, pid_t(55)) })
        let choices = RecordingPreview.windowChoices(on: bounds, windows: windows, owners: owners)
        XCTAssertEqual(choices.map(\.id), [4, 5, 7])
        let map = RecordingPreview(frame: bounds, available: CGSize(width: 480, height: 220))
        let box = map.local(windows[6].frame)
        let click = try XCTUnwrap(map.target(at: CGPoint(x: box.midX, y: box.minY + 2), windows: windows, owners: owners))
        XCTAssertEqual(click.id, choices.last?.id)
        let draft = RecordingDraft(folder: folder, screen: screen)
        draft.kind = .window
        draft.window = choices.last
        for include in [true, false] {
            draft.include = include
            let plan = try XCTUnwrap(draft.plan(for: screen, bounds: draft.bounds(on: screen), owners: owners))
            XCTAssertEqual(plan.windowID, click.id)
            XCTAssertEqual(plan.windowOwner, 55)
            XCTAssertEqual(plan.bounds, click.frame)
            XCTAssertEqual(plan.settings().sourceRect, include ? plan.sourceRect : .zero)
        }
    }

    func testRealPreflightPassesTheCheckedDirectoryWithoutCreatingVideo() async throws {
        let root = folder.appendingPathComponent(UUID().uuidString, isDirectory: true)
        let manager = FileManager.default
        try manager.createDirectory(at: root, withIntermediateDirectories: false)
        defer { try? manager.removeItem(at: root) }
        let destination = root.appendingPathComponent("本次录屏", isDirectory: true)
        try manager.createDirectory(at: destination, withIntermediateDirectories: false)
        let draft = RecordingDraft(folder: root, screen: screen)
        draft.destination = destination
        let plan = try XCTUnwrap(draft.plan(for: screen, bounds: screen.frame, owners: [:]))
        var result: StorageSelection?
        draft.prepare(plan) { confirmed, file in
            result = confirmed.checkedDirectory
            XCTAssertEqual(file.deletingLastPathComponent().standardizedFileURL, destination.standardizedFileURL)
            XCTAssertFalse(manager.fileExists(atPath: file.path))
        }
        await draft.checking?.value
        let checked = try XCTUnwrap(result)
        XCTAssertEqual(checked.url, destination.standardizedFileURL)
        XCTAssertNoThrow(try checked.check())
        try manager.moveItem(at: destination, to: root.appendingPathComponent("旧位置"))
        try manager.createDirectory(at: destination, withIntermediateDirectories: false)
        XCTAssertThrowsError(try checked.check())
    }
}

extension RecordingChooser {
    init(desktop: FrozenDesktop, windowOwners: [CGWindowID: pid_t], windowNames: [CGWindowID: String],
         cursor: CGPoint, folder: URL? = nil, draft: RecordingDraft? = nil,
         onCancel: @escaping () -> Void, onStart: @escaping (RecordingPlan, URL) -> Void) {
        let index = RecordingPreview.initialDisplay(at: cursor, in: desktop.screens)
        let draft = draft ?? RecordingDraft(folder: folder ?? RecordingLocation.defaultFolder, screen: desktop.screens[index])
        let setup = RecordingSetup(draft: draft, desktop: desktop, owners: windowOwners, initial: index)
        let commands = RecordingCommands(.preview(setup, start: onStart, snapshot: { _ in XCTFail(); return false }))
        self.init(desktop: desktop, setup: setup, windowNames: windowNames, commands: commands, onCancel: onCancel)
    }
}
