import AppKit
import SwiftUI
import XCTest
@testable import AndThen

final class PinInteractionTests: XCTestCase {
    private func image() throws -> CaptureDocument {
        let context = try CaptureBitmap.context(CGSize(width: 128, height: 96))
        context.setFillColor(CaptureColor(red: 1, green: 0, blue: 0).color)
        context.fill(CGRect(x: 0, y: 0, width: 64, height: 96))
        context.setFillColor(CaptureColor(red: 0, green: 1, blue: 0).color)
        context.fill(CGRect(x: 64, y: 0, width: 64, height: 96))
        let data = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        return CaptureDocument(original: data, composite: data)
    }

    @MainActor private func withPin(_ check: (PinSession) async throws -> Void) async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let owner = PinController(store: try LibraryStore(root: root))
        let screen = PinScreen(id: "portrait", area: CGRect(x: -1080, y: -820, width: 1080, height: 1920))
        let placement = PinPlacement(CGRect(x: -160, y: -320, width: 128, height: 96), screens: [screen])
        let document = try image()
        let session = PinSession(controller: owner, state: PinState(placement: placement, hidden: true), document: document)
        defer {
            XCTAssertFalse(session.panel.isVisible || session.tools.isVisible)
            owner.stopSampling()
            session.shutdown()
            owner.flush()
        }
        owner.selectSamplingSource(session)
        await session.waitForPreview()
        try await check(session)
    }

    @MainActor func testGrabOnEdgeDoesNotJumpWhenScaledOrMoved() async throws {
        try await withPin { session in
            let raster = try XCTUnwrap(session.raster)
            let sample = PinSample(x: 60, y: 42)
            session.add(sample)
            for scale in [0.4, 1, 1.75, 3] {
                let bounds = CGRect(x: -560, y: -280, width: 128 * scale, height: 96 * scale)
                let center = raster.point(sample, in: bounds)
                let edge = CGPoint(x: center.x - 7.5, y: center.y + 0.5)
                let grip = try XCTUnwrap(PinSampleGrab.hit(edge, raster: raster, bounds: bounds, settings: session.state.sampling))
                XCTAssertEqual(grip.pixel(at: edge, raster: raster, bounds: bounds), sample)
                let next = CGPoint(x: edge.x + 4 * scale, y: edge.y - 7 * scale)
                XCTAssertEqual(grip.pixel(at: next, raster: raster, bounds: bounds), PinSample(x: 64, y: 49))
                XCTAssertEqual(grip.pixel(at: CGPoint(x: -1000, y: 2000), raster: raster, bounds: bounds), PinSample(x: 0, y: 0))
                session.state.sampling.visible = false
                XCTAssertNil(PinSampleGrab.hit(center, raster: raster, bounds: bounds, settings: session.state.sampling))
                session.state.sampling.visible = true
            }
        }
    }

    @MainActor func testLocalCanvasDragUpdatesThePointAndSuppressesPendingPreview() async throws {
        try await withPin { session in
            // Send events straight to a detached view in a hidden test panel.
            // No event posting or interaction with the system pointer.
            let view = PinImageView(frame: CGRect(x: 0, y: 0, width: 256, height: 192))
            let panel = PinPanel()
            defer { panel.contentView = nil; panel.close() }
            panel.setContentSize(view.frame.size)
            panel.contentView = view
            let initial = PinSample(x: 10, y: 10)
            session.add(initial)
            session.add(PinSample(x: 100, y: 50))
            view.update(session)
            let raster = try XCTUnwrap(session.raster)
            let center = raster.point(initial, in: view.bounds)
            let location = CGPoint(x: center.x + 8, y: center.y)
            @MainActor func event(_ type: NSEvent.EventType, _ p: CGPoint) throws -> NSEvent {
                try XCTUnwrap(NSEvent.mouseEvent(with: type, location: p, modifierFlags: [], timestamp: 0,
                    windowNumber: panel.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
            }
            view.mouseDown(with: try event(.leftMouseDown, location))
            view.update(session)
            XCTAssertEqual(session.state.sampling.selected, 0)
            XCTAssertEqual(session.state.sampling.points[0], initial)
            let moved = CGPoint(x: location.x + 12, y: location.y - 8)
            view.mouseDragged(with: try event(.leftMouseDragged, moved))
            view.update(session)
            view.mouseUp(with: try event(.leftMouseUp, moved))
            XCTAssertEqual(session.state.sampling.points, [PinSample(x: 16, y: 14), PinSample(x: 100, y: 50)])
            session.apply(effect: .gray)
            view.update(session)
            XCTAssertTrue(session.previewPending)
            view.mouseDown(with: try event(.leftMouseDown, center))
            XCTAssertFalse(session.moving)
            XCTAssertEqual(session.state.sampling.points.count, 2)
            await session.waitForPreview()
            view.update(session)
            XCTAssertFalse(panel.isVisible)
        }
    }

    @MainActor func testPointCopyRereadsCurrentRasterAndRejectsStaleRows() async throws {
        try await withPin { session in
            let sample = PinSample(x: 24, y: 36)
            let green = PinSample(x: 105, y: 66)
            session.add(sample)
            session.add(green)
            var output = [String]()
            session.owner?.onCopyText = { output.append($0) }
            let first = PinColorCopy.sample(0, sample)
            let second = PinColorCopy.sample(1, green)
            let swatch = PinColorCopy.swatch(0, try XCTUnwrap(session.palette.first))
            session.state.sampling.visible = false
            first.copy(in: session)
            session.state.sampling.format = .rgb
            second.copy(in: session)
            session.state.sampling.format = .hex
            PinColorCopy.palette.copy(in: session)
            XCTAssertEqual(output, ["#FF0000", "rgb(0, 255, 0)", "#FF0000 #00FF00"])
            session.apply(effect: .gray)
            XCTAssertNil(first.value(in: session))
            await session.waitForPreview()
            XCTAssertNotEqual(first.value(in: session), "#FF0000")
            XCTAssertNil(swatch.value(in: session))
            session.choosingRegion = true
            XCTAssertNil(PinColorCopy.palette.value(in: session))
            session.choosingRegion = false
            session.select(0)
            session.deleteSample()
            first.copy(in: session)
            second.copy(in: session)
            XCTAssertEqual(output.count, 3)
            session.stopSampling()
            XCTAssertNil(PinColorCopy.palette.value(in: session))
        }
    }

    func testLabelledPaletteWrapsWithoutTruncationOrFalseColors() throws {
        let red = CaptureColor(red: 1, green: 0, blue: 0)
        let green = CaptureColor(red: 0, green: 1, blue: 0)
        let png = try PinPaletteImage.render(Array(repeating: red, count: 512) + [green], includeHex: true)
        let image = try CaptureBitmap.image(png)
        let raster = try PinRaster(image: image, masks: [])
        XCTAssertEqual(raster.width, 23 * 80)
        XCTAssertEqual(raster.height, 23 * 112)
        XCTAssertEqual(raster.color(at: PinSample(x: 40, y: 40))?.hex, red.hex)
        let last = PinSample(x: (512 % 23) * 80 + 40, y: (512 / 23) * 112 + 40)
        XCTAssertEqual(raster.color(at: last)?.hex, green.hex)
        XCTAssertNil(raster.color(at: PinSample(x: last.x + 80, y: last.y)))
        XCTAssertEqual(raster.color(at: PinSample(x: 1, y: 86))?.hex, "#FFFFFF")
        XCTAssertTrue((84..<108).contains { y in
            (3..<77).contains { x in raster.color(at: PinSample(x: x, y: y))?.hex == "#000000" }
        })
    }

    @MainActor func testInspectorLoupeAndToolbarStayWithinMinimumSizes() async throws {
        try await withPin { session in
            let panel = PinPanel()
            defer { panel.contentViewController = nil; panel.close() }
            @MainActor func render<V: View>(_ view: V, _ name: String, _ size: CGSize) async throws {
                let host = NSHostingController(rootView: view.background(Color(nsColor: .windowBackgroundColor)))
                host.sizingOptions = []
                panel.contentViewController = host
                panel.setContentSize(size)
                host.view.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(60))
                host.view.layoutSubtreeIfNeeded()
                let fit = host.sizeThatFits(in: size)
                XCTAssertLessThanOrEqual(fit.width, size.width + 1, name)
                XCTAssertLessThanOrEqual(fit.height, size.height + 1, name)
                XCTAssertFalse(panel.isVisible)
                try saveSnapshot(host.view, name: name)
            }
            let inspector = PinInspector(session: session, profiles: [])
            for x in stride(from: 1, through: 119, by: 7) { session.add(PinSample(x: x, y: 30)) }
            session.state.sampling.format = .rgb
            session.select(5)
            try await render(inspector, "pin-manual", CGSize(width: 300, height: 410))
            session.state.sampling.automatic = true
            session.refreshPalette()
            panel.appearance = NSAppearance(named: .darkAqua)
            try await render(inspector, "pin-auto", CGSize(width: 300, height: 410))
            let raster = try XCTUnwrap(session.raster)
            try await render(PinLoupe(raster: raster, point: PinSample(x: 64, y: 2), source: "ICC 预览"),
                             "pin-lens", CGSize(width: 164, height: 196))
            panel.appearance = NSAppearance(named: .aqua)
            let natural = NSHostingView(rootView: PinTools(session: session)).fittingSize
            XCTAssertEqual(natural.height, 38, accuracy: 1)
            XCTAssertEqual(natural.width, 263, accuracy: 1)
            try await render(PinTools(session: session), "pin-tools", natural)
            try await render(PinTools(session: session), "pin-narrow", CGSize(width: 204, height: 38))
            let text = PinSession(controller: try XCTUnwrap(session.owner),
                state: PinState(text: "贴文", placement: session.state.placement, hidden: true), document: nil)
            defer { text.shutdown() }
            try await render(PinTools(session: text), "pin-text", CGSize(width: 208, height: 38))
            XCTAssertFalse(text.panel.isVisible || text.tools.isVisible)
        }
    }
}
