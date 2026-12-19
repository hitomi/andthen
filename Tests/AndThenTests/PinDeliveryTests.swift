import AppKit
import XCTest

@testable import AndThen

@MainActor final class PinDeliveryTests: XCTestCase {
    private func withPins(_ body: (PinController, PinSession, PinSession, CaptureDocument, URL) async throws -> Void)
        async throws
    {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let owner = try PinController(store: LibraryStore(root: root))
        let context = try CaptureBitmap.context(CGSize(width: 120, height: 80))
        for (x, color) in [(0, CaptureColor(red: 1, green: 0, blue: 0)), (60, CaptureColor(red: 0, green: 0, blue: 1))] {
            context.setFillColor(color.color)
            context.fill(CGRect(x: x, y: 0, width: 60, height: 80))
        }
        let bytes = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        let doc = CaptureDocument(original: bytes, composite: bytes)
        owner.pin(document: doc, hidden: true)
        owner.pin(document: doc, hidden: true)
        defer {
            for session in owner.sessions {
                XCTAssertFalse(session.panel.isVisible || session.tools.isVisible)
                owner.close(session)
            }
            owner.flush()
        }
        let first = try XCTUnwrap(owner.sessions.first)
        let second = try XCTUnwrap(owner.sessions.last)
        XCTAssertFalse(first === second)
        let destination = root.appendingPathComponent("保留.png")
        try Data([17, 42]).write(to: destination)
        try await body(owner, first, second, doc, destination)
    }

    func testMaskDuringSaveCannotExportTheEarlierImage() async throws {
        try await withPins { _, first, _, doc, file in
            let original = try Data(contentsOf: file)
            let canvas = try MarkupCanvas(document: doc)
            first.attachEditor(canvas)
            defer { first.endEditing() }
            first.exportPNG { _ in
                canvas.tool = .mask
                canvas.begin(at: CGPoint(x: 4, y: 4), clicks: 1)
                canvas.move(to: CGPoint(x: 53, y: 64), shift: false)
                return file
            }
            XCTAssertEqual(try Data(contentsOf: file), original)
            canvas.end(at: CGPoint(x: 53, y: 64), shift: false)
            first.exportPNG { _ in
                canvas.undoStep()
                return file
            }
            XCTAssertEqual(try Data(contentsOf: file), original)
            canvas.redoStep()
            first.exportPNG { _ in file }
            let image = try CaptureBitmap.image(Data(contentsOf: file))
            let expected = try CaptureBitmap.image(canvas.snapshot().composite)
            let actual = try XCTUnwrap(CaptureBitmap.pixel(image, x: 20, yFromTop: 40))
            XCTAssertEqual(actual.hex, CaptureBitmap.pixel(expected, x: 20, yFromTop: 40)?.hex)
            XCTAssertNotEqual(actual.hex, "#FF0000")
        }
    }

    func testClosingOrCancellingDuringSaveLeavesFileAlone() async throws {
        try await withPins { owner, first, _, _, file in
            let original = try Data(contentsOf: file)
            first.exportPNG { _ in throw CancellationError() }
            XCTAssertEqual(try Data(contentsOf: file), original)
            first.exportPNG { _ in
                owner.close(first)
                return file
            }
            XCTAssertEqual(try Data(contentsOf: file), original)
        }
    }

    func testPaletteDoesNotWriteAfterPointChangeOrFollowingAnotherWindow() async throws {
        try await withPins { owner, first, second, doc, file in
            let original = try Data(contentsOf: file)
            owner.selectSamplingSource(first)
            first.add(PinSample(x: 13, y: 32))
            XCTAssertEqual(first.palette.first?.hex, "#FF0000")
            first.exportPNG(palette: true) { _ in
                first.moveSample(PinSample(x: 77, y: 32))
                return file
            }
            XCTAssertEqual(first.palette.first?.hex, "#0000FF")
            XCTAssertEqual(try Data(contentsOf: file), original)
            first.exportPNG(palette: true) { _ in
                owner.selectSamplingSource(second)
                second.add(PinSample(x: 17, y: 35))
                return file
            }
            XCTAssertEqual(try Data(contentsOf: file), original)
            XCTAssertFalse(first.sampling)
            XCTAssertEqual(second.palette.first?.hex, "#FF0000")
            second.exportPNG(palette: true) { _ in
                second.state.sampling.labelPalette = true
                return file
            }
            XCTAssertEqual(try Data(contentsOf: file), original)
            second.choosingRegion = true
            second.exportPNG(palette: true) { _ in XCTFail("尚在框选"); throw CancellationError() }
        }
    }

