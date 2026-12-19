import AppKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor final class MarkupInteractionTests: XCTestCase {
    private let a = CGPoint(x: 40, y: 40)
    private let b = CGPoint(x: 280, y: 280)

    func testNumberRemainsLegibleOnWhiteAndBlackBadges() throws {
        let buffer = try CaptureBitmap.context(CGSize(width: 80, height: 80))
        let source = try XCTUnwrap(buffer.makeImage())
        for tone: CGFloat in [1, 0] {
            var mark = CaptureMark(tool: .number, start: a, end: a, text: "8")
            mark.style.color = CaptureColor(red: tone, green: tone, blue: tone)
            let image = try MarkupRenderer.render(source, CaptureMarkup(marks: [mark]))
            let ink = tone == 1 ? "#000000" : "#FFFFFF"
            let samples = (25..<55).compactMap { CaptureBitmap.pixel(image, x: 40, yFromTop: $0)?.hex }
            XCTAssertTrue(samples.contains(ink))
            XCTAssertTrue(samples.contains(mark.style.color.hex))
        }
    }

    private func canvas(_ tool: CaptureTool) throws -> MarkupCanvas {
        let buffer = try CaptureBitmap.context(CGSize(width: 360, height: 360))
        let editor = MarkupCanvas(image: try XCTUnwrap(buffer.makeImage()))
        editor.tool = tool
        XCTAssertTrue(editor.begin(at: a, clicks: 1))
        editor.end(at: b, shift: false)
        editor.tool = .select
        return editor
    }

    func testHistoryAndDeleteInvalidateActiveDrag() throws {
        let editor = try canvas(.arrow)
        XCTAssertTrue(editor.begin(at: a, clicks: 1))
        editor.move(to: .zero, shift: false)
        editor.undoStep()
        XCTAssertFalse(editor.isDraggingMark)
        XCTAssertTrue(editor.editableMarks.isEmpty)
        guard !editor.isDraggingMark else { return }
        editor.redoStep()
        XCTAssertTrue(editor.begin(at: a, clicks: 1))
        editor.deleteSelection()
        XCTAssertFalse(editor.isDraggingMark)
        guard !editor.isDraggingMark else { return }
        editor.end(at: .zero, shift: false)
        XCTAssertTrue(editor.editableMarks.isEmpty)
        editor.undoStep()
        XCTAssertEqual(editor.editableMarks.first?.start, a)
    }

    func testResizeBothEndpointsWithoutJumpOrReversingArrow() throws {
        let editor = try canvas(.arrow)
        XCTAssertTrue(editor.begin(at: a, clicks: 1))
        editor.end(at: a, shift: false)
        let offset = CGPoint(x: 284, y: 277)
        let revision = editor.revision
        XCTAssertTrue(editor.begin(at: offset, clicks: 1))
        editor.end(at: offset, shift: false)
        XCTAssertEqual(editor.revision, revision)
        XCTAssertTrue(editor.begin(at: a, clicks: 1))
        editor.end(at: CGPoint(x: 45, y: 270), shift: true)
        let mark = try XCTUnwrap(editor.editableMarks.first)
        XCTAssertEqual(mark.start.y, b.y, accuracy: 0.001)
        XCTAssertEqual(mark.end, b)
        editor.undoStep()
        XCTAssertEqual(editor.editableMarks.first?.start, a)
        XCTAssertEqual(editor.editableMarks.first?.end, b)
    }

    func testMeasureOnlyGrabsLineAndLabel() throws {
        let editor = try canvas(.measure)
        XCTAssertFalse(editor.begin(at: CGPoint(x: 50, y: 255), clicks: 1))
        XCTAssertTrue(editor.begin(at: CGPoint(x: 150, y: 182), clicks: 1))
    }

    func testLongFreehandPathKeepsPointsOnce() throws {
        let editor = try canvas(.pen)
        editor.tool = .pen
        editor.begin(at: a, clicks: 1)
        let start = ContinuousClock.now
        var point = a
        for i in 1...10_000 {
            point = CGPoint(x: 40 + i % 201, y: 40 + i % 147)
            editor.move(to: point, shift: false)
        }
        editor.end(at: point, shift: false)
        print("10k brush input", start.duration(to: .now))
        XCTAssertEqual(editor.editableMarks.last?.points.count, 10_001)
        XCTAssertEqual(editor.editableMarks.last?.end, point)
    }

    func testContinuousStyleEditIsOneUndoStepAndRoundTripPreservesRedo() throws {
        let editor = try canvas(.arrow)
        editor.begin(at: a, clicks: 1)
        editor.end(at: a, shift: false)
        XCTAssertEqual(editor.activeTool, .arrow)
        var style = editor.style
        let original = style
        editor.setStyleEditing(true)
        for width in 5...20 {
            style.width = CGFloat(width)
            editor.applyStyle(style)
            XCTAssertEqual(editor.editableMarks.first?.style, style)
        }
        editor.setStyleEditing(false)
        editor.undoStep()
        XCTAssertEqual(editor.editableMarks.first?.style, original)
        editor.begin(at: a, clicks: 1)
        editor.end(at: a, shift: false)
        editor.setStyleEditing(true)
        editor.applyStyle(style)
        editor.applyStyle(original)
        editor.setStyleEditing(false)
        XCTAssertTrue(editor.canRedo)
        editor.redoStep()
        XCTAssertEqual(editor.editableMarks.first?.style, style)
    }

    func testStyleInspectorUsesOnlyRelevantControls() throws {
        _ = NSApplication.shared
        let editor = try canvas(.arrow)
        var heights: [CaptureTool: CGFloat] = [:]
        for tool in [CaptureTool.mask, .number, .blur, .arrow, .lens, .text, .spotlight] {
            editor.tool = tool
            let view = NSHostingView(rootView: CaptureStylePanel(canvas: editor))
            let window = ToolPanel()
            defer { window.close() }
            window.contentView = view
            let size = view.fittingSize
            window.setContentSize(size)
            view.layoutSubtreeIfNeeded()
            XCTAssertFalse(window.isVisible)
            XCTAssertEqual(size.width, 284, accuracy: 1)
            XCTAssertTrue((70...260).contains(size.height))
            heights[tool] = size.height
            try saveSnapshot(view, name: "style-" + tool.rawValue)
        }
        XCTAssertLessThan(try XCTUnwrap(heights[.mask]), try XCTUnwrap(heights[.lens]))
        XCTAssertLessThan(try XCTUnwrap(heights[.text]), try XCTUnwrap(heights[.number]))
    }

    func testInlineTextAcceptsNewlinesAndValidatesNumberInPlace() throws {
        _ = NSApplication.shared
        for tool in [CaptureTool.text, .number] {
            let mark = CaptureMark(tool: tool, start: a, end: a, text: tool == .number ? "6" : "海面上的第一缕光")
            let editor = MarkupTextEditor(mark)
            let panel = ToolPanel(key: true)
            defer { panel.close() }
            let view = NSView(frame: CGRect(x: 0, y: 0, width: 360, height: 160))
            panel.setContentSize(view.bounds.size)
            panel.contentView = view
            XCTAssertTrue(editor.install(in: view, imageRect: view.bounds, size: view.bounds.size) { _ in XCTFail() })
            XCTAssertFalse(panel.isVisible)
            XCTAssertTrue(panel.firstResponder === editor.field)
            XCTAssertTrue(editor.field.window === panel)
            XCTAssertTrue(editor.field.isDescendant(of: view))
            XCTAssertTrue(view.bounds.contains(try XCTUnwrap(editor.field.enclosingScrollView).frame))
            XCTAssertEqual(editor.value, mark.text)
            try saveSnapshot(view, name: "entry-" + tool.rawValue)
            if tool == .text {
                editor.field.setSelectedRange(NSRange(location: mark.text.utf16.count, length: 0))
                editor.field.insertNewline(nil)
                XCTAssertEqual(editor.value, mark.text + "\n")
            } else {
                for input in ["-1", "100000", " ", "7.5"] {
                    editor.field.selectAll(nil)
                    editor.field.insertText(input, replacementRange: editor.field.selectedRange())
                    XCTAssertNil(editor.value)
                }
                editor.field.selectAll(nil)
                editor.field.insertText("99999", replacementRange: editor.field.selectedRange())
                XCTAssertEqual(editor.value, "99999")
            }
        }
    }

    func testBeautyPreviewBoundsAndExportAreIndependent() throws {
        let buffer = try CaptureBitmap.context(CGSize(width: 2048, height: 1152))
        buffer.setFillColor(CaptureColor.scarlet.color)
        buffer.fill(CGRect(x: 0, y: 0, width: 2048, height: 1152))
        let image = try XCTUnwrap(buffer.makeImage())
        var options = CaptureBeauty()
        options.ratio = 16.0 / 9
        let preview = try options.preview(image)
        let export = try options.render(image)
        XCTAssertEqual(preview.captureSize, CGSize(width: 960, height: 540))
        XCTAssertEqual(export.captureSize, options.outputSize(for: image.captureSize))
        for bitmap in [preview, export] {
            XCTAssertEqual(
                CaptureBitmap.pixel(bitmap, x: bitmap.width / 2, yFromTop: bitmap.height / 2)?.hex,
                CaptureColor.scarlet.hex)
            XCTAssertNotEqual(
                CaptureBitmap.pixel(bitmap, x: 0, yFromTop: 0)?.hex, CaptureColor.scarlet.hex)
        }
        options.ratio = 100
        XCTAssertThrowsError(try options.preview(image))
        XCTAssertThrowsError(try options.render(image))
    }

    func testHandleAndStrokeHitAreasUseScreenPointsOnReducedImages() throws {
        let editor = try canvas(.line)
        let edge = CGPoint(x: 170, y: 150)
        XCTAssertFalse(editor.begin(at: edge, clicks: 1, pixelsPerPoint: 1))
        XCTAssertTrue(editor.begin(at: edge, clicks: 1, pixelsPerPoint: 4))
        editor.end(at: edge, shift: false)
        let startGrab = CGPoint(x: 20, y: 40)
        XCTAssertTrue(editor.begin(at: startGrab, clicks: 1, pixelsPerPoint: 4))
        editor.end(at: CGPoint(x: 44, y: 80), shift: false)
        XCTAssertEqual(editor.editableMarks.first?.start, CGPoint(x: 64, y: 80))
        XCTAssertEqual(editor.editableMarks.first?.end, b)
    }

    func testWatermarkReplacementAffectsSelectedMarkAndUndoRestoresBytes() throws {
        let editor = try canvas(.line)
        editor.undoStep()
        let buffer = try CaptureBitmap.context(CGSize(width: 32, height: 32))
        let blank = try XCTUnwrap(buffer.makeImage())
        try editor.setWatermark(blank)
        editor.tool = .watermark
        editor.begin(at: a, clicks: 1)
        editor.end(at: b, shift: false)
        editor.tool = .select
        editor.begin(at: a, clicks: 1)
        editor.end(at: a, shift: false)
        let before = try XCTUnwrap(editor.editableMarks.first)
        buffer.setFillColor(CaptureColor.scarlet.color)
        buffer.fill(CGRect(x: 0, y: 0, width: 32, height: 32))
        try editor.setWatermark(XCTUnwrap(buffer.makeImage()))
        XCTAssertEqual(editor.editableMarks.first?.id, before.id)
        XCTAssertNotEqual(editor.editableMarks.first?.watermark, before.watermark)
        let reopened = try MarkupCanvas(document: editor.snapshot())
        XCTAssertEqual(reopened.editableMarks, editor.editableMarks)
        editor.undoStep()
        XCTAssertEqual(editor.editableMarks, [before])
    }
}
