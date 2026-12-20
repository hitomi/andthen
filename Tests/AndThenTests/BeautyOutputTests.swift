import SwiftUI
import XCTest
@testable import AndThen

final class BeautyOutputTests: XCTestCase {
    private func image(_ width: Int, _ height: Int, gap: Bool = false) throws -> CGImage {
        let size = CGSize(width: width, height: height)
        let buffer = try CaptureBitmap.context(size)
        let bounds = CGRect(origin: .zero, size: size)
        buffer.setFillColor(CaptureColor.scarlet.color)
        buffer.fill(bounds)
        if gap { buffer.clear(bounds.insetBy(dx: size.width / 4, dy: size.height / 4)) }
        return try XCTUnwrap(buffer.makeImage())
    }

    func testFixedRatiosPadOddSizesWithoutChangingTheSelection() throws {
        let source = try image(317, 143)
        for (w, h) in [(1, 1), (4, 3), (16, 9), (9, 16)] {
            let options = CaptureBeauty(radius: 0, padding: 7, shadow: 0, ratio: CGFloat(w) / CGFloat(h))
            let size = options.outputSize(for: source.captureSize)
            let output = try options.render(source)
            XCTAssertEqual(output.captureSize, size)
            XCTAssertEqual(output.width * h, output.height * w)
            XCTAssertGreaterThanOrEqual(output.width, source.width + 14)
            XCTAssertGreaterThanOrEqual(output.height, source.height + 14)
            let x = (output.width - source.width + 1) / 2
            let top = (output.height - source.height) / 2
            XCTAssertEqual(CaptureBitmap.pixel(output, x: x, yFromTop: top)?.hex, CaptureColor.scarlet.hex)
            XCTAssertEqual(CaptureBitmap.pixel(output, x: x + 316, yFromTop: top + 142)?.hex, CaptureColor.scarlet.hex)
        }
    }

    func testShadowDoesNotReplaceGradientInsideTransparentDisplayGap() throws {
        let source = try image(250, 130, gap: true)
        var options = CaptureBeauty(background: .init(red: 0, green: 0, blue: 0),
                                    second: .init(red: 1, green: 1, blue: 1), shadow: 0)
        let flat = try options.render(source)
        options.shadow = 36
        let shadow = try options.render(source)
        let x = flat.width / 2, y = flat.height / 2
        let center = try XCTUnwrap(CaptureBitmap.pixel(flat, x: x, yFromTop: y))
        XCTAssertEqual(center.hex, CaptureBitmap.pixel(shadow, x: x, yFromTop: y)?.hex)
        XCTAssertNotEqual(CaptureBitmap.pixel(flat, x: x, yFromTop: y + 70)?.hex,
                          CaptureBitmap.pixel(shadow, x: x, yFromTop: y + 70)?.hex)
    }

    func testInvalidParametersCannotRenderAnUnannouncedCrop() throws {
        let source = try image(50, 40)
        let invalid = CaptureBeauty(padding: -3)
        XCTAssertThrowsError(try invalid.preview(source))
        XCTAssertThrowsError(try invalid.render(source))
    }

    func testInconsistentOutputCannotCarryIncorrectMaskOffsets() throws {
        let source = try image(124, 87)
        let data = try CaptureBitmap.png(source)
        let metadata = CaptureMarkup(beauty: CaptureBeauty(padding: 30, ratio: 1),
                                     framedSourceSize: source.captureSize,
                                     sealedMasks: [CGRect(x: 0, y: 0, width: 0.2, height: 0.4)])
        let doc = CaptureDocument(original: data, composite: data, markup: try metadata.encoded())
        XCTAssertThrowsError(try doc.flattenedMarkup())
    }

    @MainActor func testLegacyExportDoesNotReplaceTheEditableComposite() throws {
        struct LegacyDocument: Encodable {
            let id: UUID
            let original, composite, markup, beautified: Data
        }
        let source = try image(124, 87)
        let pixels = try CaptureBitmap.png(source)
        // Old documents omit edgeStyle. Reopening must retain the legacy shadow.
        let style = CaptureBeauty(radius: 24, padding: 20, shadow: 24, edgeStyle: nil)
        let legacy = LegacyDocument(id: UUID(), original: pixels, composite: pixels,
                                    markup: try XCTUnwrap(CaptureMarkup(beauty: style).encoded()),
                                    beautified: try CaptureBitmap.png(style.render(source)))
        let data = try PropertyListEncoder().encode(legacy)
        let doc = try PropertyListDecoder().decode(CaptureDocument.self, from: data)
        XCTAssertEqual(doc.id, legacy.id)
        XCTAssertEqual(doc.composite, pixels)
        let canvas = try MarkupCanvas(document: doc)
        XCTAssertNil(canvas.frameStyle)
        XCTAssertEqual(canvas.beauty, style)
        XCTAssertEqual(try canvas.snapshot().composite, pixels)
        canvas.setFrameStyle(style)
        XCTAssertEqual(try canvas.snapshot().composite, legacy.beautified)
    }

