import AppKit
import XCTest
@testable import AndThen

final class PinSessionIntegrityTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    @MainActor private func hiddenEditor() throws -> (PinController, PinSession, MarkupCanvas) {
        _ = NSApplication.shared
        let store = try LibraryStore(root: root)
        let controller = PinController(store: store)
        let context = try CaptureBitmap.context(CGSize(width: 120, height: 80))
        context.setFillColor(CGColor(gray: 1, alpha: 1))
        context.fill(CGRect(x: 0, y: 0, width: 120, height: 80))
        let bytes = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        let doc = CaptureDocument(original: bytes, composite: bytes)
        let placement = PinPlacement(CGRect(x: 70, y: 70, width: 240, height: 160), screens: [])
        let state = PinState(placement: placement, pass: true, hidden: true)
        try PinRecovery(store: store).save(state, document: doc)
        controller.restore()
        let session = try XCTUnwrap(controller.sessions.first)
        XCTAssertTrue(session.panel.ignoresMouseEvents)
        XCTAssertFalse(session.panel.isVisible || session.tools.isVisible)
        let canvas = try MarkupCanvas(document: doc)
        session.attachEditor(canvas)
        session.setPass(true)
        XCTAssertFalse(session.panel.ignoresMouseEvents)
        return (controller, session, canvas)
    }

    @MainActor private func mask(_ canvas: MarkupCanvas) {
        canvas.tool = .mask
        canvas.begin(at: CGPoint(x: 10, y: 10), clicks: 1)
        canvas.end(at: CGPoint(x: 65, y: 70), shift: false)
    }

    @MainActor func testEditingMaskInvalidatesSamplerAndAllLiveImageActions() async throws {
        let (controller, session, canvas) = try hiddenEditor()
        defer { controller.close(session); controller.flush() }
        let original = try XCTUnwrap(session.document)
        controller.selectSamplingSource(session)
        let point = PinSample(x: 30, y: 40)
        session.add(point)
        XCTAssertEqual(session.palette.first?.hex, "#FFFFFF")
        mask(canvas)
        XCTAssertTrue(session.palette.isEmpty)
        XCTAssertThrowsError(try session.palettePNG())
        let expected = try canvas.snapshot()
        XCTAssertNotEqual(expected.composite, original.composite)
        XCTAssertEqual(session.document?.composite, original.composite)
        var copied: CaptureDocument?
        controller.onCopyImage = { copied = $0 }
        session.useCurrentImage { controller.copy(document: $0) }
        XCTAssertEqual(copied?.composite, expected.composite)
        XCTAssertEqual(copied?.markup, expected.markup)
        canvas.undoStep()
        XCTAssertEqual(session.palette.first?.hex, "#FFFFFF")
        canvas.redoStep()
        XCTAssertNil(session.raster?.color(at: point))
        controller.stopSampling(session)
        XCTAssertEqual(try session.currentImage().composite, expected.composite)
        session.commitEdit(expected)
        session.endEditing()
        XCTAssertTrue(session.panel.ignoresMouseEvents)
        XCTAssertFalse(session.panel.isVisible || session.tools.isVisible)
        XCTAssertEqual(try session.currentImage().composite, expected.composite)
    }

    @MainActor func testPassivePinSharesCanvasAfterMaskUndoAndRedoUntilCancel() async throws {
        let (controller, session, canvas) = try hiddenEditor()
        defer { controller.close(session); controller.flush() }
        let original = try XCTUnwrap(session.document)
        func pixel() throws -> String {
            try XCTUnwrap(CaptureBitmap.pixel(XCTUnwrap(session.display), x: 30, yFromTop: 40)).hex
        }
        XCTAssertFalse(session.sampling)
        XCTAssertEqual(try pixel(), "#FFFFFF")
        mask(canvas)
        XCTAssertTrue(try session.display === canvas.rendered())
        XCTAssertNotEqual(try pixel(), "#FFFFFF")
        XCTAssertNil(session.raster)
        XCTAssertEqual(session.document?.composite, original.composite)
        canvas.undoStep()
        XCTAssertEqual(try pixel(), "#FFFFFF")
        canvas.redoStep()
        XCTAssertNotEqual(try pixel(), "#FFFFFF")
        session.endEditing()
        XCTAssertEqual(try pixel(), "#FFFFFF")
        XCTAssertFalse(session.panel.isVisible || session.tools.isVisible)
    }

    @MainActor func testMidStrokeCannotTakeColorPanelFromAnotherPin() async throws {
        let (controller, session, canvas) = try hiddenEditor()
        let other = PinSession(controller: controller, state: PinState(placement: session.state.placement, hidden: true),
                               document: session.document)
        defer { other.shutdown(); controller.close(session); controller.flush() }
        XCTAssertTrue(controller.selectSamplingSource(other))
        let point = PinSample(x: 30, y: 40)
        other.add(point)
        canvas.tool = .mask
        canvas.begin(at: CGPoint(x: 10, y: 10), clicks: 1)
        session.apply(effect: .gray)
        XCTAssertFalse(controller.selectSamplingSource(session))
        XCTAssertEqual(other.palette.first?.hex, "#FFFFFF")
        canvas.end(at: CGPoint(x: 60, y: 60), shift: false)
        await session.waitForPreview()
        XCTAssertTrue(controller.selectSamplingSource(session))
        await session.waitForPreview()
        XCTAssertFalse(other.sampling)
        XCTAssertNil(session.raster?.color(at: point))
        XCTAssertNotNil(session.raster?.color(at: PinSample(x: 90, y: 40)))
        XCTAssertEqual(session.state.sampling.effect, .gray)
        controller.stopSampling()
        canvas.undoStep()
        await session.waitForPreview()
        XCTAssertEqual(CaptureBitmap.pixel(try XCTUnwrap(session.display), x: 30, yFromTop: 40)?.hex, "#FFFFFF")
    }

    @MainActor func testFlushPreservesOpenEditorButLaterCancellationRestoresCommittedVersion() async throws {
        let (controller, session, canvas) = try hiddenEditor()
        defer { controller.close(session); controller.flush() }
        let previous = try XCTUnwrap(session.document)
        mask(canvas)
        let expected = try canvas.snapshot()
        try controller.flushSafely()
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let saved = try XCTUnwrap(recovery.restore { XCTFail($0.localizedDescription) }.first)
        XCTAssertEqual(saved.1?.markup, expected.markup)
        XCTAssertEqual(saved.1?.composite, expected.composite)
        XCTAssertTrue(saved.0.pass && saved.0.hidden)
        XCTAssertTrue(try store.items().isEmpty)
        let backup = try store.backup(to: root.appendingPathComponent("backup"), includeImages: false)
        session.endEditing()
        try controller.flushSafely()
        let afterCancel = try XCTUnwrap(recovery.restore { XCTFail($0.localizedDescription) }.first)
        XCTAssertEqual(afterCancel.1?.markup, previous.markup)
        XCTAssertEqual(afterCancel.1?.composite, previous.composite)
        let restored = try LibraryStore.restore(from: backup, to: root.appendingPathComponent("restored"))
        let snapshot = try XCTUnwrap(PinRecovery(store: restored).restore { XCTFail($0.localizedDescription) }.first)
        XCTAssertEqual(snapshot.1?.markup, expected.markup)
        XCTAssertEqual(snapshot.1?.composite, expected.composite)
        XCTAssertFalse(session.panel.isVisible || session.tools.isVisible)
    }

    @MainActor func testUnfinishedMaskCannotExposePreviousImageOrBeSilentlyDroppedOnExit() async throws {
        let (controller, session, canvas) = try hiddenEditor()
        defer { controller.close(session); controller.flush() }
        canvas.tool = .mask
        canvas.begin(at: CGPoint(x: 10, y: 10), clicks: 1)
        canvas.move(to: CGPoint(x: 60, y: 60), shift: false)
        session.useCurrentImage { _ in XCTFail("正在遮挡时不能读出旧图") }
        XCTAssertThrowsError(try controller.flushSafely())
        canvas.end(at: CGPoint(x: 60, y: 60), shift: false)
        try controller.flushSafely()
        XCTAssertNotNil(try session.currentImage().markup)
        XCTAssertFalse(session.panel.isVisible || session.tools.isVisible)
    }

    @MainActor func testDisplayFallbackDuringStationaryDragDoesNotRewriteFoldedAnchor() async throws {
        _ = NSApplication.shared
        let store = try LibraryStore(root: root)
        let controller = PinController(store: store)
        let home = PinScreen(id: "portrait", area: CGRect(x: -1400, y: -300, width: 1400, height: 2300))
        let other = PinScreen(id: "top", area: CGRect(x: 0, y: 0, width: 1920, height: 1080))
        let initial = CGRect(x: -650, y: 120, width: 340, height: 280)
        let icon = CGRect(x: -650, y: 352, width: 48, height: 48)
        let state = PinState(
            text: "示例", placement: PinPlacement(initial, screens: [home]),
            icon: PinPlacement(icon, screens: [home]), pass: true, hidden: true)
        let session = PinSession(controller: controller, state: state, document: nil)
        defer { session.shutdown(); controller.flush() }
        session.reposition(on: [home, other])
        session.beginMotion()
        session.reposition(on: [other])
        XCTAssertTrue(other.area.contains(session.panel.frame))
        session.endMotion()
        session.reposition(on: [home, other])
        XCTAssertEqual(session.panel.frame, icon)
        XCTAssertEqual(session.state.placement.frame, initial)
        XCTAssertEqual(session.state.icon?.screenID, home.id)
        XCTAssertFalse(session.panel.isVisible || session.tools.isVisible)
    }

    @MainActor func testMaskInProgressStopsPaletteAndSampleCommandsUntilStrokeEnds() async throws {
        let (controller, session, canvas) = try hiddenEditor()
        defer { controller.close(session); controller.flush() }
        controller.selectSamplingSource(session)
        let sample = PinSample(x: 30, y: 40)
        session.add(sample)
        var copies = 0
        controller.onCopyImage = { _ in copies += 1 }
        XCTAssertEqual(session.palette.first?.hex, "#FFFFFF")
        canvas.tool = .mask
        canvas.begin(at: CGPoint(x: 10, y: 10), clicks: 1)
        canvas.move(to: CGPoint(x: 60, y: 60), shift: false)
        XCTAssertTrue(session.palette.isEmpty)
        session.copyPalette()
        XCTAssertEqual(copies, 0)
        session.moveSample(PinSample(x: 35, y: 42))
        session.add(PinSample(x: 91, y: 3))
        XCTAssertEqual(session.state.sampling.points, [sample])
        canvas.end(at: CGPoint(x: 60, y: 60), shift: false)
        XCTAssertTrue(session.palette.isEmpty)
        canvas.undoStep()
        XCTAssertEqual(session.palette.first?.hex, "#FFFFFF")
    }

    @MainActor func testModifiedKeysDoNotMoveOrDeleteSamplesAndFoldedIconRemainsOpaque() async throws {
        let (controller, session, canvas) = try hiddenEditor()
        defer { controller.close(session); controller.flush() }
        defer { withExtendedLifetime(canvas) {} }
        XCTAssertTrue(controller.selectSamplingSource(session))
        let point = PinSample(x: 20, y: 30)
        session.add(point)
        for key: UInt16 in [123, 124, 125, 126, 51] {
            let event = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: .command,
                timestamp: 0, windowNumber: 0, context: nil, characters: "", charactersIgnoringModifiers: "",
                isARepeat: false, keyCode: key))
            XCTAssertFalse(session.sampleKey(event))
        }
        XCTAssertEqual(session.state.sampling.points, [point])
        session.endEditing()
        session.fold()
        session.setOpacity(0.35)
        XCTAssertEqual(session.panel.alphaValue, 1)
        session.fold()
        XCTAssertEqual(session.panel.alphaValue, 0.35, accuracy: 0.001)
        XCTAssertFalse(session.panel.isVisible || session.tools.isVisible)
    }

    @MainActor func testShutdownCheckpointsOtherWindowsEvenWhenOneIsMidStroke() async throws {
        let (first, source, _) = try hiddenEditor()
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let text = PinState(text: "参考", placement: source.state.placement, hidden: true)
        try recovery.save(text, document: nil)
        let controller = PinController(store: store)
        controller.restore()
        defer {
            for session in controller.sessions { controller.close(session) }
            controller.flush()
            first.close(source)
            first.flush()
        }
        let image = try XCTUnwrap(controller.sessions.first)
        let canvas = try MarkupCanvas(document: XCTUnwrap(image.document))
        image.attachEditor(canvas)
        let other = try XCTUnwrap(controller.sessions.last)
        XCTAssertEqual(other.id, text.id)
        other.setOpacity(0.46)
        canvas.tool = .mask
        canvas.begin(at: CGPoint(x: 3, y: 3), clicks: 1)
        XCTAssertThrowsError(try controller.flushSafely())
        let restored = try recovery.restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(restored.first { $0.0.id == text.id }?.0.opacity, 0.46)
    }

    @MainActor func testStyleDragPreparesOneSampleBufferOnRelease() async throws {
        let (controller, session, canvas) = try hiddenEditor()
        defer { controller.close(session); controller.flush() }
        let start = CGPoint(x: 10, y: 10)
        canvas.tool = .arrow
        canvas.begin(at: start, clicks: 1)
        canvas.end(at: CGPoint(x: 70, y: 70), shift: false)
        canvas.tool = .select
        canvas.begin(at: start, clicks: 1)
        canvas.end(at: start, shift: false)
        XCTAssertEqual(canvas.activeTool, .arrow)
        controller.selectSamplingSource(session)
        let original = try XCTUnwrap(session.raster)
        session.add(PinSample(x: 2, y: 2))
        var style = canvas.style
        var changes = 0
        var last = session.raster
        canvas.setStyleEditing(true)
        for i in 1...50 {
            style.width = 1 + CGFloat(i) / 2
            canvas.applyStyle(style)
            if last !== session.raster { changes += 1; last = session.raster }
        }
        XCTAssertEqual(changes, 0)
        XCTAssertTrue(session.palette.isEmpty)
        XCTAssertThrowsError(try session.currentImage())
        canvas.setStyleEditing(false)
        XCTAssertFalse(session.raster === original)
        XCTAssertEqual(session.palette.first?.hex, "#FFFFFF")
        XCTAssertEqual(try session.currentImage().markup, try canvas.snapshot().markup)
    }
}
