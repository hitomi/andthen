import XCTest
@testable import AndThen

final class PinRestorationTests: XCTestCase {
    private let screens = [
        PinScreen(id: "top", area: CGRect(x: 0, y: 0, width: 3840, height: 2160)),
        PinScreen(id: "portrait", area: CGRect(x: -2160, y: -1680, width: 2160, height: 3840)),
        PinScreen(id: "lower", area: CGRect(x: 0, y: -1600, width: 2560, height: 1600))
    ]
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    private func folded(width: CGFloat, height: CGFloat) -> PinState {
        let original = CGRect(x: 88, y: 200, width: width, height: height)
        let icon = CGRect(x: original.minX, y: original.maxY - 48, width: 48, height: 48)
        return PinState(placement: PinPlacement(original, screens: screens),
                        icon: PinPlacement(icon, screens: screens), pass: true)
    }

    func testFoldedDragAcrossNarrowDisplayRetainsPreferredSizeAndAnchorThroughRestart() throws {
        var pin = folded(width: 2800, height: 1200)
        let before = pin.placement.frame.size
        let drag = CGRect(x: -1600, y: 480, width: 48, height: 48)
        pin.rememberMove(drag, screens: screens)
        let data = try PropertyListEncoder().encode(pin)
        var reopened = try PropertyListDecoder().decode(PinState.self, from: data)
        let fitted = reopened.placement.resolved(on: screens)
        XCTAssertTrue(screens[1].area.contains(fitted))
        XCTAssertEqual(fitted.maxY, drag.maxY, accuracy: 0.001)
        XCTAssertFalse(reopened.allowsPass)
        var rotated = screens
        rotated[1].area = CGRect(x: -3840, y: 0, width: 3840, height: 2160)
        XCTAssertEqual(reopened.placement.resolved(on: rotated).size, before)
        let returned = CGRect(x: 84, y: 1900, width: 48, height: 48)
        reopened.rememberMove(returned, screens: screens)
        reopened.icon = nil
        XCTAssertTrue(reopened.allowsPass)
        XCTAssertEqual(reopened.placement.resolved(on: screens).size, before)
    }

    func testMissingDisplayUsesSameFallbackForMovedIconAndExpandedPin() throws {
        var pin = folded(width: 1800, height: 280)
        let drag = CGRect(x: 220, y: -328, width: 48, height: 48)
        pin.rememberMove(drag, screens: screens)
        let remaining = Array(screens.prefix(2))
        let icon = try XCTUnwrap(pin.icon?.resolved(on: remaining))
        XCTAssertTrue(screens[1].area.contains(icon))
        XCTAssertTrue(screens[1].area.contains(pin.placement.resolved(on: remaining)))
        pin.rememberMove(icon, screens: [])
        XCTAssertEqual(pin.placement.resolved(on: screens), CGRect(x: 220, y: -560, width: 1800, height: 280))
        XCTAssertEqual(pin.icon?.resolved(on: screens), drag)
    }

    func testClippedEdgeCannotSuppressAVisibleAlignmentHint() {
        let screen = screens[0].area
        let moving = CGRect(x: -60, y: 240, width: 400, height: 180)
        let nearby = CGRect(x: -60, y: 468, width: 403, height: 210)
        let result = PinAlignment.guides(for: moving, near: [nearby], within: screen)
        XCTAssertEqual(result.map(\.midX), [343])
        XCTAssertTrue(PinAlignment.guides(for: moving.offsetBy(dx: -500, dy: 0), near: [nearby], within: screen).isEmpty)
    }

    func testRepeatedMovesOnlyWriteStateAndRecoverIndependentEditedCopy() throws {
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let context = try CaptureBitmap.context(CGSize(width: 480, height: 360))
        let bytes = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        context.setFillColor(CaptureColor.scarlet.color)
        context.fill(CGRect(x: 0, y: 0, width: 30, height: 40))
        let edited = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        let markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 0.1, height: 0.2)]).encoded()
        let source = UUID()
        let frame = PinPlacement(CGRect(x: 10, y: 20, width: 480, height: 360), screens: screens)
        var pin = PinState(sourceID: source, placement: frame)
        let sibling = PinState(sourceID: source, placement: frame)
        try recovery.save(pin, document: CaptureDocument(original: bytes, composite: edited, markup: markup))
        try recovery.save(sibling, document: CaptureDocument(original: bytes, composite: bytes))
        try store.db.run("""
            CREATE TEMP TRIGGER no_image_rewrites BEFORE INSERT ON preferences
            WHEN NEW.namespace='pin-document'
            BEGIN SELECT RAISE(ABORT, '移动不应改写图片'); END
            """)
        for i in 1...60 {
            let host = screens[i % screens.count]
            pin.rememberMove(CGRect(x: host.area.minX + CGFloat(i), y: host.area.minY + 30,
                                    width: 480, height: 360), screens: screens)
            try recovery.save(pin, document: nil)
        }
        try recovery.remove(sibling.id)
        let restored = try PinRecovery(store: LibraryStore(root: root)).restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(restored.count, 1)
        XCTAssertEqual(restored.first?.0.id, pin.id)
        XCTAssertEqual(restored.first?.0.placement.frame, pin.placement.frame)
        XCTAssertEqual(restored.first?.1?.original, bytes)
        XCTAssertEqual(restored.first?.1?.composite, edited)
        XCTAssertEqual(restored.first?.1?.markup, markup)
    }

    func testPartialRetryDoesNotBlockHealthyWindowsOrLeaveClosedCopies() throws {
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let frame = PinPlacement(CGRect(x: 100, y: 100, width: 240, height: 180), screens: screens)
        let windows = (0..<18).map { PinState(text: "贴文 \($0)", placement: frame) }
        for pin in windows { try recovery.save(pin, document: nil) }
        try store.db.run("PRAGMA query_only=ON")
        for (index, window) in windows.enumerated() {
            var pin = window
            if index % 3 == 0 {
                XCTAssertThrowsError(try recovery.remove(pin.id))
            } else {
                pin.opacity = 0.55
                XCTAssertThrowsError(try recovery.save(pin, document: nil))
            }
        }
        try store.db.run("PRAGMA query_only=OFF")
        let blocked = windows.indices.filter { $0 % 3 == 1 }.map { "'\(windows[$0].id.uuidString)'" }
        try store.db.run("""
            CREATE TEMP TRIGGER reject_subset BEFORE INSERT ON preferences
            WHEN NEW.namespace='pin-state' AND NEW.key IN (\(blocked.joined(separator: ",")))
            BEGIN SELECT RAISE(ABORT, '模拟个别贴窗写入失败'); END
            """)
        XCTAssertThrowsError(try recovery.retryFailedWrites())
        let partial = try recovery.restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(partial.count, 12)
        XCTAssertEqual(partial.filter { $0.0.opacity == 0.55 }.count, 6)
        try store.db.run("DROP TRIGGER reject_subset")
        try recovery.retryFailedWrites()
        let restored = try PinRecovery(store: LibraryStore(root: root)).restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(restored.count, 12)
        XCTAssertTrue(restored.allSatisfy { $0.0.opacity == 0.55 })
    }
}
