import AppKit
import QuartzCore
import XCTest

@testable import AndThen

@MainActor final class CaptureSnapGestureTests: XCTestCase {
    private let left = CaptureScreen(
        id: 7, frame: CGRect(x: -160, y: -40, width: 160, height: 240), scale: 1, rotation: 90)
    private let right = CaptureScreen(id: 2, frame: CGRect(x: 0, y: 0, width: 240, height: 160), scale: 2)
    private let window = CGRect(x: -85, y: 8, width: 210, height: 104)

    private func withWindow(at point: CGPoint, test: (CaptureController) throws -> Void) throws {
        let domain = "capture-snap-gesture-\(UUID())"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: domain))
        defer { defaults.removePersistentDomain(forName: domain) }
        let owner = CaptureController(defaults: defaults)
        defer { owner.cancel() }
        let displays = try [left, right].map { screen in
            let size = screen.frame.size.applying(CGAffineTransform(scaleX: screen.scale, y: screen.scale))
            let context = try CaptureBitmap.context(size)
            context.setFillColor(CGColor(gray: screen == left ? 0 : 1, alpha: 1))
            context.fill(CGRect(origin: .zero, size: size))
            return FrozenDisplay(screen: screen, image: try XCTUnwrap(context.makeImage()))
        }
        let scene = FrozenDesktop(displays: displays, windows: [CaptureWindow(id: 1, frame: window, isPin: false)])
        try owner.prepareSelection(scene, repeatLast: false, pointer: point, includingPins: true)
        XCTAssertEqual(owner.hovered, window)
        owner.begin(at: point)
        try test(owner)
    }

    func testSmallRetinaDragDoesNotAcceptTheEntireWindowOnCoalescedRelease() throws {
        try withWindow(at: CGPoint(x: 44, y: 30)) { owner in
            owner.end(at: CGPoint(x: 46, y: 32))
            XCTAssertEqual(owner.selection, CGRect(x: 44, y: 30, width: 2, height: 2))
            XCTAssertEqual(owner.canvas?.base.captureSize, CGSize(width: 4, height: 4))
        }
    }

    func testShrinkingDragAcrossSeamRetainsPreviewAndSharedPixelGrid() throws {
        try withWindow(at: CGPoint(x: 1, y: 80)) { owner in
            owner.drag(to: CGPoint(x: -72, y: 30))
            let end = CGPoint(x: -1, y: 78)
            owner.drag(to: end)
            let preview = try XCTUnwrap(owner.preview)
            XCTAssertEqual(preview, CGRect(x: -1, y: 78, width: 2, height: 2))
            // Interrupt a pending window transition on both detached layers.
            CATransaction.begin()
            defer { CATransaction.commit() }
            let now = CACurrentMediaTime()
            for screen in [left, right] {
                let snap = CaptureSnapOverlay(screen: screen)
                snap.show(left.frame, pixels: left.frame.size, at: now, animated: false)
                snap.show(window, pixels: owner.outputSize(window), at: now, animated: true)
                XCTAssertNotNil(snap.outline.animation(forKey: "path"))
                snap.show(preview, pixels: owner.outputSize(preview), at: now, animated: false)
                XCTAssertNil(snap.outline.animationKeys())
                XCTAssertNil(snap.shade.animationKeys())
                XCTAssertEqual(snap.dimensions.string as? String, "4 × 4 px")
                XCTAssertFalse(snap.dimensions.isHidden)
                let local = try XCTUnwrap(snap.outline.path).boundingBoxOfPath
                XCTAssertEqual(local.offsetBy(dx: screen.frame.minX, dy: screen.frame.minY), preview)
            }
            owner.end(at: end)
            XCTAssertEqual(owner.selection, preview)
            let result = try XCTUnwrap(owner.canvas?.base)
            XCTAssertEqual(result.captureSize, owner.outputSize(preview))
            XCTAssertEqual(CaptureBitmap.pixel(result, x: 1, yFromTop: 1)?.hex, "#000000")
            XCTAssertEqual(CaptureBitmap.pixel(result, x: 2, yFromTop: 1)?.hex, "#FFFFFF")
        }
    }

    func testDisplayRemovalDuringResizeIgnoresLateMouseUpFromOldLayout() throws {
        try withWindow(at: CGPoint(x: -60, y: 30)) { owner in
            owner.end(at: CGPoint(x: 0, y: 62))
            let editor = try XCTUnwrap(owner.canvas)
            let accepted = editor.base
            let pending = CGPoint(x: 90, y: 46)
            owner.begin(at: CGPoint(x: 0, y: 46))
            owner.drag(to: pending)
            XCTAssertNotNil(owner.preview)
            owner.prepareEditor(editor, on: left)
            let framed = try XCTUnwrap(owner.selection)
            owner.end(at: pending)
            XCTAssertTrue(owner.historical)
            XCTAssertNil(owner.preview)
            XCTAssertEqual(owner.activeScreen, left)
            XCTAssertEqual(owner.selection, framed)
            XCTAssertTrue(owner.canvas?.base === accepted)
        }
    }

    func testReleaseAtSharedEdgeKeepsToolbarOnReleaseDisplayAndPixelsOnSourceDisplay() throws {
        try withWindow(at: CGPoint(x: -60, y: 30)) { owner in
            owner.end(at: CGPoint(x: 0, y: 62))
            XCTAssertEqual(owner.canvas?.base.captureSize, CGSize(width: 60, height: 32))
            XCTAssertEqual(owner.activeScreen, right)
            owner.togglePins()
            XCTAssertEqual(owner.activeScreen, right)
        }
    }

    func testHalfPointClickJitterStillSnapsToWindow() throws {
        try withWindow(at: CGPoint(x: 45, y: 22)) { owner in
            owner.end(at: CGPoint(x: 45.5, y: 21.5))
            XCTAssertEqual(owner.selection, window)
        }
    }
}
