import XCTest
@testable import AndThen

final class PinPlacementIntegrityTests: XCTestCase {
    private let main = PinScreen(id: "main", area: CGRect(x: 0, y: 0, width: 3840, height: 2160))
    private let lower = PinScreen(id: "lower", area: CGRect(x: 0, y: -1600, width: 2560, height: 1600))
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    func testFoldedDropUsesPhysicalOverlapBeforeAvoidingTheDock() throws {
        let left = PinScreen(id: "left", area: CGRect(x: -2154, y: -1674, width: 2148, height: 3800),
                             displayFrame: CGRect(x: -2160, y: -1680, width: 2160, height: 3840))
        let right = PinScreen(id: main.id, area: CGRect(x: 90, y: 6, width: 3744, height: 2120),
                              displayFrame: main.area)
        let screens = [left, right, lower]
        let pin = PinPlacement(CGRect(x: -640, y: 700, width: 500, height: 340), screens: screens)
        var state = PinState(text: "笔记", placement: pin, icon: pin, pass: true)
        state.rememberMove(CGRect(x: -9, y: 420, width: 48, height: 48), screens: screens)
        try PinRecovery(store: LibraryStore(root: root)).save(state, document: nil)
        let session = PinRecovery(store: try LibraryStore(root: root))
        let recovered = try XCTUnwrap(session.restore { XCTFail($0.localizedDescription) }.first?.0)
        XCTAssertEqual(recovered.icon?.screenID, right.id)
        XCTAssertTrue(right.area.contains(try XCTUnwrap(recovered.icon?.resolved(on: screens))))
        XCTAssertTrue(right.area.contains(recovered.placement.resolved(on: screens)))
        XCTAssertFalse(recovered.allowsPass)
        XCTAssertEqual(PinScreen.best(for: CGRect(x: 0, y: 420, width: 0, height: 0), screens: screens)?.id, right.id)
    }

    func testDisconnectUsesTheMovedPreviewNotTheUnscaledPixelsAsItsAnchor() throws {
        let narrow = PinScreen(id: "narrow", area: CGRect(x: -720, y: -1040, width: 720, height: 1280))
        let all = [main, narrow, lower]
        let source = CGRect(x: 100, y: 220, width: 3200, height: 1600)
        var pin = PinState(placement: PinPlacement(source, screens: all))
        let moved = CGRect(x: -720, y: -640, width: 720, height: 360)
        pin.rememberMove(moved, screens: all)
        let saved = try PropertyListDecoder().decode(PinState.self, from: PropertyListEncoder().encode(pin))
        let fallback = saved.placement.resolved(on: [main, lower])
        XCTAssertTrue(lower.area.contains(fallback))
        XCTAssertEqual(fallback.maxY, moved.maxY)
        XCTAssertEqual(saved.placement.frame.size, source.size)
        XCTAssertEqual(saved.placement.resolved(on: all), moved)
    }

    func testCaptureWhollyBehindDockTemporarilyBecomesReachable() {
        let source = CGRect(x: 820, y: 13, width: 128, height: 26)
        let pin = PinPlacement(source, screens: [main], fromCapture: true)
        let dock = PinScreen(id: main.id, area: CGRect(x: 6, y: 82, width: 3828, height: 2040),
                             displayFrame: main.area)
        let reachable = pin.resolved(on: [dock])
        XCTAssertTrue(dock.area.contains(reachable))
        XCTAssertEqual(reachable.size, source.size)
        XCTAssertEqual(pin.resolved(on: [main]), source)
        let whole = PinPlacement(main.area, screens: [main], fromCapture: true)
        XCTAssertEqual(whole.resolved(on: [dock]), main.area)
    }

    func testMissingEditedImageOrSwappedCopyCannotReviveTheUneditedSource() throws {
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let placement = PinPlacement(CGRect(x: 50, y: 100, width: 92, height: 120), screens: [main])
        let states = (0..<4).map { _ in PinState(placement: placement) }
        let context = try CaptureBitmap.context(CGSize(width: 92, height: 120))
        let original = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        context.setFillColor(CaptureColor.scarlet.color)
        context.fill(CGRect(x: 0, y: 0, width: 92, height: 120))
        let marked = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        let markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 1, height: 1)]).encoded()
        let doc = CaptureDocument(original: original, composite: marked, markup: markup)
        for state in states { try recovery.save(state, document: doc) }
        let keys = states.map { $0.id.uuidString }
        func removing(_ field: String, from key: String) throws -> Data {
            let bytes = try XCTUnwrap(store.value(namespace: "pin-document", key: key))
            var fields = try XCTUnwrap(PropertyListSerialization.propertyList(from: bytes, format: nil) as? [String: Any])
            XCTAssertNotNil(fields.removeValue(forKey: field))
            return try PropertyListSerialization.data(fromPropertyList: fields, format: .binary, options: 0)
        }
        let swapped = try XCTUnwrap(store.value(namespace: "pin-document", key: keys[0]))
        try store.setValues([
            ("pin-document", keys[0], removing("composite", from: keys[0])),
            ("pin-document", keys[1], swapped),
            ("pin-document", keys[2], removing("markup", from: keys[2]))
        ])
        var issues = 0
        let saved = try recovery.restore { _ in issues += 1 }
        XCTAssertEqual(issues, 3)
        XCTAssertEqual(saved.map { $0.0.id }, [states[3].id])
        XCTAssertEqual(saved.first?.1?.composite, marked)
        XCTAssertEqual(saved.first?.1?.markup, markup)
        XCTAssertEqual(try store.values(namespace: "pin-document").count, 4)
    }

    func testPreviousFormatAndUneditedCopiesCanStillRestoreWithoutComposite() throws {
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let placement = PinPlacement(CGRect(x: 55, y: 30, width: 92, height: 120), screens: [main])
        let context = try CaptureBitmap.context(CGSize(width: 92, height: 120))
        let original = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        let document = CaptureDocument(original: original, composite: original)
        let legacy = PinState(placement: placement)
        try recovery.save(legacy, document: document)
        try recovery.save(PinState(placement: placement), document: document)
        let key = legacy.id.uuidString
        let bytes = try XCTUnwrap(store.value(namespace: "pin-document", key: key))
        var fields = try XCTUnwrap(PropertyListSerialization.propertyList(from: bytes, format: nil) as? [String: Any])
        XCTAssertNil(fields["composite"])
        XCTAssertNotNil(fields.removeValue(forKey: "contents"))
        let old = try PropertyListSerialization.data(fromPropertyList: fields, format: .binary, options: 0)
        try store.setValues([("pin-document", key, old)])
        let restored = try recovery.restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(restored.count, 2)
        XCTAssertTrue(restored.allSatisfy { $0.1?.composite == original })
    }
}
