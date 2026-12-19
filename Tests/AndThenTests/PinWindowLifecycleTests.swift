import AppKit
import XCTest
@testable import AndThen

final class PinWindowLifecycleTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private let wide = PinScreen(id: "wide", area: CGRect(x: 0, y: 0, width: 1920, height: 1080))
    private let narrow = PinScreen(id: "portrait", area: CGRect(x: -600, y: -300, width: 600, height: 1600))

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    func testMovingTheFittedPreviewDoesNotOverwritePreferredSize() throws {
        let source = CGRect(x: 400, y: 200, width: 1200, height: 800)
        var pin = PinState(placement: PinPlacement(source, screens: [wide]))
        let fitted = narrow.fit(source)
        pin.rememberMove(fitted, screens: [narrow])
        XCTAssertEqual(pin.placement.resolved(on: [narrow]), fitted)
        let moved = fitted.offsetBy(dx: 0, dy: 120)
        pin.rememberMove(moved, screens: [narrow])
        let data = try PropertyListEncoder().encode(pin)
        let saved = try PropertyListDecoder().decode(PinState.self, from: data)
        let restored = saved.placement.resolved(on: [narrow, wide])
        XCTAssertEqual(restored.size, moved.size)
        XCTAssertEqual(restored.minX, moved.minX, accuracy: 1e-8)
        XCTAssertEqual(restored.minY, moved.minY, accuracy: 1e-8)
        XCTAssertEqual(saved.placement.resolved(on: [wide]).size, source.size)
        let rotated = PinScreen(id: narrow.id, area: CGRect(x: -1600, y: 0, width: 1600, height: 900))
        XCTAssertEqual(saved.placement.resolved(on: [rotated]).size, source.size)
    }

    @MainActor func testIdleCheckpointDoesNotRewriteCleanWindows() async throws {
        _ = NSApplication.shared
        let store = try LibraryStore(root: root)
        let placement = PinPlacement(CGRect(x: 400, y: 200, width: 640, height: 400), screens: [wide])
        let state = PinState(text: "整理参考", placement: placement, hidden: true)
        try PinRecovery(store: store).save(state, document: nil)
        let owner = PinController(store: store)
        owner.restore()
        let session = try XCTUnwrap(owner.sessions.first)
        defer { session.shutdown() }
        XCTAssertTrue(owner.windowIDs.isEmpty && owner.accessoryWindowIDs.isEmpty)
        session.setOpacity(0.55)
        try owner.flushSafely()
        try store.db.run("PRAGMA query_only=ON")
        defer { try? store.db.run("PRAGMA query_only=OFF") }
        XCTAssertNoThrow(try owner.flushSafely())
        session.setOpacity(0.45)
        XCTAssertThrowsError(try owner.flushSafely())
        try store.db.run("PRAGMA query_only=OFF")
        try owner.flushSafely()
        let restored = try PinRecovery(store: LibraryStore(root: root)).restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(restored.first?.0.opacity, 0.45)
        XCTAssertFalse(session.panel.isVisible || session.tools.isVisible)
    }

    func testInvalidCoordinatesAreIsolatedWithoutErasingTheRecoveryCopies() throws {
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let placement = PinPlacement(CGRect(x: 100, y: 100, width: 200, height: 200), screens: [wide])
        let valid = PinState(text: "正常", placement: placement, hidden: true)
        try recovery.save(valid, document: nil)
        for index in 0..<4 {
            var corrupted = PinState(text: "损坏", placement: placement, hidden: true)
            switch index {
            case 0: corrupted.placement.frame.origin.x = .infinity
            case 1: corrupted.fontSize = .nan
            case 2: corrupted.sampling.points = [PinSample(x: .max, y: 1)]
            default: corrupted.icon = placement; corrupted.icon?.relativeCenter?.y = .nan
            }
            try recovery.save(corrupted, document: nil)
        }
        var issues = 0
        let saved = try recovery.restore { _ in issues += 1 }
        XCTAssertEqual(issues, 4)
        XCTAssertEqual(saved.map { $0.0.id }, [valid.id])
        XCTAssertEqual(try store.values(namespace: "pin-state").count, 5)
    }

    @MainActor func testSmallImageCanReturnToPixelSizeAfterManualResizeAndRestart() async throws {
        _ = NSApplication.shared
        let store = try LibraryStore(root: root)
        let context = try CaptureBitmap.context(CGSize(width: 32, height: 24))
        let data = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        let document = CaptureDocument(original: data, composite: data)
        let placement = PinPlacement(CGRect(x: 100, y: 100, width: 320, height: 240), screens: [wide])
        let state = PinState(placement: placement, hidden: true)
        try PinRecovery(store: store).save(state, document: document)
        let owner = PinController(store: store)
        owner.restore()
        let pin = try XCTUnwrap(owner.sessions.first)
        defer { pin.shutdown() }
        pin.beginMotion()
        pin.resize(to: 160, height: 120)
        pin.endMotion()
        XCTAssertEqual(pin.state.placement.frame.size, CGSize(width: 160, height: 120))
        pin.originalScale()
        let scale = pin.panel.backingScaleFactor
        XCTAssertEqual(pin.panel.frame.width * scale, 32, accuracy: 0.01)
        XCTAssertEqual(pin.panel.frame.height * scale, 24, accuracy: 0.01)
        try owner.flushSafely()
        let saved = try PinRecovery(store: LibraryStore(root: root)).restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(saved.first?.0.placement.frame.size, pin.panel.frame.size)
        XCTAssertFalse(pin.panel.isVisible || pin.tools.isVisible)
    }

    func testNarrowScreenKeepsFullToolbarHeightAndAvoidsTheAnchor() {
        let screen = PinScreen(id: "test", area: CGRect(x: -112, y: -420, width: 112, height: 600))
        let anchor = CGRect(x: -112, y: 10, width: 112, height: 164)
        let bar = screen.toolbar(size: CGSize(width: 316, height: 38), anchor: anchor)
        XCTAssertEqual(bar, CGRect(x: -112, y: -32, width: 112, height: 38))
    }

    func testSeparateCloseTargetFitsCornerAndNeverMasksSamples() throws {
        let button = CGSize(width: 26, height: 26)
        for pin in [CGRect(x: -540, y: 300, width: 420, height: 280),
                    CGRect(x: -600, y: 1130, width: 210, height: 170),
                    CGRect(x: -470, y: -300, width: 24, height: 16), narrow.area] {
            let bar = narrow.toolbar(size: CGSize(width: 263, height: 38), anchor: pin)
            let close = try XCTUnwrap(narrow.closeButton(size: button, anchor: pin, toolbar: bar, sampling: false))
            XCTAssertTrue(narrow.area.contains(close))
            XCTAssertFalse(close.intersects(bar))
            XCTAssertEqual(close.size, button)
            if pin.width == 420 { XCTAssertEqual(CGPoint(x: close.midX, y: close.midY), CGPoint(x: pin.minX, y: pin.maxY)) }
            if pin.width == 24 { XCTAssertFalse(close.intersects(pin)) }
            let sample = narrow.closeButton(size: button, anchor: pin, toolbar: bar, sampling: true)
            if pin == narrow.area { XCTAssertNil(sample) }
            else {
                let frame = try XCTUnwrap(sample)
                XCTAssertTrue(narrow.area.contains(frame))
                XCTAssertFalse(frame.intersects(pin) || frame.intersects(bar))
            }
        }
    }

    @MainActor func testCloseAccessoryFollowsVisibilityAndClosesOnlyItsPin() async throws {
        guard ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" else { return }
        _ = NSApplication.shared
        let owner = try PinController(store: LibraryStore(root: root))
        defer {
            for pin in owner.sessions { owner.close(pin) }
            owner.flush()
        }
        owner.pin(text: "AndThen")
        let pin = try XCTUnwrap(owner.sessions.first)
        let data = try CaptureBitmap.png(XCTUnwrap(CaptureBitmap.context(CGSize(width: 240, height: 140)).makeImage()))
        owner.pin(document: CaptureDocument(original: data, composite: data), hidden: true)
        let other = try XCTUnwrap(owner.sessions.last)
        pin.hover(true)
        let control = try XCTUnwrap(pin.closeControl)
        XCTAssertTrue(control.isVisible && pin.tools.isVisible)
        XCTAssertEqual(control.frame.size, CGSize(width: 26, height: 26))
        XCTAssertFalse(control.frame.intersects(pin.tools.frame))
        XCTAssertTrue(owner.accessoryWindowIDs.contains(CGWindowID(control.windowNumber)))
        XCTAssertFalse(owner.windowIDs.contains(CGWindowID(control.windowNumber)))
        pin.hover(false)
        pin.hover(true, region: .close)
        try await Task.sleep(for: .milliseconds(400))
        XCTAssertTrue(control.isVisible)
        pin.hover(false, region: .close)
        pin.beginMotion()
        XCTAssertFalse(control.isVisible)
        pin.endMotion()
        pin.hover(true)
        pin.fold()
        XCTAssertFalse(control.isVisible)
        pin.fold()
        pin.hover(true)
        pin.setPass(true)
        XCTAssertFalse(control.isVisible)
        pin.setPass(false)
        pin.hover(true)
        pin.hide(true)
        XCTAssertFalse(control.isVisible)
        pin.hide(false)
        pin.hover(true)
        try await Task.sleep(for: .milliseconds(180))
        @MainActor func click(_ type: NSEvent.EventType) throws -> NSEvent {
            try XCTUnwrap(NSEvent.mouseEvent(with: type, location: CGPoint(x: 13, y: 13),
                modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: control.windowNumber,
                context: nil, eventNumber: 1, clickCount: 1, pressure: 1))
        }
        XCTAssertTrue(control.isVisible)
        control.sendEvent(try click(.leftMouseDown))
        control.sendEvent(try click(.leftMouseUp))
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertFalse(control.isVisible || pin.panel.isVisible || pin.tools.isVisible)
        XCTAssertEqual(owner.sessions.map(\.id), [other.id])
    }

    func testRecordingNeverAdmitsAReferenceControlAsContent() {
        let screen = CaptureScreen(id: 10, frame: wide.area, scale: 2)
        for kind in RecordingKind.allCases {
            for include in [false, true] {
                let plan = RecordingPlan(screen: screen, kind: kind, bounds: wide.area,
                                         windowID: kind == .window ? 1 : nil, includePins: include)
                let floating = NSWindow.Level.floating.rawValue
                XCTAssertEqual(plan.allowsOwnWindow(2, layer: 0, pins: [3], control: 4), kind != .window)
                XCTAssertEqual(plan.allowsOwnWindow(3, layer: floating, pins: [3], control: 4), include)
                XCTAssertFalse(plan.allowsOwnWindow(4, layer: 0, pins: [3], control: 4))
                for level in [floating, floating + 1, floating + 2, NSWindow.Level.popUpMenu.rawValue] {
                    XCTAssertFalse(plan.allowsOwnWindow(5, layer: level, pins: [3], control: 4))
                }
            }
        }
    }
}

