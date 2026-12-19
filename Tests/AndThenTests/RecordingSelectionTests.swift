import ScreenCaptureKit
import SwiftUI
import XCTest

@testable import AndThen

final class RecordingSelectionTests: XCTestCase {
    private let left = CaptureScreen(
        id: 10, frame: CGRect(x: -2160, y: -1680, width: 2160, height: 3840), scale: 1, rotation: 90)
    private let below = CaptureScreen(
        id: 20, frame: CGRect(x: 0, y: -1600, width: 2560, height: 1600), scale: 2)
    private var folder: URL { FileManager.default.temporaryDirectory }

    func testReversedDragToExactEdgesIsValidButActualOvershootIsRejected() throws {
        // At 161 pt the old round trip was 3840.0000000000005, expanded to 3841 by .integral.
        for screen in [left, below] {
            for height in [161, 168, 201, 203, 401] {
                let map = RecordingPreview(frame: screen.frame, available: CGSize(width: 720, height: height))
                let end = CGPoint(x: map.size.width, y: map.size.height)
                let bounds = try XCTUnwrap(map.region(from: end, to: .zero))
                XCTAssertEqual(bounds, screen.frame)
                XCTAssertEqual(map.region(from: .zero, to: end), bounds)
                var plan = RecordingPlan(screen: screen, kind: .region, bounds: bounds)
                try plan.validate(screens: [left, below])
                plan.bounds = try XCTUnwrap(map.region(from: .zero, to: CGPoint(x: end.x, y: end.y + 0.1)))
                XCTAssertThrowsError(try plan.validate(screens: [left, below]))
            }
        }
    }

    func testRotatedPortraitAndRetinaBelowMapOnlyOnce() throws {
        for screen in [left, below] {
            let map = RecordingPreview(frame: screen.frame, available: CGSize(width: 531, height: 205))
            let box = CGRect(x: screen.frame.minX + 35, y: screen.frame.maxY - 237, width: 471, height: 212)
            let local = map.local(box)
            let bounds = map.region(
                from: CGPoint(x: local.maxX, y: local.minY),
                to: CGPoint(x: local.minX, y: local.maxY))
            let plan = RecordingPlan(screen: screen, kind: .region, bounds: try XCTUnwrap(bounds))
            let config = plan.settings()
            XCTAssertEqual(config.sourceRect, CGRect(x: 35, y: 25, width: 471, height: 212))
            XCTAssertEqual(config.width, screen.scale == 2 ? 942 : 470)
            XCTAssertEqual(config.height, screen.scale == 2 ? 424 : 212)
            XCTAssertEqual(config.captureResolution, .best)
            var changed = screen
            changed.rotation += 180
            XCTAssertThrowsError(try plan.validate(screens: [changed]))
            changed = screen
            changed.scale *= 2
            XCTAssertThrowsError(try plan.validate(screens: [changed]))
            changed.scale = .infinity
            let broken = RecordingPlan(screen: changed, kind: .display, bounds: changed.frame)
            XCTAssertThrowsError(try broken.validate(screens: [changed]))
        }
    }

    @MainActor func testWindowSelectionSkipsPinsAndUnverifiedOwnersAndLocksFrameWhenIncludingPins() throws {
        let map = RecordingPreview(frame: left.frame, available: CGSize(width: 612, height: 196))
        let box = CGRect(x: left.frame.minX, y: left.frame.maxY - 500, width: 1600, height: 500)
        let windows = [
            CaptureWindow(id: 1, frame: box, isPin: true),
            CaptureWindow(id: 2, frame: box, isPin: false),
            CaptureWindow(id: 3, frame: box, isPin: false),
            CaptureWindow(id: 4, frame: left.frame, isPin: false),
        ]
        let owners: [CGWindowID: pid_t] = [1: 10, 3: 30, 4: 40]
        let draft = RecordingDraft(folder: folder)
        draft.kind = .window
        draft.window = map.target(at: .zero, windows: windows, owners: owners)
        XCTAssertEqual(draft.window?.id, 3)
        XCTAssertNil(map.target(at: CGPoint(x: -1, y: 0), windows: windows, owners: owners))
        XCTAssertNil(draft.plan(for: left, bounds: box, owners: [:]))
        XCTAssertNil(draft.plan(for: below, bounds: box, owners: owners))
        let fixed = try XCTUnwrap(draft.plan(for: left, bounds: box, owners: owners))
        XCTAssertEqual(fixed.windowOwner, 30)
        XCTAssertEqual(fixed.settings().sourceRect, CGRect(x: 0, y: 0, width: 1600, height: 500))
        draft.include = false
        let following = try XCTUnwrap(draft.plan(for: left, bounds: box, owners: owners))
        XCTAssertEqual(following.settings().sourceRect, .zero)
        let moved: [String: Any] = [
            kCGWindowNumber as String: NSNumber(value: 3),
            kCGWindowOwnerPID as String: NSNumber(value: 30),
            kCGWindowIsOnscreen as String: true,
            kCGWindowBounds as String: CGRect(x: left.frame.minX + 1, y: 0, width: 1600, height: 500)
                .dictionaryRepresentation,
        ]
        XCTAssertThrowsError(try fixed.validateWindow(moved, primaryTop: 2160))
        XCTAssertThrowsError(try following.validateWindow(moved, primaryTop: 2160, beforeStart: true))
        try following.validateWindow(moved, primaryTop: 2160)
        draft.kind = .region
        let region = try XCTUnwrap(draft.plan(for: left, bounds: box, owners: owners))
        XCTAssertNil(region.windowID)
        XCTAssertNil(region.windowOwner)
        XCTAssertEqual(region.settings().sourceRect, fixed.settings().sourceRect)
    }

