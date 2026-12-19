import AppKit
import SwiftUI
import XCTest
@testable import AndThen

final class PinAutomaticMotionTests: XCTestCase {
    private let wide = PinScreen(id: "main", area: CGRect(x: 6, y: 56, width: 1428, height: 810),
                                 displayFrame: CGRect(x: 0, y: 0, width: 1440, height: 900))
    private let portrait = PinScreen(id: "side", area: CGRect(x: -754, y: -314, width: 748, height: 1320),
                                     displayFrame: CGRect(x: -760, y: -320, width: 760, height: 1360))

    func testDVDReflectsBothAxesInOneStepAndStaysOnItsOwnDisplay() {
        let area = portrait.area
        let initial = CGRect(x: area.maxX - 201, y: area.minY + 1, width: 200, height: 100)
        var motion = PinTrajectory(frame: initial, screen: portrait, size: initial.size)
        let screens = [wide, portrait]
        let point = CGPoint(x: 900, y: 700)
        let first = motion.advance(mode: .bounce, seconds: 1.0 / 60, pointer: point, screens: screens)
        XCTAssertEqual(first.maxX, area.maxX - 1.6, accuracy: 0.01)
        XCTAssertEqual(first.minY, area.minY + 0.8, accuracy: 0.01)
        for n in 1...3600 {
            let next = motion.advance(mode: .bounce, seconds: n == 320 ? 600 : 1.0 / 60,
                                      pointer: point, screens: screens)
            XCTAssertTrue(area.contains(next))
        }
    }

    func testFollowUsesPointerScreenEvenAtDockAndRestoresSize() {
        let frame = CGRect(x: 42, y: 140, width: 960, height: 320)
        var motion = PinTrajectory(frame: frame, screen: wide, size: frame.size)
        for point in [CGPoint(x: -759, y: -319), CGPoint(x: -15, y: 1035), CGPoint(x: -430, y: 350),
                      CGPoint(x: 1438, y: 4), CGPoint(x: 125, y: 866)] {
            let screen = point.x < 0 ? portrait : wide
            let result = motion.advance(mode: .follow, seconds: 0.016, pointer: point, screens: [wide, portrait])
            XCTAssertTrue(screen.area.contains(result))
            XCTAssertFalse(result.contains(point))
            XCTAssertEqual(result.width / result.height, 3, accuracy: 0.001)
        }
        XCTAssertEqual(motion.frame.size, frame.size)
    }

    func testDodgeEscapesCornersAndRestsWithoutJitterOrSwitchingDisplays() {
        let area = portrait.area
        for point in [CGPoint(x: area.minX, y: area.minY), CGPoint(x: area.maxX - 1, y: area.maxY - 1),
                      CGPoint(x: area.midX, y: area.midY)] {
            let frame = portrait.fit(CGRect(x: point.x - 155, y: point.y - 125, width: 310, height: 250))
            var motion = PinTrajectory(frame: frame, screen: portrait, size: frame.size)
            for _ in 0..<60 {
                let next = motion.advance(mode: .dodge, seconds: 1.0 / 60, pointer: point, screens: [wide, portrait])
                XCTAssertTrue(area.contains(next))
            }
            XCTAssertFalse(motion.frame.insetBy(dx: -30, dy: -30).contains(point))
            let steady = motion.frame
            for cursor in [point, CGPoint(x: 1, y: 120)] {
                XCTAssertEqual(motion.advance(mode: .dodge, seconds: 0.02, pointer: cursor, screens: [wide, portrait]), steady)
            }
        }
    }

