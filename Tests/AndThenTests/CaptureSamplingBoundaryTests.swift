import AppKit
import XCTest

@testable import AndThen

@MainActor final class CaptureSamplingBoundaryTests: XCTestCase {
    private func makeController() throws -> CaptureController {
        let suite = "andthen.capture.sample." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        addTeardownBlock { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        return CaptureController(defaults: defaults)
    }

    private func loupe(_ image: CGImage, at point: CGPoint, name: String) throws -> CGImage {
        _ = NSApplication.shared
        let view = CaptureLoupeView(frame: CGRect(x: 0, y: 0, width: 131, height: 175))
        view.update(image, at: point)
        let context = try CaptureBitmap.context(view.bounds.size)
        NSGraphicsContext.saveGraphicsState()
        defer { NSGraphicsContext.restoreGraphicsState() }
        NSGraphicsContext.current = NSGraphicsContext(cgContext: context, flipped: false)
        view.draw(view.bounds)
        let result = try XCTUnwrap(context.makeImage())
        if let dir = ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"] {
            let url = URL(fileURLWithPath: dir).appendingPathComponent("capture-lens-\(name).png")
            try CaptureBitmap.png(result).write(to: url)
        }
        return result
    }

    func testTranslucentCenterMatchesUnassociatedSRGBValueEvenAtSourceEdge() async throws {
        let pixels = try CaptureBitmap.context(CGSize(width: 11, height: 11))
        pixels.setFillColor(try XCTUnwrap(CGColor(colorSpace: CaptureBitmap.sRGB, components: [1, 0, 0, 0.25])))
        pixels.fill(CGRect(x: 0, y: 10, width: 1, height: 1))
        pixels.setFillColor(CaptureColor(red: 0, green: 1, blue: 0).color)
        pixels.fill(CGRect(x: 0, y: 9, width: 1, height: 1))
        let image = try XCTUnwrap(pixels.makeImage())
        let lens = try loupe(image, at: .zero, name: "edge")
        XCTAssertEqual(CaptureBitmap.pixel(lens, x: 65, yFromTop: 65)?.hex, "#FF0000")
        XCTAssertEqual(CaptureBitmap.pixel(lens, x: 65, yFromTop: 76)?.hex, "#00FF00")
        let gap = try loupe(image, at: CGPoint(x: 10, y: 10), name: "gap")
        let center = try XCTUnwrap(CaptureBitmap.pixel(gap, x: 65, yFromTop: 65))
        XCTAssertGreaterThan(center.red, 0.8, "透明处中心格有不可取样斜线")
    }

    func testReadoutKeepsLastChannelFixedWhenFirstChannelChangesWidth() async throws {
        let pixels = try CaptureBitmap.context(CGSize(width: 2, height: 1))
        for x in 0...1 {
            pixels.setFillColor(CGColor(red: CGFloat(x), green: 1, blue: 1, alpha: 1))
            pixels.fill(CGRect(x: x, y: 0, width: 1, height: 1))
        }
        let image = try XCTUnwrap(pixels.makeImage())
        let right = try (0...1).map { x in
            let lens = try loupe(image, at: CGPoint(x: x, y: 0), name: "rgb-\(x)")
            return try XCTUnwrap((10..<121).last { column in
                (153..<167).contains { row in
                    (CaptureBitmap.pixel(lens, x: column, yFromTop: row)?.green ?? 0) > 0.7
                }
            })
        }
        XCTAssertEqual(right[0], right[1])
    }

    func testAfterDisplayRemovalLastInteriorPointStillSamplesTheRightmostColumn() async throws {
        let pixels = try CaptureBitmap.context(CGSize(width: 40, height: 40))
        pixels.setFillColor(CGColor(gray: 1, alpha: 1))
        pixels.fill(CGRect(x: 39, y: 0, width: 1, height: 40))
        let canvas = MarkupCanvas(image: try XCTUnwrap(pixels.makeImage()))
        let owner = try makeController()
        defer { owner.cancel() }
        let display = CaptureScreen(id: 3, frame: CGRect(x: -120, y: -100, width: 200, height: 200), scale: 1)
        owner.prepareEditor(canvas, on: display)
        let rect = try XCTUnwrap(owner.selection)
        XCTAssertEqual(rect.maxX, 0)
        var copies = [String]()
        owner.onCopyText = { copies.append($0) }
        owner.togglePicker()
        owner.begin(at: CGPoint(x: rect.maxX, y: rect.midY))
        owner.begin(at: CGPoint(x: rect.midX, y: rect.midY))
        XCTAssertTrue(copies.isEmpty)
        XCTAssertTrue(owner.picking)
        owner.begin(at: CGPoint(x: rect.maxX.nextDown, y: rect.midY))
        XCTAssertEqual(copies, ["#FFFFFF"])
        XCTAssertFalse(owner.picking)
        XCTAssertEqual(owner.selection, rect)
    }

