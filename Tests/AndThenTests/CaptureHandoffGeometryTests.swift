import AppKit
import QuartzCore
import XCTest

@testable import AndThen

@MainActor final class CaptureHandoffGeometryTests: XCTestCase {
    private func scene(window: CGRect? = nil) throws -> FrozenDesktop {
        let screens = [
            CaptureScreen(id: 1, frame: CGRect(x: -80, y: -72, width: 80, height: 152), scale: 1, rotation: 90),
            CaptureScreen(id: 2, frame: CGRect(x: 0, y: 0, width: 120, height: 80), scale: 2),
            CaptureScreen(id: 3, frame: CGRect(x: 0, y: -64, width: 80, height: 64), scale: 1),
        ]
        let displays = try screens.map { screen in
            let size = screen.frame.size.applying(CGAffineTransform(scaleX: screen.scale, y: screen.scale))
            let context = try CaptureBitmap.context(size)
            let color = CaptureColor(red: screen.id == 1 ? 1 : 0, green: screen.id == 2 ? 1 : 0,
                                     blue: screen.id == 3 ? 1 : 0)
            context.setFillColor(color.color)
            context.fill(CGRect(origin: .zero, size: size))
            if screen.id == 2 {
                // Last approved column is 180. The adjacent stripe belongs to another window.
                context.setFillColor(CGColor(gray: 0, alpha: 1))
                context.fill(CGRect(x: 181, y: 0, width: 1, height: size.height))
            }
            return FrozenDisplay(screen: screen, image: try XCTUnwrap(context.makeImage()))
        }
        return FrozenDesktop(displays: displays,
            windows: window.map { [CaptureWindow(id: 9, frame: $0, isPin: false)] } ?? [])
    }

