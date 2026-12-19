import AppKit
import ScreenCaptureKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor final class FloatingGlassTests: XCTestCase {
    // cacheDisplay renders the contents before WindowServer composites the
    // effect. Opt into checking that last step on a real desktop. Only test
    // panels belonging to this process are ever requested.
    private var visible: Bool { ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" }

    private func snapshot(_ panel: NSPanel) async throws -> CGImage {
        let view = try XCTUnwrap(panel.contentView)
        view.layoutSubtreeIfNeeded()
        if !visible {
            XCTAssertFalse(panel.isVisible)
            let rep = try XCTUnwrap(view.bitmapImageRepForCachingDisplay(in: view.bounds))
            view.cacheDisplay(in: view.bounds, to: rep)
            return try XCTUnwrap(rep.cgImage)
        }
        let windows = try await SCShareableContent.currentProcess.windows
        let window = try XCTUnwrap(windows.first {
            Int($0.windowID) == panel.windowNumber
                && $0.owningApplication?.processID == ProcessInfo.processInfo.processIdentifier
        })
        let config = SCStreamConfiguration()
        config.width = Int(panel.frame.width * panel.backingScaleFactor)
        config.height = Int(panel.frame.height * panel.backingScaleFactor)
        config.ignoreShadowsSingleWindow = true
        config.showsCursor = false
        config.shouldBeOpaque = false
        return try await SCScreenshotManager.captureImage(
            contentFilter: SCContentFilter(desktopIndependentWindow: window), configuration: config)
    }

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
            if visible { panel.center(); panel.orderFrontRegardless() }
            try await Task.sleep(for: .milliseconds(190))
            let image = try await snapshot(panel)
            try assertInk(image, region: 0.12..<0.34, "标注 \(sample)")
            try assertInk(image, region: 0.61..<0.83, "操作 \(sample)")
            if visible, let dir = ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"] {
                let png = try XCTUnwrap(NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:]))
                try png.write(to: URL(fileURLWithPath: dir).appendingPathComponent("glass-\(sample).png"))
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
        let areas = visible ? NSScreen.screens.map(\.visibleFrame) : [CGRect(x: 0, y: 0, width: 1000, height: 700)]
        XCTAssertFalse(areas.isEmpty)
        for editing in [false, true] {
            if editing {
                owner.prepareEditor(editor, on: CaptureScreen(id: 1, frame: CGRect(origin: .zero, size: size), scale: 1))
            }
            for area in areas {
                host.rootView = CaptureFloatingBar(owner: owner, compact: false)
                panel.setFrame(CaptureBarPlacement.fit(host, in: area, avoiding: nil), display: true)
                let tip = MessageBar.content("已复制 · AndThen")
                if visible {
                    panel.presentFloatingControls()
                    let anchor = CGRect(x: area.midX, y: area.maxY - 130, width: 0, height: 0)
                    message.show(tip, near: anchor, centered: true)
                } else {
                    let textHost = NSHostingView(rootView: tip)
                    message.contentView = textHost
                    message.setContentSize(textHost.fittingSize)
                }
                try await Task.sleep(for: .milliseconds(180))
                let bar = try await snapshot(panel)
                let text = try await snapshot(message)
                try assertInk(text, region: 0.15..<0.85, "顶部提示文字")
                try assertInk(bar, region: 0.19..<0.46, editing ? "标注工具" : "选窗提示")
                try assertInk(bar, region: 0.60..<0.83, editing ? "输出工具" : "取色与选窗")
            }
        }
    }
}
