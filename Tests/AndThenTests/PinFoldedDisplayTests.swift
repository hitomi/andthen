import AppKit
import XCTest

@testable import AndThen

final class PinFoldedDisplayTests: XCTestCase {
    private let main = PinScreen(id: "main", area: CGRect(x: 0, y: 0, width: 3840, height: 2160))
    private let portrait = PinScreen(id: "portrait", area: CGRect(x: -2160, y: -1680, width: 2160, height: 3840))
    private let lower = PinScreen(id: "lower", area: CGRect(x: 0, y: -1600, width: 2560, height: 1600))
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    @MainActor private func reopen(_ state: PinState, check: (PinSession) throws -> Void) throws {
        _ = NSApplication.shared
        try PinRecovery(store: LibraryStore(root: root)).save(state, document: nil)
        let store = try LibraryStore(root: root)
        let saved = try XCTUnwrap(PinRecovery(store: store).restore { XCTFail($0.localizedDescription) }.first)
        let owner = PinController(store: store)
        let session = PinSession(controller: owner, state: saved.0, document: saved.1)
        defer {
            XCTAssertFalse(session.panel.isVisible || session.tools.isVisible)
            session.shutdown()
        }
        try check(session)
    }

    @MainActor func testUnmovedIconAndExpandedWindowChooseSameTemporaryDisplayAfterRestart() async throws {
        let original = [main, portrait, lower]
        let frame = CGRect(x: 220, y: -560, width: 1800, height: 280)
        let icon = CGRect(x: 220, y: -328, width: 48, height: 48)
        let state = PinState(
            text: "断屏参考", placement: PinPlacement(frame, screens: original),
            icon: PinPlacement(icon, screens: original), pass: true, hidden: true)
        try reopen(state) { session in
            let remaining = [portrait, main]
            session.reposition(on: remaining)
            XCTAssertTrue(main.area.contains(session.panel.frame), "图标 \(session.panel.frame)")
            XCTAssertFalse(session.state.allowsPass)
            session.reposition(on: original)
            XCTAssertEqual(session.panel.frame, icon)
            session.state.icon = nil
            session.reposition(on: remaining)
            XCTAssertTrue(main.area.contains(session.panel.frame), "展开 \(session.panel.frame)")
            XCTAssertTrue(session.state.allowsPass)
            session.reposition(on: original)
            XCTAssertEqual(session.panel.frame, frame)
        }
    }

    @MainActor func testFoldingOnTemporaryDisplayDoesNotCountAsDraggingThere() async throws {
        let original = [main, portrait, lower]
        let frame = CGRect(x: -1420, y: -420, width: 840, height: 560)
        let placement = PinPlacement(frame, screens: original)
        let temporary = placement.resolved(on: [main])
        let icon = CGRect(x: temporary.minX, y: temporary.maxY - 48, width: 48, height: 48)
        let state = PinState(
            text: "接回竖屏", placement: placement, icon: PinPlacement(icon, screens: [main]), hidden: true)
        try reopen(state) { session in
            session.reposition(on: [main])
            XCTAssertEqual(session.panel.frame, icon)
            session.reposition(on: original)
            XCTAssertTrue(portrait.area.contains(session.panel.frame), "图标 \(session.panel.frame)")
            let rotated = PinScreen(id: portrait.id, area: CGRect(x: -1920, y: 260, width: 1920, height: 1080))
            session.reposition(on: [main, rotated, lower])
            XCTAssertTrue(rotated.area.contains(session.panel.frame))
            let drag = CGRect(x: 26, y: -910, width: 48, height: 48)
            session.state.rememberMove(drag, screens: original)
            session.reposition(on: original)
            XCTAssertEqual(session.panel.frame, drag)
            session.state.icon = nil
            session.reposition(on: original)
            XCTAssertTrue(lower.area.contains(session.panel.frame))
            XCTAssertEqual(session.panel.frame.size, frame.size)
        }
    }

    func testSpanningCaptureKeepsIconOnSmallerVisiblePortionAcrossPrimaryDisplayChange() {
        let screens = [main, portrait, lower]
        let frame = CGRect(x: -200, y: -360, width: 1700, height: 540)
        let placement = PinPlacement(frame, screens: screens, fromCapture: true)
        let icon = PinState.iconFrame(for: frame)
        let state = PinState(placement: placement, icon: PinPlacement(icon, screens: screens))
        XCTAssertEqual(placement.screenID, lower.id)
        XCTAssertEqual(state.icon?.screenID, portrait.id)
        let shifted = screens.reversed().map {
            PinScreen(id: $0.id, area: $0.area.offsetBy(dx: 2160, dy: 1680))
        }
        XCTAssertEqual(state.displayFrame(on: shifted), icon.offsetBy(dx: 2160, dy: 1680))
        XCTAssertEqual(state.placement.resolved(on: shifted), frame.offsetBy(dx: 2160, dy: 1680))
    }
}
