import AppKit
import XCTest
@testable import AndThen

@MainActor final class CaptureEditorCropTests: XCTestCase {
    private let size = CGSize(width: 256, height: 128)
    private let rect = CGRect(x: 48, y: 16, width: 111, height: 67)

    private func sample() throws -> CGImage {
        let context = try CaptureBitmap.context(size)
        context.setFillColor(CGColor(gray: 1, alpha: 1))
        context.fill(CGRect(origin: .zero, size: size))
        context.setFillColor(CaptureColor.scarlet.color)
        context.fill(CGRect(x: rect.minX, y: rect.maxY - 1, width: 1, height: 1))
        return try XCTUnwrap(context.makeImage())
    }

    func testSessionRevisionAndDeliveryWithoutAWindow() async throws {
        let image = MarkupSession(image: try sample())
        let edit = CaptureEditSession(image: image)
        let first = try await edit.prepare(.copy, revision: image.revision, screenRect: nil)
        _ = edit.failure(CaptureError.copyFailed, submission: first)
        XCTAssertTrue(edit.retryAvailable)
        let retry = try await edit.prepare(.copy, revision: image.revision, screenRect: nil)
        XCTAssertEqual(retry.action, .retryCopy)
        XCTAssertTrue(first.document.receipt === retry.document.receipt)
        try image.applyCrop(rect)
        XCTAssertFalse(edit.retryAvailable)
        let cropped = try image.snapshot()
        XCTAssertEqual(try CaptureMarkup.decode(cropped.markup).version, 2)
        XCTAssertTrue(try image.restore(redo: false))
        XCTAssertEqual(try CaptureMarkup.decode(image.snapshot().markup).version, 1)
        XCTAssertTrue(try image.restore(redo: true))
        XCTAssertEqual(image.base.captureSize, rect.size)
        var invalid = cropped
        invalid.markup = try PropertyListEncoder().encode(CaptureMarkup(version: 99))
        XCTAssertThrowsError(try MarkupSession(document: invalid))
    }

    func testEditorCropReopensAtExactPixelsAndUndoRestoresLayers() async throws {
        let canvas = MarkupCanvas(image: try sample())
        let original = try canvas.snapshot()
        try canvas.applyCrop(rect)
        let cropped = try await canvas.encodedSnapshot()
        XCTAssertEqual(cropped.original, original.original)
        let pixels = try CaptureBitmap.image(cropped.composite)
        XCTAssertEqual(pixels.captureSize, rect.size)
        XCTAssertEqual(CaptureBitmap.pixel(pixels, x: 0, yFromTop: 0)?.hex, CaptureColor.scarlet.hex)
        XCTAssertNil(try cropped.flattenedMarkup())
        let editor = try MarkupCanvas(document: cropped)
        editor.tool = .line
        editor.begin(at: CGPoint(x: 22, y: 24), clicks: 1)
        editor.end(at: CGPoint(x: 68, y: 45), shift: false)
        let line = try XCTUnwrap(editor.editableMarks.first)
        let smaller = rect.insetBy(dx: 10, dy: 6)
        try editor.applyCrop(smaller)
        XCTAssertEqual(editor.editableMarks.first?.start, CGPoint(x: 12, y: 18))
        editor.undoStep()
        XCTAssertEqual(editor.cropRect, rect)
        XCTAssertEqual(editor.editableMarks, [line])
        editor.redoStep()
        XCTAssertEqual(editor.base.captureSize, smaller.size)
        let restored = try MarkupCanvas(document: editor.snapshot())
        try restored.applyCrop(CGRect(origin: .zero, size: size))
        XCTAssertEqual(restored.base.captureSize, size)
        XCTAssertEqual(restored.editableMarks.first?.start, CGPoint(x: 70, y: 40))
        XCTAssertNil(try CaptureMarkup.decode(restored.snapshot().markup).crop)
    }

