import AppKit
import XCTest

@testable import AndThen

@MainActor private final class TestWindowCapture: WindowCapturing {
    var requests = [CGWindowID]()
    var image: CGImage?
    var delay = false
    func capture(_ target: CaptureWindow) async throws -> CGImage {
        requests.append(target.id)
        if delay { try? await Task.sleep(for: .seconds(1)) }
        guard let image else { throw CaptureError.windowUnavailable }
        return image
    }
}

@MainActor final class CaptureInteractionTests: XCTestCase {
    private let main = CaptureScreen(id: 1, frame: CGRect(x: 0, y: 0, width: 128, height: 100), scale: 1)
    private let left = CaptureScreen(
        id: 2, frame: CGRect(x: -96, y: -16, width: 96, height: 156), scale: 1, rotation: 90)
    private let pin = CGRect(x: 16, y: 16, width: 60, height: 56)
    private let window = CGRect(x: 8, y: 8, width: 100, height: 80)
    private let focus = CGPoint(x: 32, y: 40)
    private let red = CaptureColor(red: 1, green: 0, blue: 0)
    private let blue = CaptureColor(red: 0, green: 0, blue: 1)
    private let green = CaptureColor(red: 0, green: 1, blue: 0)

    private func image(_ screen: CaptureScreen, _ color: CaptureColor) throws -> CGImage {
        let bitmap = try CaptureBitmap.context(screen.frame.size)
        bitmap.setFillColor(color.color)
        bitmap.fill(CGRect(origin: .zero, size: screen.frame.size))
        return try XCTUnwrap(bitmap.makeImage())
    }

    private func scene(new: Bool = false) throws -> FrozenDesktop {
        FrozenDesktop(
            displays: [
                FrozenDisplay(
                    screen: main, image: try image(main, new ? blue : red), withPins: try image(main, green)),
                FrozenDisplay(screen: left, image: try image(left, new ? red : blue)),
            ],
            windows: [
                CaptureWindow(id: 3, frame: pin, isPin: true),
                CaptureWindow(id: 4, frame: window, isPin: false),
            ])
    }

    private func isolated(_ body: (CaptureController, UserDefaults) async throws -> Void) async throws {
        let name = "andthen.capture.interaction." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        let owner = CaptureController(defaults: defaults)
        defer { owner.cancel() }
        try await body(owner, defaults)
    }

    private func space(_ type: NSEvent.EventType, flags: NSEvent.ModifierFlags = [], repeatKey: Bool = false) throws -> NSEvent {
        try XCTUnwrap(NSEvent.keyEvent(
            with: type, location: .zero, modifierFlags: flags, timestamp: 0, windowNumber: 0, context: nil,
            characters: " ", charactersIgnoringModifiers: " ", isARepeat: repeatKey, keyCode: 49))
    }

    private func settle(_ owner: CaptureController) async throws {
        for _ in 0..<100 where owner.busy { try await Task.sleep(for: .milliseconds(3)) }
        XCTAssertFalse(owner.busy)
    }

