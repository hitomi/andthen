import AppKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor final class MarkupToolbarAuditTests: XCTestCase {
    func testLongTextScrollsAndIMEIsNotReadyToSubmit() throws {
        _ = NSApplication.shared
        let text = String(repeating: "海面上的第一缕光 🌅\n", count: 30)
        let mark = CaptureMark(tool: .text, start: .init(x: 8, y: 133), end: .zero, text: text)
        let editor = MarkupTextEditor(mark)
        let field = editor.field
        let host = NSView(frame: CGRect(x: 0, y: 0, width: 360, height: 146))
        let panel = ToolPanel(key: true)
        defer { panel.close() }
        panel.setContentSize(host.bounds.size)
        panel.contentView = host
        XCTAssertTrue(editor.install(in: host, imageRect: host.bounds, size: host.bounds.size) { _ in XCTFail() })
        XCTAssertTrue(panel.firstResponder === field)
        host.layoutSubtreeIfNeeded()
        field.layoutManager?.ensureLayout(for: try XCTUnwrap(field.textContainer))
        XCTAssertFalse(panel.isVisible)
        XCTAssertGreaterThan(field.bounds.height, 96)
        XCTAssertEqual(editor.value, text)
        field.setMarkedText("hai", selectedRange: NSRange(location: 3, length: 0),
                            replacementRange: NSRange(location: 0, length: text.utf16.count))
        XCTAssertTrue(field.hasMarkedText())
        XCTAssertNil(editor.value)
        field.insertText("海", replacementRange: field.markedRange())
        XCTAssertFalse(field.hasMarkedText())
        XCTAssertEqual(editor.value, "海")
        try saveSnapshot(host, name: "text")
    }

    func testNumberRejectsSignsAndDecimals() {
        _ = NSApplication.shared
        let editor = MarkupTextEditor(CaptureMark(tool: .number, start: .zero, end: .zero, text: "9"))
        for input in ["-0", "+7", "100000", "7.1"] {
            editor.field.selectAll(nil)
            editor.field.insertText(input, replacementRange: editor.field.selectedRange())
            XCTAssertNil(editor.value)
        }
    }

    func testNumberBoundsAndFullwidthDigits() {
        XCTAssertEqual(MarkupTextEditor.parseNumber("００７"), 7)
        XCTAssertEqual(MarkupTextEditor.parseNumber(" ９９９９９ "), 99999)
        XCTAssertEqual(MarkupTextEditor.parseNumber("0"), 0)
        XCTAssertNil(MarkupTextEditor.parseNumber("100000"))
        XCTAssertNil(MarkupTextEditor.parseNumber("1\n5"))
    }

    func testActiveToolChangesKeepPanelFootprintStable() async throws {
        _ = NSApplication.shared
        let buffer = try CaptureBitmap.context(CGSize(width: 300, height: 180))
        let canvas = MarkupCanvas(image: try XCTUnwrap(buffer.makeImage()))
        let suite = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let prefs = CapturePreferences(defaults: defaults)
        for compact in [true, false] {
            let bar = MarkupToolbar(canvas: canvas, compact: compact, useCaptureLayout: true, prefs: prefs)
            let host = NSHostingView(rootView: bar.padding(4).floatingGlass(radius: 19).accentColor(OffscreenAccent.blue))
            let panel = ToolPanel()
            defer { panel.close() }
            panel.contentView = host
            let size = host.fittingSize
            panel.setContentSize(size)
            host.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(50))
            for tool in [CaptureTool.rectangle, .mosaic, .arrow, .text, .select] {
                canvas.tool = tool
                host.layoutSubtreeIfNeeded()
                XCTAssertEqual(host.fittingSize, size)
                XCTAssertEqual(host.bounds.size, size)
                XCTAssertFalse(panel.isVisible)
                if tool == .arrow {
                    // The glyph must already be in its final slot on the first frame.
                    let name = compact ? "markup-overflow" : "markup-arrow"
                    let center = compact ? 50 : 112
                    try saveSnapshot(host, name: name + "-start")
                    XCTAssertGreaterThan(try tintedWidth(host, center: center), 0)
                    try await Task.sleep(for: .milliseconds(260))
                    host.layoutSubtreeIfNeeded()
                    try saveSnapshot(host, name: name)
                    XCTAssertGreaterThan(try tintedWidth(host, center: center), 18)
                    // The old pointer slot must not retain a second highlight.
                    XCTAssertEqual(try tintedWidth(host, center: 19), 0)
                }
            }
        }
    }

    private func tintedWidth(_ host: NSView, center: Int) throws -> Int {
        let snapshot = try OffscreenAccent(host)
        return (center - 12...center + 12).filter { x in
            snapshot.isBlue(x: x, y: Int(host.bounds.midY), minimumAlpha: 0.08, minimumDifference: 0.07)
        }.count
    }

    func testCompactToolbarAndPickerUseCurrentBindings() throws {
        _ = NSApplication.shared
        let suite = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let prefs = CapturePreferences(defaults: defaults)
        XCTAssertNil(prefs.bind(.tool(.rectangle), to: "H"))
        XCTAssertNil(prefs.bind(.tool(.text), to: ""))
        let buffer = try CaptureBitmap.context(CGSize(width: 300, height: 180))
        let canvas = MarkupCanvas(image: try XCTUnwrap(buffer.makeImage()))
        canvas.tool = .mosaic
        for compact in [true, false] {
            let toolbar = MarkupToolbar(canvas: canvas, compact: compact, useCaptureLayout: true, prefs: prefs)
            XCTAssertEqual(toolbar.title(for: .rectangle), "矩形 (H)")
            XCTAssertEqual(toolbar.title(for: .text), "文字")
            let host = NSHostingView(rootView: toolbar.padding(4).floatingGlass(radius: 19))
            let window = ToolPanel()
            defer { window.close() }
            window.contentView = host
            window.setContentSize(host.fittingSize)
            host.layoutSubtreeIfNeeded()
            XCTAssertFalse(window.isVisible)
            XCTAssertEqual(host.bounds.height, 38, accuracy: 1)
            XCTAssertEqual(host.bounds.width, compact ? 100 : 317, accuracy: 1)
            try saveSnapshot(host, name: compact ? "compact" : "full")
        }
        let picker = MarkupToolPicker(canvas: canvas, keys: prefs.keys) { _ in }
        let host = NSHostingView(rootView: picker)
        let window = ToolPanel()
        defer { window.close() }
        window.contentView = host
        window.setContentSize(host.fittingSize)
        host.layoutSubtreeIfNeeded()
        XCTAssertFalse(window.isVisible)
        XCTAssertEqual(host.bounds.width, 288, accuracy: 1)
        XCTAssertTrue((320...396).contains(host.bounds.height))
        try saveSnapshot(host, name: "picker")
    }
}
