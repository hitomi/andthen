import AppKit
import XCTest

@testable import AndThen

final class MarkupIntegrityTests: XCTestCase {
    private let size = CGSize(width: 240, height: 120)
    private let hidden = CGRect(x: 31, y: 32, width: 27, height: 33)
    private var mask: CaptureMark {
        CaptureMark(
            tool: .mask, start: CGPoint(x: 31.2, y: 32.1), end: CGPoint(x: 57.9, y: 64.6),
            style: CaptureStyle(color: CaptureColor(red: 0, green: 0, blue: 1)))
    }
    private var lens: CaptureMark {
        CaptureMark(
            tool: .lens, start: CGPoint(x: 44, y: 49), end: CGPoint(x: 183, y: 60),
            style: CaptureStyle(strength: 5, magnification: 3))
    }
    private func base(red: Bool) throws -> CGImage {
        let context = try CaptureBitmap.context(size)
        context.setFillColor(CGColor(gray: 1, alpha: 1))
        context.fill(CGRect(origin: .zero, size: size))
        context.setFillColor(CaptureColor(red: red ? 1 : 0, green: red ? 0 : 1, blue: 0).color)
        context.fill(hidden)
        return try XCTUnwrap(context.makeImage())
    }

    func testFilterSamplingVariesPerMarkButSurvivesReopening() throws {
        let context = try CaptureBitmap.context(size)
        context.setFillColor(CGColor(gray: 1, alpha: 1))
        context.fill(CGRect(origin: .zero, size: size))
        MarkupRenderer.label("ANDTHEN", at: CGPoint(x: 120, y: 60), font: 38,
                             color: CGColor(gray: 0, alpha: 1), center: true, in: context)
        let image = try XCTUnwrap(context.makeImage())
        for tool: CaptureTool in [.mosaic, .blur] {
            var mark = CaptureMark(tool: tool, start: CGPoint(x: 16, y: 30), end: CGPoint(x: 224, y: 90))
            // Hold the grid origin constant and vary only the local offsets.
            mark.id = try XCTUnwrap(UUID(uuidString: "9107A2A5-4329-49D8-A583-A3E190A93EE4"))
            let first = CaptureMarkup(marks: [mark])
            let result = try MarkupRenderer.render(image, first)
            let data = try CaptureBitmap.png(result)
            let reopened = try CaptureMarkup.decode(first.encoded())
            XCTAssertEqual(try CaptureBitmap.png(MarkupRenderer.render(image, reopened)), data)
            mark.id = try XCTUnwrap(UUID(uuidString: "9107A2A5-4329-49D8-A583-A3E190A93EE5"))
            let other = try MarkupRenderer.render(image, CaptureMarkup(marks: [mark]))
            XCTAssertNotEqual(try CaptureBitmap.png(other), data)
            XCTAssertEqual(CaptureBitmap.pixel(result, x: 120, yFromTop: 29)?.hex, "#FFFFFF")
        }
    }

    func testFiltersCannotSpreadCoveredPixelsBeyondSolidMaskOrIntoMagnifier() throws {
        let red = try base(red: true)
        let green = try base(red: false)
        for tool: CaptureTool in [.blur, .mosaic] {
            let filter = CaptureMark(
                tool: tool, start: .zero, end: CGPoint(x: 110, y: 110), style: CaptureStyle(strength: 19))
            for marks in [[mask, filter], [mask, lens, filter], [filter, lens, mask]] {
                let markup = CaptureMarkup(marks: marks)
                let a = try MarkupRenderer.render(red, markup)
                let b = try MarkupRenderer.render(green, markup)
                XCTAssertEqual(try CaptureBitmap.png(a), try CaptureBitmap.png(b), tool.rawValue)
                XCTAssertEqual(CaptureBitmap.pixel(a, x: 31, yFromTop: 87)?.hex, "#0000FF")
                XCTAssertNotEqual(CaptureBitmap.pixel(a, x: 183, yFromTop: 59)?.hex, "#FF0000")
            }
        }
    }

