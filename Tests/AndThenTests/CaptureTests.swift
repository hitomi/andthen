import CoreImage
import XCTest

@testable import AndThen

final class CaptureTests: XCTestCase {
    private func image(_ width: Int, _ height: Int, _ color: CaptureColor) throws -> CGImage {
        let bitmap = try CaptureBitmap.context(CGSize(width: width, height: height))
        bitmap.setFillColor(color.color)
        bitmap.fill(CGRect(x: 0, y: 0, width: width, height: height))
        return try XCTUnwrap(bitmap.makeImage())
    }
    let red = CaptureColor(red: 1, green: 0, blue: 0)
    let blue = CaptureColor(red: 0, green: 0, blue: 1)
    let green = CaptureColor(red: 0, green: 1, blue: 0)
    let white = CaptureColor(red: 1, green: 1, blue: 1)

    func testRepeatedImageExportsUseLocalTimeAndFreshNumericSuffixes() throws {
        let calendar = Calendar(identifier: .gregorian)
        let date = try XCTUnwrap(calendar.date(from: DateComponents(
            year: 2026, month: 12, day: 20, hour: 15, minute: 4, second: 8)))
        let capture = LibraryItem(kind: .capture, title: "截图 12/20/26, 3:04 PM")
        XCTAssertEqual(MediaFilename.imagePrefix(for: capture), String(localized: "截图"))
        let imported = LibraryItem(kind: .capture, title: "海岸.jpg")
        let prefix = MediaFilename.imagePrefix(for: imported)
        let names = (0..<8).map { _ in MediaFilename.make(prefix, extension: "png", at: date) }
        XCTAssertGreaterThan(Set(names).count, 1)
        for name in names {
            XCTAssertNotNil(name.wholeMatch(of: #/海岸 2026-12-20 15\.04\.08 [1-9][0-9]{5}\.png/#))
        }
    }

    func testNegativeCoordinatesRotatedScreenScaleAndGaps() throws {
        let left = CaptureScreen(
            id: 1, frame: CGRect(x: -40, y: -30, width: 40, height: 80), scale: 1, rotation: 90)
        let main = CaptureScreen(id: 2, frame: CGRect(x: 0, y: 0, width: 100, height: 50), scale: 2)
        let bottom = CaptureScreen(id: 3, frame: CGRect(x: 0, y: -25, width: 60, height: 25), scale: 1)
        let scene = FrozenDesktop(
            displays: [
                FrozenDisplay(screen: left, image: try image(40, 80, red)),
                FrozenDisplay(screen: main, image: try image(200, 100, green)),
                FrozenDisplay(screen: bottom, image: try image(60, 25, blue)),
            ],
            windows: [
                CaptureWindow(id: 9, frame: CGRect(x: -10, y: 5, width: 36, height: 12), isPin: true),
                CaptureWindow(id: 8, frame: main.frame, isPin: false),
            ])
        let capture = try scene.crop(CGRect(x: -20, y: -30, width: 120, height: 80), includingPins: false)
        XCTAssertEqual(capture.captureSize, CGSize(width: 240, height: 160))
        XCTAssertEqual(CaptureBitmap.pixel(capture, x: 0, yFromTop: 150)?.hex, "#FF0000")
        XCTAssertEqual(CaptureBitmap.pixel(capture, x: 218, yFromTop: 0)?.hex, "#00FF00")
        XCTAssertEqual(CaptureBitmap.pixel(capture, x: 48, yFromTop: 129)?.hex, "#0000FF")
        XCTAssertNil(CaptureBitmap.pixel(capture, x: 218, yFromTop: 125))
        XCTAssertNil(CaptureBitmap.pixel(capture, x: 90, yFromTop: 157))
        XCTAssertNil(scene.windowTarget(at: CGPoint(x: 96, y: -18), includingPins: true))
        XCTAssertEqual(scene.windowTarget(at: CGPoint(x: 5, y: 9), includingPins: true)?.frame.width, 36)
        XCTAssertEqual(scene.windowTarget(at: CGPoint(x: 5, y: 9), includingPins: false)?.frame, main.frame)
        let selection = CGRect(x: -5, y: 0, width: 40, height: 20)
        let last = CaptureRegion(rect: selection, screens: scene.screens)
        XCTAssertEqual(last.resolved(in: scene.screens), selection)
        var changed = scene.screens
        changed[0].rotation = 0
        XCTAssertNil(last.resolved(in: changed))
        XCTAssertNil(last.resolved(in: [main]))
        changed = scene.screens
        changed[1].frame.origin.x += 1
        XCTAssertNil(last.resolved(in: changed))
        changed = scene.screens.map {
            var screen = $0
            screen.frame.origin.x += 60
            return screen
        }
        XCTAssertEqual(last.resolved(in: changed), selection.offsetBy(dx: 60, dy: 0))
    }

    func testPinToggleAndOneScreenCropOrientation() throws {
        let screen = CaptureScreen(id: 12, frame: CGRect(x: -8, y: -8, width: 8, height: 8), scale: 2)
        let context = try CaptureBitmap.context(CGSize(width: 16, height: 16))
        context.setFillColor(white.color)
        context.fill(CGRect(x: 0, y: 0, width: 16, height: 16))
        context.setFillColor(red.color)
        context.fill(CGRect(x: 0, y: 10, width: 16, height: 6))
        let normal = try XCTUnwrap(context.makeImage())
        let display = FrozenDisplay(screen: screen, image: normal, withPins: try image(16, 16, blue))
        let scene = FrozenDesktop(displays: [display], windows: [])
        let rect = CGRect(x: -7, y: -4, width: 4, height: 4)
        let crop = try scene.crop(rect, includingPins: false)
        XCTAssertEqual(crop.captureSize, CGSize(width: 8, height: 8))
        XCTAssertEqual(CaptureBitmap.pixel(crop, x: 0, yFromTop: 0)?.hex, "#FF0000")
        XCTAssertEqual(CaptureBitmap.pixel(crop, x: 0, yFromTop: 7)?.hex, "#FFFFFF")
        let pinned = try scene.crop(rect, includingPins: true)
        XCTAssertEqual(CaptureBitmap.pixel(pinned, x: 0, yFromTop: 0)?.hex, "#0000FF")
        XCTAssertThrowsError(try scene.crop(CGRect(x: 10, y: 10, width: 4, height: 4), includingPins: true))
    }

    func testMaskIsAppliedBeforeLensRecognitionAndFlattening() throws {
        let base = try image(220, 100, red)
        let mask = CaptureMark(
            tool: .mask, start: CGPoint(x: 20, y: 45), end: CGPoint(x: 60, y: 70),
            style: CaptureStyle(color: blue))
        let lens = CaptureMark(
            tool: .lens, start: CGPoint(x: 40, y: 60), end: CGPoint(x: 150, y: 60),
            style: CaptureStyle(strength: 5))
        let markup = CaptureMarkup(marks: [lens, mask])
        let output = try MarkupRenderer.render(base, markup)
        XCTAssertNotEqual(CaptureBitmap.pixel(output, x: 150, yFromTop: 40)?.hex, "#FF0000")
        XCTAssertEqual(CaptureBitmap.pixel(output, x: 42, yFromTop: 40)?.hex, "#0000FF")
        let doc = CaptureDocument(
            original: try CaptureBitmap.png(base), composite: try CaptureBitmap.png(output),
            markup: try markup.encoded())
        let input = try RecognitionInput(doc)
        XCTAssertEqual(CaptureBitmap.pixel(input.image, x: 42, yFromTop: 40)?.hex, "#FFFFFF")
        XCTAssertFalse(input.permits(CGRect(x: 0, y: 0.4, width: 0.15, height: 0.1)))
        XCTAssertTrue(input.permits(CGRect(x: 0.6, y: 0.4, width: 0.15, height: 0.1)))
        let sealed = try CaptureMarkup.decode(doc.flattenedMarkup())
        XCTAssertTrue(sealed.marks.isEmpty)
        XCTAssertEqual(sealed.sealedMasks.count, 1)
        let copied = CaptureDocument(
            original: doc.composite, composite: doc.composite, markup: try sealed.encoded())
        let copyInput = try RecognitionInput(copied)
        XCTAssertFalse(copyInput.permits(CGRect(x: 0.15, y: 0.45, width: 0.05, height: 0.08)))
    }

    func testUnknownVersionFailsClosedAndBeautyDoesNotCrop() throws {
        let base = try image(100, 60, green)
        let invalid = try CaptureMarkup(
            version: 4, marks: [CaptureMark(tool: .pen, start: .zero, end: CGPoint(x: 5, y: 5))]
        ).encoded()
        XCTAssertThrowsError(try CaptureMarkup.decode(invalid))
        let pretty = try CaptureBeauty(padding: 10, shadow: 0, ratio: 1).render(base)
        XCTAssertEqual(pretty.captureSize, CGSize(width: 120, height: 120))
        XCTAssertEqual(CaptureBitmap.pixel(pretty, x: 60, yFromTop: 60)?.hex, "#00FF00")
        XCTAssertEqual(base.captureSize, CGSize(width: 100, height: 60))
    }

    @MainActor func testMarkupUndoRedoScaleReopenAndStyle() throws {
        let canvas = MarkupCanvas(image: try image(300, 200, white))
        canvas.tool = .rectangle
        canvas.begin(at: CGPoint(x: 15, y: 10), clicks: 1)
        canvas.end(at: CGPoint(x: 65, y: 80), shift: true)
        XCTAssertEqual(canvas.editableMarks[0].bounds.size, CGSize(width: 50, height: 50))
        let saved = try canvas.snapshot()
        canvas.reframe(image: try image(400, 400, white), scale: 2, offset: CGPoint(x: 30, y: 10))
        XCTAssertEqual(canvas.editableMarks[0].start, CGPoint(x: 60, y: 30))
        canvas.undoStep()
        XCTAssertTrue(canvas.editableMarks.isEmpty)
        canvas.redoStep()
        XCTAssertEqual(canvas.editableMarks[0].end, CGPoint(x: 160, y: 130))
        let other = try MarkupCanvas(document: saved)
        XCTAssertEqual(other.editableMarks[0].bounds.width, 50)
        XCTAssertEqual(try other.snapshot().id, saved.id)
        XCTAssertNotEqual(saved.original, saved.composite)
    }

    @MainActor func testLastRegionKeyRespectsLegacyBindingsAndExplicitDisable() throws {
        let name = "andthen.keys." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        defaults.set(["取色": "F"], forKey: "capture.keys")
        XCTAssertEqual(CapturePreferences(defaults: defaults).action(key: "F"), .picker)
        defaults.set(["取色": "B"], forKey: "capture.keys")
        let prefs = CapturePreferences(defaults: defaults)
        XCTAssertEqual(prefs.action(key: "F"), .previous)
        XCTAssertNotNil(prefs.bind(.previous, to: "B"))
        XCTAssertNil(prefs.bind(.previous, to: "L"))
        XCTAssertEqual(CapturePreferences(defaults: defaults).action(key: "L"), .previous)
        XCTAssertNil(prefs.bind(.previous, to: ""))
        let reopened = CapturePreferences(defaults: defaults)
        XCTAssertNil(reopened.action(key: "F"))
        XCTAssertNil(reopened.action(key: "L"))
        XCTAssertEqual(reopened.action(key: "B"), .picker)
    }

    @MainActor func testLegacyBindingsAndUnknownBindingsSurviveToolbarChanges() throws {
        let suite = "bindings." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set(["矩形": "K", "future": "F"], forKey: "capture.keys")
        defaults.set(["文字", "future", "矩形"], forKey: "capture.tools")
        let prefs = CapturePreferences(defaults: defaults)
        XCTAssertEqual(prefs.tools, [.text, .rectangle])
        XCTAssertNil(prefs.action(key: "F"))
        XCTAssertEqual(prefs.action(key: "K"), .tool(.rectangle))
        XCTAssertNil(prefs.bind(.picker, to: "I"))
        prefs.setIncluded(.text, false)
        XCTAssertEqual(defaults.dictionary(forKey: "capture.keys") as? [String: String],
                       ["矩形": "K", "future": "F", "取色": "I"])
        XCTAssertEqual(defaults.stringArray(forKey: "capture.tools"), ["矩形", "future"])
        for tool in CaptureTool.allCases {
            let data = try JSONEncoder().encode(tool)
            XCTAssertEqual(try JSONDecoder().decode(String.self, from: data), tool.rawValue)
        }
    }

    @MainActor func testKeyConflictKeepsOldValue() throws {
        let name = "andthen.tests." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        let prefs = CapturePreferences(defaults: defaults)
        XCTAssertNotNil(prefs.bind(.tool(.rectangle), to: "T"))
        XCTAssertEqual(prefs.action(key: "R"), .tool(.rectangle))
        XCTAssertNil(prefs.bind(.tool(.rectangle), to: "J"))
        XCTAssertEqual(CapturePreferences(defaults: defaults).action(key: "J"), .tool(.rectangle))
        XCTAssertNil(prefs.bind(.tool(.rectangle), to: ""))
        XCTAssertNil(prefs.action(key: "J"))
        prefs.restoreKeys()
        XCTAssertEqual(prefs.action(key: "R"), .tool(.rectangle))
    }

    func testVisionQRCodeAndCoveredCode() async throws {
        let value = "https://example.com/AndThen"
        let filter = try XCTUnwrap(
            CIFilter(name: "CIQRCodeGenerator", parameters: ["inputMessage": Data(value.utf8)]))
        let qr = try XCTUnwrap(filter.outputImage)
        let matrix = try XCTUnwrap(CIContext().createCGImage(qr, from: qr.extent))
        let context = try CaptureBitmap.context(CGSize(width: 480, height: 480))
        context.setFillColor(white.color)
        context.fill(CGRect(x: 0, y: 0, width: 480, height: 480))
        context.interpolationQuality = .none
        context.draw(matrix, in: CGRect(x: 50, y: 50, width: 380, height: 380))
        let pixels = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        let reader = VisionImageReader()
        var doc = CaptureDocument(original: pixels, composite: pixels)
        let found = try await reader.detectQR(doc)
        XCTAssertEqual(found.first?.payload, value)
        doc.markup = try CaptureMarkup(marks: [
            CaptureMark(tool: .mosaic, start: CGPoint(x: 160, y: 170), end: CGPoint(x: 200, y: 210))
        ]).encoded()
        let redacted = try await reader.detectQR(doc)
        XCTAssertTrue(redacted.isEmpty)
    }
}

extension CaptureTests {
    func testVisionReadsSyntheticLabelAndNotCoveredText() async throws {
        let ctx = try CaptureBitmap.context(CGSize(width: 900, height: 230))
        ctx.setFillColor(white.color)
        ctx.fill(CGRect(x: 0, y: 0, width: 900, height: 230))
        MarkupRenderer.label(
            "ANDTHEN CAMERA", at: CGPoint(x: 450, y: 118), font: 75, color: CGColor(gray: 0, alpha: 1),
            center: true, in: ctx)
        let data = try CaptureBitmap.png(XCTUnwrap(ctx.makeImage()))
        var doc = CaptureDocument(original: data, composite: data)
        let reader = VisionImageReader(languages: ["en-US"])
        let text = try await reader.recognizeText(doc)
        XCTAssertTrue(text.uppercased().contains("CAMERA"), text)
        doc.markup = try CaptureMarkup(marks: [
            CaptureMark(tool: .blur, start: .zero, end: CGPoint(x: 900, y: 230))
        ]).encoded()
        let covered = try await reader.recognizeText(doc)
        XCTAssertEqual(covered, "")
    }
    @MainActor func testBeautyMapsPrivacyBoundariesAndRasterEffects() throws {
        let original = try image(300, 200, red)
        let effects = CaptureMarkup(
            marks: [
                CaptureMark(tool: .blur, start: CGPoint(x: 20, y: 10), end: CGPoint(x: 30, y: 80)),
                CaptureMark(tool: .mosaic, start: CGPoint(x: 230, y: 120), end: CGPoint(x: 290, y: 190)),
            ], beauty: CaptureBeauty(padding: 50, shadow: 0, ratio: 1))
        let png = try CaptureBitmap.png(original)
        let canvas = try MarkupCanvas(document: CaptureDocument(original: png, composite: png, markup: try effects.encoded()))
        canvas.setFrameStyle(effects.beauty)
        let doc = try canvas.snapshot()
        let baked = CaptureDocument(original: doc.composite, composite: doc.composite, markup: try doc.flattenedMarkup())
        let recognition = try RecognitionInput(baked)
        XCTAssertEqual(recognition.image.captureSize, CGSize(width: 400, height: 400))
        XCTAssertFalse(recognition.permits(CGRect(x: 0.18, y: 0.30, width: 0.04, height: 0.02)))
        XCTAssertFalse(recognition.permits(CGRect(x: 0.71, y: 0.66, width: 0.04, height: 0.02)))
        XCTAssertTrue(recognition.permits(CGRect(x: 0.42, y: 0.51, width: 0.04, height: 0.02)))
    }
}