    @MainActor func testSharedClockAndOptionDoNotRewritePlacementOrPass() async throws {
        _ = NSApplication.shared
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        let store = try LibraryStore(root: folder)
        let owner = PinController(store: store)
        owner.pin(text: "移动")
        owner.pin(text: "静止穿透")
        defer {
            for session in owner.sessions { owner.close(session) }
            owner.flush()
        }
        let pin = owner.sessions[0], fixed = owner.sessions[1]
        let clock = owner.motionClock
        let anchor = pin.panel.frame
        let manual = pin.state.placement.frame
        XCTAssertFalse(clock.running)
        fixed.setPass(true)
        pin.setMotionMode(.bounce)
        XCTAssertTrue(clock.running)
        try owner.flushSafely()
        try store.db.run("PRAGMA query_only=ON")
        defer { try? store.db.run("PRAGMA query_only=OFF") }
        for _ in 0..<50 where pin.panel.frame == anchor { try await Task.sleep(for: .milliseconds(20)) }
        XCTAssertNotEqual(pin.panel.frame, anchor)
        let frozen = pin.panel.frame
        let cursor = CGPoint(x: frozen.midX, y: frozen.midY)
        @MainActor func step(_ option: Bool) {
            clock.advance(seconds: 0.05, pointer: cursor, modifiers: option ? .option : [])
        }
        step(true)
        XCTAssertFalse(pin.panel.ignoresMouseEvents)
        XCTAssertFalse(fixed.panel.ignoresMouseEvents)
        XCTAssertEqual(pin.panel.frame, frozen)
        XCTAssertTrue(fixed.state.pass)
        pin.setOptionsOpen(true)
        step(false)
        XCTAssertEqual(pin.panel.frame, frozen)
        XCTAssertTrue(fixed.panel.ignoresMouseEvents)
        pin.setOptionsOpen(false)
        step(false)
        XCTAssertNotEqual(pin.panel.frame, frozen)
        XCTAssertTrue(pin.panel.ignoresMouseEvents)
        XCTAssertFalse(pin.state.pass)
        XCTAssertEqual(pin.state.placement.frame, manual)
        pin.setMotionMode(.still)
        XCTAssertEqual(pin.panel.frame, anchor)
        XCTAssertFalse(pin.panel.ignoresMouseEvents)
        XCTAssertNoThrow(try owner.flushSafely())
        try store.db.run("PRAGMA query_only=OFF")
        fixed.setPass(false)
        XCTAssertFalse(clock.running)
        pin.setMotionMode(.follow)
        step(false)
        pin.fold()
        XCTAssertFalse(clock.running)
        XCTAssertEqual(pin.state.icon?.frame, PinState.iconFrame(for: pin.state.placement.resolved(on: PinScreen.all)))
        pin.fold()
        XCTAssertTrue(clock.running)
        pin.hide(true)
        XCTAssertFalse(clock.running)
        pin.hide(false)
        XCTAssertTrue(clock.running)
        try owner.flushSafely()
        let states = try PinRecovery(store: store).restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(states.first { $0.0.id == pin.id }?.0.placement.frame, manual)
        owner.close(pin)
        XCTAssertFalse(clock.running)
    }

