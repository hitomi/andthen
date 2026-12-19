import Foundation
import XCTest
@testable import AndThen
@testable import struct AndThen.LibraryItem

final class RecordingReviewBoundaryTests: XCTestCase {
    private let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func setUpWithError() throws {
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws { try FileManager.default.removeItem(at: folder) }

    private func catalog() throws -> (LibraryStore, LibraryItem) {
        let store = try LibraryStore(root: folder.appendingPathComponent("库"))
        let item = try store.save(LibraryItem(kind: .recording, title: "录屏",
                                              text: folder.appendingPathComponent("原件.mp4").path,
                                              thumbnail: Data([6, 7])))
        return (store, item)
    }

    func testBusyCatalogHonorsRelinkDeadlineAndRegistrationCancellationWithoutLateWrites() async throws {
        let (store, row) = try catalog()
        let file = folder.appendingPathComponent("移到此处.mp4")
        let output = try RecordingDestination(file)
        try await writeSilentRecording(to: file)
        output.writerStarted()
        let decoded = await RecordingArtifact.read(file)
        let movie = try XCTUnwrap(decoded)
        try output.validateOutput(file)
        let entered = DispatchSemaphore(value: 0)
        let release = DispatchSemaphore(value: 0)
        let finished = DispatchSemaphore(value: 0)
        DispatchQueue.global().async {
            store.locked {
                entered.signal()
                _ = release.wait(timeout: .now() + 2)
            }
            finished.signal()
        }
        defer { release.signal() }
        XCTAssertEqual(entered.wait(timeout: .now() + 1), .success)
        let start = ContinuousClock.now
        let registration = Task { try await LibraryMedia.register(output, cover: movie.thumbnail, store: store) }
        do {
            try await LibraryMedia.relink(row, to: file, store: store, deadline: .milliseconds(100)) { _ in movie }
            XCTFail("资料库繁忙时不能提交关联")
        } catch LibraryMediaError.reviewTimedOut {}
        registration.cancel()
        do {
            try await registration.value
            XCTFail("取消登记不能延迟补写")
        } catch is CancellationError {}
        XCTAssertLessThan(start.duration(to: .now), .seconds(1))
        release.signal()
        XCTAssertEqual(finished.wait(timeout: .now() + 1), .success)
        let retained = try XCTUnwrap(store.item(id: row.id))
        XCTAssertEqual(retained.text, row.text)
        XCTAssertEqual(retained.version, row.version)
        XCTAssertEqual(retained.thumbnail, row.thumbnail)
        XCTAssertEqual(try store.items(kind: .recording).map(\.id), [row.id])
        XCTAssertTrue(FileManager.default.fileExists(atPath: file.path))
    }

    func testUnavailableParentIsNotMisreportedAsAMissingMovie() async throws {
        let (store, row) = try catalog()
        let parent = folder.appendingPathComponent("原目录")
        try Data([42]).write(to: parent)
        let file = parent.appendingPathComponent("录屏.mp4", isDirectory: false)
        let result = await RecordingReviewResult.inspect(file, delays: [])
        guard case .offline = result else { return XCTFail("同名文件不代表目录可用") }
        do {
            _ = try await LibraryMedia.recording(file)
            XCTFail("目录不可用时无法预览")
        } catch LibraryMediaError.recordingOffline {}
        do {
            try await LibraryMedia.relink(row, to: file, store: store)
            XCTFail("目录不可用时无法关联")
        } catch LibraryMediaError.recordingOffline {}
        XCTAssertEqual(try store.item(id: row.id)?.text, row.text)
        XCTAssertEqual(try Data(contentsOf: parent), Data([42]))
    }

    func testPreviewDoesNotPublishAssetFromRowRelinkedDuringDecode() async throws {
        let (store, row) = try catalog()
        let file = try LibraryMedia.recordingLocation(row)
        try await writeSilentRecording(to: file)
        let other = folder.appendingPathComponent("已切换.mp4")
        try FileManager.default.copyItem(at: file, to: other)
        let read: LibraryMedia.ReadMovie = { location in
            let movie = await RecordingArtifact.read(location)
            do { try await LibraryMedia.relink(row, to: other, store: store) }
            catch { XCTFail(error.localizedDescription) }
            return movie
        }
        do {
            _ = try await LibraryMedia.recording(row, store: store, read: read)
            XCTFail("旧条目的预览不能继续播放")
        } catch LibraryError.conflict {}
        XCTAssertEqual(try store.item(id: row.id)?.text, other.path)
    }

    func testPreviewAcceptsNotesButStopsReadingAfterDeletion() async throws {
        let (store, row) = try catalog()
        let file = try LibraryMedia.recordingLocation(row)
        try await writeSilentRecording(to: file)
        let preview = try await LibraryMedia.recording(row, store: store) { location in
            do { try store.updateDetails(id: row.id) { $0.comment = "保留" } }
            catch { XCTFail(error.localizedDescription) }
            return await RecordingArtifact.read(location)
        }
        XCTAssertEqual(preview.asset.url, file)
        XCTAssertEqual(preview.duration, 1, accuracy: 0.02)
        XCTAssertEqual(try store.item(id: row.id)?.comment, "保留")
        try store.delete(id: row.id)
        do {
            _ = try await LibraryMedia.recording(row, store: store) { _ in
                XCTFail("已删除记录不应读取视频")
                return nil
            }
            XCTFail("旧详情不能继续访问已删除的记录")
        } catch LibraryError.missingRecord {}
        XCTAssertTrue(FileManager.default.fileExists(atPath: file.path))
    }
}
