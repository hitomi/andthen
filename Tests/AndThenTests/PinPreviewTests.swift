import AppKit
import XCTest
@testable import AndThen

/// Simulate a native converter which has already entered a synchronous call
/// and can neither observe nor honor cancellation until the call returns.
private struct DelayedProof: PinColorAdapter {
    let entered: XCTestExpectation
    let resume = DispatchSemaphore(value: 0)

    func preview(_ source: CGImage, settings: PinSampling) throws -> CGImage {
        guard settings.effect == .proof else { return try PinColorSync().preview(source, settings: settings) }
        XCTAssertFalse(Thread.isMainThread)
        entered.fulfill()
        XCTAssertEqual(resume.wait(timeout: .now() + 4), .success)
        throw PinColorError.profile
    }
}

@MainActor
final class PinPreviewTests: XCTestCase {
    private func controller() throws -> PinController {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try? FileManager.default.removeItem(at: root) }
        return try PinController(store: LibraryStore(root: root))
    }

    private func source(_ size: Int = 30) throws -> CaptureDocument {
        let ctx = try CaptureBitmap.context(CGSize(width: size, height: size))
        ctx.setFillColor(CGColor(srgbRed: 1, green: 0, blue: 0, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: size, height: size))
        let data = try CaptureBitmap.png(XCTUnwrap(ctx.makeImage()))
        return CaptureDocument(original: data, composite: data)
    }

    private func session(_ owner: PinController, _ doc: CaptureDocument,
                         adapter: any PinColorAdapter = PinColorSync()) -> PinSession {
        let frame = PinPlacement(CGRect(x: 0, y: 0, width: 320, height: 320), screens: [])
        return PinSession(controller: owner, state: PinState(placement: frame, hidden: true),
                          document: doc, adapter: adapter)
    }

    func testDelayedProofFailureCannotOverrideTheNewFilterOrPublishOldColors() async throws {
        let owner = try controller()
        let adapter = DelayedProof(entered: expectation(description: "worker entered"))
        let document = try source()
        let pin = session(owner, document, adapter: adapter)
        defer { owner.stopSampling(); pin.shutdown(); owner.flush() }
        var messages = [String]()
        owner.onMessage = { messages.append($0) }
        owner.selectSamplingSource(pin)
        pin.add(PinSample(x: 2, y: 3))
        XCTAssertEqual(pin.palette.map(\.hex), ["#FF0000"])
        pin.apply(effect: .proof)
        await fulfillment(of: [adapter.entered], timeout: 2)
        XCTAssertTrue(pin.previewPending)
        XCTAssertFalse(pin.canUseColors)
        XCTAssertTrue(pin.palette.isEmpty)
        XCTAssertThrowsError(try pin.palettePNG())
        pin.apply(effect: .gray)
        adapter.resume.signal()
        await pin.waitForPreview()
        XCTAssertEqual(pin.state.sampling.effect, .gray)
        let gray = try XCTUnwrap(pin.palette.first)
        XCTAssertEqual(gray.red, gray.green, accuracy: 0.005)
        XCTAssertEqual(gray.red, gray.blue, accuracy: 0.005)
        XCTAssertEqual(try pin.currentImage().composite, document.composite)
        XCTAssertTrue(messages.isEmpty)
        XCTAssertFalse(pin.panel.isVisible || pin.tools.isVisible)
    }

    func testChangingPinsDuringLargeSampleDoesNotResurrectThePreviousRaster() async throws {
        let owner = try controller()
        let big = try source(1280), tiny = try source()
        let a = session(owner, big), b = session(owner, tiny)
        defer { owner.stopSampling(); a.shutdown(); b.shutdown(); owner.flush() }
        owner.selectSamplingSource(a)
        XCTAssertTrue(a.previewPending)
        owner.selectSamplingSource(b)
        b.add(PinSample(x: 1, y: 1))
        await a.waitForPreview()
        XCTAssertFalse(a.sampling || a.canUseColors)
        XCTAssertNil(a.raster)
        XCTAssertNil(a.referenceThumbnail)
        XCTAssertTrue(a.automaticColors.isEmpty)
        XCTAssertEqual(b.palette.map(\.hex), ["#FF0000"])
        owner.selectSamplingSource(a)
        await a.waitForPreview()
        a.add(PinSample(x: 1279, y: 1279))
        XCTAssertEqual(a.palette.map(\.hex), ["#FF0000"])
        XCTAssertFalse(a.panel.isVisible || b.panel.isVisible)
    }

    func testClosingDuringProofDoesNotPublishAnErrorOrKeepAStalePreview() async throws {
        let owner = try controller()
        let adapter = DelayedProof(entered: expectation(description: "proof started"))
        let doc = try source()
        let pin = session(owner, doc, adapter: adapter)
        owner.onMessage = { XCTFail($0) }
        owner.selectSamplingSource(pin)
        pin.apply(effect: .proof)
        await fulfillment(of: [adapter.entered], timeout: 2)
        owner.close(pin)
        adapter.resume.signal()
        owner.flush()
        await Task.yield()
        XCTAssertNil(pin.raster)
        XCTAssertNil(pin.display)
        XCTAssertFalse(pin.canUseColors || pin.previewPending)
        XCTAssertThrowsError(try pin.currentImage())
    }

    func testSecondConversionFailureRestoresBothCompositeAndSampler() async throws {
        struct InterruptedProfile: PinColorAdapter {
            func preview(_ source: CGImage, settings: PinSampling) throws -> CGImage {
                let raster = try PinRaster(image: source, masks: [])
                if raster.color(at: PinSample(x: 0, y: 0))?.hex == "#FF0000" { throw PinColorError.profile }
                let black = try CaptureBitmap.context(source.captureSize)
                return try XCTUnwrap(black.makeImage())
            }
        }
        let owner = try controller()
        var doc = try source()
        let canvas = try CaptureBitmap.context(CGSize(width: 30, height: 30))
        canvas.setFillColor(CGColor(gray: 1, alpha: 1))
        canvas.fill(CGRect(x: 0, y: 0, width: 30, height: 30))
        doc.composite = try CaptureBitmap.png(XCTUnwrap(canvas.makeImage()))
        let pin = session(owner, doc, adapter: InterruptedProfile())
        defer { owner.stopSampling(); pin.shutdown(); owner.flush() }
        var notices = [String]()
        owner.onMessage = { notices.append($0) }
        pin.state.sampling.effect = .proof
        owner.selectSamplingSource(pin)
        await pin.waitForPreview()
        let sample = PinSample(x: 0, y: 0)
        let display = try PinRaster(image: XCTUnwrap(pin.display), masks: [])
        XCTAssertEqual(display.color(at: sample)?.hex, "#FFFFFF")
        XCTAssertEqual(pin.raster?.color(at: sample)?.hex, "#FF0000")
        XCTAssertEqual(pin.state.sampling.effect, .original)
        XCTAssertEqual(notices.count, 1)
    }

    func testSelectionStaysOnPortraitScreenWhenPointerIsOnAnotherDisplay() async throws {
        let upper = PinScreen(id: "top", area: CGRect(x: 0, y: 0, width: 3840, height: 2160))
        let portrait = PinScreen(id: "left", area: CGRect(x: -2160, y: -1680, width: 2160, height: 3840))
        let lower = PinScreen(id: "lower", area: CGRect(x: 0, y: -1600, width: 2560, height: 1600))
        let selection = CGRect(x: -345, y: -332, width: 302, height: 49)
        let capture = CGRect(x: -180, y: -160, width: 330, height: 375)
        let pointer = CGPoint(x: 2450, y: 884)
        func place(_ rect: CGRect?, crop: CGRect? = nil) -> PinPlacement {
            PinController.placement(size: CGSize(width: 308, height: 160), capture: crop,
                                    selection: rect, mouse: pointer, index: 3, screens: [upper, lower, portrait])
        }
        let text = place(selection)
        XCTAssertEqual(text.screenID, portrait.id)
        XCTAssertTrue(portrait.area.contains(text.frame))
        XCTAssertFalse(text.frame.intersects(selection))
        XCTAssertEqual(place(selection, crop: capture).frame, capture)
        XCTAssertEqual(place(nil).screenID, upper.id)
        XCTAssertEqual(place(selection.offsetBy(dx: 0, dy: -3000)).screenID, upper.id)
    }

    func testManagerKeepsSimilarPinsDistinguishableAtMinimumSize() async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let placement = PinPlacement(CGRect(x: 0, y: 0, width: 320, height: 320), screens: [])
        let doc = try source()
        try recovery.save(PinState(placement: placement, pass: true, hidden: true), document: doc)
        try recovery.save(PinState(text: "画面光影与材质的参考笔记", placement: placement, hidden: true), document: nil)
        var second = PinState(placement: placement, icon: placement, hidden: true)
        second.sampling.effect = .gray
        try recovery.save(second, document: doc)
        let owner = PinController(store: store)
        owner.restore()
        let host = WindowHost()
        defer {
            host.close()
            for pin in owner.sessions { owner.close(pin) }
            owner.flush()
        }
        for pin in owner.sessions { await pin.waitForPreview() }
        let images = owner.sessions.filter { $0.document != nil }
        XCTAssertEqual(images.map(\.title), ["贴图 1", "贴图 2"])
        let size = CGSize(width: 475, height: 260)
        host.show(PinManagerView(controller: owner), title: "管理贴窗", size: size, present: false)
        let window = try XCTUnwrap(host.window)
        let view = try XCTUnwrap(window.contentViewController?.view)
        try await Task.sleep(for: .milliseconds(120))
        view.layoutSubtreeIfNeeded()
        XCTAssertFalse(window.isVisible || owner.sessions.contains { $0.panel.isVisible || $0.tools.isVisible })
        XCTAssertEqual(view.bounds.size, size)
        XCTAssertGreaterThanOrEqual(window.toolbar?.items.count ?? 0, 2)
        try saveSnapshot(window.contentView?.superview ?? view, name: "pin-manager")
        owner.close(try XCTUnwrap(images.first))
        XCTAssertEqual(images.last?.title, "贴图 2")
    }
}
