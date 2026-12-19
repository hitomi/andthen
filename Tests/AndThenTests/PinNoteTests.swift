import AppKit
import SwiftUI
import XCTest

@testable import AndThen

final class PinNoteTests: XCTestCase {
    func testMarkdownTasksOnlyReplaceTheMarkerAndRespectCode() throws {
        let text = "# ✨\r\n  - [ ] **计划**\r\n* [X] 👩🏽‍💻\n+ [x] Test\n- [ ]broken\n```swift\n- [ ] code\n```\n"
        let md = PinMarkdown(text)
        XCTAssertEqual(md.lines.map(\.kind), [.heading(1), .task(false), .task(true), .task(true), .bullet, .code, .paragraph])
        XCTAssertEqual(md.lines[1].indent, 2)
        XCTAssertEqual(md.lines[1].body, "**计划**")
        let checked = try XCTUnwrap(md.toggled(1))
        XCTAssertEqual(checked, text.replacingOccurrences(of: "  - [ ]", with: "  - [x]"))
        XCTAssertEqual(PinMarkdown(checked).toggled(1), text)
        XCTAssertNil(md.toggled(5))
        XCTAssertNil(md.toggled(6))
    }
}

extension WorkspaceTests {
    func testPinnedNoteConvertsAndSynchronizesWithoutChangingClipboardRecord() async throws {
        guard ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" else { return }
        try await withWorkspace { w, _ in
            let text = "# 周末计划\n- [ ] 整理**参考图片**\n- [x] 选一张封面\n> 日落前出发"
            let source = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: text))
            w.pins.pin(text: text, sourceID: source.id)
            let first = try XCTUnwrap(w.pins.sessions.first)
            defer { for pin in w.pins.sessions { w.pins.close(pin) } }
            first.resize(to: 332, height: 208)
            XCTAssertNil(first.noteID)
            w.pins.convertToNote(first)
            let id = try XCTUnwrap(first.noteID)
            XCTAssertNotEqual(id, source.id)
            XCTAssertTrue(first.editingNote)
            let edited = text + "\n- [ ] 带上相机"
            first.editNote(edited)
            first.toggleNoteEditor()
            XCTAssertEqual(try w.store.item(id: id)?.text, edited)
            w.pins.pin(text: text, sourceID: id)
            let second = try XCTUnwrap(w.pins.sessions.last)
            XCTAssertEqual(second.state.text, edited)
            let done = try XCTUnwrap(PinMarkdown(edited).toggled(1))
            second.editNote(done)
            XCTAssertEqual(first.state.text, done)
            XCTAssertEqual(w.library.draftNotes[id], done)
            w.library.flush(id)
            XCTAssertEqual(try w.store.item(id: id)?.text, done)
            XCTAssertEqual(try w.store.item(id: source.id)?.text, text)
            w.library.edit(id, text: edited, base: done)
            XCTAssertEqual(second.state.text, edited)
            w.library.flush(id)
            try await Task.sleep(for: .milliseconds(170))
            try saveSnapshot(XCTUnwrap(first.panel.contentView), name: "markdown-pin")
            for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
                let event = try XCTUnwrap(NSEvent.mouseEvent(
                    with: type, location: CGPoint(x: 24, y: first.panel.frame.height - 56), modifierFlags: [],
                    timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: first.panel.windowNumber,
                    context: nil, eventNumber: 1, clickCount: 1, pressure: 1))
                first.panel.sendEvent(event)
            }
            try await Task.sleep(for: .milliseconds(120))
            XCTAssertEqual(first.state.text, done)
            XCTAssertEqual(second.state.text, done)
            w.library.flush(id)
            try w.pins.flushSafely(forSources: [id])
            try w.store.delete(id: id)
            try await Task.sleep(for: .milliseconds(120))
            XCTAssertNil(first.noteID)
            XCTAssertNil(second.noteID)
            XCTAssertEqual(first.state.text, done)
            XCTAssertEqual(w.pins.sessions.count, 2)
        }
    }

    func testPinnedPlainTextScrollerIsSmallAndOverlaid() async throws {
        try await withWorkspace { _, _ in
            let host = NSHostingView(rootView: VerbatimTextArea(text: .constant("短句"), readOnly: true))
            let window = NSPanel(contentRect: CGRect(x: 0, y: 0, width: 280, height: 165), styleMask: .borderless,
                                 backing: .buffered, defer: false)
            window.contentView = host
            defer { window.contentView = nil }
            @MainActor func find(_ view: NSView) -> NSScrollView? {
                if let scroll = view as? NSScrollView { return scroll }
                return view.subviews.compactMap(find).first
            }
            host.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(100))
            let scroll = try XCTUnwrap(find(host))
            XCTAssertTrue(scroll.autohidesScrollers)
            XCTAssertEqual(scroll.scrollerStyle, .overlay)
            XCTAssertEqual(scroll.verticalScroller?.controlSize, .mini)
            XCTAssertFalse(scroll.hasHorizontalScroller)
        }
    }
}
