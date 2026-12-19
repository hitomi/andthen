import AppKit
import XCTest

@testable import AndThen
@testable import struct AndThen.LibraryItem

private final class GalleryReads: ImageVolumeAdapter {
    private let base = SQLiteImageVolume()
    private(set) var reads = 0

    func create(_ file: URL, id: UUID, target: Int64) throws { try base.create(file, id: id, target: target) }
    func inspect(_ file: URL, recovering: Bool) throws -> ImageVolumeHeader {
        try base.inspect(file, recovering: recovering)
    }
    func estimatedBytes(for count: Int64) -> Int64 { base.estimatedBytes(for: count) }
    func append(_ file: URL, volume: UUID, operation: UUID, imageID: String, bytes: Data) throws -> ImageWriteReceipt {
        try base.append(file, volume: volume, operation: operation, imageID: imageID, bytes: bytes)
    }
    func read(_ file: URL, volume: UUID, imageID: String) throws -> Data? {
        reads += 1
        return try base.read(file, volume: volume, imageID: imageID)
    }
    func verifyImage(_ file: URL, volume: UUID, imageID: String) throws -> Bool {
        try base.verifyImage(file, volume: volume, imageID: imageID)
    }
    func contents(_ file: URL) throws -> [ImageWriteReceipt] { try base.contents(file) }
    func seal(_ file: URL, volume: UUID, version: Int) throws { try base.seal(file, volume: volume, version: version) }
    func maintain(_ file: URL, volume: UUID, version: Int, removing: [String], compact: Bool) throws {
        try base.maintain(file, volume: volume, version: version, removing: removing, compact: compact)
    }
    func verify(_ file: URL, volume: UUID) throws { try base.verify(file, volume: volume) }
}

final class LibraryGalleryLoadTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private let disk = GalleryReads()
    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }
    private func image(_ gray: CGFloat, size: CGSize = CGSize(width: 480, height: 144)) throws -> Data {
        let context = try CaptureBitmap.context(size)
        context.setFillColor(CGColor(gray: gray, alpha: 1))
        context.fill(CGRect(origin: .zero, size: size))
        return try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
    }

    func testOfflineEditableOriginalAvoidsReadingCompositeUntilReconnection() async throws {
        let store = try LibraryStore(root: root, volumeTargetBytes: 1, volumeAdapter: disk)
        let item = try store.saveWithImages(.init(kind: .capture), image: image(0.5), original: image(0.3))
        let request = LibraryPictureRequest(item)
        let number = try XCTUnwrap(store.volumeNumbers(imageID: XCTUnwrap(item.originalID)).first)
        let file = try XCTUnwrap(store.volumes().first { $0.number == number }).file
        let away = root.appendingPathComponent("offline")
        let before = disk.reads
        try FileManager.default.moveItem(at: file, to: away)
        do {
            _ = try await ThumbnailDecoder.gallery.preview(request, in: store, maxPixels: 240)
            XCTFail("The editable base is missing")
        } catch {
            XCTAssertTrue(error.localizedDescription.contains(String(format: "#%03d", number)))
        }
        XCTAssertEqual(disk.reads, before)
        try FileManager.default.moveItem(at: away, to: file)
        let loaded = try await ThumbnailDecoder.gallery.preview(request, in: store, maxPixels: 240)
        XCTAssertEqual(loaded.width, 240)
        XCTAssertEqual(disk.reads, before + 1)
    }

    func testStaleRevisionSkipsVolumeRead() async throws {
        let store = try LibraryStore(root: root, volumeAdapter: disk)
        var item = try store.saveWithImages(.init(kind: .capture), image: image(0.2))
        let request = LibraryPictureRequest(item)
        item.version += 1
        try store.save(item)
        let before = disk.reads
        do {
            _ = try await ThumbnailDecoder.gallery.preview(request, in: store, maxPixels: 230)
            XCTFail("Stale content")
        } catch InputFailure.deleted {}
        XCTAssertEqual(disk.reads, before)
    }

    func testIncompleteImageNeverEnablesOriginalActions() async throws {
        let store = try LibraryStore(root: root, volumeAdapter: disk)
        let data = try image(0.6)
        let item = try store.saveWithImages(.init(kind: .capture, thumbnail: data.thumbnail(100)), image: Data(data.dropLast(12)))
        do {
            _ = try await ThumbnailDecoder.gallery.preview(LibraryPictureRequest(item), in: store, maxPixels: 200)
            XCTFail("ImageIO can decode a partial PNG even when the end chunk is missing")
        } catch LibraryError.invalid {}
    }

    func testReconnectInvalidatesFailuresEvenWhenBothSnapshotsAppearOnline() throws {
        let store = try LibraryStore(root: root, volumeAdapter: disk)
        let item = try store.saveWithImages(.init(kind: .capture), image: image(0.4))
        let request = LibraryPictureRequest(item)
        let current = LibraryPreview.PictureKey(request: request, missing: nil, volumeGeneration: 12)
        let reconnect = LibraryPreview.PictureKey(request: request, missing: nil, volumeGeneration: 13)
        let offline = LibraryPreview.PictureKey(request: request, missing: [1], volumeGeneration: 13)
        XCTAssertNotEqual(current, reconnect)
        XCTAssertNotEqual(reconnect, offline)
    }

    func testCancelledNavigationAndResizeReuseOnlyCurrentFrame() async throws {
        let store = try LibraryStore(root: root, volumeAdapter: disk)
        let large = try image(0.25, size: CGSize(width: 4096, height: 1024))
        let item = try store.saveWithImages(.init(kind: .capture), image: large)
        let request = LibraryPictureRequest(item)
        let other = try store.saveWithImages(.init(kind: .capture), image: image(0.9))
        let before = disk.reads
        for _ in 0..<12 {
            let pending = Task { try await GalleryFrame.load(request, in: store, maxPixels: 1024, retaining: nil) }
            await Task.yield()
            pending.cancel()
            do {
                _ = try await pending.value
                XCTFail("A cancelled page change should not publish a frame")
            } catch is CancellationError {}
        }
        XCTAssertEqual(disk.reads, before)
        let frame = try await GalleryFrame.load(request, in: store, maxPixels: 1024, retaining: nil, delay: .zero)
        XCTAssertEqual(frame.image.width, 1024)
        XCTAssertEqual(frame.image.height, 256)
        let smaller = try await GalleryFrame.load(request, in: store, maxPixels: 512, retaining: frame, delay: .zero)
        XCTAssertTrue(smaller.image === frame.image)
        XCTAssertEqual(disk.reads, before + 1)
        let next = try await GalleryFrame.load(
            LibraryPictureRequest(other), in: store, maxPixels: 512, retaining: frame, delay: .zero)
        XCTAssertFalse(next.image === frame.image)
        XCTAssertEqual(next.image.width, 480)
        XCTAssertEqual(disk.reads, before + 2)
        let expanded = try await GalleryFrame.load(
            LibraryPictureRequest(other), in: store, maxPixels: 2048, retaining: next, delay: .zero)
        XCTAssertTrue(expanded.image === next.image)
        XCTAssertEqual(disk.reads, before + 2)
        try store.delete(id: item.id)
        do {
            _ = try await GalleryFrame.load(request, in: store, maxPixels: 512, retaining: frame, delay: .zero)
            XCTFail("A retained frame still has to match the current record")
        } catch InputFailure.deleted {}
    }
}
