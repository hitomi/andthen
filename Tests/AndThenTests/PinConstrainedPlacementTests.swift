import XCTest
@testable import AndThen

final class PinConstrainedPlacementTests: XCTestCase {
    private let wide = PinScreen(id: "main", area: CGRect(x: 0, y: 0, width: 1920, height: 1080))
    private let tall = PinScreen(id: "side", area: CGRect(x: -320, y: -180, width: 320, height: 800))
    private let rotated = PinScreen(id: "side", area: CGRect(x: -800, y: 120, width: 800, height: 320))

    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    private func reopen(_ state: PinState, document: CaptureDocument? = nil) throws -> PinState {
        try PinRecovery(store: LibraryStore(root: root)).save(state, document: document)
        let recovery = PinRecovery(store: try LibraryStore(root: root))
        let restored = try XCTUnwrap(recovery.restore { XCTFail($0.localizedDescription) }.first)
        XCTAssertEqual(restored.0.id, state.id)
        return restored.0
    }

    func testFirstPinOnNarrowDisplayOnlyTemporarilyShrinksAfterRotationAndDrag() throws {
        let preferred = CGSize(width: 520, height: 260)
        let placement = PinController.placement(size: preferred, capture: nil, selection: nil,
            mouse: CGPoint(x: -260, y: 350), index: 0, screens: [wide, tall])
        let image = try CaptureBitmap.context(preferred)
        let png = try CaptureBitmap.png(XCTUnwrap(image.makeImage()))
        var pin = try reopen(PinState(placement: placement, hidden: true),
                             document: CaptureDocument(original: png, composite: png))
        let visible = pin.displayFrame(on: [wide, tall])
        XCTAssertTrue(tall.area.contains(visible))
        XCTAssertEqual(visible.size, CGSize(width: 320, height: 160))
        let enlarged = pin.displayFrame(on: [rotated, wide])
        XCTAssertEqual(enlarged.size, preferred)
        XCTAssertTrue(rotated.area.contains(enlarged))
        let moved = CGRect(origin: CGPoint(x: 150, y: 410), size: visible.size)
        pin.rememberMove(moved, screens: [wide, tall])
        let restored = try reopen(pin).displayFrame(on: [wide, tall])
        XCTAssertEqual(restored.size, preferred)
        XCTAssertEqual(restored.maxY, moved.maxY, accuracy: 0.001)
    }

    func testFoldedFirstPinNearSelectionRecoversPreferredSizeAfterMovingIcon() throws {
        let preferred = CGSize(width: 350, height: 210)
        let selection = CGRect(x: -220, y: 280, width: 100, height: 20)
        let placement = PinController.placement(size: preferred, capture: nil, selection: selection,
            mouse: .zero, index: 1, screens: [wide, tall])
        let preview = placement.resolved(on: [wide, tall])
        XCTAssertTrue(tall.area.contains(preview))
        XCTAssertFalse(preview.intersects(selection))
        let icon = PinPlacement(PinState.iconFrame(for: preview), screens: [wide, tall])
        var pin = PinState(text: "折叠参考", placement: placement, icon: icon, pass: true, hidden: true)
        let drag = CGRect(x: 500, y: 600, width: 48, height: 48)
        pin.rememberMove(drag, screens: [wide, tall])
        var reopened = try reopen(pin)
        let folded = reopened.displayFrame(on: [wide, tall])
        XCTAssertEqual(folded.minX, drag.minX, accuracy: 0.001)
        XCTAssertEqual(folded.minY, drag.minY, accuracy: 0.001)
        XCTAssertEqual(folded.size, drag.size)
        XCTAssertFalse(reopened.allowsPass)
        reopened.icon = nil
        let content = reopened.displayFrame(on: [wide, tall])
        XCTAssertEqual(content.size, preferred)
        XCTAssertEqual(content.minX, drag.minX, accuracy: 0.001)
        XCTAssertEqual(content.maxY, drag.maxY, accuracy: 0.001)
        XCTAssertTrue(reopened.allowsPass)
    }

    func testNearlyFullDisplayStillLeavesSourceAndCopiesReachable() {
        for inset in [0.5, 1, 4] {
            let original = tall.area.insetBy(dx: inset, dy: inset)
            var copies = [CGRect]()
            for _ in 0..<3 {
                let next = tall.comparison(nextTo: original, avoiding: copies)
                XCTAssertTrue(tall.area.contains(next))
                XCTAssertEqual(next.width / next.height, original.width / original.height, accuracy: 1e-9)
                XCTAssertFalse(([original] + copies).contains { next.insetBy(dx: -8, dy: -8).contains($0) })
                copies.append(next)
            }
        }
    }

    func testOneFreeAxisKeepsComparisonAtSourceZoom() {
        let source = tall.area.insetBy(dx: 0, dy: 48)
        let copy = tall.comparison(nextTo: source, avoiding: [])
        XCTAssertEqual(copy.size, source.size)
        XCTAssertTrue(tall.area.contains(copy))
        XCTAssertGreaterThan(abs(copy.minY - source.minY), 8)
    }
}
