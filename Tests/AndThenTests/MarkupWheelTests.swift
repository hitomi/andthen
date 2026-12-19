import AppKit
import XCTest

@testable import AndThen

/// A local event sent directly to the test surface, never to the system.
final class MarkupTestWheel: NSEvent, @unchecked Sendable {
    weak var hostWindow: NSWindow?
    var point = CGPoint(x: 100, y: 100)
    var vertical: CGFloat = -1
    var horizontal: CGFloat = 0
    var time: TimeInterval = 1
    var inverted = false
    var flags: NSEvent.ModifierFlags = []
    var gesturePhase: NSEvent.Phase = []
    var momentum: NSEvent.Phase = []
    override var type: NSEvent.EventType { .scrollWheel }
    override var window: NSWindow? { hostWindow }
    override var locationInWindow: NSPoint { point }
    override var timestamp: TimeInterval { time }
    override var scrollingDeltaX: CGFloat { horizontal }
    override var scrollingDeltaY: CGFloat { vertical }
    override var isDirectionInvertedFromDevice: Bool { inverted }
    override var hasPreciseScrollingDeltas: Bool { false }
    override var modifierFlags: NSEvent.ModifierFlags { flags }
    override var phase: NSEvent.Phase { gesturePhase }
    override var momentumPhase: NSEvent.Phase { momentum }
}

@MainActor final class MarkupWheelTests: XCTestCase {
    private func canvas() throws -> MarkupCanvas {
        _ = NSApplication.shared
        let bitmap = try CaptureBitmap.context(CGSize(width: 400, height: 300))
        return MarkupCanvas(image: try XCTUnwrap(bitmap.makeImage()))
    }

    func testNumberPreviewIsNotSavedAndBurstIsOneUndo() throws {
        let canvas = try canvas()
        let wheel = MarkupTestWheel()
        canvas.tool = .number
        let before = try canvas.snapshot()
        let point = wheel.point
        func adjust() -> Bool {
            canvas.adjustSize(wheel, at: point, pixelsPerPoint: 1, host: canvas)
        }
        XCTAssertTrue(adjust())
        XCTAssertEqual(canvas.style.fontSize, 28)
        XCTAssertEqual(canvas.nextNumber, 1)
        XCTAssertFalse(canvas.canUndo)
        XCTAssertEqual(try canvas.snapshot().composite, before.composite)
        XCTAssertTrue(canvas.begin(at: point, clicks: 1))
        XCTAssertEqual(canvas.editableMarks.first?.text, "1")
        XCTAssertTrue(adjust())
        wheel.time += 0.12
        XCTAssertTrue(adjust())
        XCTAssertEqual(canvas.nextNumber, 2)
        XCTAssertFalse(canvas.hasUnfinishedEdit)
        XCTAssertEqual(try CaptureMarkup.decode(canvas.snapshot().markup).marks.first?.style.fontSize, 24)
        wheel.time += 0.6
        XCTAssertTrue(adjust())
        XCTAssertEqual(canvas.editableMarks.first?.style.fontSize, 22)
        canvas.undoStep()
        XCTAssertEqual(canvas.editableMarks.first?.style.fontSize, 24)
        canvas.undoStep()
        XCTAssertEqual(canvas.editableMarks.first?.style.fontSize, 28)
        canvas.redoStep()
        XCTAssertEqual(canvas.editableMarks.first?.style.fontSize, 24)
    }

    func testEmbeddedCanvasRoundTripDoesNotLeaveEmptyUndoStep() throws {
        let canvas = try canvas()
        let panel = CapturePanel(frame: canvas.bounds, level: 2)
        defer { panel.close() }
        panel.contentView = canvas
        let event = MarkupTestWheel()
        event.hostWindow = panel
        canvas.tool = .number
        XCTAssertTrue(canvas.begin(at: event.point, clicks: 1))
        canvas.scrollWheel(with: event)
        XCTAssertEqual(canvas.editableMarks.first?.style.fontSize, 28)
        event.vertical = 1
        canvas.scrollWheel(with: event)
        XCTAssertEqual(canvas.editableMarks.first?.style.fontSize, 30)
        canvas.undoStep()
        XCTAssertTrue(canvas.editableMarks.isEmpty)
        canvas.tool = .text
        XCTAssertTrue(canvas.begin(at: event.point, clicks: 1))
        XCTAssertTrue(canvas.editingText)
        XCTAssertFalse(canvas.adjustSize(event, at: .zero, pixelsPerPoint: 1, host: canvas))
        canvas.finishText(commit: false)
    }

    func testSelectedMarkAndActiveDrag() throws {
        let canvas = try canvas()
        let wheel = MarkupTestWheel()
        let start = wheel.point
        let end = CGPoint(x: 150, y: 160)
        canvas.tool = .arrow
        let width = canvas.style.width
        XCTAssertTrue(canvas.begin(at: start, clicks: 1))
        XCTAssertFalse(canvas.adjustSize(wheel, at: start, pixelsPerPoint: 1, host: canvas))
        canvas.end(at: end, shift: false)
        canvas.tool = .select
        XCTAssertTrue(canvas.begin(at: start, clicks: 1))
        canvas.end(at: start, shift: false)
        wheel.vertical = 1
        XCTAssertTrue(canvas.adjustSize(wheel, at: .zero, pixelsPerPoint: 1, host: canvas))
        XCTAssertEqual(canvas.editableMarks.first?.style.width, width + 1)
        canvas.undoStep()
        XCTAssertEqual(canvas.editableMarks.first?.style.width, width)
        XCTAssertFalse(canvas.adjustSize(wheel, at: start, pixelsPerPoint: 1, host: canvas))
    }

    func testToolParametersAndRanges() {
        for tool in [CaptureTool.pen, .rectangle, .oval, .arrow, .line] {
            XCTAssertEqual(MarkupSize(tool), .stroke)
        }
        for tool in [CaptureTool.text, .number, .measure] {
            XCTAssertEqual(MarkupSize(tool), .font)
        }
        for tool in [CaptureTool.select, .mask, .spotlight, .watermark] {
            XCTAssertNil(MarkupSize(tool))
        }
        XCTAssertEqual(MarkupSize(.mosaic), .filter)
        XCTAssertEqual(MarkupSize(.blur), .filter)
        XCTAssertEqual(MarkupSize(.lens), .lens)
        for size in [MarkupSize.stroke, .font, .lens, .filter] {
            XCTAssertEqual(size.adjusted(size.range.lowerBound, steps: -4), size.range.lowerBound)
            XCTAssertEqual(size.adjusted(size.range.upperBound, steps: 4), size.range.upperBound)
        }
        XCTAssertEqual(MarkupSize.font.adjusted(230, steps: -1), 228)
    }

    func testWheelDirectionAndPanGestures() {
        let wheel = MarkupTestWheel()
        XCTAssertEqual(MarkupSize.steps(for: wheel), -1)
        wheel.inverted = true
        XCTAssertEqual(MarkupSize.steps(for: wheel), 1)
        wheel.vertical = -50
        XCTAssertEqual(MarkupSize.steps(for: wheel), 4)
        wheel.flags = .option
        XCTAssertNil(MarkupSize.steps(for: wheel))
        wheel.flags = []
        wheel.gesturePhase = .changed
        XCTAssertNil(MarkupSize.steps(for: wheel))
        wheel.gesturePhase = []
        wheel.momentum = .changed
        XCTAssertNil(MarkupSize.steps(for: wheel))
        wheel.momentum = []
        wheel.horizontal = 60
        XCTAssertNil(MarkupSize.steps(for: wheel))
    }
}