    @MainActor func testOrdinaryAndFramedCopiesKeepLabelAndInheritedExclusionsWithoutEditableContent() throws {
        let source = try image(317, 143)
        let point = CGPoint(x: 4, y: 66)
        let label = CaptureMark(tool: .text, start: point, end: point, text: "ABCD", style: CaptureStyle(fontSize: 20))
        let cover = CaptureMark(tool: .mask, start: CGPoint(x: 38, y: 42), end: CGPoint(x: 58, y: 62))
        let options = CaptureBeauty(padding: 17, ratio: 16.0 / 9)
        let markup = CaptureMarkup(marks: [label, cover], beauty: options,
                                   sealedMasks: [CGRect(x: 0.75, y: 0.1, width: 0.12, height: 0.1)])
        let composite = try MarkupRenderer.render(source, markup)
        let original = try CaptureBitmap.png(source)
        let doc = CaptureDocument(original: original, composite: try CaptureBitmap.png(composite), markup: try markup.encoded())
        let canvas = try MarkupCanvas(document: doc)
        for framed in [false, true] {
            if framed { canvas.setFrameStyle(options) }
            let snapshot = try canvas.snapshot()
            let copy = CaptureDocument(original: snapshot.composite, composite: snapshot.composite,
                                       markup: try snapshot.flattenedMarkup())
            let metadata = try CaptureMarkup.decode(copy.markup)
            XCTAssertNil(metadata.beauty)
            XCTAssertTrue(metadata.marks.isEmpty)
            XCTAssertEqual(copy.original, copy.composite)
            XCTAssertNotEqual(copy.original, original)
            let clean = try RecognitionInput(copy)
            XCTAssertEqual(clean.image.captureSize, framed ? options.outputSize(for: source.captureSize) : source.captureSize)
            let x = (clean.image.width - source.width + 1) / 2
            let y = (clean.image.height - source.height + 1) / 2
            func permitted(_ px: Int, _ py: Int) -> Bool {
                let size = clean.image.captureSize
                return clean.permits(CGRect(x: CGFloat(x + px) / size.width, y: CGFloat(y + py) / size.height,
                                            width: 1 / size.width, height: 1 / size.height))
            }
            XCTAssertFalse(permitted(12, 51), "未被直接覆盖的同一段文字也需排除")
            XCTAssertFalse(permitted(40, 51))
            XCTAssertFalse(permitted(255, 121))
            XCTAssertTrue(permitted(180, 70))
        }
        XCTAssertEqual(try CaptureMarkup.decode(doc.markup), markup)
    }

    func testScaledPreviewMatchesOutputAtGradientShadowAndTransparentPixels() async throws {
        let source = try image(1703, 911, gap: true)
        let options = CaptureBeauty(radius: 45, padding: 97, shadow: 60, ratio: 16.0 / 9)
        let renderer = BeautyPreviewRenderer()
        let preview = try await renderer.render(source, options: options)
        let full = try options.render(source)
        XCTAssertEqual(preview.captureSize, CGSize(width: 960, height: 540))
        XCTAssertGreaterThan(full.width, preview.width)
        for (x, y) in [(4, 4), (480, 270), (480, 93), (480, 500), (954, 534)] {
            let a = try XCTUnwrap(CaptureBitmap.pixel(preview, x: x, yFromTop: y))
            let b = try XCTUnwrap(CaptureBitmap.pixel(full, x: x * full.width / preview.width,
                                                      yFromTop: y * full.height / preview.height))
            for (small, large) in zip(a.bytes, b.bytes) {
                XCTAssertLessThanOrEqual(abs(small - large), 4, "预览与导出在 (\(x), \(y)) 偏差过大")
            }
        }
        let cancelled = Task {
            withUnsafeCurrentTask { $0?.cancel() }
            return try await renderer.render(source, options: options)
        }
        do {
            _ = try await cancelled.value
            XCTFail("已取消的参数不能发布预览")
        } catch is CancellationError {}
    }

