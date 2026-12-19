import AppKit
import QuartzCore
import XCTest

@testable import AndThen

final class CaptureSnapTests: XCTestCase {
    let screen = CaptureScreen(
        id: 4, frame: CGRect(x: -2160, y: -1680, width: 2160, height: 3840),
        scale: 1, rotation: 90)
    let first = CGRect(x: -2010, y: -310, width: 920, height: 720)
    let second = CGRect(x: -1520, y: -950, width: 1100, height: 1140)

    @MainActor func testSnapTargetsUpdateImmediatelyAndClickStopsInterpolation() throws {
        let snap = CaptureSnapOverlay(screen: screen)
        let now = CACurrentMediaTime()
        snap.show(first, pixels: first.size, at: now, animated: false)
        let origin = try XCTUnwrap(snap.outline.path).boundingBoxOfPath
        XCTAssertEqual(origin, CGRect(x: 150, y: 1370, width: 920, height: 720))
        snap.show(second, pixels: second.size, at: now, animated: true)
        let target = CGRect(x: 640, y: 730, width: 1100, height: 1140)
        let path = try XCTUnwrap(snap.outline.animation(forKey: "path") as? CABasicAnimation)
        XCTAssertEqual((try XCTUnwrap(path.fromValue) as! CGPath).boundingBoxOfPath, origin)
        XCTAssertEqual((try XCTUnwrap(path.toValue) as! CGPath).boundingBoxOfPath, target)
        XCTAssertEqual(path.duration, 0.135, accuracy: 0.001)
        XCTAssertEqual(snap.outline.path?.boundingBoxOfPath, target)
        XCTAssertEqual(snap.dimensions.string as? String, "1100 × 1140 px")
        XCTAssertEqual(snap.shade.animation(forKey: "path")?.beginTime, path.beginTime)
        snap.show(second, pixels: second.size, at: now, animated: false)
        XCTAssertNil(snap.outline.animation(forKey: "path"))
        XCTAssertNil(snap.shade.animation(forKey: "path"))
        XCTAssertEqual(snap.outline.path?.boundingBoxOfPath, target)
        snap.show(nil, pixels: .zero, at: 0, animated: false)
        XCTAssertEqual(snap.layer.opacity, 0)
        XCTAssertNil(snap.shade.path)
        XCTAssertNil(snap.outline.path)
        XCTAssertNil(snap.dimensions.string)
    }

    @MainActor func testThreeDisplaySnapHasMatchingCutoutsAndNoGapLabels() throws {
        let screens = [
            screen,
            CaptureScreen(id: 1, frame: CGRect(x: 0, y: 0, width: 3840, height: 2160), scale: 2),
            CaptureScreen(id: 2, frame: CGRect(x: 0, y: -1600, width: 2560, height: 1600), scale: 1),
        ]
        let crossing = CGRect(x: -100, y: -100, width: 400, height: 400)
        let now = CACurrentMediaTime()
        for display in screens {
            let snap = CaptureSnapOverlay(screen: display)
            snap.show(crossing, pixels: CGSize(width: 800, height: 800), at: now, animated: false)
            let outline = try XCTUnwrap(snap.outline.path).boundingBoxOfPath
            XCTAssertEqual(outline.offsetBy(dx: display.frame.minX, dy: display.frame.minY), crossing)
            XCTAssertTrue(snap.layer.bounds.contains(snap.dimensions.frame))
            XCTAssertEqual(snap.dimensions.string as? String, "800 × 800 px")
            XCTAssertNil(snap.layer.animationKeys())
            XCTAssertNil(snap.outline.animationKeys())
            snap.show(first, pixels: first.size, at: now, animated: true)
            if display.id != screen.id {
                XCTAssertNil(snap.outline.path)
                XCTAssertTrue(snap.dimensions.isHidden)
                XCTAssertTrue(try XCTUnwrap(snap.shade.path).contains(CGPoint(x: 20, y: 20), using: .evenOdd))
            }
            snap.show(nil, pixels: .zero, at: now, animated: true)
            XCTAssertEqual(snap.layer.opacity, 0)
            snap.show(crossing, pixels: crossing.size, at: now, animated: false)
            XCTAssertEqual(snap.layer.opacity, 1)
            XCTAssertNil(snap.layer.animationKeys())
            XCTAssertFalse(snap.dimensions.isHidden)
        }
    }

    @MainActor func testRapidSnapRetargetingKeepsFrozenBackdropClean() throws {
        let context = try CaptureBitmap.context(CGSize(width: 64, height: 64))
        let scene = FrozenDisplay(screen: screen, image: try XCTUnwrap(context.makeImage()))
        let backdrop = CaptureBackdrop(display: scene, controller: CaptureController())
        let snap = backdrop.snap
        let backing = try XCTUnwrap(backdrop.layer)
        XCTAssertTrue(snap.layer.superlayer === backing)
        backdrop.needsDisplay = false
        let start = CACurrentMediaTime()
        for index in 0..<500 {
            let target = index.isMultiple(of: 2) ? first : second
            snap.show(target, pixels: target.size, at: CACurrentMediaTime(), animated: true)
        }
        let elapsed = (CACurrentMediaTime() - start) * 1000
        print("snap-transition 500 model updates: \(elapsed) ms")
        XCTAssertFalse(backdrop.needsDisplay)
        XCTAssertEqual(snap.layer.sublayers?.count, 3)
        XCTAssertLessThanOrEqual(snap.outline.animationKeys()?.count ?? 0, 1)
        XCTAssertEqual(snap.outline.path?.boundingBoxOfPath, scene.localRect(second))
        snap.show(nil, pixels: .zero, at: 0, animated: false)
        for part in [snap.layer, snap.outline, snap.shade, snap.dimensions] {
            XCTAssertNil(part.animationKeys())
        }
    }
}

extension CaptureSnapTests {
    func testGlassToolbarUsesAnOpenSideBeforeOverlappingTallCrops() {
        let screenBounds = screen.frame.insetBy(dx: 20, dy: 45)
        let fullHeight = screenBounds.height - 20
        let size = CGSize(width: 575, height: 110)
        for rect in [
            CGRect(x: screenBounds.minX + 8, y: screenBounds.minY + 10, width: 450, height: fullHeight),
            CGRect(x: screenBounds.maxX - 458, y: screenBounds.minY + 10, width: 450, height: fullHeight),
            CGRect(x: screenBounds.minX + 90, y: screenBounds.minY + 10, width: 1800, height: 900),
            CGRect(x: screenBounds.minX + 90, y: screenBounds.maxY - 910, width: 1800, height: 900),
        ] {
            let frame = CaptureBarPlacement.frame(fitting: size, in: screenBounds, avoiding: rect)
            XCTAssertTrue(screenBounds.contains(frame))
            XCTAssertFalse(frame.intersects(rect))
        }
        let fallback = CaptureBarPlacement.frame(fitting: size, in: screenBounds, avoiding: screen.frame)
        XCTAssertTrue(screenBounds.contains(fallback))
    }
}
