import AppKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor final class PinSurfaceTests: XCTestCase {
    private func withPin(_ check: (PinSession) async throws -> Void) async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let owner = try PinController(store: LibraryStore(root: root))
        let screen = PinScreen(id: "portrait", area: CGRect(x: -920, y: -320, width: 920, height: 1440))
        let placement = PinPlacement(CGRect(x: -800, y: -80, width: 360, height: 240), screens: [screen])
        let ctx = try CaptureBitmap.context(CGSize(width: 180, height: 120))
        for (index, rgb) in [[240, 247, 255], [251, 164, 90], [168, 208, 210], [34, 106, 128], [18, 45, 68]]
            .enumerated()
        {
            ctx.setFillColor(
                CGColor(
                    red: CGFloat(rgb[0]) / 255, green: CGFloat(rgb[1]) / 255, blue: CGFloat(rgb[2]) / 255, alpha: 1
                ))
            ctx.fill(CGRect(x: 0, y: 96 - 24 * index, width: 180, height: 24))
        }
        let data = try CaptureBitmap.png(XCTUnwrap(ctx.makeImage()))
        let document = CaptureDocument(original: data, composite: data)
        let session = PinSession(
            controller: owner, state: PinState(placement: placement, hidden: true), document: document)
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

    private func render<V: View>(_ view: V, _ name: String, width: CGFloat, height: CGFloat, dark: Bool = false)
        async throws
    {
        let panel = PinPanel()
        defer {
            panel.contentViewController = nil
            panel.close()
        }
        panel.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        let size = CGSize(width: width, height: height)
        let host = NSHostingController(rootView: view.background(Color(nsColor: .windowBackgroundColor)))
        host.sizingOptions = []
        panel.contentViewController = host
        panel.setContentSize(size)
        for _ in 0..<4 {
            host.view.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertFalse(panel.isVisible || panel.isKeyWindow)
        try saveSnapshot(host.view, name: "pin-surface-\(name)")
        let fit = host.sizeThatFits(in: size)
        XCTAssertLessThanOrEqual(fit.width, width + 1, name)
        XCTAssertLessThanOrEqual(fit.height, height + 1, name)
    }

    func testNarrowToolbarLargeTypeAndManualPalette() async throws {
        try await withPin { pin in
            let points = (0..<115).map { PinSample(x: $0, y: $0 % 5 == 0 ? 10 : $0 % 120) }
            pin.state.sampling.points = points
            pin.state.sampling.format = .rgb
            pin.select(110)
            pin.sourceName = "Studio Color Display Profile 2026 · RGB"
            try await render(PinInspector(session: pin, profiles: []), "rows", width: 300, height: 410)
            pin.state.sampling.automatic = true
            pin.refreshPalette()
            try await render(PinInspector(session: pin, profiles: []), "auto", width: 300, height: 410, dark: true)
            try await render(PinTools(session: pin), "narrow", width: 154, height: 38)
            let raster = try XCTUnwrap(pin.raster)
            try await render(
                PinLoupe(raster: raster, point: PinSample(x: 0, y: 0), source: "灰度预览"), "corner", width: 164,
                height: 196)
            let state = PinState(
                text: "明早 06:15 集合，沿堤岸向东步行。\nhttps://coast.invalid/" + String(repeating: "AB47", count: 80),
                placement: pin.state.placement, fontSize: 26, hidden: true)
            let text = PinSession(controller: try XCTUnwrap(pin.owner), state: state, document: nil)
            defer { text.shutdown() }
            try await render(PinSurface(session: text), "text", width: 256, height: 162)
            try await render(PinTools(session: text), "text-narrow", width: 112, height: 38)
        }
    }

    func testFoldedGlassControlsKeepTheSameTargetAndRestoreTheirContent() async throws {
        try await withPin { pin in
            let note = PinSession(controller: try XCTUnwrap(pin.owner),
                                  state: PinState(text: "今日参考", placement: pin.state.placement, hidden: true),
                                  document: nil)
            defer { note.shutdown() }
            for session in [pin, note] {
                let placement = session.state.placement.frame
                let image = session.display
                session.fold()
                XCTAssertEqual(session.panel.frame.size, CGSize(width: 48, height: 48))
                XCTAssertFalse(session.panel.ignoresMouseEvents)
                try await render(PinSurface(session: session), image == nil ? "folded-note" : "folded-image",
                                 width: 48, height: 48, dark: image == nil)
                session.fold()
                XCTAssertEqual(session.state.placement.frame, placement)
                XCTAssertTrue(image === session.display)
                XCTAssertFalse(session.panel.isVisible || session.tools.isVisible)
            }
        }
    }

    func testLongReferenceTextKeepsUnicodeAndSelectionAcrossSizeChanges() async throws {
        try await withPin { pin in
            let body = String(repeating: "🧭 e\u{301} 原文 -- “设计”\n", count: 5000)
            XCTAssertEqual(PinController.textSize(body), CGSize(width: 350, height: 420))
            XCTAssertEqual(PinController.textSize("贴文"), CGSize(width: 200, height: 84))
            let state = PinState(text: body, placement: pin.state.placement, hidden: true)
            let text = PinSession(controller: try XCTUnwrap(pin.owner), state: state, document: nil)
            text.present()
            defer { text.shutdown() }
            let root = try XCTUnwrap(text.panel.contentView)
            @MainActor func find(_ view: NSView) -> NSTextView? {
                if let editor = view as? NSTextView { return editor }
                for child in view.subviews { if let editor = find(child) { return editor } }
                return nil
            }
            @MainActor func layout() async throws {
                for _ in 0..<4 {
                    root.layoutSubtreeIfNeeded()
                    try await Task.sleep(for: .milliseconds(20))
                }
            }
            try await layout()
            let view = try XCTUnwrap(find(root))
            XCTAssertFalse(view.isEditable)
            XCTAssertTrue(view.isSelectable)
            XCTAssertTrue(view.layoutManager?.allowsNonContiguousLayout == true)
            XCTAssertTrue(view.string.utf8.elementsEqual(body.utf8))
            XCTAssertEqual(view.selectedRange().location, 0)
            let selection = (body as NSString).range(of: "原文")
            view.setSelectedRange(selection)
            text.state.fontSize = 22
            text.setOpacity(0.74)
            text.resize(to: 320, height: 240)
            try await layout()
            XCTAssertTrue(view === find(root))
            XCTAssertEqual(view.font?.pointSize, 22)
            XCTAssertEqual(view.selectedRange(), selection)
            XCTAssertFalse(text.panel.isVisible || text.tools.isVisible)
        }
    }

    func testReturningFromAutoPaletteRevealsSelectedManualSwatch() async throws {
        try await withPin { pin in
            pin.state.sampling.points = (0..<48).map { PinSample(x: $0, y: $0 == 39 ? 32 : 80) }
            pin.select(39)
            pin.state.sampling.automatic = true
            pin.refreshPalette()
            let panel = PinPanel()
            defer {
                panel.contentViewController = nil
                panel.close()
            }
            let host = NSHostingController(rootView: PinInspector(session: pin, profiles: []))
            host.sizingOptions = []
            panel.contentViewController = host
            panel.setContentSize(CGSize(width: 310, height: 435))
            for automatic in [true, false] {
                pin.state.sampling.automatic = automatic
                if !automatic { pin.refreshPalette() }
                for _ in 0..<5 {
                    host.view.layoutSubtreeIfNeeded()
                    try await Task.sleep(for: .milliseconds(20))
                }
                XCTAssertFalse(panel.isVisible)
                XCTAssertFalse(pin.palette.isEmpty)
            }
            try saveSnapshot(host.view, name: "pin-surface-back-to-manual")
            @MainActor func findStrip(_ view: NSView) -> NSScrollView? {
                if let scroll = view as? NSScrollView, let doc = scroll.documentView,
                    doc.frame.width > scroll.frame.width * 2
                {
                    return scroll
                }
                return view.subviews.lazy.compactMap(findStrip).first
            }
            let strip = try XCTUnwrap(findStrip(host.view))
            // LazyHStack estimates the width of off-screen cells, so verify
            // the actual colour in the viewport instead of a guessed offset.
            let center = strip.convert(CGPoint(x: strip.bounds.midX, y: strip.bounds.midY), to: host.view)
            let rep = try XCTUnwrap(host.view.bitmapImageRepForCachingDisplay(in: host.view.bounds))
            host.view.cacheDisplay(in: host.view.bounds, to: rep)
            let image = try XCTUnwrap(rep.cgImage)
            let y = host.view.isFlipped ? center.y : host.view.bounds.height - center.y
            let pixel = try XCTUnwrap(
                CaptureBitmap.pixel(
                    image, x: Int(center.x * CGFloat(image.width) / host.view.bounds.width),
                    yFromTop: Int(y * CGFloat(image.height) / host.view.bounds.height)))
            XCTAssertEqual(pixel.hex, pin.palette[39].hex)
        }
    }

    func testResizableToolbarRetainsNaturalHeightAndWidthAfterCompactLayout() async throws {
        try await withPin { pin in
            let host = NSHostingView(rootView: PinTools(session: pin))
            host.sizingOptions = [.intrinsicContentSize]
            pin.tools.contentView = host
            let natural = host.fittingSize
            XCTAssertEqual(natural.height, 38)
            XCTAssertEqual(natural.width, 263, accuracy: 1)
            pin.tools.setContentSize(CGSize(width: 154, height: 38))
            host.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(70))
            XCTAssertEqual(host.frame.size, CGSize(width: 154, height: 38))
            XCTAssertEqual(host.fittingSize, natural)
            try saveSnapshot(host, name: "pin-surface-resized-toolbar")
        }
    }

    private func canvas(_ session: PinSession, check: (PinImageView, PinPanel, PinRaster) throws -> Void) throws {
        let panel = PinPanel()
        defer {
            panel.contentView = nil
            panel.close()
        }
        let view = PinImageView(frame: CGRect(x: 0, y: 0, width: 360, height: 240))
        panel.setContentSize(view.bounds.size)
        panel.contentView = view
        view.update(session)
        try check(view, panel, try XCTUnwrap(session.raster))
        XCTAssertFalse(panel.isVisible || panel.isKeyWindow)
    }

    /// AppKit's bitmap cache can quantize via a display profile before pixels
    /// return to sRGB. Render the same view directly in our sampling space.
    private func assertClearCenters(_ view: PinImageView, raster: PinRaster, points: [PinSample]) throws {
        XCTAssertFalse(points.isEmpty)
        for scale: CGFloat in [1, 2] {
            let size = CGSize(width: view.bounds.width * scale, height: view.bounds.height * scale)
            let context = try CaptureBitmap.context(size)
            context.scaleBy(x: scale, y: scale)
            view.displayIgnoringOpacity(view.bounds, in: NSGraphicsContext(cgContext: context, flipped: false))
            let image = try XCTUnwrap(context.makeImage())
            for point in points {
                let p = raster.point(point, in: CGRect(origin: .zero, size: size))
                let x = Int(p.x), y = image.height - 1 - Int(p.y)
                let expected = try XCTUnwrap(raster.color(at: point))
                let actual = try XCTUnwrap(CaptureBitmap.pixel(image, x: x, yFromTop: y))
                let info = "\(point), \(view.bounds.width) pt, \(scale)×"
                XCTAssertEqual(actual.hex, expected.hex, info)
                // A blank overlay would also leave the center unchanged. Probe
                // the white ring inside the view, on the same solid swatch.
                let offset = Int(7 * scale) * (x < image.width / 2 ? 1 : -1)
                let ring = try XCTUnwrap(CaptureBitmap.pixel(image, x: x + offset, yFromTop: y))
                XCTAssertNotEqual(ring.hex, expected.hex, info)
            }
        }
    }

    func testSurroundedMarkerKeepsAllFiveCentersVisibleWhenSelected() async throws {
        try await withPin { pin in
            let points = [PinSample(x: 80, y: 58), PinSample(x: 88, y: 52), PinSample(x: 72, y: 52),
                          PinSample(x: 88, y: 64), PinSample(x: 72, y: 64)]
            pin.state.sampling.points = points
            pin.select(0)
            try canvas(pin) { view, panel, raster in
                for width in [360, 336] {
                    panel.setContentSize(CGSize(width: width, height: width * 2 / 3))
                    view.update(pin)
                    try saveSnapshot(view, name: "pin-surrounded-\(width)")
                    try assertClearCenters(view, raster: raster, points: points)
                }
            }
        }
    }

    func testNumberBadgeLeavesAdjacentSampleCentersClear() async throws {
        try await withPin { pin in
            let a = PinSample(x: 60, y: 52)
            let b = PinSample(x: 68, y: 46)
            pin.state.sampling.points = [
                a, b, PinSample(x: 1, y: 1), PinSample(x: 179, y: 119), PinSample(x: 107, y: 81),
            ]
            pin.select(0)
            try canvas(pin) { view, _, raster in
                try saveSnapshot(view, name: "pin-surface-markers")
                try assertClearCenters(view, raster: raster, points: pin.state.sampling.points)
            }
        }
    }

    private func event(_ type: NSEvent.EventType, _ point: CGPoint, in panel: PinPanel) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.mouseEvent(
                with: type, location: point, modifierFlags: [], timestamp: 0, windowNumber: panel.windowNumber,
                context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
    }

    func testReleasePositionWinsAndDeletedPointCannotMoveItsSuccessor() async throws {
        try await withPin { pin in
            let a = PinSample(x: 30, y: 32)
            let b = PinSample(x: 115, y: 72)
            pin.state.sampling.points = [a, b]
            try canvas(pin) { view, panel, raster in
                let p = raster.point(a, in: view.bounds)
                view.mouseDown(with: try event(.leftMouseDown, CGPoint(x: p.x + 7, y: p.y), in: panel))
                view.mouseDragged(with: try event(.leftMouseDragged, CGPoint(x: p.x + 17, y: p.y), in: panel))
                view.mouseUp(with: try event(.leftMouseUp, CGPoint(x: p.x + 23, y: p.y + 4), in: panel))
                let next = PinSample(x: 38, y: 30)
                XCTAssertEqual(pin.state.sampling.points, [next, b])
                let center = raster.point(pin.state.sampling.points[0], in: view.bounds)
                view.mouseDown(with: try event(.leftMouseDown, center, in: panel))
                let remove = try XCTUnwrap(
                    NSEvent.keyEvent(
                        with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                        windowNumber: panel.windowNumber, context: nil, characters: "",
                        charactersIgnoringModifiers: "", isARepeat: false, keyCode: 51))
                XCTAssertTrue(pin.sampleKey(remove))
                view.update(pin)
                let last = CGPoint(x: center.x + 40, y: center.y)
                view.mouseDragged(with: try event(.leftMouseDragged, last, in: panel))
                view.mouseUp(with: try event(.leftMouseUp, last, in: panel))
                XCTAssertEqual(pin.state.sampling.points, [b])
            }
        }
    }

    func testKeyNudgeAndHiddenSamplesDoNotResumeAnOldDrag() async throws {
        try await withPin { pin in
            let initial = PinSample(x: 35, y: 30)
            let nudged = PinSample(x: 36, y: 30)
            pin.add(initial)
            try canvas(pin) { view, panel, raster in
                let p = raster.point(initial, in: view.bounds)
                view.mouseDown(with: try event(.leftMouseDown, p, in: panel))
                let arrow = try XCTUnwrap(
                    NSEvent.keyEvent(
                        with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                        windowNumber: panel.windowNumber, context: nil, characters: "",
                        charactersIgnoringModifiers: "", isARepeat: false, keyCode: 124))
                XCTAssertTrue(pin.sampleKey(arrow))
                view.mouseUp(with: try event(.leftMouseUp, p, in: panel))
                XCTAssertEqual(pin.state.sampling.points, [nudged])
                view.mouseDown(with: try event(.leftMouseDown, p, in: panel))
                pin.state.sampling.visible = false
                view.mouseUp(with: try event(.leftMouseUp, CGPoint(x: p.x + 10, y: p.y), in: panel))
                XCTAssertEqual(pin.state.sampling.points, [nudged])
                XCTAssertEqual(PinColorCopy.sample(0, nudged).value(in: pin), raster.color(at: nudged)?.hex)
                view.update(pin)
                view.mouseDown(with: try event(.leftMouseDown, p, in: panel))
                view.mouseUp(with: try event(.leftMouseUp, p, in: panel))
                XCTAssertEqual(pin.state.sampling.points, [nudged, initial])
                XCTAssertTrue(pin.state.sampling.visible)
            }
        }
    }
}
