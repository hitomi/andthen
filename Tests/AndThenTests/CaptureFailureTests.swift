import ImageIO
import UniformTypeIdentifiers
import XCTest

@testable import AndThen

final class CaptureFailureTests: XCTestCase {
    let screen = CaptureScreen(id: 1, frame: CGRect(x: -500, y: -400, width: 500, height: 600), scale: 2)

    private func baseImage() throws -> CGImage {
        let bitmap = try CaptureBitmap.context(CGSize(width: 140, height: 80))
        bitmap.setFillColor(CGColor(red: 1, green: 0, blue: 0, alpha: 1))
        bitmap.fill(CGRect(x: 0, y: 0, width: 140, height: 80))
        return try XCTUnwrap(bitmap.makeImage())
    }

    @MainActor private func editor() throws -> CaptureController {
        let owner = CaptureController()
        let editor = MarkupCanvas(image: try baseImage())
        editor.tool = .rectangle
        editor.begin(at: CGPoint(x: 5, y: 6), clicks: 1)
        editor.end(at: CGPoint(x: 32, y: 39), shift: false)
        owner.prepareEditor(editor, on: screen)
        return owner
    }

    @MainActor private func waitForSave(_ owner: CaptureController) async throws {
        try await waitUntil { !owner.busy }
        XCTAssertFalse(owner.busy)
    }

    @MainActor func testCopyFailurePreservesCropAndRetriesWithoutSavingAgain() async throws {
        let owner = try editor()
        let initialSelection = owner.selection
        var actions = [CaptureAction]()
        var documents = [CaptureDocument]()
        owner.onSave = { document, action in
            actions.append(action)
            documents.append(document)
            if action == .copy { throw CaptureError.copyFailed }
        }
        owner.commit(.copy)
        owner.commit(.copy)
        try await waitForSave(owner)
        XCTAssertEqual(actions, [.copy])
        XCTAssertTrue(owner.retryAvailable)
        XCTAssertEqual(owner.canvas?.editableMarks.count, 1)
        XCTAssertEqual(initialSelection, owner.selection)
        XCTAssertTrue(owner.status.contains("已保存"))
        owner.commit(.retryCopy)
        try await waitForSave(owner)
        XCTAssertEqual(actions, [.copy, .retryCopy])
        XCTAssertEqual(documents.first?.composite, documents.last?.composite)
        XCTAssertEqual(documents.first?.id, documents.last?.id)
        XCTAssertNil(owner.canvas)
    }

    @MainActor func testFailedCopyThenEditInvalidatesRetryAndKeepsIdentity() async throws {
        let owner = try editor()
        var ids = [UUID]()
        owner.onSave = { doc, action in
            ids.append(doc.id)
            if action == .copy { throw CaptureError.copyFailed }
        }
        owner.commit(.copy)
        try await waitForSave(owner)
        owner.canvas?.undoStep()
        XCTAssertFalse(owner.retryAvailable)
        owner.commit(.retryCopy)
        XCTAssertFalse(owner.busy)
        owner.commit(.save)
        try await waitForSave(owner)
        XCTAssertEqual(ids.count, 2)
        XCTAssertEqual(ids.first, ids.last)
    }

    @MainActor func testFailedSaveAllowsExportAndRemainsEditable() async throws {
        let owner = try editor()
        owner.onSave = { _, _ in throw CocoaError(.fileWriteOutOfSpace) }
        owner.commit(.save)
        try await waitForSave(owner)
        XCTAssertTrue(owner.canExportOnly)
        XCTAssertFalse(owner.retryAvailable)
        XCTAssertEqual(owner.canvas?.editableMarks.count, 1)
        owner.canvas?.undoStep()
        XCTAssertFalse(owner.canExportOnly)
        owner.cancel()
        XCTAssertNil(owner.canvas)
    }

