import XCTest
@testable import AndThen

final class PinRecoveryBoundaryTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private let screens = [
        PinScreen(id: "portrait", area: CGRect(x: -900, y: -640, width: 900, height: 1600)),
        PinScreen(id: "upper", area: CGRect(x: 0, y: 0, width: 1600, height: 960)),
        PinScreen(id: "lower", area: CGRect(x: 0, y: -720, width: 1280, height: 720))
    ]

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    func testSameLengthSubstitutionAndMissingLegacyCompositeStayQuarantined() throws {
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let rect = CGRect(x: 0, y: 0, width: 32, height: 32)
        let context = try CaptureBitmap.context(rect.size)
        var before = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        context.setFillColor(CaptureColor.scarlet.color)
        context.fill(rect)
        var after = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        // Trailing padding preserves the two PNGs' distinct valid pixels.
        let length = max(before.count, after.count)
        before.append(Data(count: length - before.count))
        after.append(Data(count: length - after.count))
        XCTAssertNotEqual(before, after)
        XCTAssertEqual(try CaptureBitmap.image(before).width, try CaptureBitmap.image(after).width)
        let mask = CaptureMark(tool: .mask, start: .zero, end: CGPoint(x: 32, y: 32))
        let document = CaptureDocument(original: before, composite: after,
                                       markup: try CaptureMarkup(marks: [mask]).encoded())
        let placement = PinPlacement(rect, screens: screens)
        let pins = (0..<3).map { _ in PinState(placement: placement, hidden: true) }
        for pin in pins { try recovery.save(pin, document: document) }
        for (i, pin) in pins.prefix(2).enumerated() {
            let key = pin.id.uuidString
            let data = try XCTUnwrap(store.value(namespace: "pin-document", key: key))
            var copy = try XCTUnwrap(PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any])
            if i == 0 {
                copy["composite"] = before
            } else {
                copy.removeValue(forKey: "contents")
                copy.removeValue(forKey: "composite")
            }
            let damaged = try PropertyListSerialization.data(fromPropertyList: copy, format: .binary, options: 0)
            try store.setValues([("pin-document", key, damaged)])
        }
        var issues = 0
        let result = try recovery.restore { _ in issues += 1 }
        XCTAssertEqual(issues, 2)
        XCTAssertEqual(result.map { $0.0.id }, [pins[2].id])
        XCTAssertEqual(result.first?.1?.composite, after)
        XCTAssertEqual(try store.values(namespace: "pin-document").count, 3)
    }

    func testMixedScaleCropReopensAtItsSourcePointsAfterChangingMainDisplay() throws {
        let inputs = [
            CaptureScreen(id: 1, frame: CGRect(x: -90, y: -64, width: 90, height: 160), scale: 1, rotation: 90),
            CaptureScreen(id: 2, frame: CGRect(x: 0, y: 0, width: 160, height: 96), scale: 2),
            CaptureScreen(id: 3, frame: CGRect(x: 0, y: -72, width: 128, height: 72), scale: 1)
        ]
        let displays = try inputs.map { screen in
            let size = CGSize(width: screen.frame.width * screen.scale, height: screen.frame.height * screen.scale)
            let context = try CaptureBitmap.context(size)
            context.setFillColor(CaptureColor.scarlet.color)
            context.fill(CGRect(origin: .zero, size: size))
            return FrozenDisplay(screen: screen, image: try XCTUnwrap(context.makeImage()))
        }
        let frame = CGRect(x: -32.5, y: -69.5, width: 82, height: 104)
        let image = try FrozenDesktop(displays: displays, windows: []).crop(frame, includingPins: false)
        XCTAssertEqual(image.captureSize, CGSize(width: 164, height: 208))
        XCTAssertNil(CaptureBitmap.pixel(image, x: 5, yFromTop: 205))
        let hosts = inputs.map { PinScreen(id: $0.identity, area: $0.frame) }
        let pin = PinController.placement(size: image.captureSize, capture: frame, selection: nil,
                                          mouse: .zero, index: 0, screens: hosts)
        let bytes = try CaptureBitmap.png(image)
        let recovery = PinRecovery(store: try LibraryStore(root: root))
        try recovery.save(PinState(placement: pin, hidden: true),
                          document: CaptureDocument(original: bytes, composite: bytes, screenRect: frame))
        let restored = try XCTUnwrap(recovery.restore { XCTFail($0.localizedDescription) }.first?.0)
        let relocated = hosts.reversed().map { PinScreen(id: $0.id, area: $0.area.offsetBy(dx: 90, dy: 64)) }
        XCTAssertEqual(restored.placement.resolved(on: relocated), frame.offsetBy(dx: 90, dy: 64))
        XCTAssertEqual(restored.placement.resolved(on: hosts), frame)
    }

    func testCaptureLayoutCannotReopenAnOversizedOffDesktopFrame() throws {
        let frame = CGRect(x: -320.5, y: -120.5, width: 820, height: 460)
        var pin = PinPlacement(frame, screens: screens, fromCapture: true)
        let translated = screens.reversed().map {
            PinScreen(id: $0.id, area: $0.area.offsetBy(dx: 900, dy: 640))
        }
        XCTAssertEqual(pin.resolved(on: translated), frame.offsetBy(dx: 900, dy: 640))
        pin.frame.size = CGSize(width: 800_000, height: 900_000)
        let fallback = pin.resolved(on: translated)
        XCTAssertTrue(translated.contains { $0.area.contains(fallback) })
    }

    func testNewDisplayInTransparentGapDoesNotHideBothCapturedEdgesUnderMenuBars() {
        let left = CGRect(x: -900, y: 0, width: 900, height: 600)
        let right = CGRect(x: 500, y: 0, width: 900, height: 600)
        let original = [PinScreen(id: "left", area: left), PinScreen(id: "right", area: right)]
        let frame = CGRect(x: -35.5, y: 576.5, width: 568, height: 18)
        let capture = PinPlacement(frame, screens: original, fromCapture: true)
        var changed = original.map { screen in
            var visible = screen.area
            visible.size.height -= 32
            return PinScreen(id: screen.id, area: visible, displayFrame: screen.area)
        }
        changed.append(PinScreen(id: "middle", area: CGRect(x: 0, y: 0, width: 500, height: 900)))
        let accessible = capture.resolved(on: changed)
        XCTAssertEqual(accessible.size, frame.size)
        XCTAssertTrue(changed[0].area.contains(accessible))
        XCTAssertEqual(capture.resolved(on: original), frame)
    }

    func testTinyFoldedIconAndInvisibleTextUseSupportedControlSizesOnRestore() throws {
        let recovery = PinRecovery(store: try LibraryStore(root: root))
        let frame = CGRect(x: -420, y: -212, width: 240, height: 160)
        let icon = CGRect(x: -52, y: 400, width: 0.1, height: 0.2)
        let pin = PinState(text: "参考", placement: PinPlacement(frame, screens: screens),
                           icon: PinPlacement(icon, screens: screens), opacity: 0,
                           fontSize: 1_200_000, pass: true, hidden: true)
        try recovery.save(pin, document: nil)
        var state = try XCTUnwrap(recovery.restore { XCTFail($0.localizedDescription) }.first?.0)
        let bounds = try XCTUnwrap(state.icon?.resolved(on: screens))
        XCTAssertEqual(bounds.size, CGSize(width: 48, height: 48))
        XCTAssertTrue(screens[0].area.contains(bounds))
        XCTAssertFalse(state.allowsPass)
        state.icon = nil
        XCTAssertTrue(state.allowsPass)
        XCTAssertEqual(state.placement.resolved(on: screens), frame)
        XCTAssertTrue((10...48).contains(state.fontSize))
        XCTAssertTrue((0.15...1).contains(state.opacity))
    }
}
