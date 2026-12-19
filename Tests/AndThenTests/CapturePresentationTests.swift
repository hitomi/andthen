import AppKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor final class CapturePresentationTests: XCTestCase {
    private var visible: Bool { ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" }

    private func open(_ owner: CaptureController) throws -> CaptureController {
        _ = NSApplication.shared
        let bitmap = try CaptureBitmap.context(CGSize(width: 920, height: 540))
        bitmap.setFillColor(CGColor(red: 0.15, green: 0.45, blue: 0.72, alpha: 1))
        bitmap.fill(CGRect(x: 0, y: 0, width: 920, height: 540))
        let png = try CaptureBitmap.png(XCTUnwrap(bitmap.makeImage()))
        owner.edit(CaptureDocument(original: png, composite: png), present: visible)
        return try XCTUnwrap(owner.editors.last)
    }

    private func capture(_ window: NSWindow, name: String) async throws {
        guard visible, let dir = ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"] else { return }
        let target = CaptureWindow(id: CGWindowID(window.windowNumber), frame: window.frame,
                                   isPin: false, ownerPID: getpid())
        let image = try await ScreenKitWindowCapture().capture(target)
        try CaptureBitmap.png(image).write(to: URL(fileURLWithPath: dir).appendingPathComponent(name + ".png"))
    }

    func testScaledImagePreservesPixelCoordinatesAndWindowIsolation() async throws {
        let root = CaptureController()
        defer { for editor in root.editors { editor.cancel() } }
        let other = try open(root)
        let original = other.selection
        let owner = try open(root)
        let window = try XCTUnwrap(owner.editorWindow)
        let canvas = try XCTUnwrap(owner.canvas)
        let content = try XCTUnwrap(window.contentView)
        window.setContentSize(CGSize(width: 620, height: 420))
        content.layoutSubtreeIfNeeded()
        let fitted = try XCTUnwrap(owner.selection)
        let scale = window.backingScaleFactor
        XCTAssertEqual(window.displayScale, fitted.width * scale / 920, accuracy: 0.001)
        func key(_ string: String, _ code: UInt16) throws {
            let event = try XCTUnwrap(NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: .command, timestamp: 1, windowNumber: window.windowNumber,
                context: nil, characters: string, charactersIgnoringModifiers: string, isARepeat: false, keyCode: code))
            XCTAssertTrue(window.performKeyEquivalent(with: event))
        }
        try key("1", 18)
        XCTAssertEqual(try XCTUnwrap(owner.selection).width * scale, 920, accuracy: 0.001)
        try key("=", 24)
        XCTAssertGreaterThan(window.displayScale, 1)
        try key("-", 27)
        XCTAssertEqual(window.displayScale, 1)
        window.setDisplayScale(4)
        let large = try XCTUnwrap(owner.selection)
        XCTAssertEqual(large.width * scale, 3680, accuracy: 0.001)
        let center = CGPoint(x: large.midX, y: large.midY)
        canvas.tool = .rectangle
        owner.begin(at: center)
        owner.end(at: CGPoint(x: center.x + 100 / scale, y: center.y + 80 / scale))
        let mark = try XCTUnwrap(canvas.editableMarks.first)
        XCTAssertEqual(mark.start.x, 460, accuracy: 0.01)
        XCTAssertEqual(mark.start.y, 270, accuracy: 0.01)
        XCTAssertEqual(mark.end.x, 485, accuracy: 0.01)
        XCTAssertEqual(mark.end.y, 290, accuracy: 0.01)
        let surface = try XCTUnwrap(content.subviews.first)
        canvas.tool = .text
        owner.begin(at: center, host: surface)
        let field = try XCTUnwrap(canvas.textEditor?.field)
        field.insertText("A", replacementRange: field.selectedRange())
        let anchor = try XCTUnwrap(canvas.textEditor?.mark.start)
        try key("0", 29)
        XCTAssertEqual(field.string, "A")
        XCTAssertTrue(canvas.finishText())
        XCTAssertEqual(try XCTUnwrap(canvas.editableMarks.last).start, anchor)
        XCTAssertEqual(owner.selection, fitted)
        XCTAssertEqual(other.selection, original)
        XCTAssertEqual(try CaptureBitmap.image(canvas.snapshot().composite).captureSize, canvas.base.captureSize)
    }

    func testWheelOnZoomedEditorUsesImageCoordinatesAndOptionPans() async throws {
        let root = CaptureController()
        defer { for editor in root.editors { editor.cancel() } }
        let owner = try open(root)
        let window = try XCTUnwrap(owner.editorWindow)
        let canvas = try XCTUnwrap(owner.canvas)
        let content = try XCTUnwrap(window.contentView)
        window.setContentSize(CGSize(width: 680, height: 420))
        content.layoutSubtreeIfNeeded()
        window.setDisplayScale(4)
        let surface = try XCTUnwrap(content.subviews.first)
        let original = try XCTUnwrap(owner.selection)
        let center = CGPoint(x: original.midX + 60, y: original.midY + 40)
        let wheel = MarkupTestWheel()
        wheel.hostWindow = window
        wheel.point = window.convertPoint(fromScreen: center)
        canvas.tool = .number
        surface.scrollWheel(with: wheel)
        try await Task.sleep(for: .milliseconds(180))
        content.layoutSubtreeIfNeeded()
        let hint = try XCTUnwrap(surface.subviews.first { $0 is MarkupWheelHint })
        XCTAssertTrue(surface.bounds.contains(hint.frame))
        XCTAssertTrue(surface.hitTest(CGPoint(x: hint.frame.midX, y: hint.frame.midY)) === surface)
        XCTAssertEqual(owner.selection, original)
        XCTAssertEqual(canvas.style.fontSize, 28)
        try await capture(window, name: "wheel-preview")
        owner.begin(at: center)
        owner.end(at: center)
        XCTAssertNil(hint.superview)
        surface.scrollWheel(with: wheel)
        XCTAssertEqual(canvas.editableMarks.first?.style.fontSize, 26)
        wheel.flags = .option
        surface.scrollWheel(with: wheel)
        XCTAssertNotEqual(owner.selection, original)
        XCTAssertEqual(canvas.style.fontSize, 26)
        XCTAssertFalse(surface.subviews.contains { $0 is MarkupWheelHint })
    }

    func testToolbarAndStyleSwatchesAreConcentric() throws {
        _ = NSApplication.shared
        let window = ToolPanel()
        defer { window.close() }
        for diameter in [CGFloat(18), 24] {
            let host = NSHostingView(rootView: MarkupSwatch(color: .red, selected: true, diameter: diameter))
            window.contentView = host
            window.setContentSize(CGSize(width: diameter, height: diameter))
            host.layoutSubtreeIfNeeded()
            let bitmap = try XCTUnwrap(host.bitmapImageRepForCachingDisplay(in: host.bounds))
            host.cacheDisplay(in: host.bounds, to: bitmap)
            var weight = CGFloat.zero, xSum = CGFloat.zero, ySum = CGFloat.zero
            for x in 0..<bitmap.pixelsWide {
                for y in 0..<bitmap.pixelsHigh {
                    guard let pixel = bitmap.colorAt(x: x, y: y)?.usingColorSpace(.sRGB) else { continue }
                    let red = max(0, pixel.redComponent - pixel.greenComponent) * pixel.alphaComponent
                    weight += red
                    xSum += (CGFloat(x) + 0.5) * red
                    ySum += (CGFloat(y) + 0.5) * red
                }
            }
            XCTAssertGreaterThan(weight, 30)
            XCTAssertEqual(xSum / weight, CGFloat(bitmap.pixelsWide) / 2, accuracy: 0.12)
            XCTAssertEqual(ySum / weight, CGFloat(bitmap.pixelsHigh) / 2, accuracy: 0.12)
        }
    }

    func testFeedbackDoesNotReflowCanvasOrBlockDrawing() async throws {
        let root = CaptureController()
        defer { for editor in root.editors { editor.cancel() } }
        let owner = try open(root)
        let window = try XCTUnwrap(owner.editorWindow)
        let canvas = try XCTUnwrap(owner.canvas)
        let content = try XCTUnwrap(window.contentView)
        window.setContentSize(CGSize(width: 680, height: 420))
        content.layoutSubtreeIfNeeded()
        let bar = try XCTUnwrap(content.subviews.first { $0 is NSHostingView<CaptureFloatingBar> })
        let frame = bar.frame
        let original = try XCTUnwrap(owner.selection)
        let point = CGPoint(x: original.midX, y: original.midY)
        canvas.tool = .mask
        owner.begin(at: point)
        owner.end(at: CGPoint(x: point.x + 65, y: point.y + 25))
        try await Task.sleep(for: .milliseconds(200))
        content.layoutSubtreeIfNeeded()
        XCTAssertEqual(owner.status, CaptureController.maskNotice)
        let toast = try XCTUnwrap(owner.feedback.frame)
        XCTAssertTrue(content.bounds.contains(toast))
        XCTAssertGreaterThan(toast.width, 100)
        XCTAssertGreaterThan(toast.height, 20)
        XCTAssertFalse(toast.intersects(frame))
        let hit = content.hitTest(CGPoint(x: toast.midX, y: toast.midY))
        XCTAssertTrue(hit === content.subviews.first)
        XCTAssertEqual(bar.frame, frame)
        XCTAssertEqual(owner.selection, original)
        try await capture(window, name: "feedback-mask")
        if visible {
            for _ in 0..<40 where owner.feedback.frame != nil { try await Task.sleep(for: .milliseconds(100)) }
            XCTAssertNil(owner.feedback.frame)
            XCTAssertTrue(owner.status.isEmpty)
            XCTAssertEqual(bar.frame, frame)
            XCTAssertEqual(owner.selection, original)
        }
        owner.onSave = { _, _ in throw CaptureError.copyFailed }
        owner.commit(.copy)
        for _ in 0..<200 where owner.busy { try await Task.sleep(for: .milliseconds(10)) }
        try await Task.sleep(for: .milliseconds(140))
        content.layoutSubtreeIfNeeded()
        XCTAssertTrue(owner.retryAvailable)
        XCTAssertNotNil(owner.feedback.frame)
        XCTAssertEqual(bar.frame, frame)
        XCTAssertEqual(owner.selection, original)
        try await capture(window, name: "feedback-retry")
        owner.clearMessage()
        XCTAssertNil(owner.feedback.frame)
        XCTAssertEqual(owner.selection, original)
    }

    func testSharedFeedbackAlwaysUsesTheSameHostSize() {
        _ = NSApplication.shared
        func body(_ message: String?, persistent: Bool = false, progress: Bool = false) -> some View {
            Color.clear.frame(width: 310, height: 170)
                .floatingFeedback(message, progress: progress, persistent: persistent)
        }
        let host = NSHostingView(rootView: body(nil))
        let initial = host.fittingSize
        for content in [body("已复制"), body("正在识别…", progress: true),
                        body(String(repeating: "需要重新选择。", count: 60), persistent: true), body(nil)] {
            host.rootView = content
            host.layoutSubtreeIfNeeded()
            XCTAssertEqual(host.fittingSize, initial)
        }
    }
}