    @MainActor func testStaleOCRIsNeverCopiedAfterEdit() async throws {
        let pixels = try baseImage()
        let gate = DelayedReader()
        let owner = CaptureController(reader: gate)
        owner.prepareEditor(MarkupCanvas(image: pixels), on: screen)
        var copied = false
        owner.onCopyText = { _ in copied = true }
        owner.recognize(qr: false)
        try await waitUntil { await gate.entered }
        let started = await gate.entered
        XCTAssertTrue(started)
        owner.canvas?.tool = .mask
        owner.canvas?.begin(at: .zero, clicks: 1)
        owner.canvas?.end(at: CGPoint(x: 40, y: 40), shift: false)
        await gate.release()
        try await Task.sleep(for: .milliseconds(15))
        XCTAssertFalse(copied)
        owner.cancel()
    }

    @MainActor func testEXIFRotatesWithoutDownsampling() throws {
        let bytes = NSMutableData()
        let destination = try XCTUnwrap(
            CGImageDestinationCreateWithData(bytes, UTType.jpeg.identifier as CFString, 1, nil))
        CGImageDestinationAddImage(
            destination, try baseImage(), [kCGImagePropertyOrientation: 6] as CFDictionary)
        XCTAssertTrue(CGImageDestinationFinalize(destination))
        let image = try CaptureBitmap.image(bytes as Data)
        XCTAssertEqual(image.captureSize, CGSize(width: 80, height: 140))
        let canvas = try MarkupCanvas(
            document: CaptureDocument(original: bytes as Data, composite: bytes as Data))
        let result = try canvas.snapshot()
        XCTAssertEqual(result.original, bytes as Data)
        let source = try XCTUnwrap(CGImageSourceCreateWithData(result.composite as CFData, nil))
        XCTAssertEqual(CGImageSourceGetType(source) as String?, UTType.png.identifier)
        XCTAssertEqual(try CaptureBitmap.image(result.composite).captureSize, image.captureSize)
    }

    func testTextExtentsCoverMultipleLinesForMasking() throws {
        let anchor = CGPoint(x: 5, y: 78)
        let item = CaptureMark(
            tool: .text, start: anchor, end: anchor, text: "A\n秘密", style: CaptureStyle(fontSize: 22))
        XCTAssertTrue(item.bounds.isEmpty)
        XCTAssertTrue(item.contentBounds.intersects(CGRect(x: 34, y: 26, width: 15, height: 13)))
    }

    func testRecognitionExcludesEntirePartiallyCoveredLabel() throws {
        let image = try baseImage()
        let data = try CaptureBitmap.png(image)
        let p = CGPoint(x: 4, y: 66)
        let label = CaptureMark(
            tool: .text, start: p, end: p, text: "ABCD", style: CaptureStyle(fontSize: 20))
        let cover = CaptureMark(tool: .mask, start: CGPoint(x: 38, y: 42), end: CGPoint(x: 58, y: 62))
        let metadata = try CaptureMarkup(marks: [label, cover]).encoded()
        let input = try RecognitionInput(CaptureDocument(original: data, composite: data, markup: metadata))
        XCTAssertEqual(CaptureBitmap.pixel(input.image, x: 12, yFromTop: 24)?.hex, "#FFFFFF")
        XCTAssertFalse(input.permits(CGRect(x: 0.07, y: 0.61, width: 0.05, height: 0.1)))
        XCTAssertTrue(input.permits(CGRect(x: 0.65, y: 0.61, width: 0.05, height: 0.1)))
    }

    func testScreenEdgePixelMapsToLastRow() throws {
        let frame = FrozenDisplay(
            screen: CaptureScreen(id: 1, frame: CGRect(x: -70, y: -40, width: 70, height: 40), scale: 2),
            image: try baseImage())
        XCTAssertEqual(frame.pixel(frame.screen.frame.origin), CGPoint(x: 0, y: 79))
        XCTAssertEqual(frame.pixel(CGPoint(x: -0.01, y: -0.01)), CGPoint(x: 139, y: 0))
    }
}

private actor DelayedReader: CaptureImageReading {
    private var continuation: CheckedContinuation<String, Never>?
    var entered: Bool { continuation != nil }
    private(set) var cancelled: Bool?
    func recognizeText(_ prepared: RecognitionInput) async throws -> String {
        let text: String = await withCheckedContinuation { continuation = $0 }
        cancelled = Task.isCancelled
        return text
    }
    func release() {
        continuation?.resume(returning: "过期文字")
        continuation = nil
    }
    func detectQR(_ prepared: RecognitionInput) async throws -> [CaptureQR] { [] }
}

