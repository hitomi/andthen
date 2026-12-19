import XCTest
@testable import AndThen

private actor PausedCaptureReader: CaptureImageReading {
    private var continuation: CheckedContinuation<String, Never>?
    var entered: Bool { continuation != nil }
    private(set) var cancelled: Bool?
    func recognizeText(_ input: RecognitionInput) async throws -> String {
        let text = await withCheckedContinuation { continuation = $0 }
        cancelled = Task.isCancelled
        return text
    }
    func release() {
        continuation?.resume(returning: "旧画面")
        continuation = nil
    }
    func detectQR(_ input: RecognitionInput) async throws -> [CaptureQR] { [] }
}

@MainActor final class CaptureActionBoundaryTests: XCTestCase {
    private let small = CGRect(x: 20, y: 20, width: 12, height: 12)
    private let normal = CGRect(x: 20, y: 20, width: 94, height: 86)

    private func capture(_ rect: CGRect, reader: PausedCaptureReader = PausedCaptureReader()) throws -> CaptureController {
        let domain = "capture-actions-\(UUID())"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: domain))
        addTeardownBlock { UserDefaults(suiteName: domain)?.removePersistentDomain(forName: domain) }
        let owner = CaptureController(reader: reader, defaults: defaults)
        let screen = CaptureScreen(id: 2, frame: CGRect(x: 0, y: 0, width: 128, height: 128), scale: 1)
        let buffer = try CaptureBitmap.context(screen.frame.size)
        func image(_ gray: CGFloat) throws -> CGImage {
            buffer.setFillColor(CGColor(gray: gray, alpha: 1))
            buffer.fill(screen.frame)
            return try XCTUnwrap(buffer.makeImage())
        }
        let display = FrozenDisplay(screen: screen, image: try image(0), withPins: try image(1))
        let scene = FrozenDesktop(displays: [display], windows: [CaptureWindow(id: 1, frame: rect, isPin: false)])
        let focus = CGPoint(x: rect.midX, y: rect.midY)
        try owner.prepareSelection(scene, repeatLast: false, pointer: focus, includingPins: true)
        owner.begin(at: focus)
        owner.end(at: focus)
        XCTAssertEqual(owner.selection, rect)
        return owner
    }

    private func waitForOutput(_ owner: CaptureController) async throws {
        for _ in 0..<500 where owner.busy { try await Task.sleep(for: .milliseconds(2)) }
        XCTAssertFalse(owner.busy)
    }

    func testSmallCropInteriorMaskSurvivesPinLayerSwitchAndSave() async throws {
        let owner = try capture(small)
        defer { owner.cancel() }
        let editor = try XCTUnwrap(owner.canvas)
        editor.tool = .mask
        owner.begin(at: CGPoint(x: 25, y: 25))
        owner.end(at: CGPoint(x: 31, y: 31))
        XCTAssertEqual(owner.selection, small)
        XCTAssertTrue(editor.hasMasks)
        owner.togglePins()
        var result: CaptureDocument?
        owner.onSave = { document, _ in result = document }
        owner.commit(.save)
        try await waitForOutput(owner)
        let document = try XCTUnwrap(result)
        let output = try CaptureBitmap.image(document.composite)
        XCTAssertEqual(output.captureSize, small.size)
        XCTAssertEqual(CaptureBitmap.pixel(output, x: 2, yFromTop: 2)?.hex, "#000000")
        XCTAssertEqual(CaptureBitmap.pixel(output, x: 8, yFromTop: 3)?.hex, editor.style.color.hex)
        XCTAssertEqual(try RecognitionInput(document).masks.count, 1)
    }

    func testDoubleClickInTinySelectionConfirmsExactlyOnce() async throws {
        for rect in [small, small.insetBy(dx: 5, dy: 5)] {
            let owner = try capture(rect)
            defer { owner.cancel() }
            var actions = [CaptureAction]()
            owner.onSave = { _, action in actions.append(action) }
            let center = CGPoint(x: rect.midX, y: rect.midY)
            owner.begin(at: center, clicks: 2)
            owner.end(at: center)
            try await waitForOutput(owner)
            XCTAssertEqual(actions, [.copy])
        }
    }

    func testTinyCropMovesFromInteriorButRetainsOutsideResizeTargetWhileDrawing() throws {
        let owner = try capture(small)
        defer { owner.cancel() }
        let center = CGPoint(x: small.midX, y: small.midY)
        owner.begin(at: center)
        owner.end(at: CGPoint(x: center.x + 20, y: center.y))
        let moved = small.offsetBy(dx: 20, dy: 0)
        XCTAssertEqual(owner.selection, moved)
        owner.canvas?.tool = .mask
        owner.begin(at: CGPoint(x: moved.maxX + 6, y: center.y))
        owner.end(at: CGPoint(x: moved.maxX + 20, y: center.y))
        XCTAssertEqual(owner.selection?.width, moved.width + 20)
        XCTAssertTrue(owner.canvas?.editableMarks.isEmpty == true)
    }

    func testStyleDragInvalidatesPendingOCRBeforeFirstValueChange() async throws {
        let reader = PausedCaptureReader()
        let owner = try capture(normal, reader: reader)
        defer { owner.cancel() }
        let editor = try XCTUnwrap(owner.canvas)
        editor.tool = .rectangle
        owner.begin(at: CGPoint(x: 40, y: 40))
        owner.end(at: CGPoint(x: 80, y: 80))
        editor.tool = .select
        owner.begin(at: CGPoint(x: 40, y: 60))
        owner.end(at: CGPoint(x: 40, y: 60))
        XCTAssertNotNil(editor.selected)
        var copied = [String]()
        owner.onCopyText = { copied.append($0) }
        owner.recognize(qr: false)
        for _ in 0..<500 where !(await reader.entered) { try await Task.sleep(for: .milliseconds(2)) }
        let started = await reader.entered
        XCTAssertTrue(started)
        editor.setStyleEditing(true)
        XCTAssertTrue(editor.hasUnfinishedEdit)
        await reader.release()
        for _ in 0..<500 where await reader.cancelled == nil { try await Task.sleep(for: .milliseconds(2)) }
        let cancelled = await reader.cancelled
        XCTAssertEqual(cancelled, true)
        XCTAssertTrue(copied.isEmpty)
        XCTAssertTrue(owner.status.isEmpty)
        editor.setStyleEditing(false)
    }

    func testCancelledExportDoesNotLeaveCancelledRecognitionRunningInToolbar() async throws {
        let owner = try capture(normal)
        defer { owner.cancel() }
        owner.onSave = { _, _ in throw CancellationError() }
        owner.recognize(qr: false)
        XCTAssertTrue(owner.status.contains("正在识别"))
        owner.commit(.export)
        try await waitForOutput(owner)
        XCTAssertFalse(owner.status.contains("正在识别"))
        XCTAssertEqual(owner.selection, normal)
    }
}