    @MainActor func testCursorChoiceForEveryTargetAndPendingFolderCheck() async throws {
        let draft = RecordingDraft(folder: folder, screen: left)
        let box = left.frame.insetBy(dx: 40, dy: 40)
        draft.region = box
        draft.window = CaptureWindow(id: 5, frame: box, isPin: false)
        for kind in RecordingKind.allCases {
            draft.kind = kind
            for visible in [true, false] {
                XCTAssertEqual(draft.showsCursor, visible)
                let plan = try XCTUnwrap(draft.plan(for: left, bounds: draft.bounds(on: left), owners: [5: 10]))
                XCTAssertEqual(plan.settings().showsCursor, visible)
                draft.prepare(plan, resolve: { $0 }) { _, _ in XCTFail("Changed cursor choice") }
                let pending = try XCTUnwrap(draft.checking)
                draft.showsCursor.toggle()
                XCTAssertNil(draft.checking)
                draft.prepare(plan, resolve: { $0 }) { _, _ in XCTFail("Stale plan") }
                XCTAssertNil(draft.checking)
                await pending.value
            }
        }
    }

    @MainActor func testDeniedMicrophoneIsNeverOptedInByReturningFromSettings() async throws {
        let draft = RecordingDraft(folder: folder)
        XCTAssertFalse(draft.system)
        XCTAssertFalse(draft.mic)
        draft.system = true
        draft.setMic(true) { false }
        await draft.requesting?.value
        XCTAssertTrue(draft.denied)
        draft.checkMic(status: .authorized)
        XCTAssertFalse(draft.denied)
        XCTAssertFalse(draft.mic)
        XCTAssertTrue(draft.system)
        draft.setMic(true) { true }
        await draft.requesting?.value
        XCTAssertTrue(draft.mic)
        let plan = try XCTUnwrap(draft.plan(for: left, bounds: left.frame, owners: [:]))
        XCTAssertEqual(plan.audio, RecordingAudio(system: true, mic: true))
        draft.prepare(plan, resolve: { $0 }) { _, _ in
            XCTFail("Revoked microphone must require reconfirmation")
        }
        let checking = draft.checking
        draft.checkMic(status: .denied)
        await checking?.value
        XCTAssertTrue(draft.denied)
        XCTAssertFalse(draft.mic)
        XCTAssertTrue(draft.system)
    }

    @MainActor func testLatePermissionAndFolderRepliesCannotReviveCancelledPreview() async throws {
        let draft = RecordingDraft(folder: folder)
        draft.setMic(true) {
            await MainActor.run { draft.cancel() }
            return true
        }
        await draft.requesting?.value
        XCTAssertFalse(draft.mic)
        XCTAssertNil(draft.requesting)
        draft.kind = .region
        draft.region = left.frame.insetBy(dx: 15, dy: 40)
        let plan = try XCTUnwrap(draft.plan(for: left, bounds: draft.region, owners: [:]))
        draft.prepare(
            plan,
            resolve: { url in
                await MainActor.run { draft.cancel() }
                return url
            }
        ) { _, _ in XCTFail("Late URL after cancel") }
        await draft.checking?.value
        XCTAssertNil(draft.checking)
        draft.prepare(plan, resolve: { _ in throw RecordingIssue.folder }) { _, _ in XCTFail("Offline") }
        await draft.checking?.value
        XCTAssertNotNil(draft.folderError)
        draft.destination = folder.appendingPathComponent("本次位置")
        XCTAssertNil(draft.folderError)
        var starts = 0
        for _ in 0..<2 {
            draft.prepare(plan, resolve: { $0.appendingPathComponent("synthetic.mp4") }) { chosen, url in
                starts += 1
                XCTAssertEqual(url.deletingLastPathComponent().path, draft.destination.path)
                XCTAssertEqual(chosen.bounds, draft.region)
            }
        }
        await draft.checking?.value
        XCTAssertEqual(starts, 1)
    }

