import CoreGraphics
import XCTest

@testable import AndThen

final class FrozenDesktopGeometryTests: XCTestCase {
    private let left = CaptureScreen(
        id: 10, frame: CGRect(x: -8, y: -6, width: 8, height: 14), scale: 1, rotation: 90)
    private let upper = CaptureScreen(id: 11, frame: CGRect(x: 0, y: 0, width: 12, height: 8), scale: 2)
    private let lower = CaptureScreen(id: 12, frame: CGRect(x: 0, y: -5, width: 8, height: 5), scale: 1)
    private let red = CaptureColor(red: 1, green: 0, blue: 0)
    private let green = CaptureColor(red: 0, green: 1, blue: 0)
    private let blue = CaptureColor(red: 0, green: 0, blue: 1)

    private func display(
        _ screen: CaptureScreen, _ color: CaptureColor,
        size: CGSize? = nil, draw: (CGContext) -> Void = { _ in }
    ) throws -> FrozenDisplay {
        let pixels =
            size ?? screen.frame.size.applying(CGAffineTransform(scaleX: screen.scale, y: screen.scale))
        let context = try CaptureBitmap.context(pixels)
        context.setFillColor(color.color)
        context.fill(CGRect(origin: .zero, size: pixels))
        draw(context)
        return FrozenDisplay(screen: screen, image: try XCTUnwrap(context.makeImage()))
    }

    func testMixedScaleCropDoesNotSampleOutsideItsEdges() throws {
        let portrait = try display(left, red) { ctx in
            ctx.setFillColor(green.color)
            ctx.fill(CGRect(x: 4, y: 8, width: 4, height: 4))
        }
        let scene = FrozenDesktop(displays: [portrait, try display(upper, blue)], windows: [])
        let area = CGRect(x: -4, y: 2, width: 8, height: 4)
        let result = try scene.crop(area, includingPins: false)
        XCTAssertEqual(result.captureSize, CGSize(width: 16, height: 8))
        for (x, y) in [(0, 0), (0, 3), (0, 7), (4, 0), (4, 7), (7, 4)] {
            XCTAssertEqual(CaptureBitmap.pixel(result, x: x, yFromTop: y)?.hex, green.hex, "edge \(x),\(y)")
        }
        XCTAssertEqual(CaptureBitmap.pixel(result, x: 8, yFromTop: 4)?.hex, blue.hex)
    }

    func testFractionalWindowAtPhysicalEdgeMatchesAdvertisedSize() throws {
        let window = CGRect(x: -3.5, y: -6, width: 3.5, height: 6.5)
        let scene = FrozenDesktop(
            displays: [try display(left, green)],
            windows: [CaptureWindow(id: 2, frame: window, isPin: false)])
        let area = try XCTUnwrap(scene.windowTarget(at: CGPoint(x: -1, y: -4), includingPins: false)?.frame)
        let result = try scene.crop(area, includingPins: false)
        XCTAssertEqual(result.captureSize, CGSize(width: 4, height: 7))
        XCTAssertEqual(result.captureSize, scene.outputSize(area))
    }

    func testTransparentWindowMarginDoesNotChangeOriginalDisplayProfile() throws {
        let space = try XCTUnwrap(CGColorSpace(name: CGColorSpace.displayP3))
        let bitmap = try CaptureBitmap.context(left.frame.size, space: space)
        bitmap.setFillColor(red.color)
        bitmap.fill(CGRect(origin: .zero, size: left.frame.size))
        let display = FrozenDisplay(screen: left, image: try XCTUnwrap(bitmap.makeImage()))
        let scene = FrozenDesktop(displays: [display], windows: [])
        let area = CGRect(x: -10, y: 0, width: 6, height: 6)
        let result = try scene.crop(area, includingPins: false)
        XCTAssertEqual(result.colorSpace, display.image.colorSpace)
        XCTAssertNil(CaptureBitmap.pixel(result, x: 1, yFromTop: 3))
        XCTAssertNotNil(CaptureBitmap.pixel(result, x: 2, yFromTop: 3))
    }