    private func owner(_ scene: FrozenDesktop, at point: CGPoint) throws -> CaptureController {
        let suite = "andthen.handoff." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        addTeardownBlock { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let controller = CaptureController(defaults: defaults)
        try controller.prepareSelection(scene, repeatLast: false, pointer: point, includingPins: false)
        return controller
    }

    func testMixedScaleDragKeepsRetinaReleaseAndPinAndFadeShareTheSameFrame() async throws {
        _ = NSApplication.shared
        let desktop = try scene()
        let start = CGPoint(x: -44, y: -68)
        let end = CGPoint(x: 90.5, y: 44.5)
        let expected = CGRect(x: -44, y: -68, width: 134.5, height: 112.5)
        let controller = try owner(desktop, at: start)
        defer { controller.cancel() }
        controller.begin(at: start)
        controller.drag(to: end)
        XCTAssertEqual(controller.preview, expected)
        controller.end(at: end)
        XCTAssertEqual(controller.selection, expected)
        XCTAssertEqual(controller.activeScreen?.id, 2)
        var output: CaptureDocument?
        controller.onSave = { document, action in
            XCTAssertEqual(action, .pin)
            output = document
        }
        controller.commit(.pin)
        for _ in 0..<200 where controller.busy { try await Task.sleep(for: .milliseconds(5)) }
        let document = try XCTUnwrap(output)
        let rect = try XCTUnwrap(document.screenRect)
        let image = try CaptureBitmap.image(document.composite)
        XCTAssertEqual(image.captureSize, CGSize(width: 269, height: 225))
        XCTAssertEqual(CaptureBitmap.pixel(image, x: image.width - 1, yFromTop: 5)?.hex, "#00FF00")
        XCTAssertEqual(CaptureBitmap.pixel(image, x: 87, yFromTop: 224)?.hex, "#FF0000")
        XCTAssertEqual(CaptureBitmap.pixel(image, x: 88, yFromTop: 216)?.hex, "#0000FF")
        XCTAssertNil(CaptureBitmap.pixel(image, x: 88, yFromTop: 217))
        XCTAssertNil(CaptureBitmap.pixel(image, x: 248, yFromTop: 110))
        let screens = desktop.screens.map { PinScreen(id: $0.identity, area: $0.frame) }
        let placement = PinController.placement(size: image.captureSize, capture: rect, selection: nil,
                                               mouse: .zero, index: 0, screens: screens)
        XCTAssertEqual(placement.resolved(on: screens), expected)
        let panels = screens.map { CapturePanel(frame: $0.bounds, level: 2) }
        let fade = CapturePinTransition()
        defer { fade.finish() }
        fade.start(panels, selection: rect, reduceMotion: false)
        for panel in panels {
            XCTAssertFalse(panel.isVisible)
            XCTAssertTrue(panel.ignoresMouseEvents)
            let path = try XCTUnwrap((panel.contentView?.layer as? CAShapeLayer)?.path)
            let hole = expected.intersection(panel.frame).offsetBy(dx: -panel.frame.minX, dy: -panel.frame.minY)
            XCTAssertFalse(path.contains(CGPoint(x: hole.midX, y: hole.midY), using: .evenOdd))
            if hole.maxX < panel.frame.width {
                XCTAssertTrue(path.contains(CGPoint(x: hole.maxX + 0.25, y: hole.midY), using: .evenOdd))
            }
        }
    }

    func testSideHandlePreservesFractionalUnchangedEdgesAndOnePixelMove() async throws {
        let snapped = CGRect(x: 12.5, y: 15.5, width: 56, height: 42)
        let center = CGPoint(x: snapped.midX, y: snapped.midY)
        let controller = try owner(scene(window: snapped), at: center)
        defer { controller.cancel() }
        controller.begin(at: center)
        controller.end(at: center)
        XCTAssertEqual(controller.selection, snapped)
        controller.begin(at: CGPoint(x: snapped.maxX, y: center.y))
        controller.end(at: CGPoint(x: 90.5, y: center.y))
        let expected = CGRect(x: 12.5, y: 15.5, width: 78, height: 42)
        XCTAssertEqual(controller.selection, expected)
        XCTAssertEqual(controller.canvas?.base.captureSize, CGSize(width: 156, height: 84))
        controller.begin(at: center)
        controller.end(at: CGPoint(x: center.x - 0.5, y: center.y + 0.5))
        XCTAssertEqual(controller.selection, expected.offsetBy(dx: -0.5, dy: 0.5))
    }

    func testAnnotationCoordinatesInvertTheRoundedCanvasDrawTransform() async throws {
        // ScreenCaptureKit can round the final raster height independently of width.
        let frame = CGRect(x: -80, y: -64, width: 80, height: 64)
        let screen = CaptureScreen(id: 2, frame: frame, scale: 2)
        let image = try XCTUnwrap(CaptureBitmap.context(CGSize(width: 160, height: 127)).makeImage())
        let desktop = FrozenDesktop(displays: [FrozenDisplay(screen: screen, image: image)],
            windows: [CaptureWindow(id: 1, frame: frame, isPin: false)])
        let center = CGPoint(x: frame.midX, y: frame.midY)
        let controller = try owner(desktop, at: center)
        defer { controller.cancel() }
        controller.begin(at: center)
        controller.end(at: center)
        let canvas = try XCTUnwrap(controller.canvas)
        canvas.tool = .line
        controller.begin(at: center)
        controller.end(at: CGPoint(x: -16, y: -8))
        let mark = try XCTUnwrap(canvas.editableMarks.first)
        XCTAssertEqual(mark.start, CGPoint(x: 80, y: 63.5))
        XCTAssertEqual(mark.end, CGPoint(x: 128, y: 111.125))
    }

    func testResizingAfterMaskKeepsTheSameFrozenPixelsCoveredThroughUndoAndRedo() async throws {
        let frame = CGRect(x: -80, y: -64, width: 80, height: 64)
        let screen = CaptureScreen(id: 2, frame: frame, scale: 2)
        let context = try CaptureBitmap.context(CGSize(width: 160, height: 127))
        context.setFillColor(CGColor(gray: 1, alpha: 1))
        context.fill(CGRect(x: 0, y: 0, width: 160, height: 127))
        let desktop = FrozenDesktop(
            displays: [FrozenDisplay(screen: screen, image: try XCTUnwrap(context.makeImage()))],
            windows: [CaptureWindow(id: 1, frame: frame, isPin: false)])
        let center = CGPoint(x: frame.midX, y: frame.midY)
        let controller = try owner(desktop, at: center)
        defer { controller.cancel() }
        controller.begin(at: center)
        controller.end(at: center)
        let canvas = try XCTUnwrap(controller.canvas)
        canvas.tool = .mask
        canvas.begin(at: CGPoint(x: 40, y: 80), clicks: 1)
        canvas.end(at: CGPoint(x: 80, y: 100), shift: false)
        let original = try canvas.rendered()
        let covered = try XCTUnwrap(CaptureBitmap.pixel(original, x: 54, yFromTop: 27))
        XCTAssertNotEqual(covered.hex, "#FFFFFF")
        controller.begin(at: CGPoint(x: frame.midX, y: frame.minY))
        controller.end(at: center)
        XCTAssertEqual(canvas.base.height, 64)
        // The top edge is fixed. Removing 63 rows below the mask must not
        // reveal a row of the original, even if the nominal scale is 2x.
        for pass in 0...1 {
            if pass == 1 {
                canvas.undoStep()
                XCTAssertTrue(canvas.editableMarks.isEmpty)
                canvas.redoStep()
            }
            XCTAssertEqual(try XCTUnwrap(canvas.editableMarks.first).start.y, 17)
            XCTAssertEqual(CaptureBitmap.pixel(try canvas.rendered(), x: 54, yFromTop: 27)?.hex, covered.hex)
        }
    }

    func testRoundedWidthRepositionsRedoHistoryAndExpandingRestoresExactCoordinates() async throws {
        let frame = CGRect(x: -80, y: -64, width: 80, height: 64)
        let screen = CaptureScreen(id: 2, frame: frame, scale: 2)
        let image = try XCTUnwrap(CaptureBitmap.context(CGSize(width: 159, height: 128)).makeImage())
        let desktop = FrozenDesktop(displays: [FrozenDisplay(screen: screen, image: image)],
            windows: [CaptureWindow(id: 1, frame: frame, isPin: false)])
        let center = CGPoint(x: frame.midX, y: frame.midY)
        let controller = try owner(desktop, at: center)
        defer { controller.cancel() }
        controller.begin(at: center)
        controller.end(at: center)
        let canvas = try XCTUnwrap(controller.canvas)
        canvas.tool = .line
        let start = CGPoint(x: 90, y: 80)
        canvas.begin(at: start, clicks: 1)
        canvas.end(at: CGPoint(x: 135, y: 105), shift: false)
        canvas.undoStep()
        let left = CGPoint(x: frame.minX, y: frame.midY)
        controller.begin(at: left)
        controller.end(at: center)
        XCTAssertEqual(canvas.base.width, 80)
        canvas.redoStep()
        XCTAssertEqual(try XCTUnwrap(canvas.editableMarks.first).start, CGPoint(x: 11, y: 80))
        controller.begin(at: center)
        controller.end(at: left)
        XCTAssertEqual(canvas.base.width, 159)
        XCTAssertEqual(try XCTUnwrap(canvas.editableMarks.first).start, start)
    }

    func testMarkupInvalidatesOnlyIntersectingDisplays() async throws {
        _ = NSApplication.shared
        let desktop = try scene()
        let controller = try owner(desktop, at: .zero)
        defer { controller.cancel() }
        let rect = CGRect(x: -24, y: 10, width: 46.5, height: 40)
        let expected: [CGRect?] = [
            CGRect(x: 56, y: 82, width: 24, height: 40),
            CGRect(x: 0, y: 10, width: 23, height: 40),
            nil,
        ]
        for (display, piece) in zip(desktop.displays, expected) {
            let backdrop = CaptureBackdrop(display: display, controller: controller)
            XCTAssertEqual(backdrop.markupRedrawRect(for: rect), piece)
        }
    }
}