    func testLiveClickUsesWholeNewWindowAndPreservesLastFrozenRegion() async throws {
        try await isolated { _, defaults in
            let api = TestWindowCapture()
            api.image = try image(left, blue)
            let owner = CaptureController(defaults: defaults, windowCapture: api)
            defer { owner.cancel() }
            let last = Data("frozen".utf8)
            defaults.set(last, forKey: "capture.lastRegion")
            var saves = [CaptureDocument]()
            owner.onSave = { doc, action in
                XCTAssertEqual(action, .windowCopy)
                saves.append(doc)
            }
            owner.currentWindows = {
                [CaptureWindow(id: 5, frame: self.pin, isPin: true),
                 CaptureWindow(id: 6, frame: self.window, isPin: false, ownerPID: 45, ownerName: "实时窗口")]
            }
            try owner.prepareSelection(scene(), repeatLast: false, pointer: focus, includingPins: false)
            XCTAssertTrue(owner.handleSpace(try space(.keyDown)))
            owner.begin(at: focus)
            XCTAssertTrue(owner.liveWindowMode)
            owner.end(at: focus)
            try await settle(owner)
            XCTAssertEqual(api.requests, [6])
            XCTAssertFalse(owner.liveWindowMode)
            XCTAssertFalse(owner.isActive)
            XCTAssertNil(owner.canvas)
            XCTAssertEqual(saves.count, 1)
            let doc = try XCTUnwrap(saves.first)
            XCTAssertNil(doc.screenRect)
            XCTAssertEqual(doc.original, doc.composite)
            let canvas = try MarkupCanvas(document: doc)
            XCTAssertEqual(canvas.base.captureSize, left.frame.size)
            XCTAssertGreaterThan(try XCTUnwrap(CaptureBitmap.pixel(canvas.base, x: 5, yFromTop: 5)).blue, 0.9)
            canvas.tool = .rectangle
            canvas.begin(at: CGPoint(x: 8, y: 8), clicks: 1)
            canvas.end(at: CGPoint(x: 44, y: 44), shift: false)
            XCTAssertEqual(canvas.editableMarks.count, 1)
            let edit = try canvas.snapshot()
            XCTAssertEqual(edit.id, doc.id)
            guard case .window("实时窗口") = edit.source else { return XCTFail("编辑后应沿用实时窗口来源") }
            let encoded = try JSONEncoder().encode(edit)
            let decoded = try JSONDecoder().decode(CaptureDocument.self, from: encoded)
            guard case .frontmost = decoded.source else { return XCTFail("来源名称不应随图片序列化") }
            XCTAssertEqual(defaults.data(forKey: "capture.lastRegion"), last)
        }
    }

    func testWindowFailureCancellationAndSpaceDragNeverUseWrongPixels() async throws {
        try await isolated { _, defaults in
            let api = TestWindowCapture()
            let owner = CaptureController(defaults: defaults, windowCapture: api)
            owner.onSave = { _, _ in XCTFail("失败、取消或拖动不能自动复制") }
            defer { owner.cancel() }
            try owner.prepareSelection(scene(), repeatLast: false, pointer: focus, includingPins: true)
            XCTAssertTrue(owner.handleSpace(try space(.keyDown, flags: .option)))
            owner.begin(at: focus, option: true)
            owner.end(at: focus)
            XCTAssertTrue(owner.handleSpace(try space(.keyUp)))
            XCTAssertTrue(api.requests.isEmpty)
            XCTAssertTrue(owner.handleSpace(try space(.keyDown)))
            owner.begin(at: focus)
            owner.end(at: focus)
            XCTAssertTrue(owner.handleSpace(try space(.keyUp)))
            try await settle(owner)
            XCTAssertFalse(owner.liveWindowMode)
            XCTAssertEqual(api.requests, [3])
            XCTAssertNil(owner.canvas)
            XCTAssertFalse(owner.status.isEmpty)
            api.delay = true
            api.image = try image(left, blue)
            XCTAssertTrue(owner.handleSpace(try space(.keyDown)))
            owner.begin(at: focus)
            owner.end(at: focus)
            await Task.yield()
            owner.escape()
            try owner.prepareSelection(scene(), repeatLast: false, pointer: focus, includingPins: false)
            XCTAssertTrue(owner.handleSpace(try space(.keyDown)))
            owner.begin(at: focus)
            owner.end(at: CGPoint(x: 60, y: 62))
            try await Task.sleep(for: .milliseconds(25))
            XCTAssertEqual(owner.canvas?.base.captureSize, CGSize(width: 28, height: 22))
            XCTAssertFalse(owner.historical)
            XCTAssertFalse(owner.liveWindowMode)
            XCTAssertFalse(owner.busy)
        }
    }

