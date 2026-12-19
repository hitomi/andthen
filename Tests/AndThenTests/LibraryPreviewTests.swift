import AppKit
import SwiftUI
import XCTest
@testable import AndThen
@testable import struct AndThen.LibraryItem

@MainActor private final class PreviewBoard: PasteboardAccess {
    let count = 0
    let denied = true
    let sourceMarker: String? = nil
    func read() throws -> PasteContent { XCTFail("预览不能读取剪贴板"); return PasteContent() }
    func write(_ content: PasteContent) throws { XCTFail("预览不能写入剪贴板") }
}

final class LibraryPreviewTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    private func picture(marked: Bool) throws -> Data {
        let context = try CaptureBitmap.context(CGSize(width: 1600, height: 960))
        let colors: [CGColor] = [
            .init(red: 0.33, green: 0.53, blue: 0.78, alpha: 1),
            .init(red: 0.99, green: 0.8, blue: 0.64, alpha: 1),
            .init(red: 0.16, green: 0.44, blue: 0.53, alpha: 1),
            .init(red: 0.05, green: 0.23, blue: 0.37, alpha: 1)
        ]
        let gradient = try XCTUnwrap(CGGradient(colorsSpace: nil, colors: colors as CFArray,
                                                locations: [0, 0.6, 0.601, 1]))
        context.drawLinearGradient(gradient, start: CGPoint(x: 0, y: 960), end: .zero, options: [])
        context.setFillColor(CGColor(red: 1, green: 0.95, blue: 0.8, alpha: 1))
        context.fillEllipse(in: CGRect(x: 970, y: 446, width: 125, height: 125))
        if marked {
            context.setStrokeColor(CGColor(gray: 1, alpha: 0.9))
            context.setLineWidth(6)
            context.strokeEllipse(in: CGRect(x: 918, y: 394, width: 229, height: 229))
        }
        return try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
    }

    private func fixture() throws -> (LibraryStore, LibraryItem, URL) {
        let store = try LibraryStore(root: root, volumeTargetBytes: 1)
        let image = try picture(marked: true)
        let item = try store.saveWithImages(
            .init(kind: .capture, title: "海岸旅行 · 黄昏", thumbnail: image.thumbnail(240), ocr: "灯塔"),
            image: image, original: picture(marked: false))
        let number = try XCTUnwrap(store.volumeNumbers(imageID: XCTUnwrap(item.originalID)).first)
        let file = try XCTUnwrap(store.volumes().first { $0.number == number }).file
        return (store, item, file)
    }

    func testDisconnectAfterSearchReportsAllMissingVolumesWithoutReturningThumbnail() async throws {
        let (store, item, original) = try fixture()
        let request = LibraryPictureRequest(item)
        try request.checkAvailability(in: store)
        let composite = try XCTUnwrap(store.volumes().first { $0.file != original })
        let number = try XCTUnwrap(store.volumeNumbers(imageID: XCTUnwrap(item.originalID)).first)
        try FileManager.default.moveItem(at: original, to: root.appendingPathComponent("missing-original"))
        for disconnectBoth in [false, true] {
            if disconnectBoth {
                try FileManager.default.moveItem(at: composite.file, to: root.appendingPathComponent("missing-composite"))
            }
            do {
                _ = try await ThumbnailDecoder.gallery.preview(request, in: store, maxPixels: 640)
                XCTFail("断开图片卷后只能显示目录缩略图")
            } catch {
                XCTAssertTrue(error.localizedDescription.contains(String(format: "#%03d", number)))
                XCTAssertEqual(error.localizedDescription.contains(String(format: "#%03d", composite.number)),
                               disconnectBoth)
            }
        }
    }

    func testPreviewBoundedDecodeRejectsStaleRevisionsAndDeletedRecordsWithReadablePixels() async throws {
        let (store, item, _) = try fixture()
        let request = LibraryPictureRequest(item)
        let image = try await ThumbnailDecoder.gallery.preview(request, in: store, maxPixels: 640)
        XCTAssertEqual(image.width, 640)
        XCTAssertEqual(image.height, 384)

        var newer = item
        newer.version += 1
        try store.save(newer)
        XCTAssertNotEqual(LibraryPictureRequest(newer), request)
        var other = newer
        other.id = UUID()
        try store.save(other)
        XCTAssertNotEqual(LibraryPictureRequest(other), LibraryPictureRequest(newer))
        for stale in [item, newer] {
            if stale.version == newer.version { try store.delete(id: item.id) }
            XCTAssertNotNil(try store.image(id: XCTUnwrap(stale.imageID)))
            do {
                _ = try await ThumbnailDecoder.gallery.preview(LibraryPictureRequest(stale), in: store, maxPixels: 640)
                XCTFail("相同像素不能替代记录版本校验")
            } catch InputFailure.deleted {}
        }
        let active = try await ThumbnailDecoder.gallery.preview(LibraryPictureRequest(other), in: store, maxPixels: 640)
        XCTAssertEqual(active.width, image.width)
    }

    func testDamagedPictureNeverFallsBackToDecodingCatalogThumbnailAsOriginal() async throws {
        let store = try LibraryStore(root: root)
        let thumbnail = try XCTUnwrap(picture(marked: false).thumbnail(80))
        let item = try store.saveWithImages(.init(kind: .capture, thumbnail: thumbnail), image: Data("not-png".utf8))
        do {
            _ = try await ThumbnailDecoder.gallery.preview(LibraryPictureRequest(item), in: store, maxPixels: 640)
            XCTFail("目录缩略图不能当原图操作")
        } catch LibraryError.invalid(let reason) {
            XCTAssertTrue(reason.contains("解码"))
        }
    }

    @MainActor func testPreviewWithOnlyEditableOriginalOfflineAndReconnected() async throws {
        _ = NSApplication.shared
        let (store, item, file) = try fixture()
        // Same composite, different record and dependency. A missing original
        // on the capture must not disable the neighbouring clipboard picture.
        _ = try store.save(.init(kind: .note, text: "灯塔", created: item.created - 1))
        let copy = try store.saveWithImages(
            .init(kind: .clipboard, created: item.created - 2, thumbnail: item.thumbnail, ocr: "灯塔"),
            image: picture(marked: true))
        XCTAssertEqual(item.imageID, copy.imageID)
        let moved = root.appendingPathComponent("disconnected")
        try FileManager.default.moveItem(at: file, to: moved)
        XCTAssertNotNil(try store.image(id: XCTUnwrap(item.imageID)))
        XCTAssertThrowsError(try item.document(in: store))
        let suite = UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let workspace = Workspace(store: store, prefs: Preferences(defaults), board: PreviewBoard())
        defer { workspace.shutdown() }
        let model = workspace.library
        model.state.filter.query = "灯塔"
        model.reload()
        for _ in 0..<150 where model.loading { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertNotNil(model.offlineText(item.id))
        XCTAssertNil(model.offlineText(copy.id))
        model.open(item)
        let size = NSSize(width: 545, height: 374)
        let panel = NSPanel(contentRect: NSRect(origin: .zero, size: size), styleMask: .borderless,
                            backing: .buffered, defer: false)
        let view = NSHostingView(rootView: LibraryPreview(model: model))
        view.frame.size = size
        panel.contentView = view
        defer { panel.contentView = nil }
        func snapshot(_ name: String) async throws {
            view.layoutSubtreeIfNeeded()
            XCTAssertFalse(panel.isVisible)
            if ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"] != nil {
                try await Task.sleep(for: .milliseconds(200))
                try saveSnapshot(view, name: name)
            }
        }
        try await snapshot("preview-offline")
        model.stepPreview(1)
        XCTAssertEqual(model.preview, copy.id)
        try await snapshot("preview-clipboard")
        model.stepPreview(-1)
        XCTAssertEqual(model.preview, item.id)
        try FileManager.default.moveItem(at: moved, to: file)
        model.reload()
        for _ in 0..<150 where model.loading { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertNil(model.offlineText(item.id))
        XCTAssertEqual(model.preview, item.id)
        XCTAssertEqual(model.state.filter.query, "灯塔")
        panel.appearance = NSAppearance(named: .darkAqua)
        panel.setContentSize(NSSize(width: 795, height: 516))
        try await snapshot("preview-connected")
        model.revealInspector(item)
        XCTAssertNil(model.preview)
        XCTAssertTrue(model.showInfo)
        // The toolbar must lift the inspector out from behind an open preview,
        // even when the inspector was already shown before entering preview.
        for alreadyOpen in [true, false] {
            model.showInfo = alreadyOpen
            model.open(item)
            XCTAssertEqual(model.preview, item.id)
            model.toggleInspector()
            XCTAssertNil(model.preview)
            XCTAssertTrue(model.showInfo)
            XCTAssertEqual(model.state.chosen, [item.id])
            model.toggleInspector()
            XCTAssertFalse(model.showInfo)
        }
        XCTAssertEqual(model.active?.id, item.id)
        XCTAssertEqual(model.state.filter.query, "灯塔")
    }
}
