import AVFoundation
import XCTest
@testable import AndThen
@testable import struct AndThen.LibraryItem

final class RecordingPayloadTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func setUpWithError() throws {
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws { try FileManager.default.removeItem(at: root) }

    private func damagedMovie(codec: AVVideoCodecType = .h264, corruptLength: Bool = false) async throws -> URL {
        let url = root.appendingPathComponent("damaged.mp4")
        try await writeSilentRecording(to: url, codec: codec)
        let valid = await RecordingArtifact.read(url)
        XCTAssertNotNil(valid?.thumbnail)
        let tracks = try await AVURLAsset(url: url).loadTracks(withMediaType: .video)
        let track = try XCTUnwrap(tracks.first)
        let cursor = try XCTUnwrap(track.makeSampleCursorAtLastSampleInDecodeOrder())
        let extent = cursor.currentSampleStorageRange
        var bytes = try Data(contentsOf: url)
        let start = Int(extent.offset)
        let end = start + Int(extent.length)
        guard start > 0, end <= bytes.count, start < end, bytes[start..<end].contains(where: { $0 != 0 })
        else { throw RecordingIssue.stream }
        // Preserve sample offsets, sizes, movie duration and the original cover.
        if corruptLength {
            bytes[start] = 0xff
        } else {
            bytes.resetBytes(in: start..<end)
        }
        try bytes.write(to: url, options: .atomic)
        let asset = AVURLAsset(url: url)
        let generator = AVAssetImageGenerator(asset: asset)
        _ = try await generator.image(at: .zero)
        return url
    }

    func testIntactCoverCannotHideMissingLastVideoPayload() async throws {
        let url = try await damagedMovie()
        let untouched = try Data(contentsOf: url)
        let result = await RecordingReviewResult.inspect(url, delays: [])
        guard case .unreadable = result else { return XCTFail("A zero-filled final video sample was accepted") }
        XCTAssertEqual(try Data(contentsOf: url), untouched)
    }

    func testHEVCBoundaryUnitCannotExtendBeyondItsSample() async throws {
        let url = try await damagedMovie(codec: .hevc, corruptLength: true)
        let untouched = try Data(contentsOf: url)
        do {
            _ = try await LibraryMedia.recording(url)
            XCTFail("A damaged HEVC sample was accepted for playback")
        } catch LibraryMediaError.invalidRecording {}
        XCTAssertEqual(try Data(contentsOf: url), untouched)
    }

    func testRelinkDoesNotReplacePathOrThumbnailWithBrokenMovie() async throws {
        let store = try LibraryStore(root: root.appendingPathComponent("library"))
        let original = try store.save(LibraryItem(kind: .recording, text: root.appendingPathComponent("first.mp4").path,
                                                  thumbnail: Data([1, 2])))
        let url = try await damagedMovie()
        do {
            try await LibraryMedia.relink(original, to: url, store: store)
            XCTFail("A damaged file replaced a working recording")
        } catch LibraryMediaError.invalidRecording {}
        let saved = try XCTUnwrap(store.item(id: original.id))
        XCTAssertEqual(saved.version, original.version)
        XCTAssertEqual(saved.text, original.text)
        XCTAssertEqual(saved.thumbnail, original.thumbnail)
    }
}