    func testVerticalPixelExtentUsesActualFrozenHeight() throws {
        let data = try display(upper, green, size: CGSize(width: 24, height: 15)) { context in
            context.setFillColor(red.color)
            context.fill(CGRect(x: 0, y: 0, width: 24, height: 1))
        }
        let scene = FrozenDesktop(displays: [data], windows: [])
        let full = try scene.crop(upper.frame, includingPins: false)
        XCTAssertEqual(scene.outputSize(upper.frame), full.captureSize)
        let slice = try scene.crop(CGRect(x: 0, y: 0, width: 4, height: 2), includingPins: false)
        XCTAssertEqual(slice.height, 4)
        let p = data.pixel(CGPoint(x: 1, y: 0.1))
        XCTAssertEqual(
            CaptureBitmap.pixel(data.image, x: Int(p.x), yFromTop: Int(p.y))?.hex,
            CaptureBitmap.pixel(slice, x: 2, yFromTop: slice.height - 1)?.hex)
    }

    func testPointerOneRepresentableStepFromNegativeOrZeroEdgeIsSampleable() throws {
        let data = try display(left, red)
        let point = CGPoint(x: left.frame.maxX.nextDown, y: left.frame.maxY.nextDown)
        XCTAssertTrue(left.frame.contains(point))
        XCTAssertEqual(data.pixel(point), CGPoint(x: 7, y: 0))
    }
}

extension FrozenDesktopGeometryTests {
    func testThreeDisplaySeamsAndGapsAreIndependentOfEnumerationOrder() throws {
        let frames = try [display(left, red), display(upper, green), display(lower, blue)]
        let window = CGRect(x: -3.25, y: -6, width: 15.25, height: 13.75)
        for displays in [frames, Array(frames.reversed())] {
            let scene = FrozenDesktop(
                displays: displays, windows: [CaptureWindow(id: 5, frame: window, isPin: false)])
            let result = try scene.crop(window, includingPins: false)
            XCTAssertEqual(result.captureSize, CGSize(width: 31, height: 28))
            XCTAssertEqual(result.captureSize, scene.outputSize(window))
            // Every output pixel belongs to exactly one screen or a transparent gap.
            for y in 0..<28 {
                for x in 0..<31 {
                    let color: String? =
                        x < 7 ? red.hex : y < 16 ? green.hex : (x < 23 && y < 26 ? blue.hex : nil)
                    let actual = CaptureBitmap.pixel(result, x: x, yFromTop: y)?.hex
                    guard actual == color else {
                        return XCTFail(
                            "Unexpected pixel (\(x), \(y)): \(String(describing: actual)) instead of \(String(describing: color))"
                        )
                    }
                }
            }
            XCTAssertNil(scene.windowTarget(at: CGPoint(x: 10, y: -2), includingPins: false))
            XCTAssertNil(scene.windowTarget(at: CGPoint(x: 1, y: -5.5), includingPins: true))
            XCTAssertEqual(scene.windowTarget(at: CGPoint(x: -0.5, y: -5.5), includingPins: true)?.frame, window)
        }
    }

    func testNativeGridBesideScaledDisplayHasNoRepeatedColumnOrVerticalFlip() throws {
        let columns = try display(upper, green) { context in
            for x in 0..<12 {
                context.setFillColor((x.isMultiple(of: 2) ? blue : red).color)
                context.fill(CGRect(x: x, y: 10, width: 1, height: 4))
            }
        }
        let scene = FrozenDesktop(displays: [try display(left, green), columns], windows: [])
        let image = try scene.crop(CGRect(x: -3, y: 3, width: 9, height: 4), includingPins: false)
        for x in 0..<12 {
            let expected = x.isMultiple(of: 2) ? blue : red
            XCTAssertEqual(CaptureBitmap.pixel(image, x: x + 6, yFromTop: 0)?.hex, expected.hex)
            XCTAssertEqual(CaptureBitmap.pixel(image, x: x + 6, yFromTop: 4)?.hex, green.hex)
        }
    }

