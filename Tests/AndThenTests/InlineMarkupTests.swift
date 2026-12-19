import AppKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor final class InlineMarkupTests: XCTestCase {
    private let size = CGSize(width: 720, height: 400)

    private func bitmap() throws -> CGImage {
        _ = NSApplication.shared
        let context = try CaptureBitmap.context(size)
        context.setFillColor(CGColor(red: 0.14, green: 0.32, blue: 0.48, alpha: 1))
        context.fill(CGRect(origin: .zero, size: size))
        return try XCTUnwrap(context.makeImage())
    }

    private func key(_ code: UInt16, command: Bool = false, in window: NSWindow) throws -> NSEvent {
        let text = code == 53 ? "\u{1b}" : "\r"
        return try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: command ? .command : [],
                                              timestamp: 0, windowNumber: window.windowNumber, context: nil,
                                              characters: text, charactersIgnoringModifiers: text,
                                              isARepeat: false, keyCode: code))
    }

    func testFrozenBackdropEditsOnClickedDisplayAndFinishesIntoCopy() async throws {
        let screen = CaptureScreen(id: 2, frame: CGRect(x: -360, y: -70, width: 360, height: 200), scale: 2)
        let display = FrozenDisplay(screen: screen, image: try bitmap())
        let suite = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let owner = CaptureController(defaults: defaults)
        let panel = CapturePanel(frame: screen.frame, level: 2)
        let host = CaptureBackdrop(display: display, controller: owner)
        panel.contentView = host
        defer { owner.cancel(); panel.close() }
        let point = CGPoint(x: -260, y: 60)
        try owner.prepareSelection(FrozenDesktop(displays: [display], windows: []), repeatLast: false,
                                   pointer: point, includingPins: false)
        owner.begin(at: CGPoint(x: -340, y: -50))
        owner.end(at: CGPoint(x: -20, y: 110))
        let canvas = try XCTUnwrap(owner.canvas)
        canvas.tool = .text
        let event = try XCTUnwrap(NSEvent.mouseEvent(with: .leftMouseDown, location: panel.convertPoint(fromScreen: point),
            modifierFlags: [], timestamp: 0, windowNumber: panel.windowNumber, context: nil,
            eventNumber: 1, clickCount: 1, pressure: 1))
        host.mouseDown(with: event)
        let input = try XCTUnwrap(canvas.textEditor?.field)
        XCTAssertTrue(input.window === panel)
        XCTAssertTrue(panel.firstResponder === input)
        XCTAssertTrue(input.isDescendant(of: host))
        XCTAssertTrue(canvas.hasUnfinishedEdit)
        XCTAssertEqual(canvas.revision, 0)
        let rect = try XCTUnwrap(input.enclosingScrollView?.frame)
        XCTAssertEqual(rect.minX + input.textContainerInset.width, 100, accuracy: 1)
        XCTAssertEqual(rect.maxY - input.textContainerInset.height, 130, accuracy: 1)
        var saved: CaptureDocument?
        owner.onSave = { doc, action in XCTAssertEqual(action, .copy); saved = doc }
        input.setMarkedText("hai", selectedRange: NSRange(location: 3, length: 0), replacementRange: input.selectedRange())
        owner.commit(.copy)
        XCTAssertFalse(owner.busy)
        XCTAssertTrue(canvas.editingText)
        XCTAssertNil(saved)
        input.insertText("海边", replacementRange: input.markedRange())
        input.insertNewline(nil)
        input.insertText("2026", replacementRange: input.selectedRange())
        host.layoutSubtreeIfNeeded()
        try saveSnapshot(host, name: "inline-frozen")
        owner.commit(.copy)
        for _ in 0..<150 where owner.busy { try await Task.sleep(for: .milliseconds(10)) }
        let restored = try MarkupCanvas(document: XCTUnwrap(saved))
        let mark = try XCTUnwrap(restored.editableMarks.first)
        XCTAssertEqual(mark.text, "海边\n2026")
        XCTAssertEqual(mark.start, CGPoint(x: 160, y: 220))
        XCTAssertFalse(canvas.editingText)
        XCTAssertNil(input.window)
        XCTAssertFalse(panel.isVisible)
    }

    func testInlineReeditEscapeUndoAndToolSwitch() throws {
        let canvas = MarkupCanvas(image: try bitmap())
        let window = ToolPanel(key: true)
        window.setContentSize(size)
        window.contentView = canvas
        defer { window.close() }
        let point = CGPoint(x: 75, y: 220)
        canvas.tool = .text
        canvas.begin(at: point, clicks: 1)
        let field = try XCTUnwrap(canvas.textEditor?.field)
        field.insertText("First light", replacementRange: field.selectedRange())
        XCTAssertTrue(field.performKeyEquivalent(with: try key(36, command: true, in: window)))
        XCTAssertEqual(canvas.editableMarks.map(\.text), ["First light"])
        XCTAssertFalse(window.firstResponder is NSTextView)
        canvas.tool = .select
        let inside = CGPoint(x: 82, y: 201)
        canvas.begin(at: inside, clicks: 2)
        let edited = try XCTUnwrap(canvas.textEditor?.field)
        XCTAssertEqual(edited.selectedRange().length, "First light".utf16.count)
        edited.insertText("取消", replacementRange: edited.selectedRange())
        edited.keyDown(with: try key(53, in: window))
        XCTAssertEqual(canvas.editableMarks.map(\.text), ["First light"])
        canvas.begin(at: inside, clicks: 2)
        let replacement = try XCTUnwrap(canvas.textEditor?.field)
        replacement.insertText("晨光", replacementRange: replacement.selectedRange())
        canvas.begin(at: .zero, clicks: 1)
        XCTAssertEqual(canvas.editableMarks.map(\.text), ["晨光"])
        canvas.undoStep()
        XCTAssertEqual(canvas.editableMarks.map(\.text), ["First light"])
        canvas.redoStep()
        XCTAssertEqual(canvas.editableMarks.map(\.text), ["晨光"])
        canvas.tool = .text
        canvas.begin(at: CGPoint(x: 250, y: 160), clicks: 1)
        let additional = try XCTUnwrap(canvas.textEditor?.field)
        additional.insertText("第二行", replacementRange: additional.selectedRange())
        canvas.tool = .rectangle
        XCTAssertEqual(canvas.editableMarks.map(\.text), ["晨光", "第二行"])
        XCTAssertFalse(canvas.hasUnfinishedEdit)
        canvas.tool = .text
        canvas.begin(at: CGPoint(x: 200, y: 95), clicks: 1)
        XCTAssertTrue(canvas.finishText())
        XCTAssertEqual(canvas.editableMarks.count, 2)
    }

    func testMultilineLabelGrowsInwardAtBottomRightAndKeepsStyle() throws {
        let canvas = MarkupCanvas(image: try bitmap())
        let panel = ToolPanel(key: true)
        defer { panel.close() }
        panel.setContentSize(size)
        panel.contentView = canvas
        canvas.tool = .text
        canvas.begin(at: CGPoint(x: size.width - 4, y: 3), clicks: 1)
        let input = try XCTUnwrap(canvas.textEditor?.field)
        input.insertText("备注\nNote", replacementRange: input.selectedRange())
        var style = canvas.style
        style.fontSize = 44
        style.color = CaptureColor(red: 1, green: 1, blue: 1)
        canvas.applyStyle(style)
        XCTAssertEqual(input.font?.pointSize, 44)
        let visible = try XCTUnwrap(input.enclosingScrollView?.frame)
        XCTAssertTrue(canvas.bounds.contains(visible))
        XCTAssertLessThan(visible.width, 200)
        XCTAssertTrue(canvas.finishText())
        let mark = try XCTUnwrap(canvas.editableMarks.first)
        XCTAssertEqual(mark.style, style)
        XCTAssertEqual(mark.text, "备注\nNote")
        XCTAssertTrue(canvas.bounds.contains(mark.contentBounds), "\(mark.contentBounds)")
        XCTAssertEqual(mark.start.x, visible.minX + 4, accuracy: 1)
        XCTAssertEqual(mark.start.y, visible.maxY - 4, accuracy: 1)
    }

    func testWindowSurfaceUsesImageFrameAndPreservesDraftWhenResized() throws {
        let canvas = MarkupCanvas(image: try bitmap())
        let screen = try XCTUnwrap(NSScreen.main)
        let owner = CaptureController()
        owner.prepareEditor(canvas, on: try XCTUnwrap(CaptureScreen.current.first))
        let window = CaptureEditorWindow(owner: owner, image: size, screen: screen)
        defer { owner.cancel(); window.close() }
        let host = try XCTUnwrap(window.contentView)
        host.layoutSubtreeIfNeeded()
        let frame = try XCTUnwrap(owner.selection)
        let point = CGPoint(x: frame.midX, y: frame.midY)
        canvas.tool = .text
        owner.begin(at: point, host: host)
        let editor = try XCTUnwrap(canvas.textEditor)
        let field = editor.field
        field.insertText("窗口标注", replacementRange: field.selectedRange())
        XCTAssertTrue(window.firstResponder === field)
        let before = try XCTUnwrap(field.enclosingScrollView).frame
        XCTAssertEqual(before.minX + field.textContainerInset.width, window.convertPoint(fromScreen: point).x, accuracy: 1)
        window.setContentSize(CGSize(width: 460, height: 330))
        host.layoutSubtreeIfNeeded()
        let newFrame = try XCTUnwrap(owner.selection)
        let after = try XCTUnwrap(field.enclosingScrollView).frame
        XCTAssertNotEqual(before, after)
        XCTAssertEqual(after.minX + field.textContainerInset.width, window.convertFromScreen(newFrame).midX, accuracy: 1)
        XCTAssertEqual(field.string, "窗口标注")
        XCTAssertTrue(canvas.finishText())
        XCTAssertEqual(canvas.editableMarks.first?.start.x ?? 0, 360, accuracy: 1)
        XCTAssertEqual(canvas.editableMarks.first?.start.y ?? 0, 200, accuracy: 1)
    }
}
