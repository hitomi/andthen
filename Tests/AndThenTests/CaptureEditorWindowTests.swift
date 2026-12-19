import AppKit
import XCTest

@testable import AndThen

@MainActor final class CaptureEditorWindowTests: XCTestCase {
    func testThumbnailWindowKeepsOriginalPixelsAcrossScreensAndRetry() async throws {
        guard ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" else { return }
        _ = NSApplication.shared
        let name = "AndThen.thumbnail." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        let owner = CaptureController(defaults: defaults)
        defer { owner.cancel(); owner.thumbnail.dismiss() }
        let size = CGSize(width: 960, height: 540)
        let context = try CaptureBitmap.context(size)
        context.setFillColor(CGColor(red: 0.12, green: 0.38, blue: 0.66, alpha: 1))
        context.fill(CGRect(origin: .zero, size: size))
        let image = try XCTUnwrap(context.makeImage())
        let png = try CaptureBitmap.png(image)
        let origin = CaptureEditRevision(LibraryItem(kind: .capture, version: 4))
        let doc = CaptureDocument(id: origin.id, original: png, composite: png, editOrigin: origin)
        let screens = CaptureScreen.current
        XCTAssertFalse(screens.isEmpty)
        for (index, screen) in screens.enumerated() {
            let area = try XCTUnwrap(NSScreen.screens.first { $0.frame == screen.frame }).visibleFrame
            let source = CGRect(x: area.midX - 240, y: area.midY - 135, width: 480, height: 270)
            owner.thumbnail.show(image, from: source, on: screen) {
                owner.editThumbnail(doc, on: screen)
            }
            try await Task.sleep(for: .milliseconds(450))
            let button = try XCTUnwrap(owner.thumbnail.panel?.contentView as? NSButton)
            button.performClick(nil)
            try await Task.sleep(for: .milliseconds(180))
            let window = try XCTUnwrap(owner.editorWindow)
            XCTAssertNil(owner.thumbnail.panel)
            XCTAssertTrue(window.isVisible)
            XCTAssertTrue(window.styleMask.contains([.titled, .closable, .resizable]))
            XCTAssertEqual(window.level, .normal)
            XCTAssertTrue(area.contains(window.frame))
            XCTAssertLessThan(window.frame.width, area.width)
            XCTAssertLessThan(window.frame.height, area.height)
            let before = try XCTUnwrap(owner.selection)
            if index > 0 {
                window.performClose(nil)
                XCTAssertFalse(owner.isActive)
                continue
            }

            if let dir = ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"] {
                let target = CaptureWindow(id: CGWindowID(window.windowNumber), frame: window.frame,
                                           isPin: false, ownerPID: getpid())
                let captured = try await ScreenKitWindowCapture().capture(target)
                try CaptureBitmap.png(captured).write(to: URL(fileURLWithPath: dir)
                    .appendingPathComponent("window-editor-native.png"))
            }
            window.setContentSize(CGSize(width: 480, height: 350))
            window.setFrameOrigin(CGPoint(x: area.midX - 240, y: area.midY - 185))
            try await Task.sleep(for: .milliseconds(130))
            let rect = try XCTUnwrap(owner.selection)
            XCTAssertNotEqual(before, rect)
            XCTAssertTrue(window.frame.contains(rect))
            XCTAssertEqual(rect.width / rect.height, size.width / size.height, accuracy: 0.001)
            let canvas = try XCTUnwrap(owner.canvas)
            canvas.tool = .rectangle
            func mouse(_ type: NSEvent.EventType, _ fraction: CGFloat) throws {
                let point = CGPoint(x: rect.minX + rect.width * fraction, y: rect.minY + rect.height * fraction)
                let event = try XCTUnwrap(NSEvent.mouseEvent(with: type, location: window.convertPoint(fromScreen: point),
                    modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime,
                    windowNumber: window.windowNumber, context: nil, eventNumber: 1, clickCount: 1, pressure: 1))
                window.sendEvent(event)
            }
            try mouse(.leftMouseDown, 0.25)
            try mouse(.leftMouseDragged, 0.75)
            try mouse(.leftMouseUp, 0.75)
            let mark = try XCTUnwrap(canvas.editableMarks.first)
            XCTAssertEqual(mark.start.x, 240, accuracy: 2)
            XCTAssertEqual(mark.start.y, 135, accuracy: 2)
            XCTAssertEqual(mark.end.x, 720, accuracy: 2)
            XCTAssertEqual(mark.end.y, 405, accuracy: 2)
            try saveSnapshot(XCTUnwrap(window.contentView), name: "window-editor")
            var color: String?
            owner.onCopyText = { color = $0 }
            owner.togglePicker()
            try mouse(.leftMouseDown, 0.5)
            try mouse(.leftMouseUp, 0.5)
            XCTAssertNotNil(color)
            XCTAssertFalse(owner.picking)

            var saved: CaptureDocument?
            owner.onSave = { value, action in
                if action == .export { throw CancellationError() }
                saved = value
            }
            for action in [CaptureAction.export, .save] {
                owner.commit(action)
                for _ in 0..<120 where owner.busy { try await Task.sleep(for: .milliseconds(10)) }
                XCTAssertFalse(owner.busy)
                if action == .export {
                    XCTAssertTrue(window.isVisible)
                    XCTAssertTrue(owner.editorWindow === window)
                }
            }
            let result = try XCTUnwrap(saved)
            XCTAssertEqual(result.original, png)
            XCTAssertEqual(result.editOrigin, origin)
            XCTAssertEqual(try CaptureMarkup.decode(result.markup).marks.count, 1)
            XCTAssertNil(result.screenRect)
            XCTAssertFalse(window.isVisible)
            XCTAssertFalse(owner.isActive)
        }
        owner.editThumbnail(doc, on: try XCTUnwrap(screens.first))
        let reopened = try XCTUnwrap(owner.editorWindow)
        reopened.performClose(nil)
        XCTAssertNil(owner.editorWindow)
        XCTAssertFalse(owner.isActive)
    }
}
