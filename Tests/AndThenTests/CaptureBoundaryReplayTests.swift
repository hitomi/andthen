import CoreGraphics
import XCTest

@testable import AndThen

final class CaptureBoundaryReplayTests: XCTestCase {
    func testRepeatKeepsNativeRowsAfterPrimaryDisplayMoves() throws {
        // The raster height can be rounded independently of the logical scale.
        let screen = CaptureScreen(id: 11, frame: CGRect(x: 0, y: 0, width: 12, height: 8), scale: 2)
        let context = try CaptureBitmap.context(CGSize(width: 24, height: 15))
        for y in 0..<15 {
            context.setFillColor(CGColor(gray: y.isMultiple(of: 2) ? 1 : 0, alpha: 1))
            context.fill(CGRect(x: 0, y: y, width: 24, height: 1))
        }
        let image = try XCTUnwrap(context.makeImage())
        func desktop(_ screen: CaptureScreen) -> FrozenDesktop {
            FrozenDesktop(displays: [FrozenDisplay(screen: screen, image: image)], windows: [])
        }
        let rect = CGRect(x: 2, y: 0.2, width: 6, height: 4.4)
        let original = try desktop(screen).crop(rect, includingPins: false)
        let saved = CaptureRegion(rect: rect, screens: [screen])
        var moved = screen
        moved.frame = screen.frame.offsetBy(dx: 2160, dy: 1680)
        let restored = try XCTUnwrap(saved.resolved(in: [moved]))
        let repeated = try desktop(moved).crop(restored, includingPins: false)
        XCTAssertEqual(original.captureSize, repeated.captureSize)
        let rows: (CGImage) -> [String?] = { image in
            (0..<image.height).map { CaptureBitmap.pixel(image, x: 2, yFromTop: $0)?.hex }
        }
        XCTAssertEqual(rows(original), rows(repeated))
    }

    func testRepeatKeepsHalfPixelSeamWhenChangingPrimaryScreen() throws {
        let frames = try [
            CaptureScreen(id: 1, frame: CGRect(x: -8, y: 0, width: 8, height: 8), scale: 1),
            CaptureScreen(id: 2, frame: CGRect(x: 0, y: 0, width: 8, height: 8), scale: 2),
        ].map { screen in
            let side = screen.id == 1 ? 8 : 15
            let context = try CaptureBitmap.context(CGSize(width: side, height: side))
            context.setFillColor(CGColor(gray: screen.id == 1 ? 1 : 0, alpha: 1))
            context.fill(CGRect(x: 0, y: 0, width: side, height: side))
            return FrozenDisplay(screen: screen, image: try XCTUnwrap(context.makeImage()))
        }
        // 5.6 points on the left at the destination scale of 15/8 gives
        // a seam at exactly 10.5 pixels, regardless of the primary origin.
        let selection = CGRect(x: -5.6, y: 1, width: 10, height: 6)
        let region = CaptureRegion(rect: selection, screens: frames.map(\.screen))
        for dx: CGFloat in [0, 2160, -2160] {
            let translated = frames.map { frame in
                var screen = frame.screen
                screen.frame.origin.x += dx
                return FrozenDisplay(screen: screen, image: frame.image)
            }
            let scene = FrozenDesktop(displays: translated, windows: [])
            let rect = try XCTUnwrap(region.resolved(in: scene.screens))
            let image = try scene.crop(rect, includingPins: false)
            XCTAssertEqual(CaptureBitmap.pixel(image, x: 10, yFromTop: 4)?.hex, "#FFFFFF")
            XCTAssertEqual(CaptureBitmap.pixel(image, x: 11, yFromTop: 4)?.hex, "#000000")
        }
    }