    func testClosedPinCannotStealSamplingOrResetAnotherInstance() async throws {
        try await withPins { owner, first, second, doc, _ in
            owner.selectSamplingSource(first)
            owner.close(first)
            owner.selectSamplingSource(second)
            second.add(PinSample(x: 97, y: 30))
            owner.selectSamplingSource(first)
            XCTAssertFalse(first.sampling)
            XCTAssertTrue(second.sampling)
            XCTAssertEqual(second.palette.first?.hex, "#0000FF")
        }
    }

    func testComparisonAvoidsPinsAndDockOnPortraitScreen() async {
        let area = CGRect(x: -1010, y: -1210, width: 1000, height: 1800)
        let portrait = PinScreen(id: "left", area: area, displayFrame: CGRect(x: -1100, y: -1240, width: 1100, height: 1860))
        let first = CGRect(x: -310, y: -1100, width: 300, height: 200)
        let second = portrait.comparison(nextTo: first, avoiding: [])
        let third = portrait.comparison(nextTo: first, avoiding: [second])
        XCTAssertEqual(second.maxX, first.minX - 12)
        XCTAssertFalse(third.intersects(first) || third.intersects(second))
        XCTAssertTrue(area.contains(third))
        XCTAssertEqual(third.size, first.size)
        let inset = portrait.comparison(nextTo: area, avoiding: [])
        XCTAssertTrue(area.contains(inset))
        XCTAssertLessThan(inset.width, area.width)
        XCTAssertEqual(inset.width / inset.height, area.width / area.height, accuracy: 0.001)
    }

    func testDuplicateKeepsZoomAndFinishedMarksAfterClosingSource() async throws {
        try await withPins { owner, first, second, doc, file in
            first.resize(to: 234, height: 156)
            let canvas = try MarkupCanvas(document: doc)
            first.attachEditor(canvas)
            canvas.tool = .mask
            canvas.begin(at: CGPoint(x: 4, y: 4), clicks: 1)
            canvas.move(to: CGPoint(x: 53, y: 64), shift: false)
            owner.duplicate(first)
            XCTAssertEqual(owner.sessions.count, 2)
            canvas.end(at: CGPoint(x: 53, y: 64), shift: false)
            owner.duplicate(first)
            XCTAssertEqual(owner.sessions.count, 3)
            let third = try XCTUnwrap(owner.sessions.last)
            XCTAssertNotEqual(third.document?.id, doc.id)
            XCTAssertEqual(third.panel.frame.size, first.panel.frame.size)
            let snapshot = try canvas.snapshot()
            XCTAssertEqual(third.document?.markup, snapshot.markup)
            XCTAssertNotEqual(third.document?.composite, doc.composite)
            canvas.undoStep()
            first.endEditing()
            owner.close(first)
            try owner.flushSafely()
            let saved = try PinRecovery(store: LibraryStore(root: file.deletingLastPathComponent()))
                .restore { XCTFail($0.localizedDescription) }
            XCTAssertEqual(saved.count, 2)
            XCTAssertEqual(saved.first { $0.0.id == third.id }?.1?.composite, snapshot.composite)
            XCTAssertEqual(second.document?.composite, doc.composite)
        }
    }

    func testThreeInstancesCopyAndExportSelectedPaletteInOrder() async throws {
        try await withPins { owner, first, second, doc, file in
            owner.selectSamplingSource(first)
            first.add(PinSample(x: 10, y: 12))
            first.apply(effect: .gray)
            await first.waitForPreview()
            owner.duplicate(first)
            let third = try XCTUnwrap(owner.sessions.last)
            XCTAssertEqual(third.state.sampling.effect, .original)
            XCTAssertTrue(third.state.sampling.points.isEmpty)
            XCTAssertNotNil(third.document)
            owner.selectSamplingSource(third)
            third.state.sampling.labelPalette = true
            third.add(PinSample(x: 80, y: 12))
            third.add(PinSample(x: 12, y: 12))
            var copied: Data?
            owner.onCopyImage = { copied = $0.composite }
            third.copyPalette()
            third.exportPNG(palette: true) { _ in file }
            for data in [try XCTUnwrap(copied), try Data(contentsOf: file)] {
                let image = try CaptureBitmap.image(data)
                XCTAssertEqual(image.height, 192)
                XCTAssertEqual(CaptureBitmap.pixel(image, x: 80, yFromTop: 80)?.hex, "#0000FF")
                XCTAssertEqual(CaptureBitmap.pixel(image, x: 240, yFromTop: 80)?.hex, "#FF0000")
            }
            XCTAssertEqual(first.state.sampling.effect, .gray)
            XCTAssertEqual(first.state.sampling.points.count, 1)
            XCTAssertTrue(second.state.sampling.points.isEmpty)
        }
    }
}
