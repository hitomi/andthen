import AppKit
import SwiftUI
import XCTest
import CoreGraphics
@testable import AndThen

final class PinReferenceTests: XCTestCase {
    private let screens = [
        PinScreen(id: "top", area: CGRect(x: 0, y: 0, width: 3840, height: 2160)),
        PinScreen(id: "portrait", area: CGRect(x: -2160, y: -1680, width: 2160, height: 3840)),
        PinScreen(id: "lower", area: CGRect(x: 0, y: -1600, width: 2560, height: 1600))
    ]

    @MainActor func testOffscreenInspectorAndTitlelessToolbarLayout() async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let controller = try PinController(store: LibraryStore(root: root))
        let ctx = try CaptureBitmap.context(CGSize(width: 180, height: 120))
        let values: [[CGFloat]] = [
            [0.98, 0.73, 0.55], [0.87, 0.42, 0.19], [0.92, 0.91, 0.84],
            [0.28, 0.47, 0.52], [0.12, 0.29, 0.36], [0.05, 0.16, 0.23]
        ]
        for (i, rgb) in values.enumerated() {
            ctx.setFillColor(CaptureColor(red: rgb[0], green: rgb[1], blue: rgb[2]).color)
            ctx.fill(CGRect(x: 0, y: 100 - 20 * i, width: 180, height: 20))
        }
        let bytes = try CaptureBitmap.png(XCTUnwrap(ctx.makeImage()))
        let image = CaptureDocument(original: bytes, composite: bytes)
        let placement = PinPlacement(CGRect(x: 100, y: 140, width: 360, height: 240), screens: screens)
        let session = PinSession(controller: controller, state: PinState(placement: placement, hidden: true), document: image)
        defer { controller.stopSampling(); session.shutdown(); controller.flush() }
        controller.selectSamplingSource(session)
        let panel = PinPanel()
        defer { panel.contentViewController = nil; panel.close() }
        func render<V: View>(_ view: V, _ name: String, _ size: CGSize, dark: Bool = false) async throws {
            panel.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
            let host = NSHostingController(rootView: view.background(Color(nsColor: .windowBackgroundColor)))
            host.sizingOptions = []
            panel.contentViewController = host
            panel.setContentSize(size)
            host.view.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(45))
            host.view.layoutSubtreeIfNeeded()
            let fitting = host.sizeThatFits(in: size)
            XCTAssertLessThanOrEqual(fitting.width, size.width + 1, name)
            XCTAssertLessThanOrEqual(fitting.height, size.height + 1, name)
            XCTAssertFalse(panel.isVisible)
            if let directory = ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"] {
                let rep = try XCTUnwrap(host.view.bitmapImageRepForCachingDisplay(in: host.view.bounds))
                host.view.cacheDisplay(in: host.view.bounds, to: rep)
                let image = try XCTUnwrap(rep.representation(using: .png, properties: [:]))
                try image.write(to: URL(fileURLWithPath: directory).appendingPathComponent(name + ".png"))
            }
        }
        try await render(PinInspector(session: session), "pin-empty", CGSize(width: 300, height: 410))
        for y in stride(from: 10, through: 110, by: 20) { session.add(PinSample(x: 40, y: y)) }
        session.select(2)
        try await render(PinInspector(session: session), "pin-list", CGSize(width: 330, height: 510))
        let raster = try XCTUnwrap(session.raster)
        try await render(PinLoupe(raster: raster, point: PinSample(x: 40, y: 40), source: "当前预览")
            .background(Color.gray.opacity(0.4)), "pin-loupe", CGSize(width: 164, height: 196))
        session.state.sampling.format = .rgb
        session.state.sampling.automatic = true
        session.refreshPalette()
        try await render(PinInspector(session: session), "pin-auto", CGSize(width: 300, height: 410), dark: true)
        session.state.sampling.automatic = false
        session.refreshPalette()
        for x in 1...20 { session.add(PinSample(x: x * 4, y: (x % 6) * 20 + 10)) }
        session.sourceName = "Display P3 · Long reference profile name"
        try await render(PinInspector(session: session), "pin-many", CGSize(width: 300, height: 410))
        XCTAssertEqual(session.palette.count, 26)
        try await render(PinTools(session: session).padding(10).background(Color.gray.opacity(0.5)),
                         "pin-toolbar", CGSize(width: 316, height: 58))
        let text = PinSession(controller: controller,
                              state: PinState(text: "参考文字", placement: placement, hidden: true), document: nil)
        defer { text.shutdown() }
        try await render(PinTools(session: text).padding(10).background(Color.gray.opacity(0.4)),
                         "pin-text", CGSize(width: 228, height: 58), dark: true)
    }

    @MainActor func testIndependentPinEditsAndSaveAsNewLeaveSourceHistoryIntact() async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = try LibraryStore(root: root)
        let controller = PinController(store: store)
        let context = try CaptureBitmap.context(CGSize(width: 96, height: 64))
        context.setFillColor(CGColor(gray: 1, alpha: 1))
        context.fill(CGRect(x: 0, y: 0, width: 96, height: 64))
        let image = try XCTUnwrap(context.makeImage())
        let bytes = try CaptureBitmap.png(image)
        let base = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "原始识别结果"), image: bytes, original: bytes)
        let anchor = CGRect(x: 100, y: 120, width: 300, height: 200)
        let source = CaptureDocument(id: base.id, original: bytes, composite: bytes, screenRect: anchor)
        func makePin() -> PinSession {
            let state = PinState(sourceID: base.id, placement: PinPlacement(anchor, screens: screens), hidden: true)
            return PinSession(controller: controller, state: state, document: source)
        }
        func draw(_ tool: CaptureTool) throws -> CaptureDocument {
            var result = source
            let mark = CaptureMark(tool: tool, start: CGPoint(x: 12, y: 14), end: CGPoint(x: 80, y: 50))
            let markup = CaptureMarkup(marks: [mark])
            result.markup = try markup.encoded()
            result.composite = try CaptureBitmap.png(MarkupRenderer.render(image, markup))
            return result
        }
        let left = makePin(), right = makePin()
        defer { left.shutdown(); right.shutdown(); controller.flush() }
        left.commitEdit(try draw(.arrow))
        right.commitEdit(try draw(.oval))
        try controller.flushSafely()
        XCTAssertEqual(try store.items().count, 1)
        let recovery = PinRecovery(store: store)
        let drafts = try recovery.restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(drafts.count, 2)
        XCTAssertNotEqual(left.document?.composite, right.document?.composite)
        var newID: UUID?
        controller.onSave = { copy in
            XCTAssertNil(copy.screenRect)
            _ = try store.saveWithImages(LibraryItem(id: copy.id, kind: .capture, markup: copy.markup),
                                         image: copy.composite, original: copy.original)
            newID = copy.id
        }
        controller.saveAsNew(try XCTUnwrap(right.document))
        for _ in 0..<80 where newID == nil { try await Task.sleep(for: .milliseconds(10)) }
        let saved = try XCTUnwrap(store.item(id: XCTUnwrap(newID)))
        XCTAssertNotEqual(saved.id, base.id)
        XCTAssertEqual(saved.originalID, base.originalID)
        XCTAssertEqual(try CaptureMarkup.decode(saved.markup).marks.map(\.tool), [.oval])
        XCTAssertEqual(try CaptureMarkup.decode(left.document?.markup).marks.map(\.tool), [.arrow])
        XCTAssertEqual(try store.items().count, 2)
        XCTAssertEqual(try store.item(id: base.id)?.ocr, base.ocr)
        XCTAssertNil(try store.item(id: base.id)?.markup)
        try recovery.remove(right.id)
        let remaining = try recovery.restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(remaining.map { $0.0.id }, [left.id])
        XCTAssertEqual(remaining.first?.1?.markup, left.document?.markup)
    }

    @MainActor func testRemovedICCProfileAutomaticallyRestoresOriginalAndSampler() async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let controller = try PinController(store: LibraryStore(root: root))
        let profile = URL(fileURLWithPath: "/System/Library/ColorSync/Profiles/Generic CMYK Profile.icc")
        guard FileManager.default.fileExists(atPath: profile.path) else { throw XCTSkip("系统缺少通用 CMYK 配置") }
        let proof = root.appendingPathComponent("Test.icc")
        try FileManager.default.copyItem(at: profile, to: proof)
        let bytes = try CaptureBitmap.png(samples())
        let document = CaptureDocument(original: bytes, composite: bytes)
        let placement = PinPlacement(CGRect(x: 10, y: 30, width: 200, height: 160), screens: screens)
        let session = PinSession(controller: controller, state: PinState(placement: placement, hidden: true), document: document)
        defer { controller.stopSampling(); session.shutdown(); controller.flush() }
        var message = ""
        controller.onMessage = { message = $0 }
        controller.selectSamplingSource(session)
        session.add(PinSample(x: 1, y: 2))
        session.apply(effect: .proof, profile: proof)
        await session.waitForPreview()
        XCTAssertNotNil(session.palette.first)
        XCTAssertEqual(session.state.sampling.effect, .proof)
        XCTAssertNotEqual(session.palette.first?.hex, "#FF0000")
        try FileManager.default.removeItem(at: proof)
        for _ in 0..<100 where session.state.sampling.effect == .proof {
            try await Task.sleep(for: .milliseconds(15))
        }
        XCTAssertEqual(session.state.sampling.effect, .original)
        XCTAssertNil(session.state.sampling.profile)
        XCTAssertEqual(session.palette.map(\.hex), ["#FF0000"])
        XCTAssertTrue(message.contains("ICC"))
        XCTAssertFalse(session.panel.isVisible || session.tools.isVisible)
    }

    func testSpanningSelectionKeepsPointCoordinatesAcrossPrimaryDisplayChanges() throws {
        let selection = CGRect(x: -168, y: -265, width: 445, height: 401)
        let placement = PinPlacement(selection, screens: screens, fromCapture: true)
        XCTAssertEqual(placement.captureLayout?.count, 3)
        XCTAssertEqual(placement.resolved(on: screens), selection)
        let translated = screens.map { PinScreen(id: $0.id, area: $0.area.offsetBy(dx: 2160, dy: 1680)) }
        XCTAssertEqual(placement.resolved(on: translated), selection.offsetBy(dx: 2160, dy: 1680))
        let disconnected = [screens[0], screens[1]]
        let fallback = placement.resolved(on: disconnected)
        XCTAssertTrue(disconnected.contains { $0.area.contains(fallback) })
        XCTAssertEqual(placement.resolved(on: screens), selection)
        var state = PinState(placement: placement)
        let moved = CGRect(x: -1000, y: 10, width: 445, height: 401)
        state.rememberMove(moved, screens: disconnected)
        XCTAssertEqual(state.placement.resolved(on: screens), moved)
        XCTAssertNil(state.placement.captureLayout)
    }

    func testFoldedIconReopensOnChosenScreenAndIgnoresTemporaryFallback() throws {
        let original = CGRect(x: 128, y: 450, width: 780, height: 680)
        let small = CGRect(x: 128, y: original.maxY - 48, width: 48, height: 48)
        var state = PinState(placement: PinPlacement(original, screens: screens),
                             icon: PinPlacement(small, screens: screens), opacity: 0.7, pass: true)
        state.sampling.effect = .gray
        XCTAssertFalse(state.allowsPass)
        var rotated = screens
        rotated[0].area = CGRect(x: 0, y: 0, width: 2160, height: 3840)
        XCTAssertNotEqual(state.icon?.resolved(on: rotated), small)
        XCTAssertEqual(state.placement.resolved(on: screens), original)
        // The expanded rectangle would mostly overlap the lower display unless
        // the icon's host screen is chosen before clamping the image.
        let dragged = CGRect(x: -50, y: -1640, width: 48, height: 48)
        state.rememberMove(dragged, screens: screens)
        let data = try PropertyListEncoder().encode(state)
        var restored = try PropertyListDecoder().decode(PinState.self, from: data)
        let fallback = try XCTUnwrap(restored.icon?.resolved(on: [screens[0]]))
        XCTAssertTrue(screens[0].area.contains(fallback))
        XCTAssertEqual(restored.icon?.resolved(on: screens), dragged)
        restored.icon = nil
        let expanded = restored.placement.resolved(on: screens)
        XCTAssertEqual(expanded.size, original.size)
        XCTAssertTrue(screens[1].area.contains(expanded))
        XCTAssertTrue(restored.allowsPass)
        XCTAssertEqual(restored.opacity, 0.7)
        XCTAssertEqual(restored.sampling.effect, .gray)
    }

    func testInspectorAndLoupeAvoidControlAndDisplayGaps() {
        let pin = CGRect(x: 1700, y: -1200, width: 390, height: 470)
        let previous = CGRect(x: -1800, y: 100, width: 330, height: 535)
        let screen = screens[2]
        let new = screen.inspector(current: previous, anchor: pin)
        XCTAssertTrue(screen.area.contains(new))
        XCTAssertFalse(new.intersects(pin))
        let manual = CGRect(x: 53, y: -1460, width: 330, height: 535)
        XCTAssertEqual(screen.inspector(current: manual, anchor: pin), manual)
        let anchor = CGPoint(x: pin.maxX - 3, y: pin.midY)
        let loupe = screen.loupe(at: anchor, avoiding: [new])
        XCTAssertTrue(screen.area.contains(loupe))
        XCTAssertFalse(loupe.intersects(new))
        XCTAssertFalse(loupe.contains(anchor))
        for (index, point) in [(1, CGPoint(x: -5, y: -1679)), (2, CGPoint(x: 2555, y: -5))] {
            let host = screens[index]
            let frame = host.loupe(at: point, avoiding: [])
            XCTAssertTrue(host.area.contains(frame))
            XCTAssertFalse(frame.contains(point))
        }
    }

    func testMarkerOffsetAndPixelMappingAtFractionalScale() throws {
        let raster = try PinRaster(image: samples(), masks: [])
        let bounds = CGRect(x: -920, y: -1630, width: 311.625, height: 226.375)
        for y in 0..<raster.height {
            for x in 0..<raster.width {
                let p = PinSample(x: x, y: y)
                XCTAssertEqual(raster.pixel(at: raster.point(p, in: bounds), in: bounds), p)
            }
        }
        let sample = PinSample(x: 6, y: 3)
        var state = PinSampling(points: [sample])
        let center = raster.point(sample, in: bounds)
        let edge = CGPoint(x: center.x + 7, y: center.y)
        let hit = try XCTUnwrap(raster.marker(at: edge, in: bounds, sampling: state))
        let actual = CGPoint(x: edge.x + hit.offset.x, y: edge.y + hit.offset.y)
        XCTAssertEqual(raster.pixel(at: actual, in: bounds), sample)
        let nudged = CGPoint(x: actual.x + bounds.width / CGFloat(raster.width), y: actual.y)
        XCTAssertEqual(raster.pixel(at: nudged, in: bounds), PinSample(x: 7, y: 3))
        state.visible = false
        XCTAssertNil(raster.marker(at: edge, in: bounds, sampling: state))
    }

    @MainActor func testOffscreenSamplerSwitchPreservesPointsAndRejectsMaskedOutput() async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let controller = try PinController(store: LibraryStore(root: root))
        let bytes = try CaptureBitmap.png(samples())
        let original = CaptureDocument(original: bytes, composite: bytes)
        var masked = original
        masked.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 0.5, height: 1)]).encoded()
        let placement = PinPlacement(CGRect(x: 0, y: 0, width: 352, height: 264), screens: screens)
        let a = PinSession(controller: controller, state: PinState(placement: placement, hidden: true), document: original)
        let b = PinSession(controller: controller, state: PinState(placement: placement, hidden: true), document: masked)
        defer { controller.stopSampling(); a.shutdown(); b.shutdown(); controller.flush() }
        XCTAssertFalse(a.panel.styleMask.contains(.titled))
        controller.selectSamplingSource(a)
        a.add(PinSample(x: 2, y: 2))
        let right = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [],
            timestamp: 0, windowNumber: 0, context: nil, characters: "", charactersIgnoringModifiers: "",
            isARepeat: false, keyCode: 124))
        XCTAssertTrue(a.sampleKey(right))
        XCTAssertEqual(a.state.sampling.points, [PinSample(x: 3, y: 2)])
        a.state.sampling.visible = false
        a.apply(effect: .gray)
        await a.waitForPreview()
        XCTAssertNotNil(a.palette.first)
        XCTAssertNotEqual(a.palette.first?.hex, "#FF0000")
        a.state.sampling.original = true
        a.render()
        await a.waitForPreview()
        XCTAssertEqual(a.palette.first?.hex, "#FF0000")
        b.state.sampling.points = [PinSample(x: 2, y: 2)]
        controller.selectSamplingSource(b)
        XCTAssertNil(a.raster)
        XCTAssertTrue(b.palette.isEmpty)
        XCTAssertThrowsError(try b.palettePNG())
        b.add(PinSample(x: 14, y: 11))
        XCTAssertEqual(b.palette.map(\.hex), ["#00FF00"])
        b.state.sampling.automatic = true
        b.refreshPalette()
        controller.selectSamplingSource(a)
        await a.waitForPreview()
        await Task.yield()
        XCTAssertTrue(b.automaticColors.isEmpty)
        XCTAssertFalse(a.state.sampling.visible)
        XCTAssertEqual(a.state.sampling.effect, .gray)
        XCTAssertEqual(a.palette.map(\.hex), ["#FF0000"])
        XCTAssertEqual(b.state.sampling.effect, .original)
        XCTAssertTrue(b.state.sampling.automatic)
        XCTAssertFalse(a.panel.isVisible || b.panel.isVisible || a.tools.isVisible || b.tools.isVisible)
    }

    func testGuidesCompareClosestEdgesWithoutMovingEitherWindow() {
        let area = screens[1].area
        let moving = CGRect(x: -2000, y: -1679, width: 400, height: 300)
        let previous = PinPlacement(moving, screens: screens)
        let near = CGRect(x: -1598, y: -1678, width: 400, height: 360)
        let other = near.offsetBy(dx: 2, dy: 3)
        let guides = PinAlignment.guides(for: moving, near: [other, near], within: area)
        XCTAssertEqual(guides.count, 2)
        XCTAssertEqual(guides.first?.midX, near.minX)
        XCTAssertEqual(guides.last?.midY, near.minY)
        XCTAssertTrue(guides.allSatisfy { area.contains($0) })
        XCTAssertEqual(previous.frame, moving)
        XCTAssertEqual(moving.maxX, near.minX - 2)
        XCTAssertTrue(PinAlignment.guides(for: moving, near: [near.offsetBy(dx: 105, dy: 12)], within: area).isEmpty)
        XCTAssertTrue(PinAlignment.guides(for: moving, near: [near.offsetBy(dx: 0, dy: 500)], within: area).isEmpty)
        XCTAssertTrue(PinAlignment.guides(for: moving, near: [near], within: screens[0].area).isEmpty)
    }

    @MainActor func testGuidesNeverReceiveClicksOrJoinSamplingAndRecording() async {
        let placement = PinPlacement(CGRect(x: 45, y: 80, width: 200, height: 480), screens: screens)
        var pin = PinState(placement: placement)
        func allowed(sampling: Bool = false, editing: Bool = false, capture: Bool = false) -> Bool {
            PinAlignment.eligible(pin, sampling: sampling, editing: editing, captureActive: capture)
        }
        XCTAssertTrue(allowed())
        XCTAssertFalse(allowed(sampling: true))
        XCTAssertFalse(allowed(editing: true))
        XCTAssertFalse(allowed(capture: true))
        pin.pass = true
        XCTAssertFalse(allowed())
        pin.pass = false
        pin.hidden = true
        XCTAssertFalse(allowed())
        pin.hidden = false
        pin.icon = placement
        XCTAssertFalse(allowed())
        pin.icon = nil
        pin.text = "贴文"
        XCTAssertFalse(allowed())
        _ = NSApplication.shared
        let panel = PinAlignment.panel()
        defer { panel.close() }
        XCTAssertFalse(panel.isVisible)
        XCTAssertTrue(panel.ignoresMouseEvents)
        XCTAssertFalse(panel.canBecomeKey)
        XCTAssertFalse(panel.canBecomeMain)
        XCTAssertFalse(panel.hasShadow)
    }

    func testNegativeCoordinatesAndDisconnectedScreenRestore() throws {
        let frame = CGRect(x: -800, y: -1678, width: 425, height: 320)
        let placement = PinPlacement(frame, screens: screens)
        XCTAssertEqual(placement.screenID, "portrait")
        XCTAssertEqual(placement.resolved(on: screens), frame)
        let available = [screens[0], screens[2]]
        let moved = placement.resolved(on: available)
        XCTAssertTrue(available.contains { $0.area.contains(moved) })
        XCTAssertEqual(placement.resolved(on: screens), frame)
        var rotated = screens
        rotated[1].area = CGRect(x: 3840, y: 0, width: 3840, height: 2160)
        XCTAssertTrue(rotated[1].area.contains(placement.resolved(on: rotated)))
        let gap = PinPlacement(CGRect(x: 2700, y: -870, width: 90, height: 90), screens: screens)
        XCTAssertTrue(screens.contains { $0.area.contains(gap.resolved(on: screens)) })
        let toolbar = rotated[1].toolbar(size: CGSize(width: 310, height: 42),
                                         anchor: CGRect(x: 3840, y: 2100, width: 80, height: 50))
        XCTAssertTrue(rotated[1].area.contains(toolbar))
        XCTAssertLessThan(toolbar.maxY, 2100)
        let wide = CGRect(x: -1990, y: 1200, width: 1950, height: 455)
        let inspector = screens[1].inspector(size: CGSize(width: 330, height: 535), anchor: wide)
        XCTAssertTrue(screens[1].area.contains(inspector))
        XCTAssertFalse(inspector.intersects(wide))
    }

    private func samples() throws -> CGImage {
        let ctx = try CaptureBitmap.context(CGSize(width: 16, height: 12))
        ctx.setFillColor(CaptureColor(red: 1, green: 0, blue: 0).color)
        ctx.fill(CGRect(x: 0, y: 4, width: 16, height: 8))
        ctx.setFillColor(CaptureColor(red: 0, green: 1, blue: 0).color)
        ctx.fill(CGRect(x: 5, y: 0, width: 11, height: 4))
        return try XCTUnwrap(ctx.makeImage())
    }

    func testMaskedPixelsAndTransparentGapsNeverEnterPalette() throws {
        let image = try samples()
        let mask = CGRect(x: 0, y: 0, width: 1, height: 0.5)
        let markup = CaptureMarkup(sealedMasks: [mask])
        let raster = try PinRaster(image: image, masks: markup.masks(size: image.captureSize))
        XCTAssertNil(raster.color(at: PinSample(x: 0, y: 0)))
        XCTAssertNil(raster.color(at: PinSample(x: 0, y: 11)))
        XCTAssertEqual(raster.color(at: PinSample(x: 15, y: 11))?.hex, "#00FF00")
        XCTAssertTrue(raster.palette(in: CGRect(x: 0, y: 0, width: 12, height: 5)).isEmpty)
        XCTAssertEqual(raster.palette().map(\.hex), ["#00FF00", "#FF0000"])
        let raw = try PinRaster(image: image, masks: [])
        XCTAssertEqual(raw.palette().map(\.hex), ["#FF0000", "#00FF00"])
        XCTAssertEqual(raw.color(at: PinSample(x: 0, y: 0))?.pinString(.rgb), "rgb(255, 0, 0)")
    }

    func testCustomEffectUsedForPointAndPaletteWithoutChangingMarkupOrSource() throws {
        struct BlueFilter: PinColorAdapter {
            func preview(_ source: CGImage, settings: PinSampling) throws -> CGImage {
                let canvas = try CaptureBitmap.context(source.captureSize)
                canvas.setFillColor(CaptureColor(red: 0, green: 0, blue: 1).color)
                canvas.fill(CGRect(origin: .zero, size: source.captureSize))
                return try XCTUnwrap(canvas.makeImage())
            }
        }
        let source = try samples()
        let before = try CaptureBitmap.png(source)
        let markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 0.5, height: 1)]).encoded()
        let settings = PinSampling(effect: .gray)
        let raster = try BlueFilter().raster(source, settings: settings, markup: markup)
        XCTAssertNil(raster.color(at: PinSample(x: 0, y: 0)))
        XCTAssertEqual(raster.color(at: PinSample(x: 14, y: 2))?.hex, "#0000FF")
        XCTAssertEqual(raster.palette().map(\.hex), ["#0000FF"])
        var original = settings
        original.original = true
        let raw = try BlueFilter().raster(source, settings: original, markup: markup)
        XCTAssertEqual(raw.color(at: PinSample(x: 14, y: 2))?.hex, "#FF0000")
        XCTAssertEqual(try CaptureBitmap.png(source), before)
        XCTAssertEqual(try CaptureMarkup.decode(markup).sealedMasks.count, 1)
    }

    func testGrayProofAndOriginalUseIndependentBuffers() throws {
        let raw = try samples()
        let gray = try PinColorSync().preview(raw, settings: PinSampling(effect: .gray))
        let point = PinSample(x: 2, y: 2)
        let neutral = try XCTUnwrap(PinRaster(image: gray, masks: []).color(at: point))
        XCTAssertEqual(neutral.bytes[0], neutral.bytes[1], accuracy: 1)
        XCTAssertEqual(neutral.bytes[0], neutral.bytes[2], accuracy: 1)
        XCTAssertThrowsError(try PinColorSync().preview(raw, settings: PinSampling(effect: .proof)))
        let file = URL(fileURLWithPath: "/System/Library/ColorSync/Profiles/Generic CMYK Profile.icc")
        guard FileManager.default.fileExists(atPath: file.path) else { throw XCTSkip("系统未安装通用 CMYK 配置") }
        let preview = try PinColorSync().preview(raw, settings: PinSampling(effect: .proof, profile: file))
        let proof = try PinRaster(image: preview, masks: [])
        let ink = try XCTUnwrap(proof.color(at: point))
        XCTAssertNotEqual(ink.hex, "#FF0000")
        XCTAssertNil(proof.color(at: PinSample(x: 2, y: 11)))
        XCTAssertEqual(try PinRaster(image: raw, masks: []).color(at: point)?.hex, "#FF0000")
        XCTAssertThrowsError(try PinColorSync().preview(raw, settings: PinSampling(effect: .proof,
                                                                profile: file.appendingPathComponent("missing"))))
    }

    func testPalettePNGRespectsManualOrderAndDuplicates() throws {
        let colors = [CaptureColor(red: 0, green: 1, blue: 0), CaptureColor(red: 1, green: 0, blue: 0)]
        let png = try PinPaletteImage.render(colors + [colors[0]], includeHex: false)
        let image = try CaptureBitmap.image(png)
        XCTAssertEqual(image.width, image.height * 3)
        let raster = try PinRaster(image: image, masks: [])
        let actual = [0, 1, 2].map { raster.color(at: PinSample(x: $0 * image.height + 20, y: 15))?.hex }
        XCTAssertEqual(actual, ["#00FF00", "#FF0000", "#00FF00"])
        XCTAssertThrowsError(try PinPaletteImage.render([], includeHex: false))
    }

    func testPerWindowRecoveryCopySurvivesRemovalOfSource() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = try LibraryStore(root: root)
        let bytes = try CaptureBitmap.png(samples())
        let item = try store.saveWithImages(LibraryItem(kind: .capture), image: bytes)
        let placement = PinPlacement(CGRect(x: -800, y: -100, width: 300, height: 170), screens: screens)
        let markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 0.1, height: 1)]).encoded()
        let image = CaptureDocument(original: bytes, composite: bytes, markup: markup)
        var first = PinState(sourceID: item.id, placement: placement)
        first.pass = true
        first.sampling.points = [PinSample(x: 5, y: 7)]
        first.sampling.region = CGRect(x: 1, y: 2, width: 5, height: 7)
        let second = PinState(sourceID: item.id, placement: placement)
        let recovery = PinRecovery(store: store)
        try recovery.save(first, document: image)
        try recovery.save(second, document: image)
        first.hidden = true
        first.icon = placement
        XCTAssertFalse(first.allowsPass)
        try recovery.save(first, document: nil)
        try store.delete(id: item.id)
        let volume = try XCTUnwrap(store.volumes().first)
        XCTAssertEqual(try store.purgePending(volumeID: volume.id), 1)
        try recovery.remove(second.id)
        let reopened = PinRecovery(store: try LibraryStore(root: root))
        let windows = try reopened.restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(windows.count, 1)
        let saved = try XCTUnwrap(windows.first)
        XCTAssertEqual(saved.0.id, first.id)
        XCTAssertEqual(saved.0.sampling.points, first.sampling.points)
        XCTAssertEqual(saved.0.sampling.region, first.sampling.region)
        XCTAssertTrue(saved.0.hidden && saved.0.folded && saved.0.pass)
        XCTAssertEqual(saved.1?.original, bytes)
        XCTAssertEqual(saved.1?.markup, markup)
        try reopened.remove(first.id)
        XCTAssertTrue(try reopened.restore { XCTFail($0.localizedDescription) }.isEmpty)
    }

    func testFailedPinCopyRetriesWithLatestStateAndClosedPinsStayClosed() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let image = try CaptureBitmap.png(samples())
        let doc = CaptureDocument(original: image, composite: image)
        let placement = PinPlacement(CGRect(x: 60, y: 55, width: 300, height: 240), screens: screens)
        var pin = PinState(placement: placement)
        try store.db.run("PRAGMA query_only=ON")
        XCTAssertThrowsError(try recovery.save(pin, document: doc))
        pin.opacity = 0.65
        XCTAssertThrowsError(try recovery.save(pin, document: nil))
        XCTAssertThrowsError(try recovery.retryFailedWrites())
        try store.db.run("PRAGMA query_only=OFF")
        try recovery.retryFailedWrites()
        let restored = try XCTUnwrap(recovery.restore { XCTFail($0.localizedDescription) }.first)
        XCTAssertEqual(restored.0.opacity, 0.65)
        XCTAssertEqual(restored.1?.original, image)
        try store.db.run("PRAGMA query_only=ON")
        XCTAssertThrowsError(try recovery.save(pin, document: doc))
        XCTAssertThrowsError(try recovery.remove(pin.id))
        try store.db.run("PRAGMA query_only=OFF")
        try recovery.retryFailedWrites()
        XCTAssertTrue(try recovery.restore { XCTFail($0.localizedDescription) }.isEmpty)
        XCTAssertTrue(try store.values(namespace: "pin-document").isEmpty)
    }

    func testPinOnlySnapshotKeepsIndependentTextAndEditableImageAfterSourceDeletion() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let image = try CaptureBitmap.png(samples())
        let clip = try store.saveWithImages(LibraryItem(kind: .clipboard), image: image)
        let placement = PinPlacement(CGRect(x: -480, y: 50, width: 300, height: 240), screens: screens)
        let pin = PinState(sourceID: clip.id, placement: placement)
        let text = PinState(text: "独立贴文", placement: placement)
        let markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 0.25, height: 1)]).encoded()
        try recovery.save(pin, document: CaptureDocument(original: image, composite: image, markup: markup))
        try recovery.save(text, document: nil)
        try store.delete(id: clip.id)
        try store.purgePending(volumeID: XCTUnwrap(store.volumes().first?.id))
        let snapshot = try store.backup(to: root.appendingPathComponent("backup"), includeImages: false)
        let restored = try LibraryStore.restore(from: snapshot, to: root.appendingPathComponent("restored"))
        let pins = try PinRecovery(store: restored).restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(pins.count, 2)
        XCTAssertEqual(pins.first { $0.0.id == text.id }?.0.text, text.text)
        let doc = try XCTUnwrap(pins.first { $0.0.id == pin.id }?.1)
        XCTAssertEqual(doc.original, image)
        XCTAssertEqual(doc.markup, markup)
        XCTAssertTrue(try restored.items().isEmpty)
    }
}