    @MainActor func testOffscreenPreviewAndPresetChangesLeaveCommittedSettingsIntact() throws {
        let suite = "BeautyOutputTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let prefs = CapturePreferences(defaults: defaults)
        let source = try image(170, 111)
        let preset = CaptureBeauty(padding: 71, ratio: 4.0 / 3)
        prefs.presets["海岸"] = preset
        let saved = try CaptureMarkup(beauty: prefs.presets["海岸"]).encoded()
        for (size, theme) in [(CGSize(width: 715, height: 435), ColorScheme.light),
                              (CGSize(width: 525, height: 315), ColorScheme.dark)] {
            let editor = CaptureBeautyView(source: source, options: preset, onCancel: { XCTFail() },
                                           onOutput: { _, _ in XCTFail() }, preferences: prefs)
            let host = NSHostingView(rootView: editor.frame(width: size.width, height: size.height)
                .environment(\.colorScheme, theme))
            host.frame = CGRect(origin: .zero, size: size)
            host.layoutSubtreeIfNeeded()
            XCTAssertNil(host.window)
            XCTAssertEqual(host.fittingSize, size)
            func check(_ node: NSView) {
                if let scroll = node as? NSScrollView, let document = scroll.documentView {
                    XCTAssertLessThanOrEqual(document.frame.width, scroll.contentSize.width + 1)
                }
                node.subviews.forEach(check)
            }
            check(host)
        }
        prefs.presets["海岸"]?.padding = 207
        XCTAssertEqual(CapturePreferences(defaults: defaults).presets["海岸"]?.padding, 207)
        prefs.presets.removeValue(forKey: "海岸")
        XCTAssertNil(CapturePreferences(defaults: defaults).presets["海岸"])
        XCTAssertEqual(try CaptureMarkup.decode(saved).beauty, preset)
    }

    @MainActor func testPresetMigrationAndCatalogOnlyRestoreRemainIsolated() throws {
        let suite = "BeautyOutputTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: folder)
        }
        let active = try LibraryStore(root: folder.appendingPathComponent("active"))
        let trial = try LibraryStore(root: folder.appendingPathComponent("trial"))
        let legacy = CaptureBeauty(padding: 70, ratio: 4.0 / 3)
        CapturePreferences(defaults: defaults).presets["海岸"] = legacy
        // A pre-migration snapshot has no preset row. It must stay empty even
        // on a machine where the first launch selects this restored library.
        let emptyBackup = try trial.backup(to: folder.appendingPathComponent("empty"), includeImages: false)
        let empty = try LibraryStore.restore(from: emptyBackup, to: folder.appendingPathComponent("import"))
        defaults.set(empty.root, forKey: "libraryRoot")
        XCTAssertTrue(CapturePreferences(defaults: defaults, store: empty).presets.isEmpty)
        defaults.set(active.root, forKey: "libraryRoot")
        let temporary = CapturePreferences(defaults: defaults, store: trial)
        XCTAssertTrue(temporary.presets.isEmpty)
        temporary.presets["试用"] = CaptureBeauty()
        let main = CapturePreferences(defaults: defaults, store: active)
        XCTAssertEqual(main.presets, ["海岸": legacy])
        var saved = legacy
        saved.padding = 87
        main.presets["海岸"] = saved
        let catalog = try active.backup(to: folder.appendingPathComponent("backup"), includeImages: false)
        main.presets.removeAll()
        XCTAssertTrue(CapturePreferences(defaults: defaults, store: active).presets.isEmpty)
        let restored = try LibraryStore.restore(from: catalog, to: folder.appendingPathComponent("restored"))
        let recovered = CapturePreferences(defaults: defaults, store: restored)
        XCTAssertEqual(recovered.presets, ["海岸": saved])
        recovered.presets["海岸"]?.padding = 94
        XCTAssertTrue(main.presets.isEmpty)
        XCTAssertEqual(temporary.presets, ["试用": CaptureBeauty()])
        defaults.set(trial.root, forKey: "libraryRoot")
        XCTAssertEqual(CapturePreferences(defaults: defaults, store: trial).presets, temporary.presets)
    }

    @MainActor func testFailedMigrationAndEditCanRetryWithoutChangingCommittedValues() throws {
        let suite = "BeautyOutputTests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: folder)
        }
        let store = try LibraryStore(root: folder)
        defaults.set(folder, forKey: "libraryRoot")
        let legacy = CaptureBeauty(padding: 19)
        CapturePreferences(defaults: defaults).presets["旧版"] = legacy
        try store.db.run("PRAGMA query_only=ON")
        let prefs = CapturePreferences(defaults: defaults, store: store)
        XCTAssertFalse(prefs.presetsAvailable)
        XCTAssertNotNil(prefs.presetIssue)
        XCTAssertEqual(CapturePreferences(defaults: defaults).presets["旧版"], legacy)
        try store.db.run("PRAGMA query_only=OFF")
        prefs.loadPresets()
        XCTAssertEqual(prefs.presets["旧版"], legacy)
        try store.db.run("PRAGMA query_only=ON")
        prefs.presets.removeAll()
        XCTAssertEqual(prefs.presets["旧版"], legacy)
        XCTAssertNotNil(prefs.presetIssue)
        try store.db.run("PRAGMA query_only=OFF")
        prefs.presets.removeAll()
        XCTAssertNil(prefs.presetIssue)
        XCTAssertTrue(CapturePreferences(defaults: defaults, store: store).presets.isEmpty)
    }
}