extension WorkspaceTests {
    func testClosingOCRBeforeCompletionLeavesClipboardAndSelectionAlone() async throws {
        try await withWorkspace { w, board in
            let gate = DelayedReader()
            let owner = CaptureController(reader: gate, defaults: w.prefs.defaults)
            let screen = CaptureScreen(id: 1, frame: CGRect(x: -900, y: 0, width: 900, height: 700), scale: 1)
            let editor = try MarkupCanvas(document: QRArtwork(text: "Sample", side: 256).document)
            owner.prepareEditor(editor, on: screen)
            defer { owner.cancel() }
            let count = board.changeCount
            owner.onCopyText = { try w.clipboard.copyText($0) }
            owner.onOCR = { source, result in
                w.showRecognition(.ocr(result), sourceCapture: source, present: false)
            }
            owner.recognize(qr: false)
            XCTAssertNotNil(w.scanHost.window)
            try await waitUntil { await gate.entered }
            w.scanHost.close()
            await gate.release()
            try await waitUntil { await gate.cancelled != nil }
            let cancelled = await gate.cancelled
            XCTAssertEqual(cancelled, true)
            XCTAssertTrue(owner.canvas === editor)
            XCTAssertFalse(owner.hasCopiedResult)
            XCTAssertEqual(board.changeCount, count)
        }
    }
}

extension CaptureFailureTests {
    func testRepeatKeepsTransparentMarginButRejectsNewDisplayUnderIt() {
        let partlyVisible = CGRect(x: -100, y: -100, width: 190, height: 90)
        let region = CaptureRegion(rect: partlyVisible, screens: [screen])
        XCTAssertEqual(region.resolved(in: [screen]), partlyVisible)
        let newDisplay = CaptureScreen(id: 2, frame: CGRect(x: 0, y: -90, width: 900, height: 600), scale: 1)
        XCTAssertNil(region.resolved(in: [screen, newDisplay]))
    }
}

private struct ExampleReader: CaptureImageReading {
    var label: String?
    func recognizeText(_ prepared: RecognitionInput) async throws -> String {
        guard let label else { throw CaptureError.invalidImage }
        return label
    }
    func detectQR(_ prepared: RecognitionInput) async throws -> [CaptureQR] { [] }
}

extension CaptureFailureTests {
    @MainActor func testConfirmAfterOCRSavesWithoutCopyingImage() async throws {
        let owner = CaptureController(reader: ExampleReader(label: "识别结果"))
        defer { owner.cancel() }
        owner.prepareEditor(MarkupCanvas(image: try baseImage()), on: screen)
        var copied: String?
        owner.onCopyText = { copied = $0 }
        var actions = [CaptureAction]()
        owner.onSave = { _, action in actions.append(action) }
        owner.recognize(qr: false)
        try await waitUntil { copied == "识别结果" }
        let rect = try XCTUnwrap(owner.selection)
        owner.begin(at: CGPoint(x: rect.midX, y: rect.midY), clicks: 2)
        try await waitForSave(owner)
        XCTAssertEqual(actions, [.save])
        XCTAssertNil(owner.canvas)
    }

    @MainActor func testTextRecognitionSuccessEmptyFailureAndCancellation() async throws {
        for text in ["已确认", "  ", nil, "取消", "写入失败"] {
            let owner = CaptureController(reader: ExampleReader(label: text))
            let editor = MarkupCanvas(image: try baseImage())
            owner.prepareEditor(editor, on: screen)
            let previous = owner.selection
            var copied = [String]()
            owner.onCopyText = {
                if $0 == "写入失败" { throw InputFailure.clipboard }
                copied.append($0)
            }
            owner.onSave = { _, _ in XCTFail("临时识别不可自动保存图片") }
            owner.recognize(qr: false)
            if text == "取消" { owner.cancel() }
            try await waitUntil { !owner.status.hasPrefix("正在") }
            if text != "取消" {
                XCTAssertEqual(owner.selection, previous)
                XCTAssertTrue(owner.canvas === editor)
                XCTAssertFalse(owner.status.hasPrefix("正在"))
            }
            if text == nil { XCTAssertTrue(owner.status.contains("失败")) }
            if text == "  " { XCTAssertTrue(owner.status.contains("未识别")) }
            XCTAssertEqual(copied, text == "已确认" ? ["已确认"] : [])
            XCTAssertEqual(owner.hasCopiedResult, text == "已确认")
            owner.cancel()
        }
    }