    func testWheelRequiresPointerInsideSelectionOnPortraitScreen() async throws {
        try await isolated { owner, _ in
            _ = NSApplication.shared
            let desktop = try scene()
            let start = CGPoint(x: -80, y: 20)
            try owner.prepareSelection(desktop, repeatLast: false, pointer: start, includingPins: false)
            owner.begin(at: start)
            owner.end(at: CGPoint(x: -20, y: 110))
            let canvas = try XCTUnwrap(owner.canvas)
            canvas.tool = .number
            let panel = CapturePanel(frame: left.frame, level: 2)
            defer { panel.close() }
            let backdrop = CaptureBackdrop(display: desktop.displays[1], controller: owner)
            panel.contentView = backdrop
            let wheel = MarkupTestWheel()
            wheel.hostWindow = panel
            wheel.point = panel.convertPoint(fromScreen: CGPoint(x: -10, y: 15))
            backdrop.scrollWheel(with: wheel)
            XCTAssertEqual(canvas.style.fontSize, 30)
            wheel.point = panel.convertPoint(fromScreen: CGPoint(x: -50, y: 65))
            backdrop.scrollWheel(with: wheel)
            XCTAssertEqual(canvas.style.fontSize, 28)
        }
    }

    func testCameraHoverRevealsLiveDesktopAndReleaseRestoresFreeze() async throws {
        try await isolated { owner, _ in
            _ = NSApplication.shared
            let scene = try scene()
            try owner.prepareSelection(scene, repeatLast: false, pointer: focus, includingPins: false)
            let newer = window.offsetBy(dx: 7, dy: 3)
            owner.currentWindows = { [CaptureWindow(id: 23, frame: newer, isPin: false)] }
            let panel = CapturePanel(frame: main.frame, level: 2)
            defer { panel.close(); NSCursor.arrow.set() }
            let backdrop = CaptureBackdrop(display: scene.displays[0], controller: owner)
            panel.contentView = backdrop
            @MainActor func move(_ flags: NSEvent.ModifierFlags) throws {
                owner.hover(try XCTUnwrap(NSEvent.mouseEvent(
                    with: .mouseMoved, location: panel.convertPoint(fromScreen: focus),
                    modifierFlags: flags, timestamp: 0, windowNumber: panel.windowNumber,
                    context: nil, eventNumber: 1, clickCount: 0, pressure: 0)))
            }
            @MainActor func opacity() throws -> CGFloat {
                let bitmap = try CaptureBitmap.context(main.frame.size)
                NSGraphicsContext.saveGraphicsState()
                defer { NSGraphicsContext.restoreGraphicsState() }
                NSGraphicsContext.current = NSGraphicsContext(cgContext: bitmap, flipped: false)
                backdrop.draw(backdrop.bounds)
                let rep = NSBitmapImageRep(cgImage: try XCTUnwrap(bitmap.makeImage()))
                return try XCTUnwrap(rep.colorAt(x: 5, y: 5)).alphaComponent
            }
            try move(.command)
            XCTAssertFalse(owner.liveWindowMode)
            XCTAssertFalse(owner.handleSpace(try space(.keyDown, flags: .command)))
            XCTAssertTrue(owner.handleSpace(try space(.keyDown)))
            XCTAssertTrue(owner.liveWindowMode)
            XCTAssertTrue(owner.handleSpace(try space(.keyDown, repeatKey: true)))
            try move([])
            XCTAssertTrue(owner.liveWindowMode)
            XCTAssertEqual(owner.hovered, newer)
            XCTAssertLessThan(try opacity(), 0.03)
            try move(.option)
            XCTAssertFalse(owner.liveWindowMode)
            XCTAssertNil(owner.hovered)
            try move([])
            XCTAssertTrue(owner.liveWindowMode)
            XCTAssertTrue(owner.handleSpace(try space(.keyUp)))
            XCTAssertFalse(owner.liveWindowMode)
            try move([])
            XCTAssertEqual(owner.hovered, window)
            XCTAssertEqual(try opacity(), 1)
            owner.begin(at: focus)
            owner.end(at: focus)
            XCTAssertEqual(owner.selection, window)
            XCTAssertFalse(owner.handleSpace(try space(.keyDown)))
            XCTAssertFalse(owner.liveWindowMode)
        }
    }

