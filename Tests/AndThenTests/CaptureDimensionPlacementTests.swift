import AppKit
import QuartzCore
import XCTest

@testable import AndThen

@MainActor final class CaptureDimensionPlacementTests: XCTestCase {
    private let portrait = CaptureScreen(
        id: 7, frame: CGRect(x: -360, y: -160, width: 360, height: 540), scale: 2, rotation: 90)

    func testTopAndTallWindowsLeaveReadablePixelsWhenThereIsRoomBesideThem() {
        let overlay = CaptureSnapOverlay(screen: portrait)
        for local in [
            CGRect(x: 86, y: 478, width: 120, height: 62),
            CGRect(x: 0, y: 0, width: 96, height: 540),
            CGRect(x: 236, y: 0, width: 122, height: 540),
        ] {
            let window = local.offsetBy(dx: portrait.frame.minX, dy: portrait.frame.minY)
            overlay.show(window, pixels: .init(width: 244, height: 1080), at: 0, animated: false)
            XCTAssertFalse(overlay.dimensions.isHidden)
            XCTAssertTrue(overlay.layer.bounds.contains(overlay.dimensions.frame))
            XCTAssertFalse(overlay.dimensions.frame.intersects(local), "\(overlay.dimensions.frame) covers \(local)")
        }
    }

    func testInterruptedSnapKeepsOneStationaryLabelAfterAcceptingAcrossTheSeam() {
        let right = CaptureScreen(id: 2, frame: CGRect(x: 0, y: 0, width: 720, height: 380), scale: 1)
        let first = CGRect(x: -110, y: 102, width: 300, height: 80)
        let next = CGRect(x: -75, y: 180, width: 260, height: 160)
        let size = CGSize(width: 520, height: 320)
        for screen in [portrait, right] {
            let snap = CaptureSnapOverlay(screen: screen)
            let now = CACurrentMediaTime()
            snap.show(first, pixels: first.size, at: now, animated: false)
            snap.show(next, pixels: size, at: now, animated: true)
            XCTAssertNotNil(snap.dimensions.animation(forKey: "position"))
            let target = snap.dimensions.frame
            snap.show(next, pixels: size, at: now, animated: false, dimensionsOnly: true)
            XCTAssertEqual(snap.dimensions.frame, target)
            XCTAssertEqual(snap.dimensions.string as? String, "520 × 320 px")
            XCTAssertFalse(snap.dimensions.isHidden)
            XCTAssertNil(snap.shade.path)
            XCTAssertNil(snap.outline.path)
            for part in [snap.layer, snap.shade, snap.outline, snap.dimensions] { XCTAssertNil(part.animationKeys()) }
            snap.show(right.frame, pixels: right.frame.size, at: now, animated: false, dimensionsOnly: true)
            XCTAssertEqual(snap.dimensions.isHidden, screen == portrait)
        }
    }

    func testToolbarCanTakeTheEntireStripBelowATopEdgeCrop() {
        let snap = CaptureSnapOverlay(screen: portrait)
        let crop = CGRect(x: -360, y: 282, width: 360, height: 98)
        let controls = CGRect(x: -360, y: 200, width: 360, height: 75)
        for selected in [false, true] {
            snap.show(crop, pixels: CGSize(width: 720, height: 196), at: 0, animated: false,
                      avoiding: controls, dimensionsOnly: selected)
            let global = snap.dimensions.frame.offsetBy(dx: portrait.frame.minX, dy: portrait.frame.minY)
            XCTAssertFalse(snap.dimensions.isHidden)
            XCTAssertTrue(portrait.frame.contains(global))
            XCTAssertLessThanOrEqual(global.maxY, controls.minY)
        }
    }

    func testFullScreenSelectionKeepsLabelAwayFromToolbarAndOutOfExport() throws {
        let display = CaptureScreen(id: 3, frame: CGRect(x: 0, y: -186, width: 400, height: 186), scale: 1)
        let domain = "capture-badge-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: domain))
        defer { defaults.removePersistentDomain(forName: domain) }
        let controller = CaptureController(defaults: defaults)
        defer { controller.cancel() }
        let context = try CaptureBitmap.context(display.frame.size)
        context.setFillColor(CaptureColor(red: 0.21, green: 0.54, blue: 0.60).color)
        context.fill(CGRect(origin: .zero, size: display.frame.size))
        let frozen = FrozenDisplay(screen: display, image: try XCTUnwrap(context.makeImage()))
        let scene = FrozenDesktop(displays: [frozen], windows: [.init(id: 1, frame: display.frame, isPin: false)])
        let point = CGPoint(x: 100, y: -40)
        try controller.prepareSelection(scene, repeatLast: false, pointer: point, includingPins: false)
        controller.begin(at: point)
        controller.end(at: point)
        XCTAssertEqual(controller.selection, display.frame)
        let view = CaptureBackdrop(display: frozen, controller: controller)
        let snap = view.snap
        let controls = CGRect(x: 0, y: -65, width: 400, height: 65)
        snap.show(controller.selection, pixels: controller.outputSize(display.frame), at: 0, animated: false,
                  avoiding: controls, dimensionsOnly: true)
        XCTAssertFalse(snap.dimensions.isHidden)
        XCTAssertFalse(frozen.localRect(controls).intersects(snap.dimensions.frame))
        let exported = try XCTUnwrap(controller.canvas?.base)
        let x = Int(snap.dimensions.frame.midX)
        let y = exported.height - Int(snap.dimensions.frame.midY)
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(cgContext: context, flipped: false)
        view.draw(view.bounds)
        NSGraphicsContext.restoreGraphicsState()
        let backing = try XCTUnwrap(context.makeImage())
        XCTAssertEqual(CaptureBitmap.pixel(backing, x: x, yFromTop: y), CaptureBitmap.pixel(exported, x: x, yFromTop: y))
        snap.dimensions.displayIfNeeded()
        snap.layer.render(in: context)
        let visible = try XCTUnwrap(context.makeImage())
        XCTAssertNotEqual(CaptureBitmap.pixel(visible, x: x, yFromTop: y), CaptureBitmap.pixel(exported, x: x, yFromTop: y))
        if let dir = ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"] {
            try CaptureBitmap.png(visible).write(to: URL(fileURLWithPath: dir).appendingPathComponent("capture-label.png"))
        }
    }
}
