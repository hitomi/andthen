import CoreGraphics
import XCTest
@testable import AndThen

final class FrozenPixelBoundaryTests: XCTestCase {
    private let portrait = CaptureScreen(
        id: 11, frame: CGRect(x: -16, y: -8, width: 16, height: 24), scale: 1, rotation: 90)
    private let upper = CaptureScreen(id: 12, frame: CGRect(x: 0, y: 0, width: 16, height: 16), scale: 2)
    private let lower = CaptureScreen(id: 13, frame: CGRect(x: 0, y: -7, width: 12, height: 7), scale: 1)
    private let red = CaptureColor(red: 1, green: 0, blue: 0)
    private let green = CaptureColor(red: 0, green: 1, blue: 0)
    private let blue = CaptureColor(red: 0, green: 0, blue: 1)

    private func frame(_ screen: CaptureScreen, draw: (CGContext) -> Void = { _ in }) throws -> FrozenDisplay {
        let size = CGSize(width: screen.frame.width * screen.scale, height: screen.frame.height * screen.scale)
        let context = try CaptureBitmap.context(size)
        context.setFillColor(red.color)
        context.fill(CGRect(origin: .zero, size: size))
        draw(context)
        return FrozenDisplay(screen: screen, image: try XCTUnwrap(context.makeImage()))
    }

    func testFractionalWindowCannotIncludeOutsideRowsOrColumns() throws {
        let pixels = try frame(portrait) { context in
            context.setFillColor(green.color)
            context.fill(CGRect(x: 1, y: 20, width: 3, height: 3))
        }
        // x = 1.5...4 and yFromTop = 1.5...4 in source pixels. The red
        // row and column starting at pixel 4 are wholly outside the window.
        let rect = CGRect(x: -14.5, y: 12, width: 2.5, height: 2.5)
        let window = CaptureWindow(id: 99, frame: rect, isPin: false)
        let scene = FrozenDesktop(displays: [pixels], windows: [window])
        let snap = try XCTUnwrap(scene.windowTarget(at: CGPoint(x: -14, y: 13), includingPins: false)?.frame)
        let image = try scene.crop(snap, includingPins: false)
        XCTAssertEqual(image.captureSize, CGSize(width: 3, height: 3))
        for x in 0..<3 {
            for y in 0..<3 {
                XCTAssertEqual(CaptureBitmap.pixel(image, x: x, yFromTop: y)?.hex, green.hex)
            }
        }
    }

    func testNativeGridAfterFractionalHorizontalAndVerticalSeams() throws {
        let columns = try frame(upper) { context in
            for x in 0..<8 {
                context.setFillColor((x.isMultiple(of: 2) ? blue : green).color)
                context.fill(CGRect(x: x, y: 0, width: 1, height: 32))
            }
        }
        let rows = try frame(upper) { context in
            for y in 0..<8 {
                context.setFillColor((y.isMultiple(of: 2) ? blue : green).color)
                context.fill(CGRect(x: 0, y: y, width: 32, height: 1))
            }
        }
        let left = FrozenDesktop(displays: [try frame(portrait), columns], windows: [])
        let bottom = FrozenDesktop(displays: [rows, try frame(lower)], windows: [])
        let horizontal = try left.crop(CGRect(x: -3.25, y: 1, width: 6, height: 4), includingPins: false)
        let vertical = try bottom.crop(CGRect(x: 1, y: -3.25, width: 4, height: 6), includingPins: false)
        XCTAssertEqual(horizontal.captureSize, CGSize(width: 12, height: 8))
        XCTAssertEqual(vertical.captureSize, CGSize(width: 8, height: 12))
        for i in 0..<5 {
            let expected = i.isMultiple(of: 2) ? blue : green
            XCTAssertEqual(CaptureBitmap.pixel(horizontal, x: 7 + i, yFromTop: 4)?.hex, expected.hex)
            XCTAssertEqual(CaptureBitmap.pixel(vertical, x: 4, yFromTop: 4 - i)?.hex, expected.hex)
        }
        XCTAssertEqual(CaptureBitmap.pixel(horizontal, x: 6, yFromTop: 4)?.hex, red.hex)
        XCTAssertEqual(CaptureBitmap.pixel(vertical, x: 4, yFromTop: 5)?.hex, red.hex)
    }

    func testFractionalRepeatAfterChangingPrimaryScreenPreservesTheSamePieces() throws {
        let layout = [portrait, upper, lower]
        let selection = CGRect(x: -3.2, y: -7.4, width: 17.9, height: 12.1)
        let recorded = CaptureRegion(rect: selection, screens: layout)
        let region = try JSONDecoder().decode(CaptureRegion.self, from: JSONEncoder().encode(recorded))
        let translated = layout.map { screen in
            var result = screen
            result.frame = screen.frame.offsetBy(dx: 2160, dy: 1680)
            return result
        }
        XCTAssertEqual(region.resolved(in: translated), selection.offsetBy(dx: 2160, dy: 1680))
        var changed = translated
        changed[1].frame.origin.x += 0.25
        XCTAssertNil(region.resolved(in: changed))
        let gap = CaptureScreen(id: 14, frame: CGRect(x: 2172, y: 1673, width: 4, height: 7), scale: 1)
        XCTAssertNil(region.resolved(in: translated + [gap]))
    }

    func testDecimalOriginCannotLeaveAnEmptyLastColumnOrRow() throws {
        let scene = FrozenDesktop(displays: [try frame(portrait), try frame(upper), try frame(lower)], windows: [])
        let vertical = try scene.crop(CGRect(x: 1.2, y: -2, width: 7.25, height: 4), includingPins: false)
        let horizontal = try scene.crop(CGRect(x: -2, y: 1.2, width: 4, height: 7.25), includingPins: false)
        XCTAssertEqual(vertical.width, 15)
        XCTAssertEqual(horizontal.height, 15)
        for i in 0..<8 {
            XCTAssertEqual(CaptureBitmap.pixel(vertical, x: 14, yFromTop: i)?.hex, red.hex)
            XCTAssertEqual(CaptureBitmap.pixel(horizontal, x: i, yFromTop: 0)?.hex, red.hex)
        }
    }
}