    func testWindowShadowAndNonactivatingThumbnail() async throws {
        guard ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" else { return }
        _ = NSApplication.shared
        let target = NSWindow(contentRect: CGRect(x: 0, y: 0, width: 410, height: 215),
                             styleMask: [.titled, .closable], backing: .buffered, defer: false)
        target.title = "AndThen"
        target.isReleasedWhenClosed = false
        target.hasShadow = true
        target.ignoresMouseEvents = true
        target.center()
        target.orderFrontRegardless()
        let thumbnail = WindowThumbnail()
        defer { thumbnail.dismiss(); target.close() }
        try await Task.sleep(for: .milliseconds(180))
        let top = try XCTUnwrap(NSScreen.screens.first).frame.maxY
        let window = try XCTUnwrap(CaptureWindow.visible(primaryTop: top, pins: []).first {
            $0.id == CGWindowID(target.windowNumber)
        })
        XCTAssertEqual(window.ownerPID, getpid())
        XCTAssertEqual(window.frame.midX, target.frame.midX, accuracy: 2)
        XCTAssertEqual(window.frame.midY, target.frame.midY, accuracy: 2)
        let image = try await ScreenKitWindowCapture().capture(window)
        let body = target.convertToBacking(target.frame).size
        XCTAssertGreaterThan(image.captureSize.width, body.width)
        XCTAssertGreaterThan(image.captureSize.height, body.height)
        let rep = NSBitmapImageRep(cgImage: image)
        let mid = image.height / 2
        let edge = (image.width - Int(body.width)) / 2
        func alpha(_ x: Int, _ y: Int) -> CGFloat { rep.colorAt(x: x, y: y)?.alphaComponent ?? -1 }
        XCTAssertEqual(alpha(0, 0), 0)
        XCTAssertGreaterThan(alpha(edge - 3, mid), 0)
        XCTAssertLessThan(alpha(edge - 3, mid), 1)
        let topRow = try XCTUnwrap((0..<mid).first { alpha(image.width / 2, $0) > 0.95 })
        XCTAssertLessThan(alpha(edge + 2, topRow + 1), 0.95)
        XCTAssertGreaterThan(alpha(edge + 2, mid), 0.95)

        var clicks = 0
        for screen in CaptureScreen.current {
            let frame = try XCTUnwrap(NSScreen.screens.first { $0.frame == screen.frame }).visibleFrame
            let source = CGRect(x: frame.midX - 205, y: frame.midY - 109, width: 410, height: 218)
            thumbnail.show(image, from: source, on: screen) { clicks += 1 }
            try await Task.sleep(for: .milliseconds(450))
            let panel = try XCTUnwrap(thumbnail.panel)
            XCTAssertFalse(panel.isKeyWindow)
            XCTAssertFalse(panel.ignoresMouseEvents)
            XCTAssertEqual(panel.frame.maxX, frame.maxX - 16, accuracy: 1)
            XCTAssertEqual(panel.frame.minY, frame.minY + 16, accuracy: 1)
            let button = try XCTUnwrap(panel.contentView as? NSButton)
            button.performClick(nil)
            XCTAssertNil(thumbnail.panel)
        }
        XCTAssertEqual(clicks, CaptureScreen.current.count)
        let display = try XCTUnwrap(CaptureScreen.current.first)
        thumbnail.show(image, from: display.frame, on: display, duration: .milliseconds(50)) {
            XCTFail("超时不应打开编辑器")
        }
        try await Task.sleep(for: .milliseconds(820))
        XCTAssertNil(thumbnail.panel)
    }

