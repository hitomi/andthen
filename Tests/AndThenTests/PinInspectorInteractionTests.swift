import AppKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor final class PinInspectorInteractionTests: XCTestCase {
    private func withInspector(
        _ check: (PinSession, PinPanel) async throws -> Void
    ) async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let owner = PinController(store: try LibraryStore(root: root))
        let screen = PinScreen(id: "portrait", area: CGRect(x: -920, y: -320, width: 920, height: 1440))
        let placement = PinPlacement(CGRect(x: -440, y: -80, width: 360, height: 240), screens: [screen])
        let ctx = try CaptureBitmap.context(CGSize(width: 180, height: 120))
        ctx.setFillColor(CGColor(srgbRed: 0.1, green: 0.4, blue: 0.42, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: 180, height: 120))
        ctx.setFillColor(CGColor(srgbRed: 0.98, green: 0.67, blue: 0.34, alpha: 1))
        ctx.fill(CGRect(x: 78, y: 0, width: 2, height: 120))
        ctx.clear(CGRect(x: 80, y: 0, width: 1, height: 120))
        let bytes = try CaptureBitmap.png(XCTUnwrap(ctx.makeImage()))
        let pin = PinSession(controller: owner, state: PinState(placement: placement, hidden: true),
            document: CaptureDocument(original: bytes, composite: bytes))
        let panel = PinPanel()
        defer {
            XCTAssertFalse(pin.panel.isVisible || pin.tools.isVisible || panel.isVisible || panel.isKeyWindow)
            panel.contentViewController = nil
            panel.close()
            owner.stopSampling()
            pin.shutdown()
            owner.flush()
        }
        owner.onCopyText = { _ in XCTFail("选择、微调与恢复位置均不得复制") }
        XCTAssertTrue(owner.selectSamplingSource(pin))
        await pin.waitForPreview()
        pin.state.sampling.points = (0..<80).map { PinSample(x: $0, y: 64) }
        pin.state.sampling.format = .rgb
        pin.select(79)
        let host = NSHostingController(rootView: PinInspector(session: pin, profiles: []))
        host.sizingOptions = []
        panel.contentViewController = host
        panel.setContentSize(CGSize(width: 350, height: 530))
        try await settle(panel)
        try await check(pin, panel)
    }

    private func settle(_ panel: PinPanel, snapshot: String? = nil) async throws {
        let root = try XCTUnwrap(panel.contentViewController?.view)
        for _ in 0..<6 {
            root.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertFalse(panel.isVisible)
        if let snapshot { try saveSnapshot(root, name: "pin-inspector-" + snapshot) }
    }

    private func scrollers(_ panel: PinPanel) throws -> [NSScrollView] {
        func find(_ view: NSView) -> [NSScrollView] {
            if let scroll = view as? NSScrollView { return [scroll] }
            return view.subviews.flatMap(find)
        }
        return find(try XCTUnwrap(panel.contentView))
    }

    private func browseAway(_ panel: PinPanel) async throws {
        let list = try XCTUnwrap(scrollers(panel).first { $0.bounds.height > 50 })
        for _ in 0..<3 {
            for scroll in try scrollers(panel) {
                if scroll !== list && (scroll.documentView?.frame.width ?? 0) <= scroll.contentSize.width { continue }
                let point = scroll === list ? CGPoint(x: 0, y: 690) : CGPoint(x: 690, y: 0)
                scroll.contentView.scroll(to: point)
                scroll.reflectScrolledClipView(scroll.contentView)
            }
            try await Task.sleep(for: .milliseconds(36))
        }
        try await settle(panel, snapshot: "browse")
        XCTAssertEqual(list.documentVisibleRect.minY, 690, accuracy: 2)
    }

    private func checkLastPoint(_ panel: PinPanel) throws {
        let scrolls = try scrollers(panel)
        XCTAssertEqual(scrolls.count, 2)
        for scroll in scrolls {
            let doc = try XCTUnwrap(scroll.documentView)
            XCTAssertEqual(scroll.documentVisibleRect.maxY, doc.frame.height, accuracy: 2)
            XCTAssertEqual(scroll.documentVisibleRect.maxX, doc.frame.width, accuracy: 2)
        }
    }

    func testReturningToManualRestoresListEvenAfterBrowsingOtherRows() async throws {
        try await withInspector { pin, panel in
            pin.state.sampling.automatic = true
            pin.refreshPalette()
            try await settle(panel)
            try await browseAway(panel)
            pin.state.sampling.automatic = false
            pin.refreshPalette()
            try await settle(panel, snapshot: "restore-manual")
            XCTAssertEqual(pin.state.sampling.selected, 79)
            try checkLastPoint(panel)
        }
    }

    func testNarrowingRevealsTheSelectedRowAndItsSwatchAfterBrowsing() async throws {
        try await withInspector { pin, panel in
            try await browseAway(panel)
            panel.setContentSize(CGSize(width: 300, height: 530))
            try await settle(panel, snapshot: "resize-both")
            XCTAssertEqual(pin.state.sampling.selected, 79)
            try checkLastPoint(panel)
        }
    }

    func testReselectingCurrentMarkerAfterBrowsingRevealsBothViews() async throws {
        try await withInspector { pin, panel in
            try await browseAway(panel)
            pin.select(79)
            try await settle(panel, snapshot: "reselect")
            XCTAssertEqual(pin.state.sampling.selected, 79)
            try checkLastPoint(panel)
        }
    }

    func testLoupeSourceAndRGBColumnsStayStillOverBlackAndWhitePixels() async throws {
        _ = NSApplication.shared
        let context = try CaptureBitmap.context(CGSize(width: 2, height: 1))
        for x in 0...1 {
            context.setFillColor(CGColor(gray: CGFloat(x), alpha: 1))
            context.fill(CGRect(x: x, y: 0, width: 1, height: 1))
        }
        let raster = try PinRaster(image: XCTUnwrap(context.makeImage()), masks: [])
        let panel = PinPanel()
        panel.appearance = NSAppearance(named: .aqua)
        defer {
            panel.contentViewController = nil
            panel.close()
        }
        var starts = [Int]()
        for x in 0...1 {
            let point = PinSample(x: x, y: 0)
            let lens = PinLoupe(raster: raster, point: point, source: "当前预览")
            let host = NSHostingController(rootView: lens.background(Color.white))
            host.sizingOptions = []
            panel.contentViewController = host
            panel.setContentSize(CGSize(width: 164, height: 196))
            try await settle(panel, snapshot: "lens-\(x)")
            let view = host.view
            let rep = try XCTUnwrap(view.bitmapImageRepForCachingDisplay(in: view.bounds))
            view.cacheDisplay(in: view.bounds, to: rep)
            let scale = CGFloat(rep.pixelsWide) / view.bounds.width
            // Find the leading edge of the source caption in the second line.
            let start = (14..<72).first { column in
                (171..<182).contains { row in
                    let ink = rep.colorAt(x: Int(CGFloat(column) * scale), y: Int(CGFloat(row) * scale))
                    return (ink?.usingColorSpace(.sRGB)?.redComponent ?? 1) < 0.5
                }
            }
            starts.append(try XCTUnwrap(start))
        }
        XCTAssertEqual(starts[0], starts[1], accuracy: 1)
    }

    func testHiddenMarkersCanCrossAnUnavailablePixelWithoutCopyingItsOldValue() async throws {
        try await withInspector { pin, panel in
            pin.state.sampling.visible = false
            let previous = try XCTUnwrap(pin.palette.last)
            let stale = PinColorCopy.swatch(79, previous)
            let right = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [],
                timestamp: 0, windowNumber: 0, context: nil, characters: "", charactersIgnoringModifiers: "",
                isARepeat: false, keyCode: 124))
            // Exercise the session's local key handler only. Never post a key event.
            XCTAssertTrue(pin.sampleKey(right))
            try await settle(panel, snapshot: "unavailable-row")
            let point = try XCTUnwrap(pin.state.sampling.points.last)
            XCTAssertEqual(point, PinSample(x: 80, y: 64))
            XCTAssertNil(PinColorCopy.sample(79, point).value(in: pin))
            XCTAssertNil(stale.value(in: pin))
            XCTAssertEqual(pin.palette.count, 79)
            XCTAssertTrue(pin.sampleKey(right))
            try await settle(panel, snapshot: "available-again")
            let next = try XCTUnwrap(pin.state.sampling.points.last)
            XCTAssertEqual(next, PinSample(x: 81, y: 64))
            XCTAssertNotNil(PinColorCopy.sample(79, next).value(in: pin))
            XCTAssertNil(stale.value(in: pin))
            XCTAssertEqual(pin.palette.count, 80)
            XCTAssertFalse(pin.state.sampling.visible)
            try checkLastPoint(panel)
        }
    }
}
