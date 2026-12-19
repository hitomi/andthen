import AppKit
import XCTest

@testable import AndThen

final class ClipboardPreviewTests: XCTestCase {
    func testReducedPreviewRetainsOriginalAndRejectsUnrelatedVersions() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = try LibraryStore(root: root)
        let size = CGSize(width: 3200, height: 600)
        let buffer = try CaptureBitmap.context(size)
        buffer.setFillColor(CaptureColor.scarlet.color)
        buffer.fill(CGRect(origin: .zero, size: size))
        let bytes = try CaptureBitmap.png(XCTUnwrap(buffer.makeImage()))
        let item = try store.saveWithImages(LibraryItem(kind: .clipboard), image: bytes)
        let request = ClipboardImageRequest(item: item)
        let (preview, document) = try await request.load(from: store)
        XCTAssertEqual(preview.captureSize, CGSize(width: 1600, height: 300))
        XCTAssertEqual(document.composite, bytes)
        XCTAssertEqual(document.id, item.id)
        var other = item
        other.id = UUID()
        XCTAssertNotEqual(request, ClipboardImageRequest(item: other))
        var revision = item
        revision.version += 1
        XCTAssertNotEqual(request, ClipboardImageRequest(item: revision))
        let stale = ClipboardImageRequest(item: revision)
        do {
            _ = try await stale.load(from: store)
            XCTFail("标注版本已变更，不能继续显示上一版")
        } catch InputFailure.deleted {}
        try store.delete(id: item.id)
        do {
            _ = try await request.load(from: store)
            XCTFail("记录已删除，不能使用其他记录引用的原图")
        } catch InputFailure.deleted {}
    }

    func testCancelledPreviewStopsBeforeLoadingMissingOriginal() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = try LibraryStore(root: root)
        let item = LibraryItem(kind: .clipboard, imageID: "unavailable")
        let task = Task { try await ClipboardImageRequest(item: item).load(from: store) }
        task.cancel()
        do {
            _ = try await task.value
            XCTFail("已取消的选项不应继续读取")
        } catch is CancellationError {}
    }

    @MainActor func testCompactPopupRetainsOnlySpaceNeededForSearch() {
        XCTAssertEqual(QuickMenu.size(count: 1).height, QuickMenu.chrome + 2 * QuickMenu.rowHeight)
        XCTAssertEqual(QuickMenu.size(count: 200).height, QuickMenu.chrome + 5 * QuickMenu.rowHeight)
    }
}