    @MainActor private func withSelection(_ rect: CGRect, test: (CaptureController) throws -> Void) throws {
        let name = "andthen.capture.replay." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        let owner = CaptureController(defaults: defaults)
        defer { owner.cancel() }
        let displays = try [
            CaptureScreen(id: 1, frame: CGRect(x: 0, y: 0, width: 140, height: 96), scale: 2),
            CaptureScreen(id: 2, frame: CGRect(x: -80, y: -32, width: 80, height: 128), scale: 1, rotation: 90),
        ].map { screen in
            let size = CGSize(width: screen.frame.width * screen.scale, height: screen.frame.height * screen.scale)
            let context = try CaptureBitmap.context(size)
            context.setFillColor(CGColor(gray: screen.id == 1 ? 1 : 0, alpha: 1))
            context.fill(CGRect(origin: .zero, size: size))
            return FrozenDisplay(screen: screen, image: try XCTUnwrap(context.makeImage()))
        }
        let window = CaptureWindow(id: 9, frame: rect, isPin: false)
        let desktop = FrozenDesktop(displays: displays, windows: [window])
        let point = CGPoint(x: rect.midX, y: rect.midY)
        try owner.prepareSelection(desktop, repeatLast: false, pointer: point, includingPins: false)
        owner.begin(at: point)
        owner.end(at: point)
        XCTAssertEqual(owner.selection, rect)
        try test(owner)
    }

    @MainActor func testMoveAcrossScalesUsesReleaseWithoutIntermediateEvent() async throws {
        let rect = CGRect(x: -64, y: 12, width: 40, height: 40)
        try withSelection(rect) { owner in
            owner.begin(at: CGPoint(x: -44, y: 32))
            owner.end(at: CGPoint(x: 10, y: 32))
            XCTAssertEqual(owner.selection, rect.offsetBy(dx: 54, dy: 0))
            XCTAssertEqual(owner.canvas?.base.captureSize, CGSize(width: 80, height: 80))
            let image = try XCTUnwrap(owner.canvas?.base)
            XCTAssertEqual(CaptureBitmap.pixel(image, x: 19, yFromTop: 10)?.hex, "#000000")
            XCTAssertEqual(CaptureBitmap.pixel(image, x: 20, yFromTop: 10)?.hex, "#FFFFFF")
        }
    }

    @MainActor func testResizeAcrossDisplaysAndStationaryClickNearHandle() async throws {
        let rect = CGRect(x: -64, y: 12, width: 40, height: 40)
        try withSelection(rect) { owner in
            let near = CGPoint(x: -25, y: 32)
            owner.begin(at: near)
            owner.end(at: near)
            XCTAssertEqual(owner.selection, rect)
            owner.begin(at: near)
            owner.end(at: CGPoint(x: 20, y: 32))
            XCTAssertEqual(owner.selection, CGRect(x: -64, y: 12, width: 84, height: 40))
        }
    }

    @MainActor func testThinCrossScreenSelectionUsesNearestHandle() async throws {
        let rect = CGRect(x: -20, y: 12, width: 40, height: 12)
        try withSelection(rect) { owner in
            let end = CGPoint(x: 60, y: rect.midY)
            owner.begin(at: CGPoint(x: rect.maxX, y: rect.midY))
            owner.drag(to: end)
            owner.end(at: end)
            XCTAssertEqual(owner.selection, CGRect(x: -20, y: 12, width: 80, height: 12))
        }
    }

    @MainActor func testVisiblePinToolsCannotBypassExclusionsDuringFreeze() async throws {
        let owner = ProcessInfo.processInfo.processIdentifier
        // 4 is a verified inspector, 5 appeared after the window list was
        // obtained, and 6 became visible while waiting for frame delivery.
        let policy = ScreenKitFreezer.Layers(visible: [1], temporary: [4, 5], owners: [1: owner, 4: owner])
        XCTAssertThrowsError(try policy.requireExcludedAccessories([4, 5])) {
            XCTAssertEqual($0 as? CaptureError, .pinsUnavailable)
        }
        XCTAssertThrowsError(try policy.requireExcludedAccessories([4, 6])) {
            XCTAssertEqual($0 as? CaptureError, .pinsUnavailable)
        }
        // Disappearance or moving to an inactive space is harmless.
        XCTAssertNoThrow(try policy.requireExcludedAccessories([4]))
        XCTAssertNoThrow(try policy.requireExcludedAccessories([]))
        for include in [true, false] {
            for available in [true, false] {
                XCTAssertTrue(policy.exclusions(available: available, includingPins: include).contains(4))
            }
        }
    }
}
