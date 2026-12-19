import AppKit
import XCTest

@testable import AndThen

@MainActor final class CaptureCrossScreenMaskTests: XCTestCase {
    private let left = CGRect(x: -96, y: -20, width: 96, height: 80)
    private let covered = CGRect(x: 73, y: 25, width: 8, height: 14)

    private func capture(red: Bool, inset: CGFloat = 0) throws -> CaptureController {
        _ = NSApplication.shared
        let area = CGRect(x: left.minX + inset, y: left.minY, width: left.width - inset, height: left.height)
        let right = CGRect(x: 0, y: 0, width: 90, height: 90)
        let screens = [
            CaptureScreen(id: 1, frame: left, scale: 1, rotation: 90),
            CaptureScreen(id: 2, frame: right, scale: 2),
        ]
        let displays = try screens.map { screen in
            let size = screen.frame.size.applying(CGAffineTransform(scaleX: screen.scale, y: screen.scale))
            let c = try CaptureBitmap.context(size)
            c.setFillColor(CGColor(gray: 1, alpha: 1))
            c.fill(CGRect(origin: .zero, size: size))
            if screen.id == 1 {
                c.setFillColor(CGColor(srgbRed: red ? 1 : 0, green: red ? 0 : 1, blue: 0, alpha: 1))
                c.fill(covered)
            }
            return FrozenDisplay(screen: screen, image: try XCTUnwrap(c.makeImage()))
        }
        let desktop = FrozenDesktop(displays: displays, windows: [CaptureWindow(id: 5, frame: area, isPin: false)])
        let suite = "AndThen.CrossMask." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        addTeardownBlock { UserDefaults(suiteName: suite)?.removePersistentDomain(forName: suite) }
        let owner = CaptureController(defaults: defaults)
        let point = CGPoint(x: area.midX, y: area.midY)
        try owner.prepareSelection(desktop, repeatLast: false, pointer: point, includingPins: false)
        owner.begin(at: point)
        owner.end(at: point)
        XCTAssertEqual(owner.selection, area)
        return owner
    }

    private func resize(_ owner: CaptureController, right: CGFloat) throws {
        let old = try XCTUnwrap(owner.selection)
        owner.begin(at: CGPoint(x: old.maxX, y: old.midY))
        owner.end(at: CGPoint(x: right, y: old.midY))
        XCTAssertEqual(owner.selection?.maxX, right)
    }

    private func mask(_ canvas: MarkupCanvas, fraction: CGFloat = 0) {
        canvas.tool = .mask
        canvas.style = CaptureStyle(color: CaptureColor(red: 0, green: 0, blue: 1))
        canvas.begin(at: CGPoint(x: covered.maxX - fraction, y: covered.minY + fraction), clicks: 1)
        canvas.end(at: CGPoint(x: covered.minX + fraction, y: covered.maxY - fraction), shift: false)
    }

    func testEnlargingOneTimesDisplayDoesNotBlendHiddenPixelsIntoNeighboursOrLens() async throws {
        for lens in [false, true] {
            var documents: [CaptureDocument] = []
            for red in [true, false] {
                let owner = try capture(red: red)
                defer { owner.cancel() }
                let canvas = try XCTUnwrap(owner.canvas)
                mask(canvas)
                if lens {
                    canvas.tool = .lens
                    canvas.style = CaptureStyle(strength: 4, magnification: 3)
                    canvas.begin(at: CGPoint(x: 73, y: 31), clicks: 1)
                    canvas.end(at: CGPoint(x: 26, y: 42), shift: false)
                }
                try resize(owner, right: 42)
                let doc = try await canvas.encodedSnapshot()
                XCTAssertEqual(try RecognitionInput(doc).masks.count, 1)
                XCTAssertEqual(try MarkupCanvas(document: doc).snapshot().composite, doc.composite)
                documents.append(doc)
            }
            XCTAssertNotEqual(documents[0].original, documents[1].original)
            XCTAssertEqual(documents[0].composite, documents[1].composite, "lens = \(lens)")
        }
    }

    func testFractionalEdgeKeepsCoverageThroughUndoAndRepeatedDisplayChanges() async throws {
        var documents: [CaptureDocument] = []
        for red in [true, false] {
            let owner = try capture(red: red, inset: 0.5)
            defer { owner.cancel() }
            let canvas = try XCTUnwrap(owner.canvas)
            mask(canvas, fraction: 0.8)
            let before = try XCTUnwrap(canvas.editableMarks.first)
            canvas.undoStep()
            try resize(owner, right: 32)
            canvas.redoStep()
            let first = try canvas.snapshot()
            let adjusted = try XCTUnwrap(canvas.editableMarks.first)
            XCTAssertGreaterThan(adjusted.start.x, adjusted.end.x)
            for _ in 0..<3 {
                try resize(owner, right: 0)
                XCTAssertEqual(canvas.editableMarks.first, before)
                try resize(owner, right: 32)
                XCTAssertEqual(canvas.editableMarks.first, adjusted)
                XCTAssertEqual(try canvas.snapshot().composite, first.composite)
            }
            documents.append(first)
        }
        XCTAssertNotEqual(documents[0].original, documents[1].original)
        XCTAssertEqual(documents[0].composite, documents[1].composite)
    }

