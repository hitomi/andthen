import AVFoundation
import XCTest
@testable import AndThen
@testable import struct AndThen.LibraryItem

final class RecordingRelinkTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    override func setUpWithError() throws {
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    }
    override func tearDownWithError() throws { try FileManager.default.removeItem(at: root) }

    // One synthetic JPEG frame, no playback or desktop capture.
    private func movie(_ name: String = "移动后.mov") async throws -> URL {
        let url = root.appendingPathComponent(name)
        let writer = try AVAssetWriter(outputURL: url, fileType: .mov)
        let track = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.jpeg, AVVideoWidthKey: 64, AVVideoHeightKey: 64
        ])
        let input = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: track)
        writer.add(track)
        XCTAssertTrue(writer.startWriting())
        writer.startSession(atSourceTime: .zero)
        var pixel: CVPixelBuffer?
        XCTAssertEqual(CVPixelBufferCreate(nil, 64, 64, kCVPixelFormatType_32BGRA, nil, &pixel), kCVReturnSuccess)
        let frame = try XCTUnwrap(pixel)
        CVPixelBufferLockBaseAddress(frame, [])
        if let address = CVPixelBufferGetBaseAddress(frame) {
            memset(address, 140, CVPixelBufferGetBytesPerRow(frame) * CVPixelBufferGetHeight(frame))
        }
        CVPixelBufferUnlockBaseAddress(frame, [])
        XCTAssertTrue(input.append(frame, withPresentationTime: .zero))
        writer.endSession(atSourceTime: CMTime(value: 1, timescale: 1))
        track.markAsFinished()
        await writer.finishWriting()
        XCTAssertEqual(writer.status, .completed)
        return url
    }

    private func catalog() throws -> (LibraryStore, LibraryItem) {
        let store = try LibraryStore(root: root.appendingPathComponent("library"))
        let item = try store.save(LibraryItem(kind: .recording, title: "固定标题",
                                             text: root.appendingPathComponent("原路径.mov").path,
                                             thumbnail: Data([1, 2]), metadata: Data("9".utf8),
                                             tags: ["会议"], comment: "保留"))
        return (store, item)
    }

    func testStaleVersionCannotReplaceAnotherRecordingAtTheSamePath() async throws {
        let (store, original) = try catalog()
        let destination = try await movie()
        var newer = original
        newer.version += 1
        newer.thumbnail = Data([42])
        try store.save(newer)
        do {
            try await LibraryMedia.relink(original, to: destination, store: store)
            XCTFail("旧版不能覆盖同路径的新版本")
        } catch {}
        let retained = try XCTUnwrap(store.item(id: original.id))
        XCTAssertEqual(retained.thumbnail, newer.thumbnail)
        XCTAssertEqual(retained.text, original.text)
        XCTAssertEqual(retained.metadata, original.metadata)
    }

    func testRelinkChangesVersionAndCannotReplayOldSelectionAfterReturningToSamePath() async throws {
        let (store, original) = try catalog()
        let first = try await movie()
        let second = URL(fileURLWithPath: original.text)
        try await LibraryMedia.relink(original, to: first, store: store)
        let updated = try XCTUnwrap(store.item(id: original.id))
        XCTAssertEqual(updated.version, original.version + 1)
        try FileManager.default.moveItem(at: first, to: second)
        try await LibraryMedia.relink(updated, to: second, store: store)
        try FileManager.default.copyItem(at: second, to: first)
        do {
            try await LibraryMedia.relink(original, to: first, store: store)
            XCTFail("旧选择不应在路径回到原值后被重放")
        } catch {}
        let current = try XCTUnwrap(store.item(id: original.id))
        XCTAssertEqual(current.text, original.text)
        XCTAssertEqual(current.version, original.version + 2)
        XCTAssertEqual(current.tags, original.tags)
        XCTAssertEqual(current.title, original.title)
        XCTAssertEqual(current.comment, original.comment)
        XCTAssertEqual(current.created, original.created)
        try store.delete(id: current.id)
        XCTAssertTrue(FileManager.default.fileExists(atPath: second.path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: first.path))
    }

    func testPreviewAndRelinkDistinguishOfflineFolderFromMissingFile() async throws {
        let (store, original) = try catalog()
        for url in [root.appendingPathComponent("断开/文件.mov"), root.appendingPathComponent("不存在.mov")] {
            let offline = url.deletingLastPathComponent().lastPathComponent == "断开"
            do {
                _ = try await LibraryMedia.recording(url)
                XCTFail("文件不可用")
            } catch {
                XCTAssertEqual(error.localizedDescription.contains("目录"), offline)
            }
            do {
                try await LibraryMedia.relink(original, to: url, store: store)
                XCTFail("文件不可用")
            } catch {
                XCTAssertEqual(error.localizedDescription.contains("目录"), offline)
            }
        }
        XCTAssertEqual(try store.item(id: original.id)?.thumbnail, original.thumbnail)
    }

    func testReplacementAfterFrameDecodeRejectsBothPreviewAndRelink() async throws {
        let (store, original) = try catalog()
        let destination = try await movie()
        let bytes = try Data(contentsOf: destination)
        let replace: LibraryMedia.ReadMovie = { url in
            let decoded = await RecordingArtifact.read(url)
            do { try bytes.write(to: url, options: .atomic) }
            catch { XCTFail(error.localizedDescription) }
            return decoded
        }
        do {
            _ = try await LibraryMedia.recording(destination, read: replace)
            XCTFail("文件在预览期间被替换")
        } catch LibraryMediaError.recordingChanged {}
        do {
            try await LibraryMedia.relink(original, to: destination, store: store, read: replace)
            XCTFail("同名同长度的替换文件不能沿用上一次校验")
        } catch LibraryMediaError.recordingChanged {}
        let retained = try XCTUnwrap(store.item(id: original.id))
        XCTAssertEqual(retained.version, original.version)
        XCTAssertEqual(retained.text, original.text)
        XCTAssertEqual(retained.thumbnail, original.thumbnail)
        XCTAssertEqual(try Data(contentsOf: destination), bytes)
    }

    func testVideoMovedDuringInspectionIsNotRegisteredAtVacatedPath() async throws {
        let (store, original) = try catalog()
        let source = try await movie()
        let moved = root.appendingPathComponent("移动中.mov")
        do {
            try await LibraryMedia.relink(original, to: source, store: store) { url in
                let decoded = await RecordingArtifact.read(url)
                do { try FileManager.default.moveItem(at: url, to: moved) }
                catch { XCTFail(error.localizedDescription) }
                return decoded
            }
            XCTFail("检查完成时原路径已不存在")
        } catch LibraryMediaError.missingRecording {}
        XCTAssertEqual(try store.item(id: original.id)?.text, original.text)
        let preview = try await LibraryMedia.recording(moved)
        XCTAssertEqual(preview.duration, 1, accuracy: 0.02)
        XCTAssertEqual(preview.asset.url, moved)
        try preview.file.check()
        try FileManager.default.moveItem(at: moved, to: source)
        XCTAssertThrowsError(try preview.file.check())
    }

    func testDeletionDuringDecodeCannotResurrectTheRowOrRemoveVideo() async throws {
        let (store, original) = try catalog()
        let destination = try await movie()
        do {
            try await LibraryMedia.relink(original, to: destination, store: store) { url in
                let decoded = await RecordingArtifact.read(url)
                do { try store.delete(id: original.id) }
                catch { XCTFail(error.localizedDescription) }
                return decoded
            }
            XCTFail("已删除的录屏不能重新出现")
        } catch LibraryError.missingRecord {}
        XCTAssertNil(try store.item(id: original.id))
        XCTAssertTrue(FileManager.default.fileExists(atPath: destination.path))
    }

    func testConcurrentNotesSurviveAndCancelledCheckDoesNotUpdatePath() async throws {
        let (store, original) = try catalog()
        let destination = try await movie()
        let cancelled = Task {
            withUnsafeCurrentTask { $0?.cancel() }
            try await LibraryMedia.relink(original, to: destination, store: store)
        }
        do {
            try await cancelled.value
            XCTFail("已取消操作不能提交")
        } catch is CancellationError {}
        XCTAssertEqual(try store.item(id: original.id)?.text, original.text)
        try await LibraryMedia.relink(original, to: destination, store: store) { url in
            do {
                try store.updateDetails(id: original.id) { row in
                    row.tags = ["补充"]
                    row.comment = "新的备注"
                }
            } catch { XCTFail(error.localizedDescription) }
            return await RecordingArtifact.read(url)
        }
        let updated = try XCTUnwrap(store.item(id: original.id))
        XCTAssertEqual(updated.text, destination.path)
        XCTAssertEqual(updated.tags, ["补充"])
        XCTAssertEqual(updated.comment, "新的备注")
    }

    func testTimedOutInspectionCannotPublishLateCoverOrAsset() async throws {
        let (store, original) = try catalog()
        let destination = try await movie()
        let decoded = await RecordingArtifact.read(destination)
        let late: LibraryMedia.ReadMovie = { _ in
            try? await Task.sleep(for: .seconds(2))
            return decoded
        }
        do {
            _ = try await LibraryMedia.recording(destination, deadline: .milliseconds(20), read: late)
            XCTFail("预览超时不应返回可播放对象")
        } catch LibraryMediaError.reviewTimedOut {}
        do {
            try await LibraryMedia.relink(original, to: destination, store: store, deadline: .milliseconds(20), read: late)
            XCTFail("重关联超时不应更新路径或封面")
        } catch LibraryMediaError.reviewTimedOut {}
        let retained = try XCTUnwrap(store.item(id: original.id))
        XCTAssertEqual(retained.text, original.text)
        XCTAssertEqual(retained.metadata, original.metadata)
        XCTAssertEqual(retained.thumbnail, original.thumbnail)
        XCTAssertTrue(FileManager.default.fileExists(atPath: destination.path))
    }
}
