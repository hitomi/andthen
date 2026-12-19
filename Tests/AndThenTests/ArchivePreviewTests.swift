import XCTest
import CoreGraphics
import UniformTypeIdentifiers
@testable import AndThen

final class ArchivePreviewTests: XCTestCase {
    private let fm = FileManager.default
    private let temporary = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func setUpWithError() throws {
        try fm.createDirectory(at: temporary, withIntermediateDirectories: true)
    }

    override func tearDownWithError() throws {
        try fm.removeItem(at: temporary)
    }

    func testOfflineThumbnailRetainsDesktopGapsAndPartialCoverage() throws {
        let context = try CaptureBitmap.context(CGSize(width: 880, height: 200))
        for (x, opacity) in [(0, 1.0), (600, 0.5)] {
            context.setFillColor(red: 1, green: 0, blue: 0, alpha: opacity)
            context.fill(CGRect(x: x, y: 0, width: 280, height: 200))
        }
        let bytes = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        let store = try LibraryStore(root: temporary.appendingPathComponent("Library"))
        let record = try store.saveWithImages(
            LibraryItem(kind: .capture, thumbnail: bytes.thumbnail()), image: bytes, original: bytes)
        let volume = try XCTUnwrap(store.sealVolume())
        try fm.moveItem(at: volume.file, to: temporary.appendingPathComponent("Detached"))
        let offline = try XCTUnwrap(store.item(id: record.id))
        XCTAssertNil(try store.image(id: XCTUnwrap(offline.imageID)))
        let image = try CaptureBitmap.image(XCTUnwrap(offline.thumbnail))
        XCTAssertEqual(image.width, 440)
        let rendered = try CaptureBitmap.context(image.captureSize)
        rendered.draw(image, in: CGRect(origin: .zero, size: image.captureSize))
        let row = try XCTUnwrap(rendered.data).advanced(by: 50 * rendered.bytesPerRow)
        func alpha(_ x: Int) -> Int { Int(row.load(fromByteOffset: x * 4 + 3, as: UInt8.self)) }
        XCTAssertEqual(alpha(60), 255)
        XCTAssertEqual(alpha(220), 0)
        XCTAssertEqual(alpha(360), 128, accuracy: 1)
    }

    func testFlatOpaquePreviewIsLosslessAndKeepsSmallDimensions() throws {
        let context = try CaptureBitmap.context(CGSize(width: 172, height: 88))
        context.setFillColor(red: 1, green: 0, blue: 0, alpha: 1)
        context.fill(CGRect(x: 0, y: 0, width: 172, height: 88))
        let source = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        XCTAssertNil(source.thumbnail(0))
        let preview = try XCTUnwrap(source.thumbnail())
        XCTAssertEqual(CaptureBitmap.readableType(of: preview), .png)
        let bitmap = try CaptureBitmap.image(preview)
        XCTAssertEqual(bitmap.width, 172)
        XCTAssertEqual(bitmap.height, 88)
    }

