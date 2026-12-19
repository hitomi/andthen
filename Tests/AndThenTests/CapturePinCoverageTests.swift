import AppKit
import XCTest

@testable import AndThen

private actor PinSwitchReader: CaptureImageReading {
    private var paused: CheckedContinuation<String, Never>?
    var waiting: Bool { paused != nil }
    private(set) var cancelled: Bool?
    func recognizeText(_ input: RecognitionInput) async throws -> String {
        let answer = await withCheckedContinuation { paused = $0 }
        cancelled = Task.isCancelled
        return answer
    }
    func finish() {
        paused?.resume(returning: "识别结果")
        paused = nil
    }
    func detectQR(_ input: RecognitionInput) async throws -> [CaptureQR] { [] }
}

@MainActor final class CapturePinCoverageTests: XCTestCase {
    private let left = CaptureScreen(
        id: 1, frame: CGRect(x: -100, y: -20, width: 100, height: 150), scale: 1, rotation: 90)
    private let right = CaptureScreen(id: 2, frame: CGRect(x: 0, y: -60, width: 190, height: 150), scale: 2)

    private func solid(_ size: CGSize, _ gray: CGFloat) throws -> CGImage {
        let c = try CaptureBitmap.context(size)
        c.setFillColor(CGColor(gray: gray, alpha: 1))
        c.fill(CGRect(origin: .zero, size: size))
        return try XCTUnwrap(c.makeImage())
    }

    private func fixture(_ pin: CGRect, region: CGRect, reader: PinSwitchReader = PinSwitchReader()) throws
        -> CaptureController
    {
        let key = "capture-pin-coverage-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: key))
        addTeardownBlock { UserDefaults(suiteName: key)?.removePersistentDomain(forName: key) }
        let controller = CaptureController(reader: reader, defaults: defaults)
        let layer = FrozenDisplay.PinLayer(rect: pin, alpha: 1, image: try solid(CGSize(width: 24, height: 24), 1))
        let displays = try [left, right].map { screen in
            let size = screen.frame.size.applying(CGAffineTransform(scaleX: screen.scale, y: screen.scale))
            return try FrozenDisplay(screen: screen, image: solid(size, 0)).addingPins([layer])
        }
        let scene = FrozenDesktop(displays: displays, windows: [CaptureWindow(id: 3, frame: pin, isPin: true)])
        try controller.prepareSelection(scene, repeatLast: false, pointer: region.origin, includingPins: false)
        controller.begin(at: region.origin)
        controller.end(at: CGPoint(x: region.maxX, y: region.maxY))
        XCTAssertEqual(controller.selection, region)
        return controller
    }

    private func finish(_ owner: CaptureController) async throws {
        for _ in 0..<300 where owner.busy { try await Task.sleep(for: .milliseconds(3)) }
        XCTAssertFalse(owner.busy)
    }

    func testCopyRetrySurvivesTogglingPinsOutsideMixedScaleCrop() async throws {
        let region = CGRect(x: -40, y: 25, width: 90, height: 60)
        for pin in [CGRect(x: -40, y: -15, width: 90, height: 27), CGRect(x: 120, y: 100, width: 20, height: 20)] {
            let owner = try fixture(pin, region: region)
            defer { owner.cancel() }
            let editor = try XCTUnwrap(owner.canvas)
            let revision = editor.revision
            var actions = [CaptureAction]()
            owner.onSave = { _, action in
                actions.append(action)
                if action == .copy { throw CaptureError.copyFailed }
            }
            owner.commit(.copy)
            try await finish(owner)
            let warning = owner.status
            XCTAssertTrue(owner.retryAvailable)
            owner.togglePins()
            XCTAssertTrue(owner.includePins)
            XCTAssertEqual(editor.revision, revision)
            XCTAssertEqual(owner.status, warning)
            XCTAssertTrue(owner.retryAvailable)
            owner.commit(.retryCopy)
            try await finish(owner)
            XCTAssertEqual(actions, [.copy, .retryCopy])
        }
    }

    func testOnlyTouchedNativeRowsInvalidateRunningRecognition() async throws {
        let pin = CGRect(x: -15, y: 41.5, width: 45, height: 16)
        for top: CGFloat in [41.5, 42] {
            let reader = PinSwitchReader()
            let crop = CGRect(x: 0, y: 0, width: 64, height: top)
            let owner = try fixture(pin, region: crop, reader: reader)
            defer { owner.cancel() }
            var copies = [String]()
            owner.onCopyText = { copies.append($0) }
            owner.recognize(qr: false)
            for _ in 0..<400 where !(await reader.waiting) { try await Task.sleep(for: .milliseconds(3)) }
            let waiting = await reader.waiting
            XCTAssertTrue(waiting)
            owner.togglePins()
            await reader.finish()
            for _ in 0..<400 where await reader.cancelled == nil || owner.status.contains("正在识别") {
                try await Task.sleep(for: .milliseconds(3))
            }
            let cancelled = await reader.cancelled
            XCTAssertEqual(cancelled, top > pin.minY)
            XCTAssertEqual(copies, top > pin.minY ? [] : ["识别结果"])
            let image = try XCTUnwrap(owner.canvas?.base)
            XCTAssertEqual(
                CaptureBitmap.pixel(image, x: 12, yFromTop: 0)?.hex, top > pin.minY ? "#FFFFFF" : "#000000")
        }
    }

