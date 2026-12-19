import AppKit
import XCTest
@testable import AndThen

@MainActor final class PinMotionContinuityTests: XCTestCase {
    private let home = PinScreen(id: "portrait", area: CGRect(x: -800, y: -400, width: 800, height: 1400))
    private let main = PinScreen(id: "main", area: CGRect(x: 0, y: 0, width: 1500, height: 900))
    private let original = CGRect(x: -640, y: 108, width: 480, height: 280)
    private var displays: [PinScreen] = []

    private func isolated(_ body: (PinSession) throws -> Void) throws {
        _ = NSApplication.shared
        displays = [home, main]
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let controller = PinController(store: try LibraryStore(root: root))
        let state = PinState(text: "参考", placement: PinPlacement(original, screens: displays),
                             opacity: 0.6, pass: true, hidden: true)
        let pin = PinSession(controller: controller, state: state, document: nil, screens: { self.displays })
        defer {
            XCTAssertFalse(pin.panel.isVisible || pin.tools.isVisible)
            pin.shutdown()
            controller.flush()
        }
        pin.reposition(on: displays)
        try body(pin)
        try pin.checkpoint()
        controller.flush()
        let recovery = PinRecovery(store: try LibraryStore(root: root))
        let restored = try XCTUnwrap(recovery.restore { XCTFail($0.localizedDescription) }.first?.0)
        XCTAssertEqual(restored.displayFrame(on: [home, main]), pin.state.displayFrame(on: [home, main]))
    }

    func testMouseUpBeforeDebouncedScreenUpdateCannotSaveSystemFallback() throws {
        try isolated { pin in
            pin.fold()
            let icon = pin.panel.frame
            pin.beginMotion()
            displays = [main]
            // AppKit can move the panel before the controller's delayed relayout.
            pin.panel.setFrameOrigin(CGPoint(x: 110, y: 100))
            pin.endMotion()
            XCTAssertTrue(main.area.contains(pin.panel.frame))
            displays = [main, home]
            pin.reposition(on: displays)
            XCTAssertEqual(pin.panel.frame, icon)
            XCTAssertEqual(pin.state.placement.screenID, home.id)
            pin.fold()
            XCTAssertEqual(pin.panel.frame, original)
            XCTAssertTrue(pin.panel.ignoresMouseEvents)
        }
    }

    func testExplicitMoveOnTemporaryDisplayWinsEvenWhenScreenEnumerationChanges() throws {
        try isolated { pin in
            pin.fold()
            displays = [main]
            pin.reposition(on: displays)
            pin.beginMotion()
            let drop = CGPoint(x: 200, y: 440)
            pin.panel.setFrameOrigin(drop)
            pin.endMotion()
            displays = [main, home]
            pin.reposition(on: displays)
            XCTAssertEqual(pin.panel.frame.origin, drop)
            pin.beginMotion()
            displays.reverse()
            pin.panel.setFrameOrigin(CGPoint(x: 266, y: 400))
            pin.endMotion()
            pin.fold()
            XCTAssertEqual(pin.panel.frame, CGRect(x: 266, y: 168, width: 480, height: 280))
        }
    }

    func testResizeDuringScreenSwitchMustNotSaveDeltaFromPreviousCoordinateSpace() throws {
        try isolated { pin in
            pin.setPass(false)
            pin.beginMotion()
            displays = [main]
            pin.panel.setFrameOrigin(CGPoint(x: 110, y: 100))
            pin.resize(to: 1120, height: 580)
            pin.endMotion()
            displays = [main, home]
            pin.reposition(on: displays)
            XCTAssertEqual(pin.state.placement.screenID, home.id)
            XCTAssertEqual(pin.panel.frame, original)
        }
    }

    func testContinuingFoldedDragAfterRelayoutUsesTheNewFrameAndPointer() throws {
        try isolated { pin in
            pin.fold()
            var drag = PinDragOrigin()
            XCTAssertNil(drag.track(CGPoint(x: -640, y: 341), in: pin))
            pin.beginMotion()
            displays = [main]
            pin.reposition(on: displays)
            let fallback = pin.panel.frame
            XCTAssertNil(drag.track(CGPoint(x: 100, y: 340), in: pin))
            let step = try XCTUnwrap(drag.track(CGPoint(x: 128, y: 370), in: pin))
            XCTAssertEqual(step.frame, fallback)
            XCTAssertEqual(step.dx, 28)
            XCTAssertEqual(step.dy, 30)
            pin.panel.setFrameOrigin(step.frame.offsetBy(dx: step.dx, dy: step.dy).origin)
            pin.endMotion()
            displays = [home, main]
            pin.reposition(on: displays)
            XCTAssertEqual(pin.panel.frame, fallback.offsetBy(dx: 28, dy: 30))
        }
    }
}