    func testWindowAPIExcludesCoverAndReadsNewFrame() async throws {
        guard ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" else { return }
        _ = NSApplication.shared
        let target = ToolPanel(), cover = ToolPanel()
        defer { cover.close(); target.close() }
        target.setContentSize(CGSize(width: 222, height: 144))
        target.hasShadow = false
        target.center()
        target.ignoresMouseEvents = true
        target.backgroundColor = .red
        target.orderFrontRegardless()
        let window = CaptureWindow(id: CGWindowID(target.windowNumber), frame: target.frame,
                                   isPin: false, ownerPID: getpid())
        target.setContentSize(CGSize(width: 264, height: 158))
        target.backgroundColor = .blue
        cover.setFrame(target.frame, display: true)
        cover.ignoresMouseEvents = true
        cover.backgroundColor = .green
        cover.orderFrontRegardless()
        try await Task.sleep(for: .milliseconds(200))
        let api = ScreenKitWindowCapture()
        let result = try await api.capture(window)
        XCTAssertEqual(result.captureSize, target.convertToBacking(target.contentLayoutRect).size)
        let pixel = try XCTUnwrap(CaptureBitmap.pixel(result, x: result.width / 2, yFromTop: result.height / 2))
        XCTAssertGreaterThan(pixel.blue, 0.8)
        XCTAssertLessThan(max(pixel.red, pixel.green), 0.3)
        target.orderOut(nil)
        try await Task.sleep(for: .milliseconds(120))
        do {
            _ = try await api.capture(window)
            XCTFail("隐藏的原窗口不能被替换成覆盖窗口")
        } catch CaptureError.windowUnavailable {}
    }

    func testSnapDragBackToOriginAndCoalescedMouseUp() async throws {
        try await isolated { owner, _ in
            try owner.prepareSelection(scene(), repeatLast: false, pointer: focus, includingPins: true)
            XCTAssertEqual(owner.hovered, pin)
            owner.begin(at: focus)
            owner.drag(to: CGPoint(x: 90, y: 75))
            XCTAssertNil(owner.hovered)
            owner.end(at: focus)
            XCTAssertNil(owner.selection, "拖回起点不能提交上次预览，也不应恢复旧窗口吸附")
            owner.begin(at: focus, option: true)
            owner.end(at: focus)
            XCTAssertNil(owner.selection)
            owner.begin(at: focus)
            owner.end(at: CGPoint(x: 60, y: 62))
            XCTAssertEqual(owner.selection, CGRect(x: 32, y: 40, width: 28, height: 22))
            owner.cancel()
            try owner.prepareSelection(scene(), repeatLast: false, pointer: focus, includingPins: false)
            owner.begin(at: focus)
            owner.end(at: focus)
            XCTAssertEqual(owner.selection, window)
        }
    }

    func testPickerCancelsInPlaceAndNeverCommitsUnderlyingSelection() async throws {
        try await isolated { owner, defaults in
            var copies = [String]()
            owner.onCopyText = { copies.append($0) }
            owner.onSave = { _, _ in XCTFail("取色不应新建截图") }
            try owner.prepareSelection(scene(), repeatLast: false, pointer: focus, includingPins: true)
            owner.togglePicker()
            owner.escape()
            XCTAssertFalse(owner.picking)
            owner.togglePicker()
            owner.begin(at: CGPoint(x: 150, y: 170))
            XCTAssertTrue(owner.picking)
            XCTAssertTrue(copies.isEmpty)
            owner.begin(at: focus)
            XCTAssertEqual(copies, [green.hex])
            XCTAssertNil(owner.canvas)
            try owner.prepareSelection(scene(), repeatLast: false, pointer: focus, includingPins: true)
            owner.begin(at: focus)
            owner.end(at: focus)
            let editor = try XCTUnwrap(owner.canvas)
            editor.tool = .rectangle
            editor.begin(at: CGPoint(x: 2, y: 2), clicks: 1)
            editor.end(at: CGPoint(x: 35, y: 40), shift: false)
            owner.togglePicker()
            owner.commit(.copy)
            XCTAssertFalse(owner.busy)
            owner.escape()
            XCTAssertEqual(owner.selection, pin)
            XCTAssertEqual(editor.editableMarks.count, 1)
            owner.togglePicker()
            owner.begin(at: focus)
            XCTAssertEqual(copies, [green.hex, green.hex])
            owner.togglePins()
            owner.togglePicker()
            owner.begin(at: focus)
            XCTAssertEqual(copies, [green.hex, green.hex, red.hex])
            XCTAssertEqual(editor.editableMarks.count, 1)
            XCTAssertEqual(owner.selection, pin)
            XCTAssertNil(defaults.object(forKey: "capture.lastRegion"))
            XCTAssertNil(defaults.object(forKey: "capture.includePins"))
        }
    }

