import ScreenCaptureKit
import XCTest

@testable import AndThen

final class RecordingPreviewBoundaryTests: XCTestCase {
    private let portrait = CaptureScreen(
        id: 12, frame: CGRect(x: -2160, y: -1680, width: 2160, height: 3840),
        scale: 1, rotation: 90)
    private let landscape = CaptureScreen(
        id: 14, frame: CGRect(x: 0, y: 0, width: 3840, height: 2160), scale: 2)

    @MainActor func testPortraitClickMatchesRegionBoundaryWithOrWithoutPins() throws {
        // 248 / 3840 * 960 rounds to 62.00000000000001. Both shared edges
        // must have the same owner as the integral region starting there.
        let preview = RecordingPreview(frame: portrait.frame, available: .init(width: 522, height: 248))
        let point = CGPoint(x: 62, y: 124)
        let bottomRight = CaptureWindow(id: 3, frame: CGRect(x: -1200, y: -1680, width: 1200, height: 1920), isPin: false)
        let top = CaptureWindow(id: 1, frame: CGRect(x: -2160, y: 240, width: 2160, height: 1920), isPin: false)
        let left = CaptureWindow(id: 2, frame: CGRect(x: -2160, y: -1680, width: 960, height: 1920), isPin: false)
        let pin = CaptureWindow(id: 4, frame: portrait.frame, isPin: true)
        let windows = [pin, top, left, bottomRight]
        let owners: [CGWindowID: pid_t] = [1: 31, 2: 32, 3: 33, 4: 34]
        XCTAssertEqual(preview.local(bottomRight.frame).origin, point)
        XCTAssertEqual(preview.region(from: point, to: CGPoint(x: 139.5, y: 248)), bottomRight.frame)
        XCTAssertEqual(preview.target(at: CGPoint(x: 62, y: 123.99), windows: windows, owners: owners)?.id, top.id)
        XCTAssertEqual(preview.target(at: CGPoint(x: 61.99, y: 124), windows: windows, owners: owners)?.id, left.id)
        let draft = RecordingDraft(folder: FileManager.default.temporaryDirectory, screen: portrait)
        draft.kind = .window
        draft.window = preview.target(at: point, windows: windows, owners: owners)
        for include in [true, false] {
            draft.include = include
            let plan = try XCTUnwrap(draft.plan(for: portrait, bounds: draft.bounds(on: portrait), owners: owners))
            XCTAssertEqual(plan.windowID, bottomRight.id)
            XCTAssertEqual(plan.bounds, bottomRight.frame)
            let config = plan.settings()
            XCTAssertEqual(config.sourceRect, include ? CGRect(x: 960, y: 1920, width: 1200, height: 1920) : .zero)
            XCTAssertEqual(config.width, 1200)
            XCTAssertEqual(config.height, 1920)
        }
    }

    func testCrossDisplayForegroundWindowDoesNotTakeTheAdjacentEdge() {
        let preview = RecordingPreview(frame: landscape.frame, available: .init(width: 992, height: 626))
        let crossing = CaptureWindow(id: 5, frame: CGRect(x: -1976, y: 0, width: 2936, height: 2160), isPin: false)
        let right = CaptureWindow(id: 6, frame: CGRect(x: 960, y: 0, width: 2880, height: 2160), isPin: false)
        let owners: [CGWindowID: pid_t] = [5: 35, 6: 36]
        let windows = [crossing, right]
        XCTAssertEqual(RecordingPreview.windowChoices(on: landscape.frame, windows: windows, owners: owners)
            .map(\.id), [right.id])
        XCTAssertEqual(preview.target(at: CGPoint(x: 248, y: 80), windows: windows, owners: owners)?.id, right.id)
        XCTAssertEqual(preview.target(at: CGPoint(x: 247.99, y: 80), windows: windows, owners: owners)?.id, crossing.id)
    }

    func testLandscapeAndPortraitExcludeTheOutsideEdgeOfThePreview() {
        for (screen, size) in [(portrait, CGSize(width: 522, height: 248)),
                               (landscape, CGSize(width: 992, height: 626))] {
            let map = RecordingPreview(frame: screen.frame, available: size)
            let windows = [CaptureWindow(id: 1, frame: screen.frame, isPin: false)]
            XCTAssertLessThanOrEqual(map.size.width, size.width)
            XCTAssertLessThanOrEqual(map.size.height, size.height)
            XCTAssertNil(map.target(at: CGPoint(x: size.width, y: 5), windows: windows, owners: [1: 31]))
            XCTAssertNil(map.target(at: CGPoint(x: 5, y: size.height), windows: windows, owners: [1: 31]))
        }
    }
}
