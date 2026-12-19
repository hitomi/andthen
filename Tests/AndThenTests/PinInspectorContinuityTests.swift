import AppKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor final class PinInspectorContinuityTests: XCTestCase {
    private func withPictures(_ check: (PinController, PinSession, PinSession, PinPanel) async throws -> Void)
        async throws
    {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let owner = PinController(store: try LibraryStore(root: root))
        let placement = PinPlacement(CGRect(x: 0, y: 0, width: 360, height: 240), screens: [])
        let ctx = try CaptureBitmap.context(CGSize(width: 64, height: 32))
        ctx.setFillColor(CGColor(srgbRed: 1, green: 0, blue: 0, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: 64, height: 32))
        let data = try CaptureBitmap.png(XCTUnwrap(ctx.makeImage()))
        let doc = CaptureDocument(original: data, composite: data)
        func picture(_ number: Int) -> PinSession {
            PinSession(
                controller: owner, state: PinState(placement: placement, hidden: true), document: doc,
                imageNumber: number)
        }
        let a = picture(1)
        let b = picture(2)
        let panel = PinPanel()
        defer {
            XCTAssertFalse(a.panel.isVisible || b.panel.isVisible || panel.isVisible || panel.isKeyWindow)
            panel.contentViewController = nil
            panel.close()
            a.shutdown()
            b.shutdown()
            owner.flush()
        }
        owner.onCopyText = { _ in XCTFail("切换贴图不能复制") }
        switchTo(a, owner: owner, in: panel)
        a.add(PinSample(x: 12, y: 12))
        panel.setContentSize(CGSize(width: 300, height: 410))
        try await settle(panel)
        try await check(owner, a, b, panel)
    }

    private func settle(_ panel: PinPanel) async throws {
        let view = try XCTUnwrap(panel.contentView)
        for _ in 0..<4 {
            view.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertFalse(panel.isVisible)
    }

    // Retain the native target/action pair like an event already dispatched
    // before the controller replaced its content. Never post a system event.
    private func queuedActions(_ panel: PinPanel) throws -> @MainActor () -> Void {
        @MainActor func find(_ view: NSView) -> [NSSegmentedControl] {
            if let picker = view as? NSSegmentedControl { return [picker] }
            return view.subviews.flatMap(find)
        }
        let pickers = find(try XCTUnwrap(panel.contentView))
        XCTAssertEqual(pickers.count, 2)
        let callbacks = try pickers.map { picker in
            (picker, try XCTUnwrap(picker.action), try XCTUnwrap(picker.target))
        }
        return {
            for (picker, action, target) in callbacks {
                picker.selectedSegment = 1
                XCTAssertTrue(NSApp.sendAction(action, to: target, from: picker))
            }
        }
    }

    private func switchTo(_ pin: PinSession, owner: PinController, in panel: PinPanel) {
        XCTAssertTrue(owner.selectSamplingSource(pin))
        let host = NSHostingController(rootView: PinInspector(session: pin, profiles: []))
        host.sizingOptions = []
        panel.contentViewController = host
        host.view.layoutSubtreeIfNeeded()
    }

    func testQueuedPickerActionsCannotModifyPreviousPinAfterHandoff() async throws {
        try await withPictures { owner, a, b, panel in
            let deliver = try queuedActions(panel)
            switchTo(b, owner: owner, in: panel)
            deliver()
            try await Task.sleep(for: .milliseconds(80))
            XCTAssertFalse(a.state.sampling.original)
            XCTAssertFalse(a.state.sampling.automatic)
            XCTAssertFalse(b.state.sampling.original)
            XCTAssertFalse(b.state.sampling.automatic)
        }
    }

    func testReturningToPinCannotReactivateOldPickerActions() async throws {
        try await withPictures { owner, a, b, panel in
            let deliver = try queuedActions(panel)
            switchTo(b, owner: owner, in: panel)
            switchTo(a, owner: owner, in: panel)
            deliver()
            try await Task.sleep(for: .milliseconds(80))
            XCTAssertFalse(a.state.sampling.original)
            XCTAssertFalse(a.state.sampling.automatic)
        }
    }

    func testRestoredInspectorRejectsEarlierControlsButAllowsCurrentControls() async throws {
        try await withPictures { owner, a, b, panel in
            let old = try queuedActions(panel)
            a.hide(true)
            XCTAssertFalse(a.sampling)
            var resumes = 0
            a.state.hidden = false
            owner.syncSamplingVisibility(a) {
                resumes += 1
                // Follow the restore callback, but keep all test windows offscreen.
                a.state.hidden = true
                switchTo(a, owner: owner, in: panel)
            }
            XCTAssertEqual(resumes, 1)
            old()
            try await settle(panel)
            XCTAssertFalse(a.state.sampling.original)
            XCTAssertFalse(a.state.sampling.automatic)
            let current = try queuedActions(panel)
            current()
            try await settle(panel)
            XCTAssertTrue(a.state.sampling.original)
            XCTAssertTrue(a.state.sampling.automatic)
            XCTAssertEqual(a.state.sampling.points, [PinSample(x: 12, y: 12)])
            XCTAssertFalse(b.state.sampling.original)
            XCTAssertFalse(b.state.sampling.automatic)
        }
    }
}
