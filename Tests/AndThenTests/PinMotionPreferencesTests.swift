import AppKit
import SwiftUI
import XCTest
@testable import AndThen

@MainActor final class PinMotionPreferencesTests: XCTestCase {
    private func isolated(_ body: (PinController, UserDefaults) async throws -> Void) async throws {
        _ = NSApplication.shared
        let suite = "AndThen-PinMotion-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(suite)
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: folder)
        }
        let controller = PinController(store: try LibraryStore(root: folder), defaults: defaults)
        defer {
            for pin in controller.sessions { controller.close(pin) }
            controller.flush()
        }
        try await body(controller, defaults)
    }

    func testAllModifiersAndDefaultsRoundTripWithCorruptionFallback() async throws {
        try await isolated { owner, defaults in
            let prefs = owner.motionPreferences
            XCTAssertEqual(prefs.pauseKey, .option)
            XCTAssertEqual(prefs.speed, 1)
            prefs.speed = 2.75
            let keys = PinPauseKey.singles + PinPauseKey.pairs
            XCTAssertEqual(Set(keys.map { $0.flags.rawValue }).count, 10)
            for key in keys {
                prefs.pauseKey = key
                let copy = PinMotionPreferences(defaults: defaults)
                XCTAssertEqual(copy.pauseKey, key)
                XCTAssertTrue(copy.isHeld(key.flags.union(.capsLock)))
                XCTAssertFalse(copy.isHeld([]))
                XCTAssertEqual(copy.speed, 2.75)
            }
            defaults.set(-1, forKey: "pins.pauseKey")
            defaults.set(9.5, forKey: "pins.speed")
            let fallback = PinMotionPreferences(defaults: defaults)
            XCTAssertEqual(fallback.pauseKey, .option)
            XCTAssertEqual(fallback.speed, 1)
        }
    }

    func testRunningClockUsesChangedChordAndIndependentSpeedImmediately() async throws {
        try await isolated { owner, defaults in
            owner.pin(text: "自动移动")
            owner.pin(text: "静止穿透")
            let pin = owner.sessions[0], other = owner.sessions[1]
            let prefs = owner.motionPreferences
            pin.setMotionMode(.bounce)
            other.setPass(true)
            @MainActor func step(_ flags: NSEvent.ModifierFlags) {
                owner.motionClock.advance(seconds: 0.05, pointer: .zero, modifiers: flags)
            }
            step(.option)
            XCTAssertTrue(pin.interacting && other.interacting)
            prefs.pauseKey = try XCTUnwrap(PinPauseKey.pairs.first { $0.flags == [.control, .shift] })
            step(.option)
            XCTAssertFalse(pin.interacting || other.interacting)
            step(.shift)
            XCTAssertTrue(pin.panel.ignoresMouseEvents && other.panel.ignoresMouseEvents)
            step([.control, .shift])
            XCTAssertFalse(pin.panel.ignoresMouseEvents || other.panel.ignoresMouseEvents)
            prefs.speed = 1.75
            pin.customMotionSpeed = 0.5
            prefs.speed = 3
            XCTAssertEqual(pin.motionSpeed, 0.5)
            XCTAssertEqual(other.motionSpeed, 3)
            XCTAssertEqual(PinMotionPreferences(defaults: defaults).speed, 3)
            pin.customMotionSpeed = nil
            XCTAssertEqual(pin.motionSpeed, 3)
            prefs.pauseKey = .option
            step([.control, .shift])
            XCTAssertTrue(pin.panel.ignoresMouseEvents && other.panel.ignoresMouseEvents)
            XCTAssertFalse(pin.state.pass)
            XCTAssertTrue(other.state.pass)
        }
    }

    func testSpeedChangesTravelAndFollowReachesRestWithoutOvershoot() {
        let screen = PinScreen(id: "main", area: CGRect(x: 0, y: 0, width: 1400, height: 960))
        let frame = CGRect(x: 350, y: 320, width: 240, height: 160)
        for mode in [PinMotionMode.bounce, .dodge, .follow] {
            let pointer = CGPoint(x: frame.midX, y: frame.midY)
            var trajectory = PinTrajectory(frame: frame, screen: screen, size: frame.size)
            if mode == .follow {
                _ = trajectory.advance(mode: mode, seconds: 0, pointer: CGPoint(x: 310, y: 400), screens: [screen])
            }
            let initial = trajectory.frame
            var slow = trajectory, fast = trajectory
            let a = slow.advance(mode: mode, seconds: 0.02, pointer: pointer, screens: [screen], speed: 0.25)
            let b = fast.advance(mode: mode, seconds: 0.02, pointer: pointer, screens: [screen], speed: 3)
            func distance(_ f: CGRect) -> CGFloat { hypot(f.minX - initial.minX, f.minY - initial.minY) }
            XCTAssertGreaterThan(distance(a), 0)
            XCTAssertGreaterThan(distance(b), distance(a))
            if mode == .bounce {
                XCTAssertEqual(distance(b) / distance(a), 12, accuracy: 0.001)
            } else {
                XCTAssertFalse(slow.resting(mode: mode, pointer: pointer))
                for _ in 0..<160 {
                    _ = slow.advance(mode: mode, seconds: 0.02, pointer: pointer, screens: [screen], speed: 0.25)
                    _ = fast.advance(mode: mode, seconds: 0.02, pointer: pointer, screens: [screen], speed: 3)
                }
                XCTAssertTrue(slow.resting(mode: mode, pointer: pointer))
                XCTAssertEqual(slow.frame, fast.frame)
                XCTAssertFalse(slow.frame.contains(pointer))
            }
        }
    }

    func testManagerOpensSpeedControlsAtMinimumWidth() async throws {
        guard ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" else { return }
        try await isolated { controller, _ in
            controller.pin(text: "分镜参考")
            let pin = controller.sessions[0]
            pin.hide(true)
            pin.setMotionMode(.bounce)
            pin.customMotionSpeed = 0.75
            controller.motionPreferences.pauseKey = try XCTUnwrap(PinPauseKey.singles.first { $0.flags == .command })
            controller.motionPreferences.speed = 2
            let panel = ToolPanel(key: true)
            defer { panel.contentView = nil; panel.close() }
            let view = NSHostingView(rootView: PinManagerView(controller: controller))
            panel.contentView = view
            panel.setContentSize(CGSize(width: 475, height: 260))
            panel.center()
            panel.makeKeyAndOrderFront(nil)
            try await Task.sleep(for: .milliseconds(180))
            try saveSnapshot(view, name: "pin-manager-speed")
            let visible = Set(NSApp.windows.filter(\.isVisible).map(ObjectIdentifier.init))
            @MainActor func click(_ window: NSWindow, _ point: CGPoint) throws {
                for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
                    let event = try XCTUnwrap(NSEvent.mouseEvent(with: type, location: point, modifierFlags: [],
                        timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: window.windowNumber,
                        context: nil, eventNumber: 1, clickCount: 1, pressure: 1))
                    NSApp.sendEvent(event)
                }
            }
            try click(panel, CGPoint(x: 319, y: 218))
            try await Task.sleep(for: .milliseconds(250))
            let controls = try XCTUnwrap(NSApp.windows.first {
                $0.isVisible && !visible.contains(ObjectIdentifier($0)) && $0.frame.width > 250
            })
            let content = try XCTUnwrap(controls.contentView)
            try saveSnapshot(content, name: "pin-manager-controls")
            try click(controls, CGPoint(x: content.bounds.width - 37, y: content.bounds.height - 72))
            try await Task.sleep(for: .milliseconds(80))
            XCTAssertNil(pin.customMotionSpeed)
            XCTAssertEqual(pin.motionSpeed, 2)
            controls.orderOut(nil)
            try click(panel, CGPoint(x: 450, y: 21))
            try await Task.sleep(for: .milliseconds(80))
            XCTAssertEqual(controller.motionPreferences.speed, 1)
            XCTAssertEqual(pin.motionSpeed, 1)
        }
    }
}
