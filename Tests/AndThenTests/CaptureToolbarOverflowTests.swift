import AppKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor final class CaptureToolbarOverflowTests: XCTestCase {
    private func makeScene() throws -> (CaptureController, MarkupCanvas) {
        _ = NSApplication.shared
        let name = "capture-overflow-\(UUID())"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        addTeardownBlock { UserDefaults(suiteName: name)?.removePersistentDomain(forName: name) }
        let owner = CaptureController(defaults: defaults)
        owner.preferences.tools = CaptureTool.allCases
        let size = CGSize(width: 320, height: 220)
        let context = try CaptureBitmap.context(size)
        let editor = MarkupCanvas(image: try XCTUnwrap(context.makeImage()))
        owner.prepareEditor(editor, on: CaptureScreen(id: 4, frame: CGRect(origin: .zero, size: size), scale: 1))
        return (owner, editor)
    }

    func testPickerUsesDisplayedCustomKeyWhenCanvasIsNotFirstResponder() async throws {
        let (owner, editor) = try makeScene()
        defer { owner.cancel() }
        XCTAssertNil(owner.preferences.bind(.tool(.mosaic), to: "Q"))
        XCTAssertNil(owner.preferences.bind(.tool(.rectangle), to: ""))
        editor.tool = .rectangle
        editor.begin(at: CGPoint(x: 10, y: 10), clicks: 1)
        editor.end(at: CGPoint(x: 50, y: 60), shift: false)
        let picker = MarkupToolPicker(canvas: editor, keys: owner.preferences.keys) { editor.tool = $0 }
        let host = NSHostingView(rootView: picker)
        let panel = ToolPanel(key: true)
        defer { panel.close() }
        panel.contentView = host
        panel.setContentSize(host.fittingSize)
        host.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(80))
        // Dispatch to the detached view only. No key event enters NSApp.
        func key(_ letter: String, code: UInt16, flags: NSEvent.ModifierFlags = []) throws -> Bool {
            let e = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: flags,
                timestamp: 1, windowNumber: panel.windowNumber, context: nil, characters: letter,
                charactersIgnoringModifiers: letter, isARepeat: false, keyCode: code))
            return host.performKeyEquivalent(with: e)
        }
        XCTAssertFalse(try key("r", code: 15))
        XCTAssertFalse(try key("m", code: 46))
        XCTAssertTrue(try key("z", code: 6, flags: .command))
        XCTAssertTrue(editor.editableMarks.isEmpty)
        // SwiftUI publishes the newly enabled redo button on the next layout.
        try await Task.sleep(for: .milliseconds(50))
        host.layoutSubtreeIfNeeded()
        XCTAssertTrue(editor.canRedo)
        XCTAssertTrue(try key("Z", code: 6, flags: [.command, .shift]))
        XCTAssertEqual(editor.editableMarks.count, 1)
        XCTAssertTrue(try key("q", code: 12))
        XCTAssertEqual(editor.tool, .mosaic)
        host.layoutSubtreeIfNeeded()
        XCTAssertFalse(panel.isVisible)
        try saveSnapshot(host, name: "picker-remapped")
    }

    func testConfirmationPositionWhenDrawingCorrectionAppears() async throws {
        let (owner, editor) = try makeScene()
        defer { owner.cancel() }
        let host = NSHostingView(rootView: CaptureFloatingBar(owner: owner, compact: false))
        let panel = ToolPanel(key: true)
        defer { panel.close() }
        panel.contentView = host
        editor.tool = .pen
        let size = host.fittingSize
        panel.setContentSize(size)
        host.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(80))
        try saveSnapshot(host, name: "full-pen")
        editor.begin(at: CGPoint(x: 5, y: 36), clicks: 1)
        for i in 1...5 { editor.move(to: CGPoint(x: 5 + i * 12, y: 36), shift: false) }
        editor.end(at: CGPoint(x: 90, y: 36), shift: false)
        XCTAssertEqual(editor.correction, .line)
        host.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(80))
        try saveSnapshot(host, name: "full-correction")
        XCTAssertEqual(host.fittingSize, size)
        XCTAssertEqual(host.bounds.size, size)
        XCTAssertLessThan(size.width, 650)
        host.rootView = CaptureFloatingBar(owner: owner, compact: true)
        editor.tool = .mosaic
        panel.setContentSize(host.fittingSize)
        host.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(270))
        XCTAssertLessThan(host.bounds.width, 240)
        try saveSnapshot(host, name: "narrow-mosaic")
        XCTAssertFalse(panel.isVisible)
    }

    func testNarrowFreeStripAlongsideTallSelectionCanFitCompactControls() throws {
        let (owner, _) = try makeScene()
        defer { owner.cancel() }
        let bounds = CGRect(x: -760, y: 62, width: 760, height: 1080)
        let host = NSHostingView(rootView: CaptureFloatingBar(owner: owner, compact: false))
        let panel = ToolPanel(key: true)
        defer { panel.close() }
        panel.contentView = host
        for x in [bounds.minX, bounds.minX + 240] {
            host.rootView = CaptureFloatingBar(owner: owner, compact: false)
            let selection = CGRect(x: x, y: bounds.minY, width: 520, height: 1080)
            let frame = CaptureBarPlacement.fit(host, in: bounds, avoiding: selection)
            XCTAssertTrue(bounds.contains(frame))
            XCTAssertFalse(frame.intersects(selection))
            XCTAssertTrue(host.rootView.compact)
            XCTAssertEqual(frame.size, host.fittingSize)
            XCTAssertFalse(panel.isVisible)
        }
        for selection in [bounds, bounds.insetBy(dx: 30, dy: 0), bounds.insetBy(dx: 0, dy: 100)] {
            host.rootView = CaptureFloatingBar(owner: owner, compact: false)
            let frame = CaptureBarPlacement.fit(host, in: bounds, avoiding: selection)
            XCTAssertFalse(host.rootView.compact)
            XCTAssertEqual(frame.size, host.fittingSize)
        }
    }
}