    func testToggleAcrossSeamRejectsPreviousCopyAndExportsFreshPinnedPixels() async throws {
        let pin = CGRect(x: -8, y: 10, width: 20, height: 18)
        let region = CGRect(x: -40, y: 0, width: 80, height: 40)
        let owner = try fixture(pin, region: region)
        defer { owner.cancel() }
        var saved = [CaptureDocument]()
        owner.onSave = { document, action in
            XCTAssertEqual(action, .copy)
            saved.append(document)
            if saved.count == 1 { throw CaptureError.copyFailed }
        }
        owner.commit(.copy)
        try await finish(owner)
        XCTAssertTrue(owner.retryAvailable)
        owner.togglePins()
        XCTAssertFalse(owner.retryAvailable)
        owner.commit(.retryCopy)
        XCTAssertFalse(owner.busy)
        owner.commit(.copy)
        try await finish(owner)
        XCTAssertEqual(saved.count, 2)
        XCTAssertEqual(saved.first?.id, saved.last?.id)
        let before = try CaptureBitmap.image(XCTUnwrap(saved.first?.composite))
        let after = try CaptureBitmap.image(XCTUnwrap(saved.last?.composite))
        for x in [79, 80] {
            XCTAssertEqual(CaptureBitmap.pixel(before, x: x, yFromTop: 42)?.hex, "#000000")
            XCTAssertEqual(CaptureBitmap.pixel(after, x: x, yFromTop: 42)?.hex, "#FFFFFF")
        }
    }

    func testUnchangedSelectionStillUsesNewPinStateForEyedropperAndNextMove() throws {
        let pin = CGRect(x: 55.5, y: 15, width: 48, height: 18)
        let box = CGRect(x: -30, y: 0, width: 60, height: 40)
        let owner = try fixture(pin, region: box)
        defer { owner.cancel() }
        let editor = try XCTUnwrap(owner.canvas)
        let initial = editor.base
        var copied = [String]()
        owner.onCopyText = { copied.append($0) }
        owner.togglePicker()
        owner.togglePins()
        let sample = CGPoint(x: 66.5, y: 19.5)
        owner.begin(at: sample)
        XCTAssertEqual(copied, ["#FFFFFF"])
        XCTAssertTrue(editor.base === initial)
        XCTAssertEqual(owner.selection, box)
        let start = CGPoint(x: 0, y: 20)
        let moved = CGPoint(x: 50, y: 20)
        owner.begin(at: start)
        owner.drag(to: moved)
        owner.escape()
        owner.end(at: moved)
        XCTAssertEqual(owner.selection, box)
        XCTAssertTrue(editor.base === initial)
        owner.begin(at: start)
        owner.end(at: moved)
        XCTAssertEqual(owner.selection, box.offsetBy(dx: 50, dy: 0))
        let x = Int((sample.x - 20) * 2)
        let y = Int((40 - sample.y) * 2) - 1
        XCTAssertEqual(CaptureBitmap.pixel(editor.base, x: x, yFromTop: y)?.hex, "#FFFFFF")
        owner.togglePins()
        XCTAssertEqual(CaptureBitmap.pixel(editor.base, x: x, yFromTop: y)?.hex, "#000000")
    }

    func testNativePixelCoverageTracksActualIndependentAxesAtHalfPointSeams() throws {
        let layers = [
            FrozenDisplay.PinLayer(
                rect: CGRect(x: -10.5, y: 5.5, width: 38, height: 22), alpha: 1,
                image: try solid(CGSize(width: 20, height: 15), 1))
        ]
        let displays = try [left, right].map { screen in
            let size = CGSize(
                width: screen.frame.width * screen.scale, height: screen.frame.height * screen.scale + 1)
            return try FrozenDisplay(screen: screen, image: solid(size, 0)).addingPins(layers)
        }
        let scene = FrozenDesktop(displays: displays, windows: [])
        var touched = 0
        var untouched = 0
        for x: CGFloat in [-23, -15, -10.5, -5.5, 22.5, 28, 31] {
            for y: CGFloat in [0, 1.5, 3.5, 7.5, 25, 27.5, 31] {
                let crop = CGRect(x: x, y: y, width: 9, height: 4)
                let output = try scene.crop(crop, includingPins: true)
                var containsWhite = false
                for row in 0..<output.height {
                    for column in 0..<output.width where !containsWhite {
                        containsWhite = (CaptureBitmap.pixel(output, x: column, yFromTop: row)?.red ?? 0) > 0
                    }
                }
                if containsWhite { touched += 1 }
                if !scene.pinsAffectCrop(crop) {
                    untouched += 1
                    XCTAssertFalse(containsWhite, "missed \(crop)")
                }
            }
        }
        XCTAssertGreaterThan(touched, 0)
        XCTAssertGreaterThan(untouched, 0)
    }
}