    func testBeforeAndAfterMaskUseNativeDisplayPixelAndRejectTheTransparentGap() async throws {
        let left = CaptureScreen(id: 1, frame: CGRect(x: -32, y: -24, width: 32, height: 64),
                                 scale: 1, rotation: 90)
        let right = CaptureScreen(id: 2, frame: CGRect(x: 0, y: 0, width: 40, height: 40), scale: 2)
        let portrait = try CaptureBitmap.context(left.frame.size)
        portrait.setFillColor(CaptureColor(red: 0, green: 1, blue: 0).color)
        portrait.fill(CGRect(x: 31, y: 0, width: 1, height: 64))
        let retina = try CaptureBitmap.context(CGSize(width: 80, height: 80))
        retina.setFillColor(CGColor(gray: 1, alpha: 1))
        retina.fill(CGRect(x: 0, y: 0, width: 80, height: 80))
        retina.setFillColor(CaptureColor(red: 0, green: 0, blue: 1).color)
        retina.fill(CGRect(x: 1, y: 40, width: 1, height: 1))
        let base = try XCTUnwrap(retina.makeImage())
        retina.setFillColor(CaptureColor(red: 1, green: 0, blue: 0).color)
        retina.fill(CGRect(x: 1, y: 40, width: 1, height: 1))
        let scene = FrozenDesktop(displays: [
            FrozenDisplay(screen: left, image: try XCTUnwrap(portrait.makeImage())),
            FrozenDisplay(screen: right, image: base, withPins: try XCTUnwrap(retina.makeImage())),
        ], windows: [])
        let owner = try makeController()
        defer { owner.cancel() }
        var copies = [String]()
        owner.onCopyText = { copies.append($0) }
        owner.onSave = { _, _ in XCTFail("取色不应提交截图") }
        let point = CGPoint(x: 0.5, y: 20)
        try owner.prepareSelection(scene, repeatLast: false, pointer: point, includingPins: false)
        owner.togglePicker()
        owner.begin(at: point)
        XCTAssertEqual(copies, ["#0000FF"])
        XCTAssertFalse(owner.picking)
        XCTAssertNil(owner.activeScreen)
        try owner.prepareSelection(scene, repeatLast: false, pointer: point, includingPins: false)
        owner.begin(at: CGPoint(x: -28, y: -12))
        owner.end(at: CGPoint(x: 30, y: 36))
        let selected = try XCTUnwrap(owner.selection)
        let canvas = try XCTUnwrap(owner.canvas)
        canvas.tool = .mask
        owner.begin(at: CGPoint(x: -10, y: 10))
        owner.end(at: CGPoint(x: 12, y: 30))
        let mask = try XCTUnwrap(canvas.editableMarks.first)
        let composite = try canvas.rendered()
        XCTAssertNotEqual(CaptureBitmap.pixel(composite, x: 57, yFromTop: 31)?.hex, "#0000FF")
        owner.togglePicker()
        owner.begin(at: CGPoint(x: 4, y: -2))
        XCTAssertTrue(owner.picking)
        XCTAssertEqual(copies, ["#0000FF"])
        owner.begin(at: point)
        owner.togglePicker()
        owner.begin(at: CGPoint(x: -0.1, y: 20))
        owner.togglePicker()
        owner.begin(at: CGPoint(x: 0, y: 20))
        owner.togglePicker()
        owner.togglePins()
        owner.begin(at: point)
        XCTAssertEqual(copies, ["#0000FF", "#0000FF", "#00FF00", "#FFFFFF", "#FF0000"])
        XCTAssertFalse(owner.picking)
        XCTAssertEqual(owner.selection, selected)
        XCTAssertEqual(canvas.editableMarks.first?.id, mask.id)
    }

    func testLensPlacementAvoidsControlsAndPointerEvenOnNarrowPortraitDisplay() async throws {
        let screen = CGRect(x: -240, y: -360, width: 240, height: 840)
        let controls = CGRect(x: -229, y: 10, width: 200, height: 42)
        let point = CGPoint(x: -120, y: 0)
        let frame = try XCTUnwrap(CaptureLoupeView.placement(at: point, on: screen, avoiding: controls))
        XCTAssertTrue(screen.contains(frame))
        XCTAssertLessThan(frame.maxY, point.y)
        XCTAssertFalse(frame.intersects(controls))
        XCTAssertNil(CaptureLoupeView.placement(at: CGPoint(x: 0, y: -1), on: screen, avoiding: nil))
        for bounds in [screen, CGRect(x: 0, y: -800, width: 960, height: 800),
                       CGRect(x: -180, y: -200, width: 180, height: 200)] {
            for x in [bounds.minX, bounds.midX, bounds.maxX - 0.5] {
                for y in [bounds.minY, bounds.midY, bounds.maxY - 0.5] {
                    let p = CGPoint(x: x, y: y)
                    let lens = try XCTUnwrap(CaptureLoupeView.placement(at: p, on: bounds, avoiding: nil))
                    XCTAssertTrue(bounds.contains(lens))
                    XCTAssertFalse(lens.insetBy(dx: -10, dy: -10).contains(p))
                }
            }
        }
    }
}