    func testThreeDisplayIntersectionAndEightyPointStep() {
        let left = CaptureScreen(
            id: 1, frame: CGRect(x: -2160, y: -1680, width: 2160, height: 3840), scale: 1, rotation: 90)
        let upper = CaptureScreen(id: 2, frame: CGRect(x: 0, y: 0, width: 3840, height: 2160), scale: 1)
        let lower = CaptureScreen(id: 3, frame: CGRect(x: 0, y: -1600, width: 2560, height: 1600), scale: 1)
        let layout = [left, upper, lower]
        let crossing = CGRect(x: -40, y: -160, width: 230, height: 220)
        let region = CaptureRegion(rect: crossing, screens: layout)
        XCTAssertEqual(region.parts.count, 3)
        XCTAssertEqual(region.resolved(in: layout), crossing)
        XCTAssertNil(region.resolved(in: [left, lower]))
        let step = CGRect(x: -10, y: -1680, width: 20, height: 80)
        XCTAssertEqual(CaptureRegion(rect: step, screens: layout).parts.map { $0.screen.id }, [1])
        let gap = CGRect(x: 2560, y: -1600, width: 1280, height: 1600)
        XCTAssertTrue(CaptureRegion(rect: gap, screens: layout).parts.isEmpty)
    }

    @MainActor func testMarkupEffectsWatermarkCorrectionAndUndo() throws {
        let original = try baseImage()
        let png = try CaptureBitmap.png(original)
        var marks = [CaptureMark]()
        for tool in [CaptureTool.spotlight, .arrow, .measure, .watermark, .number, .oval, .text] {
            var mark = CaptureMark(tool: tool, start: CGPoint(x: 20, y: 40), end: CGPoint(x: 70, y: 10))
            mark.style.dashed = true
            mark.style.doubleArrow = true
            if tool == .watermark { mark.watermark = png }
            if tool == .number || tool == .text { mark.text = "5" }
            marks.append(mark)
        }
        let doc = CaptureDocument(
            original: png, composite: png, markup: try CaptureMarkup(marks: marks).encoded())
        let editor = try MarkupCanvas(document: doc)
        editor.tool = .pen
        editor.begin(at: CGPoint(x: 5, y: 36), clicks: 1)
        for i in 1...5 { editor.move(to: CGPoint(x: 5 + i * 12, y: 36), shift: false) }
        editor.end(at: CGPoint(x: 90, y: 36), shift: false)
        XCTAssertEqual(editor.correction, .line)
        editor.acceptCorrection()
        XCTAssertEqual(editor.editableMarks.last?.tool, .line)
        editor.undoStep()
        XCTAssertEqual(editor.editableMarks.last?.tool, .pen)
        let snapshot = try editor.snapshot()
        let reopened = try MarkupCanvas(document: snapshot)
        XCTAssertEqual(Array(reopened.editableMarks.dropLast()), marks)
        XCTAssertNotEqual(snapshot.composite, png)
        XCTAssertEqual(reopened.nextNumber, 6)
    }
}

extension CaptureFailureTests {
    @MainActor func testMaskDragCancelsOCRBeforeMouseUp() async throws {
        let gate = DelayedReader()
        let owner = CaptureController(reader: gate)
        let canvas = MarkupCanvas(image: try baseImage())
        owner.prepareEditor(canvas, on: screen)
        var copied = [String]()
        owner.onCopyText = { copied.append($0) }
        owner.recognize(qr: false)
        try await waitUntil { await gate.entered }
        let entered = await gate.entered
        XCTAssertTrue(entered)
        canvas.tool = .mask
        canvas.begin(at: .zero, clicks: 1)
        canvas.move(to: CGPoint(x: 50, y: 50), shift: false)
        await gate.release()
        try await Task.sleep(for: .milliseconds(20))
        XCTAssertTrue(copied.isEmpty)
        XCTAssertFalse(owner.status.hasPrefix("正在"))
        canvas.end(at: CGPoint(x: 50, y: 50), shift: false)
        owner.cancel()
    }

