import AppKit
import QuartzCore
import XCTest

@testable import AndThen

@MainActor final class CaptureSnapEdgeTests: XCTestCase {
    private let left = CaptureScreen(
        id: 7, frame: CGRect(x: -420, y: -110, width: 420, height: 760), scale: 1, rotation: 90)
    private let primary = CaptureScreen(id: 2, frame: CGRect(x: 0, y: 0, width: 640, height: 420), scale: 2)
    private let original = CGRect(x: -360, y: 110, width: 310, height: 180)
    private let spanning = CGRect(x: -140, y: 60, width: 520, height: 260)

    func testEnteringAndLeavingDisplayAnimateTheSameGlobalBorderAndShade() throws {
        // These offscreen layers have no render server. Inspect the model
        // animations before Core Animation discards the detached transaction.
        CATransaction.begin()
        defer { CATransaction.commit() }
        let time = CACurrentMediaTime()
        let a = CaptureSnapOverlay(screen: left)
        let b = CaptureSnapOverlay(screen: primary)
        for snap in [a, b] {
            snap.show(original, pixels: original.size, at: time, animated: false)
        }
        for (start, end) in [(original, spanning), (spanning, original)] {
            let tick = CACurrentMediaTime()
            for (screen, snap) in [(left, a), (primary, b)] {
                snap.show(end, pixels: end.size, at: tick, animated: true)
                let path = try XCTUnwrap(snap.outline.animation(forKey: "path") as? CABasicAnimation)
                let shade = try XCTUnwrap(snap.shade.animation(forKey: "path") as? CABasicAnimation)
                XCTAssertEqual(path.beginTime, shade.beginTime)
                XCTAssertEqual(path.duration, shade.duration)
                for (value, rect) in [(path.fromValue, start), (path.toValue, end)] {
                    let box = (try XCTUnwrap(value) as! CGPath).boundingBoxOfPath
                    XCTAssertEqual(box.offsetBy(dx: screen.frame.minX, dy: screen.frame.minY), rect)
                }
            }
        }
        XCTAssertNil(b.outline.path)
        XCTAssertTrue(b.dimensions.isHidden)
        b.show(spanning, pixels: spanning.size, at: time, animated: false)
        for part in [b.layer, b.shade, b.outline, b.dimensions] { XCTAssertNil(part.animationKeys()) }
        XCTAssertTrue(primary.frame.contains(b.dimensions.frame))
    }

    func testDuringRetargetingAChangedLabelWidthCannotPushTextPastTheRightEdge() throws {
        CATransaction.begin()
        defer { CATransaction.commit() }
        let snap = CaptureSnapOverlay(screen: primary)
        snap.show(CGRect(x: 603, y: 10, width: 18, height: 23), pixels: CGSize(width: 36, height: 46),
                  at: CACurrentMediaTime(), animated: false)
        snap.show(spanning, pixels: CGSize(width: 1040, height: 520), at: CACurrentMediaTime(), animated: true)
        let movement = try XCTUnwrap(snap.dimensions.animation(forKey: "position") as? CABasicAnimation)
        let origin = try XCTUnwrap((movement.fromValue as? NSValue)?.pointValue)
        XCTAssertTrue(primary.frame.contains(CGRect(origin: origin, size: snap.dimensions.bounds.size)))
    }

    func testFreeDragAndClickAfterCrossingWithSameCandidate() throws {
        let suite = "capture-edge-\(UUID())"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let owner = CaptureController(defaults: defaults)
        defer { owner.cancel() }
        let displays = try [left, primary].map { screen in
            let size = screen.frame.size.applying(CGAffineTransform(scaleX: screen.scale, y: screen.scale))
            let image = try CaptureBitmap.context(size)
            image.setFillColor(CGColor(gray: 1, alpha: 1))
            image.fill(CGRect(origin: .zero, size: size))
            return FrozenDisplay(screen: screen, image: try XCTUnwrap(image.makeImage()))
        }
        let scene = FrozenDesktop(displays: displays, windows: [CaptureWindow(id: 1, frame: spanning, isPin: false)])
        let start = CGPoint(x: -30, y: 100)
        let finish = CGPoint(x: 66, y: 180)
        try owner.prepareSelection(scene, repeatLast: false, pointer: start, includingPins: true)
        XCTAssertEqual(owner.hovered, spanning)
        owner.begin(at: finish)
        XCTAssertEqual(owner.activeScreen, primary)
        owner.drag(to: start)
        XCTAssertNil(owner.hovered)
        let rect = try XCTUnwrap(owner.preview)
        XCTAssertEqual(owner.outputSize(rect), CGSize(width: 192, height: 160))
        // An incidental repaint during a drag must not bake an extra mask
        // into the frozen backing image underneath the moving overlay.
        let backdrop = CaptureBackdrop(display: displays[1], controller: owner)
        let context = try CaptureBitmap.context(primary.frame.size)
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(cgContext: context, flipped: false)
        backdrop.draw(backdrop.bounds)
        NSGraphicsContext.restoreGraphicsState()
        let backing = try XCTUnwrap(context.makeImage())
        XCTAssertEqual(CaptureBitmap.pixel(backing, x: 300, yFromTop: 100)?.hex, "#FFFFFF")
        owner.escape()
        XCTAssertNil(owner.preview)
        owner.begin(at: finish)
        owner.end(at: finish)
        XCTAssertEqual(owner.selection, spanning)
        XCTAssertNil(owner.hovered)
    }
}