    func testEditorCropProtectsOriginalAndEditableMasksThroughFrameAndFlattening() throws {
        let data = try CaptureBitmap.png(sample())
        let mask = CaptureMark(tool: .mask, start: CGPoint(x: 90, y: 55), end: CGPoint(x: 104, y: 73))
        let layers = CaptureMarkup(marks: [mask], sealedMasks: [
            CGRect(x: 0.25, y: 0.5, width: 0.0625, height: 0.25),
            CGRect(x: 0.75, y: 0, width: 0.25, height: 0.25)
        ])
        let canvas = try MarkupCanvas(document: CaptureDocument(original: data, composite: data, markup: layers.encoded()))
        let frame = CaptureBeauty(radius: 0, padding: 10, shadow: 0)
        canvas.setFrameStyle(frame)
        try canvas.applyCrop(rect)
        let doc = try canvas.snapshot()
        let pixels = try CaptureBitmap.image(doc.composite)
        XCTAssertEqual(pixels.captureSize, frame.outputSize(for: rect.size))
        let preview = try PinPreview(image: pixels, document: doc, settings: PinSampling(original: true),
                                     sampling: true, adapter: PinColorSync())
        let raster = try XCTUnwrap(preview.raster)
        XCTAssertNil(raster.color(at: PinSample(x: 30, y: 48)))
        XCTAssertNil(raster.color(at: PinSample(x: 56, y: 35)))
        XCTAssertEqual(raster.color(at: PinSample(x: 10, y: 10))?.hex, CaptureColor.scarlet.hex)
        let flat = CaptureDocument(original: doc.composite, composite: doc.composite, markup: try doc.flattenedMarkup())
        XCTAssertNil(try CaptureMarkup.decode(flat.markup).crop)
        for value in [doc, flat] {
            let input = try RecognitionInput(value)
            XCTAssertEqual(input.masks.count, 2)
            XCTAssertFalse(input.permits(CGRect(x: 0.24, y: 0.38, width: 0.01, height: 0.01)))
            XCTAssertFalse(input.permits(CGRect(x: 0.42, y: 0.62, width: 0.01, height: 0.01)))
        }
        let reopened = try MarkupCanvas(document: doc)
        try reopened.applyCrop(CGRect(origin: .zero, size: size))
        XCTAssertEqual(reopened.visibleMasks.count, 3)
        XCTAssertEqual(reopened.editableMarks, [mask])
    }

    func testEditorCropRejectsInvalidGeometryAndMapsHandlesAtFractionalZoom() throws {
        let canvas = MarkupCanvas(image: try sample())
        for bad in [CGRect.zero, rect.offsetBy(dx: -50, dy: 0), rect.offsetBy(dx: 0.25, dy: 0)] {
            XCTAssertThrowsError(try canvas.applyCrop(bad))
        }
        XCTAssertFalse(canvas.canUndo)
        let crop = try CaptureEditorCrop(canvas: canvas)
        let frame = CGRect(x: -54.5, y: 7.5, width: 192, height: 96)
        crop.begin(at: CGPoint(x: 65.5, y: 67.5), in: frame)
        crop.update(at: CGPoint(x: -30.5, y: 19.5), in: frame, ending: true)
        XCTAssertEqual(crop.rect, CGRect(x: 32, y: 16, width: 128, height: 64))
        crop.begin(at: CGPoint(x: -30.5, y: 43.5), in: frame)
        crop.update(at: CGPoint(x: -100, y: 24), in: frame, ending: true)
        XCTAssertEqual(crop.rect, CGRect(x: 0, y: 16, width: 160, height: 64))
        crop.begin(at: CGPoint(x: 0, y: 35), in: frame)
        crop.update(at: CGPoint(x: 500, y: 500), in: frame, ending: true)
        XCTAssertEqual(crop.rect, CGRect(x: 96, y: 64, width: 160, height: 64))
    }
}

