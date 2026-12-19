import AppKit
import QuartzCore
import XCTest

@testable import AndThen

@MainActor final class CapturePinTransitionTests: XCTestCase {
    func testPinFadeRetainsOnlyShadeWithCrossScreenHole() async throws {
        _ = NSApplication.shared
        let frames = [
            CGRect(x: -240, y: -160, width: 240, height: 480),
            CGRect(x: 0, y: 0, width: 400, height: 320),
            CGRect(x: 0, y: -240, width: 400, height: 240),
        ]
        let panels = frames.map { CapturePanel(frame: $0, level: 2) }
        let transition = CapturePinTransition()
        defer { transition.finish() }
        let selection = CGRect(x: -80, y: -70, width: 270, height: 200)
        transition.start(panels, selection: selection, reduceMotion: false)
        var starts = Set<CFTimeInterval>()
        for panel in panels {
            XCTAssertFalse(panel.isVisible)
            XCTAssertTrue(panel.ignoresMouseEvents)
            let shade = try XCTUnwrap(panel.contentView?.layer as? CAShapeLayer)
            let path = try XCTUnwrap(shade.path)
            let animation = try XCTUnwrap(shade.animation(forKey: "opacity"))
            XCTAssertEqual(shade.fillRule, .evenOdd)
            XCTAssertNil(shade.contents)
            XCTAssertEqual(shade.opacity, 0)
            XCTAssertEqual(animation.duration, 0.14)
            starts.insert(animation.beginTime)
            let screen = panel.frame
            let hole = selection.intersection(screen)
            XCTAssertFalse(hole.isEmpty)
            XCTAssertFalse(path.contains(CGPoint(x: hole.midX - screen.minX, y: hole.midY - screen.minY),
                                         using: .evenOdd))
            XCTAssertTrue(path.contains(CGPoint(x: screen.width - 3, y: 3), using: .evenOdd))
        }
        XCTAssertEqual(starts.count, 1)
        for _ in 0..<100 where panels.first?.contentView != nil {
            try await Task.sleep(for: .milliseconds(5))
        }
        XCTAssertTrue(panels.allSatisfy { $0.contentView == nil })
    }

    func testPinFadeCanBeInterruptedAndReduceMotionClosesImmediately() {
        _ = NSApplication.shared
        let frame = CGRect(x: 0, y: 0, width: 380, height: 260)
        let transition = CapturePinTransition()
        let first = CapturePanel(frame: frame, level: 2)
        let second = CapturePanel(frame: frame, level: 2)
        transition.start([first], selection: frame, reduceMotion: false)
        XCTAssertNotNil(first.contentView)
        transition.start([second], selection: frame, reduceMotion: true)
        XCTAssertNil(first.contentView)
        XCTAssertNil(second.contentView)
        transition.finish()
    }
}
