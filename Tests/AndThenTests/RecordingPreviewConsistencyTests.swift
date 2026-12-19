import ScreenCaptureKit
import SwiftUI
import XCTest

@testable import AndThen

final class RecordingPreviewConsistencyTests: XCTestCase {
    private let portrait = CaptureScreen(
        id: 10, frame: CGRect(x: -2160, y: -1680, width: 2160, height: 3840),
        scale: 1, rotation: 90)
    private let lower = CaptureScreen(
        id: 20, frame: CGRect(x: 0, y: -1600, width: 2560, height: 1600), scale: 2)
    private var folder: URL { FileManager.default.temporaryDirectory }

    func testSharedEdgeSelectsExactlyOneWindowOnSmallPortraitPreview() throws {
        let map = RecordingPreview(frame: portrait.frame, available: CGSize(width: 522, height: 125))
        let a = CaptureWindow(id: 41, frame: CGRect(x: -2143, y: 0, width: 751, height: 2160), isPin: false)
        let b = CaptureWindow(id: 42, frame: CGRect(x: -1392, y: 0, width: 1200, height: 2160), isPin: false)
        // The common edge is exactly 25 preview points from the left, but
        // separately scaling the first origin and width gives 25.000000000000004.
        let point = CGPoint(x: 25, y: 18)
        let owners: [CGWindowID: pid_t] = [41: 120, 42: 130]
        XCTAssertEqual(map.local(b.frame).minX, point.x)
        XCTAssertEqual(map.target(at: point, windows: [a, b], owners: owners)?.id, b.id)
        XCTAssertEqual(map.target(at: point, windows: [b, a], owners: owners)?.id, b.id)
        XCTAssertEqual(map.target(at: CGPoint(x: 24.99, y: 18), windows: [a, b], owners: owners)?.id, a.id)
    }

    @MainActor func testPreflightRejectsStaleRegionAudioAndPinPolicyBeforeAndAfterLookup() async throws {
        let draft = RecordingDraft(folder: folder)
        draft.kind = .region
        let region = lower.frame.insetBy(dx: 120, dy: 128)
        draft.region = region
        let original = try XCTUnwrap(draft.plan(for: lower, bounds: region, owners: [:]))
        draft.include = false
        draft.prepare(original, resolve: { $0 }) { _, _ in XCTFail("Stale pin policy") }
        await draft.checking?.value
        draft.include = true
        draft.system = true
        draft.prepare(original, resolve: { $0 }) { _, _ in XCTFail("Stale audio") }
        await draft.checking?.value
        draft.system = false
        draft.prepare(
            original,
            resolve: { url in
                await MainActor.run { draft.region = region.offsetBy(dx: 1, dy: 1) }
                return url
            }
        ) { _, _ in XCTFail("Selection moved during disk check") }
        await draft.checking?.value
        XCTAssertNil(draft.checking)
        let current = try XCTUnwrap(draft.plan(for: lower, bounds: draft.region, owners: [:]))
        draft.prepare(
            current,
            resolve: { url in
                await MainActor.run { draft.destination = url.appendingPathComponent("本次录屏") }
                return url
            }
        ) { _, _ in XCTFail("Destination changed") }
        await draft.checking?.value
        XCTAssertNil(draft.checking)
    }

    func testCodecCeilingRetainsLastEvenPixelPairForLargeDisplays() {
        func plan(_ width: Int) -> RecordingPlan {
            let frame = CGRect(x: -width, y: -200, width: width, height: 1400)
            return RecordingPlan(
                screen: CaptureScreen(id: 1, frame: frame, scale: 1), kind: .display, bounds: frame)
        }
        let cap = plan(16_384).outputPixels.width
        let source = plan(cap == 7680 ? 8538 : 4430)
        XCTAssertEqual(source.outputPixels.width, cap)
        XCTAssertEqual(source.settings().width, cap)
    }
}

extension RecordingPreviewConsistencyTests {
    @MainActor func testDisplayChangeClearsBothSelectionsAndRejectsOldPreflight() async throws {
        let cursor = CGPoint(x: -15, y: portrait.frame.maxY)
        XCTAssertEqual(RecordingPreview.initialDisplay(at: cursor, in: [lower, portrait]), 1)
        XCTAssertEqual(RecordingPreview.initialDisplay(at: lower.frame.origin, in: [lower, portrait]), 0)
        let draft = RecordingDraft(folder: folder, screen: portrait)
        draft.include = false
        draft.system = true
        draft.region = portrait.frame.insetBy(dx: 10, dy: 20)
        draft.window = CaptureWindow(id: 99, frame: portrait.frame, isPin: false)
        let old = try XCTUnwrap(draft.plan(for: portrait, bounds: draft.bounds(on: portrait), owners: [:]))
        draft.prepare(
            old,
            resolve: { url in
                await MainActor.run { draft.selectDisplay(self.lower) }
                return url
            }
        ) { _, _ in XCTFail("Must confirm the replacement display") }
        await draft.checking?.value
        XCTAssertNil(draft.window)
        XCTAssertNil(draft.region)
        XCTAssertFalse(draft.include)
        XCTAssertTrue(draft.system)
        XCTAssertNil(draft.plan(for: portrait, bounds: portrait.frame, owners: [:]))
        let current = try XCTUnwrap(draft.plan(for: lower, bounds: draft.bounds(on: lower), owners: [:]))
        XCTAssertEqual(current.screen, lower)
        XCTAssertEqual(current.bounds, lower.frame)
        XCTAssertEqual(current.settings().sourceRect, .zero)
        draft.kind = .region
        XCTAssertNil(draft.bounds(on: lower))
        draft.kind = .window
        XCTAssertNil(draft.bounds(on: lower))
    }