extension WorkspaceTests {
    func testPinOutsideMouseDownHidesAccessoriesWithoutChangingTheKeyWindow() async throws {
        guard ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" else { return }
        try await withWorkspace { workspace, _ in
            let owner = workspace.pins
            owner.pin(text: "桌面参考")
            let pin = try XCTUnwrap(owner.sessions.first)
            defer { owner.close(pin); owner.flush() }
            pin.panel.makeKeyAndOrderFront(nil)
            XCTAssertTrue(pin.panel.isKeyWindow)
            pin.hover(true)
            let close = try XCTUnwrap(pin.closeControl)
            for window in [pin.panel, pin.tools, close] {
                owner.pointerDown(in: window)
                XCTAssertTrue(pin.tools.isVisible && close.isVisible)
            }
            for type in [NSEvent.EventType.leftMouseDown, .rightMouseDown, .otherMouseDown] {
                let wasKey = pin.panel.isKeyWindow
                let click = try XCTUnwrap(NSEvent.mouseEvent(with: type, location: .zero, modifierFlags: [],
                    timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: 0, context: nil,
                    eventNumber: 1, clickCount: 1, pressure: 1))
                workspace.input.observe(click) { XCTFail("按下鼠标不应触发划词。") }
                XCTAssertFalse(pin.tools.isVisible || close.isVisible)
                XCTAssertTrue(pin.panel.isVisible)
                XCTAssertEqual(pin.panel.isKeyWindow, wasKey)
                pin.windowDidBecomeKey(Notification(name: NSWindow.didBecomeKeyNotification, object: pin.panel))
                pin.hover(false)
                XCTAssertFalse(pin.tools.isVisible || close.isVisible)
                pin.hover(true)
                XCTAssertTrue(pin.tools.isVisible && close.isVisible)
            }
        }
    }