    @MainActor func testVisibleMaskCanMoveOverALaterLensAndRoundTripWithHistory() throws {
        let original = try CaptureBitmap.png(base(red: true))
        let order = [mask, lens]
        let canvas = try MarkupCanvas(
            document: CaptureDocument(
                original: original, composite: original, markup: try CaptureMarkup(marks: order).encoded()))
        let start = CGPoint(x: 44, y: 49)
        XCTAssertTrue(canvas.begin(at: start, clicks: 1))
        canvas.end(at: CGPoint(x: 109, y: 49), shift: false)
        XCTAssertEqual(canvas.selected, 0)
        XCTAssertEqual(canvas.editableMarks[1], order[1])
        XCTAssertEqual(canvas.editableMarks[0].start.x, 96.2, accuracy: 0.01)
        let moved = try canvas.snapshot()
        let exposed = try CaptureBitmap.image(moved.composite)
        XCTAssertEqual(CaptureBitmap.pixel(exposed, x: 183, yFromTop: 59)?.hex, "#FF0000")
        XCTAssertEqual(CaptureBitmap.pixel(exposed, x: 109, yFromTop: 70)?.hex, "#0000FF")
        canvas.undoStep()
        XCTAssertEqual(canvas.editableMarks, order)
        let covered = try CaptureBitmap.image(canvas.snapshot().composite)
        XCTAssertEqual(CaptureBitmap.pixel(covered, x: 44, yFromTop: 70)?.hex, "#0000FF")
        XCTAssertNotEqual(CaptureBitmap.pixel(covered, x: 183, yFromTop: 59)?.hex, "#FF0000")
        canvas.redoStep()
        XCTAssertEqual(try canvas.snapshot().composite, moved.composite)
        let opened = try MarkupCanvas(document: moved)
        XCTAssertEqual(opened.editableMarks, canvas.editableMarks)
        XCTAssertEqual(try opened.snapshot().composite, moved.composite)
    }

    @MainActor func testBackgroundEncodingUsesTheSameRedactedPixelsAndGeometry() async throws {
        let original = try CaptureBitmap.png(base(red: true))
        let blur = CaptureMark(tool: .blur, start: .zero, end: CGPoint(x: 90, y: 80))
        let marks = CaptureMarkup(marks: [mask, blur, lens])
        let canvas = try MarkupCanvas(
            document: CaptureDocument(
                original: original, composite: original, markup: try marks.encoded()))
        let background = try await canvas.encodedSnapshot()
        let foreground = try canvas.snapshot()
        XCTAssertEqual(background.original, original)
        XCTAssertEqual(background.composite, foreground.composite)
        XCTAssertEqual(try CaptureMarkup.decode(background.markup).marks, marks.marks)
        XCTAssertEqual(try RecognitionInput(background).masks, try RecognitionInput(foreground).masks)
    }

    @MainActor func testLiveStrokeRespectsRedactionAsFinalExportDoes() throws {
        let original = try CaptureBitmap.png(base(red: true))
        for tool: CaptureTool in [.mask, .mosaic, .blur] {
            var redaction = mask
            redaction.tool = tool
            let canvas = try MarkupCanvas(
                document: CaptureDocument(
                    original: original, composite: original,
                    markup: try CaptureMarkup(marks: [redaction]).encoded()))
            canvas.tool = .line
            XCTAssertTrue(canvas.begin(at: CGPoint(x: 5, y: 52), clicks: 1))
            let end = CGPoint(x: 150, y: 52)
            canvas.move(to: end, shift: false)
            let preview = try CaptureBitmap.context(size)
            canvas.drawImage(in: preview, frame: CGRect(origin: .zero, size: size))
            let live = try XCTUnwrap(preview.makeImage())
            canvas.end(at: end, shift: false)
            let saved = try CaptureBitmap.image(canvas.snapshot().composite)
            let color = CaptureBitmap.pixel(live, x: 43, yFromTop: 68)?.hex
            XCTAssertEqual(color, CaptureBitmap.pixel(saved, x: 43, yFromTop: 68)?.hex, tool.rawValue)
            if tool == .mask { XCTAssertEqual(color, "#0000FF") }
        }
    }
}
