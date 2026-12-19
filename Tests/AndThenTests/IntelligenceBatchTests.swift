import AppKit
import XCTest

@testable import AndThen

final class IntelligenceBatchTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(
        "AndThen-Batch-" + UUID().uuidString)
    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    func testMergePreservesOrderEventsAndWhitespace() throws {
        let store = try LibraryStore(root: root)
        let first = try store.addClipboard(LibraryItem(kind: .clipboard, text: " 甲 \n乙\n", source: "旧来源"))
        let updated = try store.addClipboard(
            first, event: UsageEvent(action: .copy, date: first.created.addingTimeInterval(1), app: "最新"))
        let second = try store.save(LibraryItem(kind: .note, text: "\n丙"))
        var batch = BatchSelection([updated, second, first])
        XCTAssertEqual(batch.items.count, 2)
        XCTAssertEqual(batch.sources, ["最新"])
        _ = try store.addClipboard(LibraryItem(kind: .clipboard, text: "后来复制的内容"))
        XCTAssertEqual(try batch.merged(separator: "\n\n"), " 甲 \n乙\n\n\n\n丙")
        batch.items.reverse()
        XCTAssertEqual(try batch.merged(separator: "/"), "\n丙/ 甲 \n乙\n")
        XCTAssertEqual(try store.item(id: first.id)?.text, first.text)
        let picture = LibraryItem(kind: .capture, imageID: "test", ocr: "不应自动合并")
        batch.items.append(picture)
        XCTAssertThrowsError(try batch.merged(separator: ""))
        XCTAssertThrowsError(try batch.images())
        let batchImages = BatchSelection([picture, LibraryItem(kind: .capture, imageID: "other"), picture])
        XCTAssertEqual(try batchImages.images().compactMap(\.id), ["test", "other"])
    }

    func testTaggingMergesLatestAndKeepsEvents() throws {
        let store = try LibraryStore(root: root)
        let original = try store.addClipboard(LibraryItem(kind: .clipboard, text: "原文", tags: ["A"]))
        var newer = original
        newer.tags.append("B")
        newer.comment = "保留新的修改"
        try store.save(newer)
        try BatchSelection.add(["A", "C", "C"], to: original.id, store: store)
        let actual = try XCTUnwrap(store.item(id: original.id))
        XCTAssertEqual(actual.tags, ["A", "B", "C"])
        XCTAssertEqual(actual.comment, newer.comment)
        XCTAssertEqual(actual.events.map(\.id), original.events.map(\.id))
        let recording = try store.save(LibraryItem(kind: .recording))
        XCTAssertThrowsError(try BatchSelection.add(["X"], to: recording.id, store: store))
        XCTAssertThrowsError(try BatchSelection.add(["X"], to: UUID(), store: store))
    }

    func testExportUsesCompositeWithoutOverwritingOrFallback() async throws {
        let store = try LibraryStore(root: root)
        let rep = try XCTUnwrap(
            NSBitmapImageRep(
                bitmapDataPlanes: nil, pixelsWide: 1, pixelsHigh: 1, bitsPerSample: 8, samplesPerPixel: 4,
                hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 4, bitsPerPixel: 32))
        rep.setColor(.red, atX: 0, y: 0)
        let composite = try XCTUnwrap(rep.representation(using: .png, properties: [:]))
        let original = Data("原图".utf8)
        let folder = root.appendingPathComponent("导出", isDirectory: true)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let existing = folder.appendingPathComponent("风景.png")
        try original.write(to: existing)
        let originalID = try store.putImage(original)
        try store.sealVolume()
        var item = try store.saveWithImages(
            LibraryItem(kind: .capture, title: "风景.png", originalID: originalID, thumbnail: composite),
            image: composite)
        let exporter = BatchExporter(folder: folder, store: store)
        let export = try await exporter.write(item)
        XCTAssertEqual(export.lastPathComponent, "风景 (2).png")
        XCTAssertEqual(try Data(contentsOf: export), composite)
        XCTAssertEqual(try Data(contentsOf: existing), original)
        item.title = "../../名称"
        let escaped = try await exporter.write(item)
        XCTAssertEqual(escaped.deletingLastPathComponent().standardizedFileURL, folder.standardizedFileURL)
        let volume = try XCTUnwrap(store.sealVolume())
        try FileManager.default.moveItem(at: volume.file, to: root.appendingPathComponent("offline"))
        XCTAssertEqual(try store.image(id: originalID), original)
        XCTAssertNil(try store.image(id: XCTUnwrap(item.imageID)))
        do {
            _ = try await exporter.write(item)
            XCTFail("合成图离线时不应回退到原图或缩略图")
        } catch LibraryError.invalid {}
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: folder.path).count, 3)
    }
}