    @MainActor func testManualDragBecomesTheAnchorAndEditingHoldsMotion() throws {
        _ = NSApplication.shared
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        let store = try LibraryStore(root: folder)
        let owner = PinController(store: store)
        owner.pin(text: "参考")
        let pin = try XCTUnwrap(owner.sessions.first)
        defer { owner.close(pin); owner.flush() }
        let screen = try XCTUnwrap(PinScreen.best(for: pin.panel.frame, screens: PinScreen.all))
        let pointer = CGPoint(x: screen.area.midX, y: screen.area.midY)
        pin.setMotionMode(.dodge)
        pin.updateInteraction(held: true)
        pin.beginMotion()
        pin.panel.setFrameOrigin(CGPoint(x: pointer.x.rounded(), y: pointer.y.rounded()))
        let dropped = pin.panel.frame
        pin.updateInteraction(held: false)
        XCTAssertFalse(pin.panel.ignoresMouseEvents)
        pin.endMotion()
        pin.editingNote = true
        XCTAssertFalse(pin.panel.ignoresMouseEvents)
        pin.advanceMotion(seconds: 0.05, pointer: pointer, screens: PinScreen.all)
        XCTAssertEqual(pin.panel.frame, dropped)
        pin.editingNote = false
        XCTAssertTrue(pin.panel.ignoresMouseEvents)
        pin.advanceMotion(seconds: 0.05, pointer: pointer, screens: PinScreen.all)
        XCTAssertNotEqual(pin.panel.frame, dropped)
        pin.setMotionMode(.still)
        XCTAssertEqual(pin.panel.frame, dropped)
        try owner.flushSafely()
        let restored = try PinRecovery(store: store).restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(restored.first?.0.placement.frame, dropped)
        pin.setMotionMode(.follow)
        pin.advanceMotion(seconds: 0.05, pointer: pointer, screens: PinScreen.all)
        pin.updateInteraction(held: true)
        pin.beginMotion()
        pin.resize(to: 256, height: 110)
        pin.endMotion()
        pin.setMotionMode(.still)
        XCTAssertEqual(pin.panel.frame.minX, dropped.minX)
        XCTAssertEqual(pin.panel.frame.maxY, dropped.maxY)
        XCTAssertEqual(pin.panel.frame.size, CGSize(width: 256, height: 110))
    }

    @MainActor func testMotionPickerOptionsOpenInFloatingToolbar() async throws {
        guard ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" else { return }
        _ = NSApplication.shared
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        let owner = PinController(store: try LibraryStore(root: folder))
        owner.pin(text: "移动方式")
        let pin = try XCTUnwrap(owner.sessions.first)
        defer { owner.close(pin); owner.flush() }
        for mode in PinMotionMode.allCases { XCTAssertNotNil(NSImage(systemSymbolName: mode.symbol, accessibilityDescription: nil)) }
        pin.hover(true)
        try await Task.sleep(for: .milliseconds(120))
        let toolbar = pin.tools
        let visible = Set(NSApp.windows.filter(\.isVisible).map(ObjectIdentifier.init))
        let point = CGPoint(x: toolbar.frame.width - 19, y: toolbar.frame.height / 2)
        for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
            let event = try XCTUnwrap(NSEvent.mouseEvent(with: type, location: point, modifierFlags: [],
                timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: toolbar.windowNumber,
                context: nil, eventNumber: 1, clickCount: 1, pressure: 1))
            NSApp.sendEvent(event)
        }
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertTrue(pin.optionsOpen)
        let popover = try XCTUnwrap(NSApp.windows.first { $0.isVisible && !visible.contains(ObjectIdentifier($0)) && $0.frame.width > 250 })
        try saveSnapshot(try XCTUnwrap(popover.contentView), name: "pin-motion-options")
        owner.pointerDown(in: popover)
        XCTAssertTrue(pin.optionsOpen && pin.tools.isVisible)
        owner.pointerDown(in: nil)
        XCTAssertFalse(pin.optionsOpen || pin.tools.isVisible)
    }
}

extension PinAutomaticMotionTests {
    @MainActor func testFractionalOriginReturnsToTheSamePixelWhenMotionStops() throws {
        _ = NSApplication.shared
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        let owner = PinController(store: try LibraryStore(root: folder))
        let screens = PinScreen.all
        let screen = try XCTUnwrap(screens.first)
        for delta in [0.31, 0.5, 0.927] {
            let frame = CGRect(x: screen.area.midX.rounded() + delta, y: screen.area.midY.rounded() + delta,
                               width: 200, height: 84)
            let placement = PinPlacement(frame, screens: screens)
            let pin = PinSession(controller: owner, state: PinState(text: "Test", placement: placement), document: nil)
            pin.present()
            defer { pin.shutdown() }
            let anchor = pin.panel.frame
            pin.setMotionMode(.bounce)
            pin.advanceMotion(seconds: 0.05, pointer: .zero, screens: screens)
            pin.setMotionMode(.still)
            XCTAssertEqual(pin.panel.frame, anchor)
        }
    }
}
