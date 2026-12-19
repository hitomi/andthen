import AppKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor final class FloatingGlassTests: XCTestCase {
    // Look for sharp strokes inside the row. A glass silhouette or a blurred
    // wash from a hidden selection dot should not pass as a rendered label.
    private func assertInk(_ image: CGImage, region: Range<Double>, _ label: String) throws {
        let ctx = try CaptureBitmap.context(image.captureSize)
        ctx.draw(image, in: CGRect(origin: .zero, size: image.captureSize))
        let bytes = try XCTUnwrap(ctx.data).assumingMemoryBound(to: UInt8.self)
        let low = Int(Double(image.width) * region.lowerBound)
        let high = Int(Double(image.width) * region.upperBound)
        var strokes = 0
        for y in (image.height / 2 - 8)..<(image.height / 2 + 8) {
            let row = bytes.advanced(by: y * ctx.bytesPerRow)
            for x in low..<high {
                let offset = x * 4
                if (0..<4).contains(where: { abs(Int(row[offset + $0]) - Int(row[offset + $0 + 4])) > 55 }) {
                    strokes += 1
                }
            }
        }
        XCTAssertGreaterThan(strokes, 12, label)
    }

    func testTypingOnFrozenImageAndOpeningAnIndependentWindow() async throws {
        try VisualTest.requireVisiblePanels()
        _ = NSApplication.shared
        let suite = UUID().uuidString
        let prefs = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { prefs.removePersistentDomain(forName: suite) }
        let owner = CaptureController(defaults: prefs)
        let screen = try XCTUnwrap(CaptureScreen.current.first)
        let frame = CGRect(x: screen.frame.midX - 310, y: screen.frame.midY - 90, width: 620, height: 280)
        let context = try CaptureBitmap.context(frame.size)
        context.setFillColor(CGColor(red: 0.22, green: 0.33, blue: 0.52, alpha: 1))
        context.fill(CGRect(origin: .zero, size: frame.size))
        let display = FrozenDisplay(screen: CaptureScreen(id: screen.id, frame: frame, scale: 1, identity: screen.identity),
                                    image: try XCTUnwrap(context.makeImage()))
        let desktop = CapturePanel(frame: frame, level: 2)
        let bar = CapturePanel(frame: .zero, level: 3)
        defer {
            for child in owner.editors { child.cancel() }
            bar.close()
            desktop.close()
            owner.cancel()
        }
        try owner.prepareSelection(FrozenDesktop(displays: [display], windows: []), repeatLast: false,
                                   pointer: frame.origin, includingPins: false)
        owner.begin(at: CGPoint(x: frame.minX + 12, y: frame.minY + 12))
        owner.end(at: CGPoint(x: frame.maxX - 12, y: frame.maxY - 12))
        let canvas = try XCTUnwrap(owner.canvas)
        desktop.contentView = CaptureBackdrop(display: display, controller: owner)
        desktop.makeKeyAndOrderFront(nil)
        let host = NSHostingView(rootView: CaptureFloatingBar(owner: owner, compact: false))
        bar.contentView = host
        bar.setContentSize(host.fittingSize)
        bar.setFrameOrigin(CGPoint(x: frame.minX, y: frame.minY - 55))
        bar.orderFrontRegardless()
        try await Task.sleep(for: .milliseconds(200))
        try sendTestClick(bar, at: CGPoint(x: 216, y: host.bounds.midY))
        XCTAssertEqual(canvas.tool, .text)
        try sendTestClick(desktop, at: CGPoint(x: 90, y: 195))
        let field = try XCTUnwrap(desktop.firstResponder as? NSTextView)
        field.insertText("直接输入 · AndThen", replacementRange: field.selectedRange())
        try await Task.sleep(for: .milliseconds(160))
        try await VisualTest.saveWindow(desktop, name: "typing-native", includeShadow: false)
        try sendTestClick(bar, at: CGPoint(x: host.bounds.maxX - 111, y: host.bounds.midY))
        try await Task.sleep(for: .milliseconds(150))
        XCTAssertNil(owner.canvas)
        let child = try XCTUnwrap(owner.editors.first)
        XCTAssertTrue(child.canvas === canvas)
        XCTAssertTrue(try XCTUnwrap(child.editorWindow).isVisible)
        XCTAssertEqual(canvas.editableMarks.map(\.text), ["直接输入 · AndThen"])
    }

    func testCapturePopoversOnClearGlass() async throws {
        try VisualTest.requireVisiblePanels()
        _ = NSApplication.shared
        let suite = UUID().uuidString
        let prefs = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { prefs.removePersistentDomain(forName: suite) }
        for dark in [false, true] {
            for style in [false, true] {
                let owner = CaptureController(defaults: prefs)
                let size = CGSize(width: 640, height: 360)
                let editor = MarkupCanvas(image: try XCTUnwrap(CaptureBitmap.context(size).makeImage()))
                owner.prepareEditor(editor, on: CaptureScreen(id: 1, frame: CGRect(origin: .zero, size: size), scale: 1))
                editor.tool = .text
                let panel = CapturePanel(frame: CGRect(origin: .zero, size: size), level: 3)
                defer { panel.close(); owner.cancel() }
                panel.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
                let host = NSHostingView(rootView: CaptureFloatingBar(owner: owner, compact: false))
                panel.contentView = host
                panel.setContentSize(host.fittingSize)
                panel.center()
                panel.makeKeyAndOrderFront(nil)
                try await Task.sleep(for: .milliseconds(180))
                let existing = Set(NSApp.windows.filter(\.isVisible).map(ObjectIdentifier.init))
                let point = CGPoint(x: style ? 280 : 249, y: host.bounds.midY)
                try sendTestClick(panel, at: point)
                try await Task.sleep(for: .milliseconds(360))
                let popup = try XCTUnwrap(NSApp.windows.first {
                    $0.isVisible && !existing.contains(ObjectIdentifier($0)) && $0.frame.width > 240
                })
                let image = try await VisualTest.panelImage(popup)
                let name = "markup-" + (style ? "style" : "tools") + (dark ? "-dark" : "-light")
                try VisualTest.writePNG(CaptureBitmap.png(image), name: name)
                try assertInk(image, region: 0.04..<0.96, name)
            }
        }
    }

    func testMediaContrastPreferencesAlwaysTakePriority() {
        for backdrop in [GlassBackdrop.standard, .media, .dimmedMedia] {
            XCTAssertEqual(backdrop.resolved(reduceTransparency: false, increasedContrast: false), backdrop)
            XCTAssertEqual(backdrop.resolved(reduceTransparency: true, increasedContrast: false), .standard)
            XCTAssertEqual(backdrop.resolved(reduceTransparency: false, increasedContrast: true), .standard)
        }
    }

    func testMediaToolsOverBrightDarkAndDimmedPixels() async throws {
        _ = NSApplication.shared
        let photo = try XCTUnwrap(NSImage(data: SampleImages.portraitJPEG()))
        let name = "glass-\(UUID())"
        let prefs = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { prefs.removePersistentDomain(forName: name) }
        let owner = CaptureController(defaults: prefs)
        let size = CGSize(width: 640, height: 360)
        let editor = MarkupCanvas(image: try XCTUnwrap(CaptureBitmap.context(size).makeImage()))
        owner.prepareEditor(editor, on: CaptureScreen(id: 1, frame: CGRect(origin: .zero, size: size), scale: 1))
        editor.tool = .rectangle
        let panel = CapturePanel(frame: .zero, level: 3)
        panel.ignoresMouseEvents = true
        defer { panel.close(); owner.cancel() }
        var original: CGSize?
        for sample in ["white", "black", "coast", "dimmed"] {
            let dimmed = sample == "dimmed"
            let view = CaptureFloatingBar(owner: owner, compact: false, overDimmedDesktop: dimmed)
                .fixedSize().padding(.horizontal, 18).frame(height: 154)
                .background {
                    if sample == "white" { Color.white }
                    else if sample == "black" { Color.black }
                    else {
                        GeometryReader { proxy in
                            Image(nsImage: photo).resizable().scaledToFill()
                                .frame(width: proxy.size.width, height: proxy.size.height)
                                .offset(y: -80).clipped()
                                .overlay(Color.black.opacity(dimmed ? 0.38 : 0))
                        }
                    }
                }
            let host = NSHostingView(rootView: view)
            panel.contentView = host
            panel.setContentSize(host.fittingSize)
            if let original { XCTAssertEqual(host.fittingSize, original) }
            original = host.fittingSize
            if VisualTest.visiblePanels { panel.center(); panel.orderFrontRegardless() }
            try await Task.sleep(for: .milliseconds(190))
            let image = try await VisualTest.panelImage(panel)
            try assertInk(image, region: 0.12..<0.34, "标注 \(sample)")
            try assertInk(image, region: 0.61..<0.83, "操作 \(sample)")
            if VisualTest.visiblePanels {
                try VisualTest.writePNG(CaptureBitmap.png(image), name: "glass-\(sample)")
            }
        }
    }

    func testTextAndToolsSurviveSelectionAndScreenChanges() async throws {
        _ = NSApplication.shared
        let name = "glass-\(UUID())"
        let prefs = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { prefs.removePersistentDomain(forName: name) }
        let owner = CaptureController(defaults: prefs)
        let panel = CapturePanel(frame: .zero, level: 3)
        let message = ToolPanel()
        defer {
            message.close()
            panel.close()
            owner.cancel()
        }
        panel.ignoresMouseEvents = true
        message.ignoresMouseEvents = true
        panel.hasShadow = true
        let host = NSHostingView(rootView: CaptureFloatingBar(owner: owner, compact: false))
        panel.contentView = host
        let size = CGSize(width: 320, height: 220)
        let editor = MarkupCanvas(image: try XCTUnwrap(CaptureBitmap.context(size).makeImage()))
        let areas = VisualTest.visiblePanels ? NSScreen.screens.map(\.visibleFrame) : [CGRect(x: 0, y: 0, width: 1000, height: 700)]
        XCTAssertFalse(areas.isEmpty)
        for editing in [false, true] {
            if editing {
                owner.prepareEditor(editor, on: CaptureScreen(id: 1, frame: CGRect(origin: .zero, size: size), scale: 1))
            }
            for area in areas {
                host.rootView = CaptureFloatingBar(owner: owner, compact: false)
                panel.setFrame(CaptureBarPlacement.fit(host, in: area, avoiding: nil), display: true)
                let tip = MessageBar.content("已复制 · AndThen")
                if VisualTest.visiblePanels {
                    panel.presentFloatingControls()
                    let anchor = CGRect(x: area.midX, y: area.maxY - 130, width: 0, height: 0)
                    message.show(tip, near: anchor, centered: true)
                } else {
                    let textHost = NSHostingView(rootView: tip)
                    message.contentView = textHost
                    message.setContentSize(textHost.fittingSize)
                }
                try await Task.sleep(for: .milliseconds(180))
                let bar = try await VisualTest.panelImage(panel)
                let text = try await VisualTest.panelImage(message)
                try assertInk(text, region: 0.15..<0.85, "顶部提示文字")
                try assertInk(bar, region: 0.19..<0.46, editing ? "标注工具" : "选窗提示")
                try assertInk(bar, region: 0.60..<0.83, editing ? "输出工具" : "取色与选窗")
            }
        }
    }
}