    func testFrozenPinLayersPreserveOpacityStackAndBaseAcrossDifferentScales() throws {
        let base = try [display(left, green), display(upper, green), display(lower, green)]
        let back = FrozenDisplay.PinLayer(
            rect: CGRect(x: -2, y: 1, width: 4, height: 4), alpha: 1,
            image: try display(left, red, size: CGSize(width: 4, height: 4)).image)
        let front = FrozenDisplay.PinLayer(
            rect: CGRect(x: -1, y: 2, width: 2, height: 2), alpha: 0.5,
            image: try display(left, blue, size: CGSize(width: 4, height: 4)).image)
        let frames = try base.map { try $0.addingPins([back, front]) }
        XCTAssertNil(frames[2].withPins)
        for (i, x) in [(0, -0.5), (1, 0.5)] {
            let frame = frames[i]
            XCTAssertTrue(frame.frame(false) === base[i].image)
            let point = frame.pixel(CGPoint(x: x, y: 2.5))
            let sample = try XCTUnwrap(
                CaptureBitmap.pixel(frame.frame(true), x: Int(point.x), yFromTop: Int(point.y)))
            XCTAssertEqual(sample.red, 0.5, accuracy: 0.005)
            XCTAssertEqual(sample.green, 0)
            XCTAssertEqual(sample.blue, 0.5, accuracy: 0.005)
            let outer = frame.pixel(CGPoint(x: x, y: 1.5))
            XCTAssertEqual(
                CaptureBitmap.pixel(frame.frame(true), x: Int(outer.x), yFromTop: Int(outer.y))?.hex, red.hex)
        }
        let scene = FrozenDesktop(displays: frames, windows: [])
        let off = try scene.crop(back.rect, includingPins: false)
        let on = try scene.crop(back.rect, includingPins: true)
        XCTAssertEqual(CaptureBitmap.pixel(off, x: 4, yFromTop: 3)?.hex, green.hex)
        XCTAssertEqual(
            CaptureBitmap.pixel(on, x: 4, yFromTop: 3)?.hex,
            CaptureBitmap.pixel(frames[1].frame(true), x: 0, yFromTop: 9)?.hex)
    }

    @MainActor func testAccessoryFilterAndPinFallbackAreBoundToVerifiedOwner() throws {
        let own = ProcessInfo.processInfo.processIdentifier
        let freezer = ScreenKitFreezer(excludedAccessories: { [10, 11, 12, 13] })
        let layers = ScreenKitFreezer.Layers(
            visible: [13, 14, 15], temporary: freezer.excludedAccessories(),
            owners: [10: own, 11: own + 1, 13: own, 14: own, 15: own + 1])
        XCTAssertEqual(layers.accessories, [10, 13])
        XCTAssertEqual(layers.pins, [14])
        XCTAssertEqual(layers.requested, [14, 15])
        XCTAssertFalse(layers.selectable(10, normalLayer: true))
        XCTAssertFalse(layers.selectable(13, normalLayer: true))
        XCTAssertTrue(layers.selectable(11, normalLayer: true))
        XCTAssertTrue(layers.selectable(14, normalLayer: false))
        XCTAssertFalse(layers.selectable(15, normalLayer: false))
        XCTAssertEqual(layers.exclusions(available: false, includingPins: true), [10, 13])
        XCTAssertEqual(layers.exclusions(available: false, includingPins: false), [10, 13, 14])
        XCTAssertEqual(layers.exclusions(available: true, includingPins: true), [10, 13, 14])
        XCTAssertThrowsError(
            try ScreenKitFreezer.canTogglePins(
                visible: layers.requested, excluded: layers.pins, layerCount: 1, includingPins: false))
    }

    func testRepeatMatchesIdentityAfterOriginShiftButRejectsChangesInTheGap() throws {
        let layout = [left, upper, lower]
        let rect = CGRect(x: -2, y: -6, width: 12, height: 12)
        let saved = try JSONDecoder().decode(
            CaptureRegion.self,
            from: JSONEncoder().encode(CaptureRegion(rect: rect, screens: layout)))
        var moved = layout.reversed().map { original in
            var next = original
            next.id += 100
            next.frame = original.frame.offsetBy(dx: 5, dy: 8)
            return next
        }
        XCTAssertEqual(saved.resolved(in: moved), rect.offsetBy(dx: 5, dy: 8))
        moved.append(CaptureScreen(id: 40, frame: CGRect(x: 13, y: 3, width: 2, height: 5), scale: 1))
        XCTAssertNil(saved.resolved(in: moved))
        XCTAssertFalse(CaptureScreen.sameLayout([left, left], [left, upper]))
        XCTAssertFalse(CaptureScreen.sameLayout([left, left], [left, left]))
    }
}