    @MainActor func testCropDiscardsOutsidePayloadsOnlyWhenSaving() throws {
        let original = try baseImage()
        let data = try CaptureBitmap.png(original)
        let outside = CGPoint(x: 102, y: 55)
        let marks = [
            CaptureMark(
                tool: .text, start: outside, end: outside, text: "AA", style: CaptureStyle(fontSize: 15)),
            CaptureMark(tool: .watermark, start: outside, end: CGPoint(x: 132, y: 75), watermark: data),
            CaptureMark(tool: .spotlight, start: outside, end: CGPoint(x: 134, y: 78)),
            CaptureMark(tool: .line, start: CGPoint(x: 0, y: 14), end: CGPoint(x: 117, y: 14)),
        ]
        let canvas = try MarkupCanvas(
            document: CaptureDocument(
                original: data, composite: data, markup: try CaptureMarkup(marks: marks).encoded()))
        let crop = try XCTUnwrap(original.cropping(to: CGRect(x: 0, y: 0, width: 55, height: 80)))
        canvas.reframe(image: crop, scale: 1, offset: .zero)
        let document = try canvas.snapshot()
        let restored = try MarkupCanvas(document: document)
        XCTAssertEqual(restored.editableMarks.map(\.tool), [.line])
        let composite = try CaptureBitmap.image(document.composite)
        XCTAssertEqual(
            CaptureBitmap.pixel(composite, x: 4, yFromTop: 6)?.hex,
            CaptureBitmap.pixel(crop, x: 4, yFromTop: 6)?.hex)
        canvas.reframe(image: original, scale: 1, offset: .zero)
        XCTAssertEqual(try CaptureMarkup.decode(canvas.snapshot().markup).marks, marks)
    }

    @MainActor func testDoubleClickOnShapeUsesDefaultConfirmationAndNoEmptyMaskIsCommitted() throws {
        let canvas = try XCTUnwrap(editor().canvas)
        canvas.tool = .select
        XCTAssertFalse(canvas.begin(at: CGPoint(x: 5, y: 20), clicks: 2))
        canvas.tool = .mask
        canvas.begin(at: CGPoint(x: 60, y: 10), clicks: 1)
        canvas.end(at: CGPoint(x: 60, y: 70), shift: false)
        XCTAssertEqual(canvas.editableMarks.map(\.tool), [.rectangle])
    }

    func testRepeatRejectsAmbiguousIdentityAndChangedLocalCoverage() {
        let rect = CGRect(x: -70, y: -200, width: 120, height: 90)
        var region = CaptureRegion(rect: rect, screens: [screen])
        var other = screen
        other.id += 1
        other.frame.origin.x += 1000
        XCTAssertNil(region.resolved(in: [screen, other]))
        region.parts = [.init(screen: screen, local: CGRect(x: 450, y: 215, width: 40, height: 10))]
        XCTAssertNil(region.resolved(in: [screen]))
    }

    func testVisualOverlayHasOneLocalOriginOnEachScreen() throws {
        let display = FrozenDisplay(screen: screen, image: try baseImage())
        let selection = CGRect(x: -520, y: -350, width: 44, height: 88)
        let local = display.localRect(selection)
        let piece = local.intersection(CGRect(origin: .zero, size: screen.frame.size))
        XCTAssertEqual(piece, CGRect(x: 0, y: 50, width: 24, height: 88))
    }

    @MainActor func testPinExclusionRequiresCompleteFilterAndToggleRequiresAllLayers() throws {
        XCTAssertThrowsError(
            try ScreenKitFreezer.canTogglePins(
                visible: [7, 8], excluded: [7], layerCount: 1, includingPins: false
            )
        ) { XCTAssertEqual($0 as? CaptureError, .pinsUnavailable) }
        XCTAssertFalse(
            try ScreenKitFreezer.canTogglePins(
                visible: [7, 8], excluded: [7], layerCount: 1, includingPins: true))
        XCTAssertFalse(
            try ScreenKitFreezer.canTogglePins(
                visible: [7, 8], excluded: [7, 8], layerCount: 1, includingPins: false))
        XCTAssertTrue(
            try ScreenKitFreezer.canTogglePins(
                visible: [7, 8], excluded: [7, 8], layerCount: 2, includingPins: false))
    }

