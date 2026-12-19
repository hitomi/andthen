import XCTest
@testable import AndThen

final class PinLayoutRecoveryTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private let main = PinScreen(id: "main", area: CGRect(x: 0, y: 0, width: 1920, height: 1080))
    private let portrait = PinScreen(id: "portrait", area: CGRect(x: -720, y: -420, width: 720, height: 1280))
    private let lower = PinScreen(id: "lower", area: CGRect(x: 0, y: -700, width: 900, height: 700))

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    func testComparisonUsesFreeCornerInsteadOfStackingOverSourceAndInspector() {
        let source = CGRect(x: 150, y: -600, width: 420, height: 280)
        let inspector = CGRect(x: 500, y: -300, width: 180, height: 220)
        let next = lower.comparison(nextTo: source, avoiding: [inspector])
        XCTAssertTrue(lower.area.contains(next))
        XCTAssertEqual(next.size, source.size)
        XCTAssertFalse(next.intersects(source) || next.intersects(inspector))
    }

    func testCrowdedReferenceCopiesRetainDistinctOriginsAcrossReorderingAndRestart() throws {
        let screens = [main, portrait, lower]
        let context = try CaptureBitmap.context(CGSize(width: 24, height: 36))
        let bytes = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        let document = CaptureDocument(original: bytes, composite: bytes)
        let recovery = PinRecovery(store: try LibraryStore(root: root))
        var frames = [CGRect]()
        var states = [PinState]()
        for n in 0..<4 {
            let frame = n == 0 ? portrait.area : portrait.comparison(nextTo: portrait.area, avoiding: Array(frames.dropFirst()))
            XCTAssertTrue(portrait.area.contains(frame))
            XCTAssertFalse(frames.contains { frame.contains($0) })
            XCTAssertEqual(frame.width / frame.height, portrait.area.width / portrait.area.height, accuracy: 1e-9)
            var state = PinState(placement: PinPlacement(frame, screens: screens), hidden: true)
            state.sampling.visible = n.isMultiple(of: 2)
            state.sampling.points = [PinSample(x: n, y: 7)]
            try recovery.save(state, document: document)
            states.append(state)
            frames.append(frame)
        }
        try recovery.remove(states.remove(at: 1).id)
        let shifted = screens.reversed().map { PinScreen(id: $0.id, area: $0.area.offsetBy(dx: 720, dy: 420)) }
        let reopened = try PinRecovery(store: LibraryStore(root: root)).restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(reopened.count, states.count)
        var restored = [CGRect]()
        for (state, copy) in reopened {
            let original = try XCTUnwrap(states.first { $0.id == state.id })
            let frame = state.placement.resolved(on: shifted)
            XCTAssertFalse(restored.contains(frame))
            restored.append(frame)
            XCTAssertEqual(copy?.original, bytes)
            XCTAssertEqual(state.sampling.visible, original.sampling.visible)
            XCTAssertEqual(state.sampling.points, original.sampling.points)
            XCTAssertEqual(frame.minX, original.placement.frame.minX + 720, accuracy: 0.001)
            XCTAssertEqual(frame.minY, original.placement.frame.minY + 420, accuracy: 0.001)
        }
    }

    func testFoldedExpansionAtNegativeEdgeNeverRoundsOutsideVisibleArea() throws {
        let screens = [portrait, main, lower]
        let preferred = CGRect(x: 26, y: 200, width: 1031, height: 511)
        XCTAssertTrue(portrait.area.contains(portrait.fit(preferred)))
        let icon = CGRect(x: 26, y: 663, width: 48, height: 48)
        var pin = PinState(text: "参考", placement: PinPlacement(preferred, screens: screens),
                           icon: PinPlacement(icon, screens: screens), pass: true, hidden: true)
        pin.rememberMove(CGRect(x: -112, y: 400, width: 48, height: 48), screens: screens)
        let recovery = PinRecovery(store: try LibraryStore(root: root))
        try recovery.save(pin, document: nil)
        var state = try XCTUnwrap(recovery.restore { XCTFail($0.localizedDescription) }.first?.0)
        XCTAssertFalse(state.allowsPass)
        let fallback = [main, lower]
        XCTAssertTrue(main.area.contains(try XCTUnwrap(state.icon?.resolved(on: fallback))))
        XCTAssertEqual(state.placement.resolved(on: fallback).size, preferred.size)
        state.icon = nil
        XCTAssertTrue(state.allowsPass)
        let expanded = state.placement.resolved(on: screens)
        XCTAssertTrue(portrait.area.contains(expanded))
        XCTAssertEqual(expanded.width, portrait.area.width)
        XCTAssertEqual(state.placement.frame.size, preferred.size)
    }
}
