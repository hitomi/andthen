import AppKit
import XCTest

@testable import AndThen

@MainActor final class CaptureRecordingTests: XCTestCase {
    private let screen = CaptureScreen(
        id: 7, frame: CGRect(x: -320, y: -80, width: 320, height: 480), scale: 1, rotation: 90)
    private let rect = CGRect(x: -270, y: 20, width: 200, height: 120)

    private func desktop() throws -> FrozenDesktop {
        let other = CaptureScreen(id: 2, frame: CGRect(x: 0, y: 0, width: 400, height: 240), scale: 2)
        let displays = try [other, screen].map { s in
            let size = s.frame.size.applying(CGAffineTransform(scaleX: s.scale, y: s.scale))
            return FrozenDisplay(screen: s, image: try XCTUnwrap(CaptureBitmap.context(size).makeImage()))
        }
        return FrozenDesktop(displays: displays, windows: [CaptureWindow(id: 9, frame: rect, isPin: false, ownerPID: 31)])
    }

    func testWindowHandoffAndSubsequentResizeBecomeDifferentTargets() throws {
        let owner = CaptureController()
        defer { owner.cancel() }
        let point = CGPoint(x: rect.midX, y: rect.midY)
        try owner.prepareSelection(desktop(), repeatLast: false, pointer: point, includingPins: true)
        owner.begin(at: point)
        owner.end(at: point)
        var plans = [RecordingPlan]()
        owner.onRecord = { [screen] scene, bounds, window, done in
            let draft = RecordingDraft(folder: FileManager.default.temporaryDirectory, screen: screen)
            try draft.useCapture(bounds, window: window, in: scene, owners: [9: 31])
            plans.append(try XCTUnwrap(draft.plan(for: screen, bounds: draft.bounds(on: screen), owners: [9: 31])))
            done(plans.count == 2 ? .started : .backToCapture)
        }
        owner.chooseRecording()
        let window = try XCTUnwrap(plans.first)
        XCTAssertEqual(window.kind, .window)
        XCTAssertEqual(window.bounds, rect)
        XCTAssertEqual(window.windowID, 9)
        XCTAssertEqual(window.windowOwner, 31)
        XCTAssertTrue(window.includePins)
        XCTAssertEqual(window.audio, RecordingAudio())
        owner.begin(at: CGPoint(x: rect.maxX, y: rect.midY))
        owner.end(at: CGPoint(x: rect.maxX + 18, y: rect.midY))
        owner.chooseRecording()
        XCTAssertEqual(plans.count, 2)
        XCTAssertEqual(plans.last?.bounds.width, rect.width + 18)
        XCTAssertEqual(plans.last?.kind, .region)
        XCTAssertNil(plans.last?.windowID)
        XCTAssertNil(owner.canvas)
    }

    func testRejectsCrossScreenSmallPinAndReusedWindowTargets() throws {
        let draft = RecordingDraft(folder: FileManager.default.temporaryDirectory, screen: screen)
        let scene = try desktop()
        let target = try XCTUnwrap(scene.windows.first)
        let pin = CaptureWindow(id: 9, frame: rect, isPin: true, ownerPID: 31)
        for box in [rect.offsetBy(dx: 100, dy: 0), rect.insetBy(dx: 93, dy: 0)] {
            XCTAssertThrowsError(try draft.useCapture(box, window: nil, in: scene, owners: [:]))
        }
        XCTAssertThrowsError(try draft.useCapture(rect, window: pin, in: scene, owners: [9: 31]))
        XCTAssertThrowsError(try draft.useCapture(rect, window: target, in: scene, owners: [9: 77]))
        XCTAssertThrowsError(try draft.useCapture(rect, window: target, in: scene, owners: [:]))
        XCTAssertEqual(draft.kind, .display)
    }

    func testCancelPreservesAnnotationsAndReenablesCapture() throws {
        let owner = CaptureController()
        defer { owner.cancel() }
        let start = rect.origin
        try owner.prepareSelection(desktop(), repeatLast: false, pointer: start, includingPins: false)
        owner.begin(at: start)
        owner.end(at: CGPoint(x: rect.maxX, y: rect.maxY))
        let canvas = try XCTUnwrap(owner.canvas)
        canvas.tool = .rectangle
        canvas.begin(at: CGPoint(x: 15, y: 10), clicks: 1)
        canvas.end(at: CGPoint(x: 85, y: 70), shift: false)
        let revision = canvas.revision
        var completion: ((RecordingSetupOutcome) -> Void)?
        var requests = 0
        owner.onRecord = { [rect] _, box, window, callback in
            requests += 1
            XCTAssertNil(window)
            XCTAssertEqual(box, rect)
            completion = callback
        }
        owner.chooseRecording()
        owner.chooseRecording()
        XCTAssertEqual(requests, 1)
        completion?(.backToCapture)
        XCTAssertTrue(owner.canvas === canvas)
        XCTAssertEqual(canvas.revision, revision)
        owner.chooseRecording()
        XCTAssertEqual(requests, 2)
        completion?(.closed)
        XCTAssertFalse(owner.isActive)
        XCTAssertNil(owner.canvas)
    }
}