    func testRepeatUsesNewPixelsAndNoPreviousAnnotationsOrTemporaryPinOverride() async throws {
        try await isolated { owner, defaults in
            var saved = [CaptureDocument]()
            owner.onSave = { doc, action in
                XCTAssertEqual(action, .copy)
                saved.append(doc)
            }
            try owner.prepareSelection(scene(), repeatLast: false, pointer: focus, includingPins: true)
            owner.togglePins()
            let start = CGPoint(x: -48, y: 16)
            owner.begin(at: start)
            owner.drag(to: CGPoint(x: 35, y: 40))
            owner.end(at: CGPoint(x: 48, y: 72))
            let area = CGRect(x: -48, y: 16, width: 96, height: 56)
            XCTAssertEqual(owner.selection, area)
            let editor = try XCTUnwrap(owner.canvas)
            editor.tool = .rectangle
            editor.begin(at: CGPoint(x: 2, y: 2), clicks: 1)
            editor.end(at: CGPoint(x: 35, y: 40), shift: false)
            owner.commit(.copy)
            owner.commit(.copy)
            owner.togglePins()
            owner.togglePicker()
            XCTAssertFalse(owner.includePins)
            XCTAssertFalse(owner.picking)
            try await settle(owner)
            XCTAssertEqual(saved.count, 1)
            XCTAssertNotNil(saved.first?.markup)
            let previous = try XCTUnwrap(defaults.data(forKey: "capture.lastRegion"))
            try owner.prepareSelection(
                scene(new: true), repeatLast: true, pointer: focus, includingPins: true)
            try await settle(owner)
            XCTAssertEqual(saved.count, 2)
            let latest = try XCTUnwrap(saved.last)
            XCTAssertNil(latest.markup)
            XCTAssertEqual(latest.screenRect, area)
            let image = try CaptureBitmap.image(latest.original)
            XCTAssertEqual(CaptureBitmap.pixel(image, x: 20, yFromTop: 20)?.hex, red.hex)
            XCTAssertEqual(CaptureBitmap.pixel(image, x: 80, yFromTop: 25)?.hex, green.hex)
            var unplugged = try scene()
            unplugged.displays.removeLast()
            try owner.prepareSelection(unplugged, repeatLast: true, pointer: focus, includingPins: true)
            XCTAssertEqual(owner.hovered, pin)
            XCTAssertNil(owner.selection)
            XCTAssertFalse(owner.busy)
            XCTAssertTrue(owner.status.contains("重新框选"))
            XCTAssertEqual(saved.count, 2)
            XCTAssertEqual(defaults.data(forKey: "capture.lastRegion"), previous)
        }
    }
}

extension CaptureInteractionTests {
    func testRestoreLastRegionLeavesAnEditableCropOnTheCurrentFrame() async throws {
        try await isolated { owner, defaults in
            owner.onSave = { _, _ in XCTFail("仅恢复范围不应保存或复制") }
            let previous = CGRect(x: -48, y: 16, width: 96, height: 56)
            let region = CaptureRegion(rect: previous, screens: [main, left])
            let saved = try JSONEncoder().encode(region)
            defaults.set(saved, forKey: "capture.lastRegion")
            var unplugged = try scene()
            unplugged.displays.removeLast()
            try owner.prepareSelection(unplugged, repeatLast: false, pointer: focus, includingPins: false)
            XCTAssertFalse(owner.selectLastRegion())
            XCTAssertNil(owner.selection)
            XCTAssertTrue(owner.status.contains("重新框选"))
            owner.cancel()
            try owner.prepareSelection(scene(new: true), repeatLast: false, pointer: focus, includingPins: false)
            XCTAssertTrue(owner.selectLastRegion())
            XCTAssertEqual(owner.selection, previous)
            XCTAssertFalse(owner.busy)
            XCTAssertNil(owner.selectedWindow)
            let canvas = try XCTUnwrap(owner.canvas)
            XCTAssertEqual(CaptureBitmap.pixel(canvas.base, x: 20, yFromTop: 20)?.hex, red.hex)
            XCTAssertEqual(CaptureBitmap.pixel(canvas.base, x: 80, yFromTop: 20)?.hex, blue.hex)
            owner.begin(at: focus)
            owner.end(at: CGPoint(x: focus.x + 4, y: focus.y))
            XCTAssertEqual(owner.selection, previous.offsetBy(dx: 4, dy: 0))
            XCTAssertFalse(owner.selectLastRegion())
            XCTAssertTrue(owner.canvas === canvas)
            owner.cancel()
            XCTAssertEqual(defaults.data(forKey: "capture.lastRegion"), saved)
        }
    }

