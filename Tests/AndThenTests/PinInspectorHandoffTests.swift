import AppKit
import XCTest

@testable import AndThen

@MainActor final class PinInspectorHandoffTests: XCTestCase {
    private func withPictures(_ check: (PinController, PinSession, PinSession, PinImageView) throws -> Void) throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let owner = PinController(store: try LibraryStore(root: root))
        owner.onCopyText = { _ in XCTFail("取色操作不应复制") }
        let frame = CGRect(x: 0, y: 0, width: 256, height: 128)
        let state = PinPlacement(frame, screens: [])
        let rect = CGRect(x: 0, y: 0, width: 64, height: 32)
        let context = try CaptureBitmap.context(rect.size)
        func makePicture(_ red: CGFloat) throws -> PinSession {
            context.setFillColor(CGColor(srgbRed: red, green: 1 - red, blue: 0, alpha: 1))
            context.fill(rect)
            let png = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
            return PinSession(
                controller: owner, state: PinState(placement: state, hidden: true),
                document: CaptureDocument(original: png, composite: png))
        }
        let first = try makePicture(1)
        let second = try makePicture(0)
        let view = PinImageView(frame: frame)
        first.panel.setContentSize(frame.size)
        first.panel.contentView = view
        defer {
            for pin in [first, second] {
                XCTAssertFalse(pin.panel.isVisible || pin.tools.isVisible)
                owner.close(pin)
            }
            owner.flush()
        }
        XCTAssertTrue(owner.selectSamplingSource(first))
        first.add(PinSample(x: 10, y: 15))
        view.update(first)
        try check(owner, first, second, view)
    }

    private func event(_ type: NSEvent.EventType, at x: CGFloat) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.mouseEvent(
                with: type, location: CGPoint(x: x, y: 66),
                modifierFlags: [], timestamp: 0, windowNumber: 0, context: nil, eventNumber: 0,
                clickCount: 1, pressure: 1))
    }

    func testNudgingAwayAndBackEndsGrabBeforeDelayedRelease() throws {
        try withPictures { _, first, _, view in
            view.mouseDown(with: try event(.leftMouseDown, at: 50))
            view.mouseDragged(with: try event(.leftMouseDragged, at: 66))
            view.update(first)
            let target = PinSample(x: 14, y: 15)
            XCTAssertEqual(first.state.sampling.points, [target])
            for key: UInt16 in [124, 123] {
                let arrow = try XCTUnwrap(
                    NSEvent.keyEvent(
                        with: .keyDown, location: .zero, modifierFlags: [],
                        timestamp: 0, windowNumber: 0, context: nil, characters: "", charactersIgnoringModifiers: "",
                        isARepeat: false, keyCode: key))
                XCTAssertTrue(first.sampleKey(arrow))
            }
            view.mouseUp(with: try event(.leftMouseUp, at: 94))
            XCTAssertEqual(first.state.sampling.points, [target])
        }
    }

    func testHandingOffDuringDragKeepsTheLastMovedPixelAndDistinctPalette() throws {
        try withPictures { owner, first, second, view in
            view.mouseDown(with: try event(.leftMouseDown, at: 50))
            view.mouseDragged(with: try event(.leftMouseDragged, at: 66))
            XCTAssertTrue(owner.selectSamplingSource(second))
            second.add(PinSample(x: 50, y: 1))
            XCTAssertFalse(first.sampling)
            XCTAssertEqual(second.palette.map(\.hex), ["#00FF00"])
            XCTAssertTrue(owner.selectSamplingSource(first))
            view.mouseUp(with: try event(.leftMouseUp, at: 94))
            XCTAssertEqual(first.state.sampling.points, [PinSample(x: 14, y: 15)])
            XCTAssertEqual(first.palette.map(\.hex), ["#FF0000"])
            XCTAssertEqual(second.state.sampling.points, [PinSample(x: 50, y: 1)])
        }
    }

    func testOnlyThePreviouslyActiveInspectorResumesAfterBothHideAndFoldAreUndone() throws {
        try withPictures { owner, first, second, _ in
            first.state.sampling.visible = false
            first.state.sampling.original = true
            first.choosingRegion = true
            first.dragBox = CGRect(x: 1, y: 1, width: 10, height: 10)
            first.state.hidden = false
            first.state.icon = first.state.placement
            owner.syncSamplingVisibility(first) { XCTFail("折叠时不应恢复") }
            XCTAssertFalse(first.sampling || first.choosingRegion)
            XCTAssertNil(first.raster)
            XCTAssertNil(first.dragBox)
            first.hide(true)
            first.state.icon = nil
            owner.syncSamplingVisibility(first) { XCTFail("隐藏时不应恢复") }
            second.state.hidden = false
            owner.syncSamplingVisibility(second) { XCTFail("普通贴图不应激活取色") }
            second.state.hidden = true
            first.state.hidden = false
            var resumes = 0
            owner.syncSamplingVisibility(first) { resumes += 1 }
            owner.syncSamplingVisibility(first) { resumes += 1 }
            XCTAssertEqual(resumes, 1)
            XCTAssertFalse(first.state.sampling.visible)
            XCTAssertTrue(first.state.sampling.original)
            XCTAssertEqual(first.state.sampling.points, [PinSample(x: 10, y: 15)])
            first.state.hidden = true
        }
    }

    func testSwitchCloseAndPassThroughCancelAPendingResume() throws {
        try withPictures { owner, first, second, _ in
            first.hide(true)
            XCTAssertTrue(owner.selectSamplingSource(second))
            first.state.hidden = false
            owner.syncSamplingVisibility(first) { XCTFail("不能抢走另一张图的取色面板") }
            XCTAssertTrue(second.sampling)
            first.state.hidden = true
            second.hide(true)
            owner.stopSampling()
            second.state.hidden = false
            owner.syncSamplingVisibility(second) { XCTFail("手动退出后不恢复") }
            second.state.hidden = true
            XCTAssertTrue(owner.selectSamplingSource(first))
            first.hide(true)
            first.setPass(true)
            first.setPass(false)
            first.state.hidden = false
            owner.syncSamplingVisibility(first) { XCTFail("开启穿透后不恢复") }
            first.state.hidden = true
        }
    }
}