extension WorkspaceTests {
    func testEditorCropDragCancelAndApplyBeforeSavingCopiedResult() async throws {
        try await withWorkspace { w, board in
            let screen = try XCTUnwrap(CaptureScreen.current.first)
            let image = try CaptureBitmap.context(CGSize(width: 400, height: 240))
            image.setFillColor(CGColor(gray: 1, alpha: 1))
            image.fill(CGRect(x: 0, y: 0, width: 400, height: 240))
            let frozen = FrozenDisplay(screen: CaptureScreen(id: 1, frame: CGRect(x: 0, y: 0, width: 400, height: 240),
                                                             scale: 1), image: try XCTUnwrap(image.makeImage()))
            let owner = w.capture
            defer { owner.cancel(); for editor in owner.editors { editor.cancel() } }
            try owner.prepareSelection(FrozenDesktop(displays: [frozen], windows: []), repeatLast: false,
                                       pointer: .zero, includingPins: false)
            owner.begin(at: .zero)
            owner.end(at: CGPoint(x: 400, y: 240))
            owner.togglePicker()
            owner.begin(at: CGPoint(x: 10, y: 20))
            XCTAssertEqual(board.string(forType: .string), "#FFFFFF")
            let editing = try XCTUnwrap(owner.editing)
            owner.detachSelection(present: false)
            XCTAssertNil(owner.editing)
            XCTAssertTrue(owner.editors.first?.editing === editing)
            let editor = try XCTUnwrap(owner.editors.first)
            let window = try XCTUnwrap(editor.editorWindow)
            XCTAssertFalse(owner.hasCopiedResult)
            XCTAssertTrue(editor.hasCopiedResult)
            let canvas = try XCTUnwrap(editor.canvas)
            @MainActor func key(_ code: UInt16, _ text: String) throws {
                NSApp.sendEvent(try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [],
                    timestamp: 0, windowNumber: window.windowNumber, context: nil, characters: text,
                    charactersIgnoringModifiers: text, isARepeat: false, keyCode: code)))
            }
            editor.beginCrop()
            try key(53, "\u{1b}")
            XCTAssertNil(editor.editorCrop)
            XCTAssertFalse(canvas.canUndo)
            editor.beginCrop()
            let root = try XCTUnwrap(window.contentView)
            root.layoutSubtreeIfNeeded()
            let rect = try XCTUnwrap(editor.selection)
            let center = window.convertPoint(fromScreen: CGPoint(x: rect.midX, y: rect.midY))
            let surface = try XCTUnwrap(root.hitTest(root.convert(center, from: nil)))
            for (type, fraction) in [(NSEvent.EventType.leftMouseDown, 0.25), (.leftMouseDragged, 0.6), (.leftMouseUp, 0.75)] {
                let point = CGPoint(x: rect.minX + rect.width * fraction, y: rect.minY + rect.height * fraction)
                let event = try XCTUnwrap(NSEvent.mouseEvent(with: type, location: window.convertPoint(fromScreen: point),
                    modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber, context: nil,
                    eventNumber: 1, clickCount: 1, pressure: 1))
                // AppKit does not dispatch mouse tracking to a hidden window.
                switch type {
                case .leftMouseDown: surface.mouseDown(with: event)
                case .leftMouseDragged: surface.mouseDragged(with: event)
                default: surface.mouseUp(with: event)
                }
            }
            let crop = CGRect(x: 100, y: 60, width: 200, height: 120)
            XCTAssertEqual(editor.editorCrop?.rect, crop)
            root.layoutSubtreeIfNeeded()
            try saveSnapshot(root, name: "editor-crop")
            try key(36, "\r")
            XCTAssertNil(editor.editorCrop)
            XCTAssertTrue(editor.isActive)
            XCTAssertEqual(canvas.base.captureSize, crop.size)
            window.setContentSize(CGSize(width: 420, height: 310))
            root.layoutSubtreeIfNeeded()
            try saveSnapshot(root, name: "editor-crop-compact")
            try key(36, "\r")
            try await waitUntil { !editor.busy }
            XCTAssertFalse(editor.isActive)
            XCTAssertEqual(board.string(forType: .string), "#FFFFFF")
            let item = try XCTUnwrap(w.store.items(kind: .capture).first)
            let doc = try item.document(in: w.store)
            XCTAssertEqual(try CaptureBitmap.image(doc.composite).captureSize, crop.size)
            XCTAssertEqual(try MarkupCanvas(document: doc).cropRect, crop)
            owner.edit(doc, on: screen, present: false)
            let fresh = try XCTUnwrap(owner.editors.first)
            XCTAssertFalse(fresh.hasCopiedResult)
            try fresh.copyResultText("识别结果")
            fresh.commit(.copy)
            try await waitUntil { !fresh.busy }
            XCTAssertEqual(board.data(forType: .png), doc.composite)
        }
    }
}