    func testRepeatCopyFailureCanRetryWithoutAnotherStoreWrite() async throws {
        try await isolated { owner, defaults in
            let area = CGRect(x: -70, y: 16, width: 52, height: 60)
            let region = CaptureRegion(rect: area, screens: [main, left])
            defaults.set(try JSONEncoder().encode(region), forKey: "capture.lastRegion")
            var calls = [CaptureAction]()
            var ids = [UUID]()
            owner.onSave = { doc, action in
                calls.append(action)
                ids.append(doc.id)
                if action == .copy { throw CaptureError.copyFailed }
            }
            try owner.prepareSelection(scene(), repeatLast: true, pointer: focus, includingPins: true)
            try await settle(owner)
            XCTAssertEqual(owner.activeScreen?.id, left.id)
            XCTAssertEqual(owner.selection, area)
            XCTAssertTrue(owner.retryAvailable)
            owner.commit(.retryCopy)
            owner.commit(.copy)
            try await settle(owner)
            XCTAssertEqual(calls, [.copy, .retryCopy])
            XCTAssertEqual(Set(ids).count, 1)
            XCTAssertNil(owner.canvas)
        }
    }

    func testDisplayRemovalKeepsAcceptedPixelsAndExitsPicker() async throws {
        try await isolated { owner, defaults in
            XCTAssertTrue(CaptureScreen.sameLayout([main, left], [left, main]))
            XCTAssertFalse(CaptureScreen.sameLayout([main, left], [main]))
            var rotated = left
            rotated.rotation = 270
            XCTAssertFalse(CaptureScreen.sameLayout([main, left], [main, rotated]))
            try owner.prepareSelection(scene(), repeatLast: false, pointer: focus, includingPins: true)
            owner.begin(at: focus)
            owner.end(at: focus)
            let editor = try XCTUnwrap(owner.canvas)
            editor.tool = .rectangle
            editor.begin(at: CGPoint(x: 2, y: 2), clicks: 1)
            editor.end(at: CGPoint(x: 32, y: 32), shift: false)
            let snapshot = try editor.snapshot()
            owner.togglePicker()
            owner.prepareEditor(editor, on: left)
            XCTAssertTrue(owner.historical)
            XCTAssertFalse(owner.picking)
            XCTAssertEqual(owner.activeScreen?.id, left.id)
            XCTAssertEqual(editor.editableMarks.count, 1)
            var saved: CaptureDocument?
            owner.onSave = { doc, _ in saved = doc }
            owner.commit(.save)
            try await settle(owner)
            XCTAssertEqual(saved?.original, snapshot.original)
            XCTAssertEqual(saved?.id, snapshot.id)
            XCTAssertNil(defaults.object(forKey: "capture.lastRegion"))
        }
    }

    func testUnavailablePinLayerCannotReplaceFrozenPixels() async throws {
        try await isolated { owner, _ in
            var desktop = try scene()
            desktop.pinsAvailable = false
            try owner.prepareSelection(desktop, repeatLast: false, pointer: focus, includingPins: false)
            owner.begin(at: focus)
            owner.end(at: focus)
            let image = try XCTUnwrap(owner.canvas?.base)
            owner.togglePins()
            XCTAssertFalse(owner.includePins)
            XCTAssertTrue(owner.status.contains("重新截图"))
            XCTAssertTrue(owner.canvas?.base === image)
        }
    }
}