    func testPinOutsideLocalClickStillReachesTheOtherWindowAndPreservesSampling() async throws {
        guard ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" else { return }
        try await withWorkspace { workspace, _ in
            let owner = workspace.pins
            let context = try CaptureBitmap.context(CGSize(width: 220, height: 160))
            let bytes = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
            owner.pin(document: CaptureDocument(original: bytes, composite: bytes))
            let pin = try XCTUnwrap(owner.sessions.first)
            defer { owner.close(pin); owner.flush() }
            owner.showSampling(pin)
            let inspector = try XCTUnwrap(NSApp.windows.first {
                $0 is PinPanel && $0.isVisible && $0.title == "颜色参考"
            })
            owner.pointerDown(in: inspector)
            XCTAssertTrue(pin.tools.isVisible)
            let other = PinPanel()
            var delivered = false
            other.onClick = { _ in delivered = true; return true }
            other.setContentSize(CGSize(width: 60, height: 60))
            other.orderFrontRegardless()
            defer { other.close() }
            workspace.input.start()
            let event = try XCTUnwrap(NSEvent.mouseEvent(with: .leftMouseDown, location: CGPoint(x: 18, y: 19),
                modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: other.windowNumber,
                context: nil, eventNumber: 1, clickCount: 1, pressure: 1))
            NSApp.sendEvent(event)
            XCTAssertTrue(delivered)
            XCTAssertTrue(pin.sampling && inspector.isVisible && pin.panel.isVisible)
            XCTAssertFalse(pin.tools.isVisible || pin.closeControl?.isVisible == true)
            pin.hover(true)
            XCTAssertTrue(pin.tools.isVisible)
        }
    }
}