    func testMovingMaskStartsANewReferenceAndSavedMarkupContainsOnlyTheCrop() async throws {
        let owner = try capture(red: true, inset: 0.5)
        defer { owner.cancel() }
        let canvas = try XCTUnwrap(owner.canvas)
        mask(canvas, fraction: 0.8)
        let before = try XCTUnwrap(canvas.editableMarks.first)
        try resize(owner, right: 32)
        let expanded = try XCTUnwrap(canvas.editableMarks.first)
        let saved = try canvas.snapshot()
        let decoded = try XCTUnwrap(CaptureMarkup.decode(saved.markup).marks.first)
        XCTAssertNotNil(expanded.maskOrigin)
        XCTAssertNil(decoded.maskOrigin)
        XCTAssertEqual(decoded.bounds, expanded.bounds)
        XCTAssertEqual(decoded.id, before.id)
        XCTAssertEqual(try MarkupCanvas(document: saved).snapshot().composite, saved.composite)

        canvas.tool = .select
        let center = CGPoint(x: expanded.bounds.midX, y: expanded.bounds.midY)
        XCTAssertTrue(canvas.begin(at: center, clicks: 1))
        canvas.end(at: CGPoint(x: center.x - 80, y: center.y), shift: false)
        let moved = try XCTUnwrap(canvas.editableMarks.first)
        XCTAssertNil(moved.maskOrigin)
        XCTAssertEqual(moved.bounds, expanded.bounds.offsetBy(dx: -80, dy: 0))
        try resize(owner, right: 0)
        XCTAssertLessThan(try XCTUnwrap(canvas.editableMarks.first).bounds.maxX, covered.minX)
        canvas.undoStep()
        XCTAssertEqual(canvas.editableMarks.first, before)
        canvas.redoStep()
        try resize(owner, right: 32)
        XCTAssertEqual(canvas.editableMarks.first, moved)
    }

    func testTwoDisplaysAndTransparentGapKeepAPartiallyCroppedMaskOnBothSides() async throws {
        let owner = try capture(red: true)
        defer { owner.cancel() }
        let canvas = try XCTUnwrap(owner.canvas)
        try resize(owner, right: 42)
        for tool in [CaptureTool.mask, .blur, .mosaic] {
            canvas.tool = tool
            canvas.begin(at: CGPoint(x: 220.2, y: 80.2), clicks: 1)
            canvas.end(at: CGPoint(x: 145.8, y: 30.8), shift: false)
            let initial = try XCTUnwrap(canvas.editableMarks.first)
            try resize(owner, right: 0)
            let leftOnly = try canvas.snapshot()
            XCTAssertEqual(try RecognitionInput(leftOnly).masks.count, 1)
            XCTAssertTrue(try XCTUnwrap(canvas.visibleMasks.first).contains(covered))
            try resize(owner, right: 42)
            XCTAssertEqual(canvas.editableMarks.first, initial)
            XCTAssertEqual(canvas.visibleMasks.first, initial.bounds.integral)
            canvas.undoStep()
            XCTAssertTrue(canvas.editableMarks.isEmpty)
        }
    }

    func testResizingWithManyUndoStatesPreservesEachMaskAndHistoryEntry() async throws {
        let owner = try capture(red: true, inset: 0.5)
        defer { owner.cancel() }
        let canvas = try XCTUnwrap(owner.canvas)
        canvas.tool = .mask
        for index in 0..<64 {
            let x = CGFloat(index % 8) * 10, y = CGFloat(index / 8) * 10
            canvas.begin(at: CGPoint(x: x + 0.25, y: y + 0.25), clicks: 1)
            canvas.end(at: CGPoint(x: x + 6.75, y: y + 6.75), shift: false)
        }
        let original = canvas.editableMarks
        XCTAssertEqual(original.count, 64)
        let start = ContinuousClock.now
        try resize(owner, right: 38)
        print("Cross-screen 64 masks and undo states: \(start.duration(to: .now))")
        let expanded = canvas.editableMarks
        for _ in 0..<32 { canvas.undoStep() }
        XCTAssertEqual(canvas.editableMarks, Array(expanded.prefix(32)))
        try resize(owner, right: 0)
        for _ in 0..<32 { canvas.redoStep() }
        XCTAssertEqual(canvas.editableMarks, original)
    }
}
