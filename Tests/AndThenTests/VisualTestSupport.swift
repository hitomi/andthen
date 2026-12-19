import AppKit
import ScreenCaptureKit
import XCTest

@testable import AndThen

enum VisualTest {
    static let visiblePanels = ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1"
    private static let directory: URL? = {
        guard let path = ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"], !path.isEmpty else { return nil }
        return URL(fileURLWithPath: path, isDirectory: true)
    }()
    static var savesSnapshots: Bool { directory != nil }

    static func requireVisiblePanels(file: StaticString = #filePath, line: UInt = #line) throws {
        try XCTSkipUnless(visiblePanels, "需要图形会话并设置 ANDTHEN_TEST_VISIBLE_PANELS=1", file: file, line: line)
    }

    // Keep optional PNG encoding out of ordinary test runs.
    static func writePNG(_ data: @autoclosure () throws -> Data, name: String) throws {
        guard let directory else { return }
        try data().write(to: directory.appendingPathComponent(name + ".png"))
    }

    @MainActor static func saveWindow(_ window: NSWindow, name: String, includeShadow: Bool = true) async throws {
        guard visiblePanels, savesSnapshots else { return }
        let image = try await panelImage(window, includeShadow: includeShadow)
        try writePNG(CaptureBitmap.png(image), name: name)
    }

    // Pixel assertions run even when no PNGs are requested. Opting in to a
    // visible panel also checks WindowServer compositing in this process only.
    @MainActor static func panelImage(_ panel: NSWindow, includeShadow: Bool = false) async throws -> CGImage {
        let view = try XCTUnwrap(panel.contentView)
        view.layoutSubtreeIfNeeded()
        if !visiblePanels {
            XCTAssertFalse(panel.isVisible)
            let rep = try XCTUnwrap(view.bitmapImageRepForCachingDisplay(in: view.bounds))
            view.cacheDisplay(in: view.bounds, to: rep)
            return try XCTUnwrap(rep.cgImage)
        }
        panel.displayIfNeeded()
        // AppKit can mark a new window visible before ScreenCaptureKit lists it.
        let number = panel.windowNumber
        var target: SCWindow?
        try await waitUntil {
            let windows = try await SCShareableContent.currentProcess.windows
            target = windows.first {
                $0.isOnScreen && Int($0.windowID) == number && $0.owningApplication?.processID == getpid()
            }
            return target != nil
        }
        let window = try XCTUnwrap(target)
        let config = SCStreamConfiguration()
        config.width = Int(panel.frame.width * panel.backingScaleFactor)
        config.height = Int(panel.frame.height * panel.backingScaleFactor)
        config.ignoreShadowsSingleWindow = !includeShadow
        config.showsCursor = false
        config.shouldBeOpaque = false
        return try await SCScreenshotManager.captureImage(
            contentFilter: SCContentFilter(desktopIndependentWindow: window), configuration: config)
    }
}

@MainActor func saveSnapshot(_ view: NSView, name: String, fillBackground: Bool = true) throws {
    guard VisualTest.savesSnapshots else { return }
    let rep = try XCTUnwrap(view.bitmapImageRepForCachingDisplay(in: view.bounds), name)
    view.cacheDisplay(in: view.bounds, to: rep)
    if fillBackground {
        let context = try XCTUnwrap(NSGraphicsContext(bitmapImageRep: rep), name)
        NSGraphicsContext.saveGraphicsState()
        defer { NSGraphicsContext.restoreGraphicsState() }
        NSGraphicsContext.current = context
        let color: NSColor = view.effectiveAppearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            ? .init(white: 0.15, alpha: 1) : .init(white: 0.96, alpha: 1)
        color.setFill()
        view.bounds.fill(using: .destinationOver)
    }
    try VisualTest.writePNG(XCTUnwrap(rep.representation(using: .png, properties: [:]), name), name: name)
}