    @MainActor func testSameFrameWindowReplacementCannotBorrowAnEarlierConfirmation() async throws {
        let box = portrait.frame.insetBy(dx: 200, dy: 280)
        let draft = RecordingDraft(folder: folder, screen: portrait)
        draft.kind = .window
        draft.window = CaptureWindow(id: 61, frame: box, isPin: false)
        let target = try XCTUnwrap(
            draft.plan(for: portrait, bounds: draft.bounds(on: portrait), owners: [61: 11]))
        draft.prepare(
            target,
            resolve: { url in
                await MainActor.run { draft.window = CaptureWindow(id: 62, frame: box, isPin: false) }
                return url
            }
        ) { _, _ in XCTFail("Same frame is not the same window") }
        await draft.checking?.value
        XCTAssertNil(draft.checking)
        let fixed = try XCTUnwrap(draft.plan(for: portrait, bounds: box, owners: [62: 12]))
        XCTAssertEqual(fixed.windowID, 62)
        XCTAssertEqual(
            fixed.settings().sourceRect, CGRect(x: 200, y: 280, width: box.width, height: box.height))
        draft.include = false
        let following = try XCTUnwrap(draft.plan(for: portrait, bounds: box, owners: [62: 12]))
        XCTAssertEqual(following.settings().sourceRect, .zero)
        XCTAssertEqual(fixed.bounds, following.bounds)
    }

    @MainActor func testPortraitMinimumPreviewPinPixelsAgreeWithSubmittedConfiguration() async throws {
        _ = NSApplication.shared
        let target = CaptureScreen(
            id: 31, frame: CGRect(x: -360, y: -200, width: 360, height: 640),
            scale: 2, rotation: 270)
        let pixels = CGSize(width: 720, height: 1280)
        let buffer = try CaptureBitmap.context(pixels)
        buffer.setFillColor(CGColor(red: 0.06, green: 0.30, blue: 0.57, alpha: 1))
        buffer.fill(CGRect(origin: .zero, size: pixels))
        let base = try XCTUnwrap(buffer.makeImage())
        buffer.setFillColor(CGColor(red: 1, green: 0.86, blue: 0, alpha: 1))
        buffer.fill(CGRect(x: 160, y: 410, width: 400, height: 440))
        let pinned = try XCTUnwrap(buffer.makeImage())
        let alternate = CaptureScreen(id: 30, frame: CGRect(x: 0, y: 0, width: 1280, height: 720), scale: 1)
        let desktop = FrozenDesktop(
            displays: [
                FrozenDisplay(screen: alternate, image: base),
                FrozenDisplay(screen: target, image: base, withPins: pinned),
            ], windows: [])
        let draft = RecordingDraft(
            folder: folder.appendingPathComponent(String(repeating: "测试目录", count: 24)))
        draft.kind = .region
        draft.system = true
        let box = CGRect(x: -303, y: -105, width: 254, height: 436)
        draft.region = box
        let chooser = RecordingChooser(
            desktop: desktop, windowOwners: [:], windowNames: [:],
            cursor: CGPoint(x: -5, y: target.frame.maxY), draft: draft, onCancel: {},
            onStart: { _, _ in XCTFail("No real stream") })
        let rect = CGRect(x: 0, y: 0, width: 560, height: 410)
        let panel = NSPanel(contentRect: rect, styleMask: [.borderless], backing: .buffered, defer: false)
        panel.isReleasedWhenClosed = false
        defer {
            panel.contentView = nil
            panel.close()
        }
        let host = NSHostingView(rootView: chooser)
        panel.contentView = host
        for include in [true, false] {
            draft.include = include
            try await Task.sleep(for: .milliseconds(60))
            host.layoutSubtreeIfNeeded()
            XCTAssertEqual(host.bounds, rect)
            XCTAssertFalse(panel.isVisible)
            try saveSnapshot(host, name: include ? "recording-pins-on" : "recording-pins-off")
            let rep = try XCTUnwrap(host.bitmapImageRepForCachingDisplay(in: host.bounds))
            host.cacheDisplay(in: host.bounds, to: rep)
            let point = try XCTUnwrap(
                rep.colorAt(x: rep.pixelsWide / 2, y: rep.pixelsHigh * 175 / 410)?.usingColorSpace(.sRGB))
            XCTAssertEqual(point.redComponent > 0.85, include)
            XCTAssertEqual(point.blueComponent > 0.4, !include)
            let plan = try XCTUnwrap(draft.plan(for: target, bounds: draft.bounds(on: target), owners: [:]))
            var starts = 0
            draft.prepare(plan, resolve: { $0.appendingPathComponent("合成测试.mp4") }) { confirmed, _ in
                starts += 1
                XCTAssertEqual(confirmed.includePins, include)
                XCTAssertEqual(confirmed.screen, target)
                let settings = confirmed.settings()
                XCTAssertEqual(settings.sourceRect, CGRect(x: 57, y: 109, width: 254, height: 436))
                XCTAssertEqual(settings.width, 508)
                XCTAssertEqual(settings.height, 872)
                XCTAssertTrue(settings.capturesAudio)
                XCTAssertFalse(settings.captureMicrophone)
            }
            await draft.checking?.value
            XCTAssertEqual(starts, 1)
        }
    }
}