    @MainActor func testEmptyShapeInteriorMovesCropAndEllipseHandleStillResizes() throws {
        let canvas = MarkupCanvas(image: try baseImage())
        canvas.tool = .oval
        canvas.begin(at: CGPoint(x: 10, y: 10), clicks: 1)
        canvas.end(at: CGPoint(x: 130, y: 70), shift: false)
        canvas.tool = .select
        XCTAssertFalse(canvas.begin(at: CGPoint(x: 70, y: 40), clicks: 1))
        XCTAssertTrue(canvas.begin(at: CGPoint(x: 70, y: 70), clicks: 1))
        canvas.end(at: CGPoint(x: 70, y: 70), shift: false)
        XCTAssertTrue(canvas.begin(at: CGPoint(x: 130, y: 70), clicks: 1))
        canvas.end(at: CGPoint(x: 105, y: 65), shift: false)
        XCTAssertEqual(canvas.editableMarks.first?.end, CGPoint(x: 105, y: 65))
    }

    @MainActor func testInheritedMasksSurviveCropAndExpansion() throws {
        let full = try baseImage()
        let data = try CaptureBitmap.png(full)
        let mask = CGRect(x: 0.75, y: 0.25, width: 0.25, height: 0.25)
        let canvas = try MarkupCanvas(
            document: CaptureDocument(
                original: data, composite: data, markup: try CaptureMarkup(sealedMasks: [mask]).encoded()))
        let crop = try XCTUnwrap(full.cropping(to: CGRect(x: 0, y: 0, width: 70, height: 40)))
        canvas.reframe(image: crop, scale: 1, offset: CGPoint(x: 0, y: -40))
        XCTAssertTrue(try RecognitionInput(canvas.snapshot()).masks.isEmpty)
        canvas.reframe(image: crop, scale: 1, offset: CGPoint(x: -70, y: 0))
        let input = try RecognitionInput(canvas.snapshot())
        XCTAssertFalse(input.permits(CGRect(x: 0.6, y: 0.2, width: 0.1, height: 0.1)))
        XCTAssertTrue(input.permits(CGRect(x: 0.6, y: 0.7, width: 0.1, height: 0.1)))
        canvas.reframe(image: full, scale: 1, offset: CGPoint(x: 70, y: 40))
        XCTAssertEqual(try CaptureMarkup.decode(canvas.snapshot().markup).sealedMasks, [mask])
    }

    func testOverlappingBlurCannotWeakenSolidMask() throws {
        let mask = CaptureMark(
            tool: .mask, start: CGPoint(x: 30, y: 20), end: CGPoint(x: 70, y: 50),
            style: CaptureStyle(color: CaptureColor(red: 0, green: 0, blue: 1)))
        let blur = CaptureMark(tool: .blur, start: .zero, end: CGPoint(x: 110, y: 79))
        let result = try MarkupRenderer.render(baseImage(), CaptureMarkup(marks: [mask, blur]))
        XCTAssertEqual(CaptureBitmap.pixel(result, x: 31, yFromTop: 48)?.hex, "#0000FF")
    }

    func testCorruptGeometryFailsBeforeRenderingAndRecognition() throws {
        let mark = CaptureMark(tool: .measure, start: .zero, end: CGPoint(x: 1e25, y: 10))
        let lens = CaptureMark(
            tool: .lens, start: .zero, end: CGPoint(x: 40, y: 20),
            style: CaptureStyle(magnification: 0))
        for metadata in [
            CaptureMarkup(marks: [mark]), CaptureMarkup(marks: [lens]),
            CaptureMarkup(beauty: CaptureBeauty(padding: 1e20)),
            CaptureMarkup(sealedMasks: [CGRect(x: 2, y: 0, width: 1, height: 1)]),
        ] {
            let payload = try metadata.encoded()
            XCTAssertThrowsError(try CaptureMarkup.decode(payload)) {
                XCTAssertEqual($0 as? CaptureError, .unsupportedMarkup)
            }
        }
    }
}