    func testGeneratedImagesAcrossVolumeSizesAndOfflinePages() throws {
        // Ten full pages plus a partial page, including repeated originals.
        let samples = try (0..<192).map { index in
            let bytes = try SampleImages.archivePNG(index % 184)
            let thumbnail = try XCTUnwrap(bytes.thumbnail())
            let date = Date(timeIntervalSince1970: 1_400_000_000 + Double(index) * 2_000_000)
            let item = LibraryItem(kind: .capture, created: date, lastUsed: date, thumbnail: thumbnail,
                                   ocr: "界面资料 #\(index)")
            return (item: item, original: bytes)
        }
        let originals = Set(samples.map { LibraryDigest.hash($0.original) })
        XCTAssertEqual(originals.count, 184)
        print("Corpus files=\(samples.count) distinct=\(originals.count) bytes=\(samples.reduce(0) { $0 + $1.original.count })")
        let textSize = samples.reduce(0) { $0 + ($1.item.ocr?.utf8.count ?? 0) }
        let small = try samples.reduce(0) { try $0 + XCTUnwrap($1.original.thumbnail(320)).count }
        print("Corpus text=\(textSize) thumbs320=\(small)")
        for target: Int64 in [512 * 1024, 2 * 1024 * 1024, 4_294_967_296] {
            let folder = temporary.appendingPathComponent("\(target)")
            let root = folder.appendingPathComponent("Library")
            let archive = folder.appendingPathComponent("Archive")
            let removed = folder.appendingPathComponent("Unavailable")
            try fm.createDirectory(at: archive, withIntermediateDirectories: true)
            let store = try LibraryStore(root: root, volumeTargetBytes: target)
            for sample in samples {
                try store.saveWithImages(sample.item, image: sample.original, original: sample.original)
            }
            _ = try store.sealVolume()
            let volumes = try store.volumes()
            XCTAssertEqual(volumes.reduce(0) { $0 + $1.count }, originals.count)
            XCTAssertTrue(volumes.allSatisfy(\.sealed))
            if target <= 2 * 1024 * 1024 { XCTAssertGreaterThan(volumes.count, 1) }
            let verification = try ContinuousClock().measure {
                for volume in volumes { try store.verifyVolume(id: volume.id) }
            }
            let transfer = try ContinuousClock().measure {
                for volume in volumes { try store.moveVolume(id: volume.id, to: archive) }
            }
            XCTAssertEqual(try fm.contentsOfDirectory(atPath: archive.path).count, volumes.count)
            XCTAssertTrue(volumes.allSatisfy { !fm.fileExists(atPath: $0.file.path) })
            try fm.moveItem(at: archive, to: removed)
            let reopened = try LibraryStore(root: root)
            var offset = 0
            while offset < samples.count {
                let page = try reopened.items(kind: .capture, query: "界面资料", limit: 19, offset: offset)
                XCTAssertFalse(page.isEmpty)
                guard !page.isEmpty else { return }
                for row in page {
                    guard offset < samples.count else { return XCTFail("Unexpected extra result") }
                    let expected = samples[samples.count - 1 - offset]
                    XCTAssertEqual(row.id, expected.item.id)
                    XCTAssertEqual(row.thumbnail, expected.item.thumbnail)
                    XCTAssertNil(try reopened.image(id: XCTUnwrap(row.imageID)))
                    offset += 1
                }
            }
            XCTAssertEqual(offset, samples.count)
            try fm.moveItem(at: removed, to: archive)
            for sample in samples {
                XCTAssertEqual(try reopened.image(id: LibraryDigest.hash(sample.original)), sample.original)
            }
            let db = reopened.db
            let catalog = try db.scalar("PRAGMA page_size") * db.scalar("PRAGMA page_count")
            let thumbs = try db.scalar("SELECT sum(length(bytes)) FROM attachments WHERE slot=0")
            let rows = try db.scalar("SELECT sum(length(body)) FROM records")
            let search = try db.scalar("SELECT sum(pgsize) FROM dbstat WHERE name LIKE 'search_fts_%' OR name IN ('searchable','large_documents')")
            let size = volumes.reduce(Int64(0)) { $0 + $1.bytes }
            print("Corpus target=\(target) volumes=\(volumes.count) total=\(size) catalog=\(catalog)"
                  + " records=\(rows) thumbs=\(thumbs) index=\(search) verify=\(verification) move=\(transfer)")
            let recovery = PinRecovery(store: reopened)
            let placement = PinPlacement(CGRect(x: 0, y: 0, width: 300, height: 200), screens: [
                PinScreen(id: "one", area: CGRect(x: 0, y: 0, width: 1000, height: 800))
            ])
            let largest = try XCTUnwrap(samples.max { $0.original.count < $1.original.count })
            let doc = CaptureDocument(original: largest.original, composite: largest.original)
            for _ in 0..<3 { try recovery.save(PinState(placement: placement), document: doc) }
            let pins = try db.scalar("SELECT sum(length(value)) FROM preferences WHERE namespace LIKE 'pin-%'")
            print("Corpus shared=\(largest.original.count) threePins=\(pins)")
            try fm.moveItem(at: archive, to: removed)
            let restored = try recovery.restore { XCTFail($0.localizedDescription) }
            XCTAssertEqual(restored.count, 3)
            for pin in restored { XCTAssertEqual(pin.1?.original, largest.original) }
        }
    }
}
