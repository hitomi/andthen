import AppKit
import Synchronization
import XCTest
@testable import AndThen

@MainActor
final class PinSamplingGestureTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private let bounds = CGRect(x: 0, y: 0, width: 64, height: 32)

    private func withPin(adapter: any PinColorAdapter = PinColorSync(), _ check: (PinSession, PinImageView) async throws -> Void) async throws {
        _ = NSApplication.shared
        defer { try? FileManager.default.removeItem(at: root) }
        let controller = PinController(store: try LibraryStore(root: root))
        let context = try CaptureBitmap.context(bounds.size)
        context.setFillColor(CaptureColor(red: 1, green: 0, blue: 0).color)
        context.fill(bounds)
        context.clear(CGRect(x: 31, y: 0, width: 1, height: 32))
        context.setFillColor(CaptureColor(red: 0, green: 1, blue: 0).color)
        context.fill(CGRect(x: 32, y: 0, width: 32, height: 32))
        let png = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        let mask = CGRect(x: 0.625, y: 0, width: 0.125, height: 1)
        let markup = try CaptureMarkup(sealedMasks: [mask]).encoded()
        context.setFillColor(CGColor(gray: 0, alpha: 1))
        context.fill(CGRect(x: 40, y: 0, width: 8, height: 32))
        let composite = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        let document = CaptureDocument(original: png, composite: composite, markup: markup)
        let state = PinState(placement: PinPlacement(bounds, screens: []), hidden: true)
        let pin = PinSession(controller: controller, state: state, document: document, adapter: adapter)
        let view = PinImageView(frame: CGRect(x: 0, y: 0, width: 256, height: 128))
        pin.panel.setContentSize(view.frame.size)
        pin.panel.contentView = view
        defer {
            XCTAssertFalse(pin.panel.isVisible || pin.tools.isVisible)
            controller.close(pin)
            controller.flush()
        }
        XCTAssertTrue(controller.selectSamplingSource(pin))
        view.update(pin)
        try await check(pin, view)
    }

    private func mouse(_ type: NSEvent.EventType, x: Int, y: Int = 12, offset: CGFloat = 0) throws -> NSEvent {
        let p = CGPoint(x: CGFloat(x * 4 + 2) + offset, y: CGFloat(128 - y * 4 - 2))
        return try XCTUnwrap(NSEvent.mouseEvent(with: type, location: p, modifierFlags: [], timestamp: 0,
            windowNumber: 0, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
    }

    private func key(_ code: UInt16) throws -> NSEvent {
        try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: 0, context: nil, characters: "", charactersIgnoringModifiers: "",
            isARepeat: false, keyCode: code))
    }

    func testNudgeCanCrossTransparentPixelWithoutLeakingPriorColor() async throws {
        try await withPin { pin, _ in
            let red = PinSample(x: 30, y: 12), gap = PinSample(x: 31, y: 12)
            pin.add(gap)
            XCTAssertTrue(pin.state.sampling.points.isEmpty)
            pin.add(red)
            XCTAssertEqual(pin.palette.map(\.hex), ["#FF0000"])
            XCTAssertTrue(pin.sampleKey(try key(124)))
            XCTAssertEqual(pin.state.sampling.points, [gap])
            XCTAssertNil(PinColorCopy.sample(0, red).value(in: pin))
            XCTAssertNil(PinColorCopy.sample(0, gap).value(in: pin))
            XCTAssertThrowsError(try pin.palettePNG())
            XCTAssertTrue(pin.sampleKey(try key(124)))
            XCTAssertEqual(pin.state.sampling.points, [PinSample(x: 32, y: 12)])
            XCTAssertEqual(pin.palette.map(\.hex), ["#00FF00"])
            pin.moveSample(PinSample(x: 63, y: 12))
            XCTAssertTrue(pin.sampleKey(try key(124)))
            XCTAssertEqual(pin.state.sampling.points, [PinSample(x: 63, y: 12)])
        }
    }

    func testGrabMovesIntoMaskAndOutWithoutCreatingAnotherPoint() async throws {
        try await withPin { pin, view in
            pin.add(PinSample(x: 4, y: 2))
            pin.add(PinSample(x: 34, y: 12))
            view.update(pin)
            view.mouseDown(with: try mouse(.leftMouseDown, x: 34, offset: 8))
            view.mouseDragged(with: try mouse(.leftMouseDragged, x: 43, offset: 8))
            view.update(pin)
            XCTAssertEqual(pin.state.sampling.points.last, PinSample(x: 43, y: 12))
            XCTAssertEqual(pin.palette.map(\.hex), ["#FF0000"])
            XCTAssertEqual(PinColorCopy.palette.value(in: pin), "#FF0000")
            try saveSnapshot(view, name: "pin-gap-moving")
            view.mouseUp(with: try mouse(.leftMouseUp, x: 53, offset: 8))
            XCTAssertEqual(pin.state.sampling.points, [PinSample(x: 4, y: 2), PinSample(x: 53, y: 12)])
            XCTAssertEqual(pin.state.sampling.selected, 1)
            XCTAssertEqual(pin.palette.map(\.hex), ["#FF0000", "#00FF00"])
        }
    }

    func testRegionInterruptedByFilterHasNoGhostBoxOrLateCommit() async throws {
        try await withPin { pin, view in
            let old = CGRect(x: 0, y: 0, width: 5, height: 5)
            pin.state.sampling.automatic = true
            pin.state.sampling.region = old
            pin.choosingRegion = true
            view.update(pin)
            view.mouseDown(with: try mouse(.leftMouseDown, x: 8))
            view.mouseDragged(with: try mouse(.leftMouseDragged, x: 28, y: 18))
            XCTAssertNotNil(pin.dragBox)
            pin.apply(effect: .gray)
            view.update(pin)
            await pin.waitForPreview()
            view.update(pin)
            view.mouseUp(with: try mouse(.leftMouseUp, x: 48, y: 24))
            XCTAssertNil(pin.dragBox)
            XCTAssertFalse(pin.choosingRegion)
            XCTAssertEqual(pin.state.sampling.region, old)
            pin.choosingRegion = true
            view.mouseDown(with: try mouse(.leftMouseDown, x: 40, y: 8))
            XCTAssertTrue(pin.sampleKey(try key(53)))
            view.mouseUp(with: try mouse(.leftMouseUp, x: 60, y: 22))
            XCTAssertEqual(pin.state.sampling.region, old)
        }
    }

    func testFollowingCurrentPinDoesNotDiscardAValidSampler() async throws {
        try await withPin { pin, _ in
            let pixels = try XCTUnwrap(pin.raster)
            let preview = try XCTUnwrap(pin.display)
            let thumb = try XCTUnwrap(pin.referenceThumbnail)
            XCTAssertTrue(pin.owner?.selectSamplingSource(pin) == true)
            XCTAssertTrue(pin.raster === pixels)
            XCTAssertTrue(pin.display === preview)
            XCTAssertTrue(pin.referenceThumbnail === thumb)
        }
    }

    func testRegionCannotSurviveAnUnfinishedEditOrCommitItsMouseUp() async throws {
        try await withPin { pin, view in
            let canvas = try MarkupCanvas(document: XCTUnwrap(pin.document))
            pin.attachEditor(canvas)
            defer { pin.endEditing() }
            pin.state.sampling.automatic = true
            pin.choosingRegion = true
            view.mouseDown(with: try mouse(.leftMouseDown, x: 4))
            view.mouseDragged(with: try mouse(.leftMouseDragged, x: 21, y: 16))
            XCTAssertNotNil(pin.dragBox)
            canvas.tool = .mask
            canvas.begin(at: CGPoint(x: 4, y: 4), clicks: 1)
            XCTAssertFalse(pin.canUseColors || pin.choosingRegion)
            XCTAssertNil(pin.dragBox)
            canvas.end(at: CGPoint(x: 24, y: 26), shift: false)
            view.update(pin)
            view.mouseUp(with: try mouse(.leftMouseUp, x: 55, y: 22))
            XCTAssertNil(pin.state.sampling.region)
            XCTAssertTrue(pin.canUseColors)
        }
    }

    func testReselectingPointRevealsItWithoutSchedulingAnotherWrite() async throws {
        _ = NSApplication.shared
        defer { try? FileManager.default.removeItem(at: root) }
        let store = try LibraryStore(root: root)
        let controller = PinController(store: store)
        let placement = PinPlacement(bounds, screens: [])
        var state = PinState(placement: placement, hidden: true)
        state.sampling.points = [PinSample(x: 5, y: 3)]
        let context = try CaptureBitmap.context(bounds.size)
        context.setFillColor(CGColor(gray: 1, alpha: 1))
        context.fill(bounds)
        let png = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        try PinRecovery(store: store).save(state, document: CaptureDocument(original: png, composite: png))
        controller.restore()
        let pin = try XCTUnwrap(controller.sessions.first)
        defer { controller.close(pin); controller.flush() }
        XCTAssertTrue(controller.selectSamplingSource(pin))
        try controller.flushSafely()
        let revision = pin.sampleSelectionRevision
        try store.db.run("PRAGMA query_only=ON")
        defer { try? store.db.run("PRAGMA query_only=OFF") }
        pin.select(0)
        XCTAssertNotEqual(revision, pin.sampleSelectionRevision)
        XCTAssertNoThrow(try controller.flushSafely())
        XCTAssertFalse(pin.panel.isVisible || pin.tools.isVisible)
    }

    func testInlineOriginalDoesNotLetHeavyConversionsOverlap() async throws {
        final class Converter: PinColorAdapter {
            let started = XCTestExpectation(description: "proof entered")
            let log = Mutex<[String]>([])
            let resume = DispatchSemaphore(value: 0)

            func preview(_ source: CGImage, settings: PinSampling) throws -> CGImage {
                switch settings.effect {
                case .proof:
                    started.fulfill()
                    XCTAssertEqual(resume.wait(timeout: .now() + 4), .success)
                    log.withLock { $0.append("proof finished") }
                    throw PinColorError.profile
                case .gray: log.withLock { $0.append("gray started") }
                case .original: break
                }
                return try PinColorSync().preview(source, settings: settings)
            }
        }
        let converter = Converter()
        try await withPin(adapter: converter) { pin, _ in
            pin.add(PinSample(x: 5, y: 5))
            pin.apply(effect: .proof)
            await fulfillment(of: [converter.started], timeout: 2)
            pin.apply(effect: .original)
            XCTAssertEqual(pin.palette.first?.hex, "#FF0000")
            XCTAssertFalse(pin.previewPending)
            pin.apply(effect: .gray)
            // Give the second job a chance to enter while the proof is blocked.
            try await Task.sleep(for: .milliseconds(120))
            converter.resume.signal()
            await pin.waitForPreview()
            XCTAssertEqual(converter.log.withLock { $0.first }, "proof finished")
            let gray = try XCTUnwrap(pin.palette.first)
            XCTAssertEqual(gray.red, gray.green)
            XCTAssertEqual(gray.green, gray.blue)
            XCTAssertEqual(pin.state.sampling.effect, .gray)
        }
    }
}