    @MainActor func testWindowAnimationMovesOutlineAndShadeWithoutMovingRecordingBounds() throws {
        let source = CGRect(x: 10, y: 40, width: 80, height: 100)
        let target = CGRect(x: 90, y: 20, width: 40, height: 160)
        var outline = RecordingHighlight(rect: source)
        let end = RecordingHighlight(rect: target)
        var delta = end.animatableData - outline.animatableData
        delta.scale(by: 0.5)
        outline.animatableData += delta
        XCTAssertEqual(outline.rect, CGRect(x: 50, y: 30, width: 60, height: 130))
        XCTAssertEqual(end.rect, target)
        outline.animatableData += delta
        XCTAssertEqual(outline.rect, target)
    }

    @MainActor func testRegionPreviewAtDefaultSizeWithMixedDisplaysAndSystemAudio() throws {
        _ = NSApplication.shared
        let image = try CaptureBitmap.image(SampleImages.portraitJPEG())
        let screen = CaptureScreen(
            id: 21, frame: CGRect(x: 0, y: 0, width: image.width, height: image.height), scale: 1)
        let desktop = FrozenDesktop(
            displays: [FrozenDisplay(screen: left, image: image), FrozenDisplay(screen: screen, image: image)],
            windows: [])
        let draft = RecordingDraft(folder: folder.appendingPathComponent("AndThen"))
        draft.kind = .region
        draft.region = screen.frame.insetBy(dx: 96, dy: 60)
        draft.system = true
        let chooser = RecordingChooser(
            desktop: desktop, windowOwners: [:], windowNames: [:], cursor: CGPoint(x: 60, y: 80),
            draft: draft, onCancel: { XCTFail() }, onStart: { _, _ in XCTFail() })
        let rect = CGRect(x: 0, y: 0, width: 680, height: 505)
        let panel = NSPanel(contentRect: rect, styleMask: [.borderless], backing: .buffered, defer: false)
        panel.isReleasedWhenClosed = false
        defer { panel.close() }
        let host = NSHostingView(rootView: chooser)
        panel.contentView = host
        host.layoutSubtreeIfNeeded()
        XCTAssertEqual(host.bounds.size, rect.size)
        XCTAssertFalse(panel.isVisible)
        XCTAssertEqual(draft.plan(for: screen, bounds: draft.region, owners: [:])?.bounds, draft.region)
        try saveSnapshot(host, name: "recording-region")
    }

    @MainActor func testMinimumPreviewWithPermissionAndFolderWarnings() async throws {
        _ = NSApplication.shared
        let screen = CaptureScreen(id: 2, frame: CGRect(x: -640, y: -400, width: 640, height: 1100), scale: 1)
        let context = try CaptureBitmap.context(screen.frame.size)
        context.setFillColor(CGColor(red: 0.11, green: 0.33, blue: 0.55, alpha: 1))
        context.fill(CGRect(origin: .zero, size: screen.frame.size))
        let image = try XCTUnwrap(context.makeImage())
        let window = CaptureWindow(id: 3, frame: screen.frame.insetBy(dx: 50, dy: 200), isPin: false)
        let desktop = FrozenDesktop(
            displays: [FrozenDisplay(screen: screen, image: image)], windows: [window], pinsAvailable: false)
        let draft = RecordingDraft(
            folder: folder.appendingPathComponent(String(repeating: "合成目录", count: 18)))
        draft.kind = .window
        draft.window = window
        draft.include = false
        draft.setMic(true) { false }
        await draft.requesting?.value
        let plan = try XCTUnwrap(draft.plan(for: screen, bounds: window.frame, owners: [3: 100]))
        draft.prepare(plan, resolve: { _ in throw RecordingIssue.folder }) { _, _ in XCTFail("Offline") }
        await draft.checking?.value
        let chooser = RecordingChooser(
            desktop: desktop, windowOwners: [3: 100],
            windowNames: [3: String(repeating: "合成窗口", count: 20)], cursor: .zero,
            folder: folder, draft: draft, onCancel: {}, onStart: { _, _ in XCTFail("No capture") })
        let frame = NSRect(x: 0, y: 0, width: 560, height: 410)
        let panel = NSPanel(contentRect: frame, styleMask: [.borderless], backing: .buffered, defer: false)
        panel.isReleasedWhenClosed = false
        defer {
            panel.contentView = nil
            panel.close()
        }
        let host = NSHostingView(rootView: chooser)
        panel.contentView = host
        host.layoutSubtreeIfNeeded()
        XCTAssertEqual(host.bounds.size, frame.size)
        XCTAssertFalse(panel.isVisible)
        try saveSnapshot(host, name: "recording-window-denied-minimum")
    }
}
