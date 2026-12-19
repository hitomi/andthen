import XCTest
@testable import AndThen

/// Inject a change between source verification and destination verification.
/// All volume I/O still goes through the real adapter.
private final class MoveProbe: ImageVolumeAdapter {
    let base = SQLiteImageVolume()
    var onVerify: ((URL) throws -> Void)?
    func create(_ file: URL, id: UUID, target: Int64) throws { try base.create(file, id: id, target: target) }
    func inspect(_ file: URL, recovering: Bool) throws -> ImageVolumeHeader {
        try base.inspect(file, recovering: recovering)
    }
    func estimatedBytes(for count: Int64) -> Int64 { base.estimatedBytes(for: count) }
    func append(_ file: URL, volume: UUID, operation: UUID, imageID: String, bytes: Data) throws -> ImageWriteReceipt {
        try base.append(file, volume: volume, operation: operation, imageID: imageID, bytes: bytes)
    }
    func read(_ file: URL, volume: UUID, imageID: String) throws -> Data? {
        try base.read(file, volume: volume, imageID: imageID)
    }
    func contents(_ file: URL) throws -> [ImageWriteReceipt] { try base.contents(file) }
    func seal(_ file: URL, volume: UUID, version: Int) throws {
        try base.seal(file, volume: volume, version: version)
    }
    func maintain(_ file: URL, volume: UUID, version: Int, removing: [String], compact: Bool) throws {
        try base.maintain(file, volume: volume, version: version, removing: removing, compact: compact)
    }
    func verify(_ file: URL, volume: UUID) throws {
        try base.verify(file, volume: volume)
        try onVerify?(file)
    }
}

final class VolumeMoveIdentityTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private let fm = FileManager.default

    override func tearDownWithError() throws {
        if fm.fileExists(atPath: root.path) { try fm.removeItem(at: root) }
    }

    private func interruptedMove(targetRemains: Bool = true, _ swap: @escaping (URL, URL) throws -> Void) throws {
        let adapter = MoveProbe()
        let store = try LibraryStore(root: root, volumeAdapter: adapter)
        let bytes = Data(repeating: 0x9A, count: 16384)
        let digest = try store.putImage(bytes)
        let volume = try XCTUnwrap(store.sealVolume())
        let folder = root.appendingPathComponent("archive", isDirectory: true)
        let destination = try store.copyVolume(id: volume.id, to: folder)
        var changed = false
        adapter.onVerify = { file in
            guard file == volume.file, !changed else { return }
            try swap(file, destination)
            changed = true
        }
        XCTAssertThrowsError(try store.moveVolume(id: volume.id, to: folder, confirmed: volume))
        XCTAssertTrue(changed)
        XCTAssertTrue(fm.fileExists(atPath: volume.file.path))
        XCTAssertEqual(fm.fileExists(atPath: destination.path), targetRemains)
        XCTAssertEqual(try store.volumes().first?.file, volume.file)
        XCTAssertEqual(try store.image(id: digest), bytes)
        guard fm.fileExists(atPath: volume.file.path) else { return }
        // Fresh consent can use a fresh, independently checked copy.
        adapter.onVerify = nil
        try store.copyVolume(id: volume.id, to: folder)
        try store.moveVolume(id: volume.id, to: folder, confirmed: volume)
        XCTAssertFalse(fm.fileExists(atPath: volume.file.path))
        XCTAssertEqual(try store.image(id: digest), bytes)
    }

    func testDisappearingTargetIsNotRecreatedByConfirmation() throws {
        try interruptedMove(targetRemains: false) { [fm] _, target in try fm.removeItem(at: target) }
    }

    func testIdenticalReplacementIsNotTheApprovedCopy() throws {
        try interruptedMove { [fm, root] source, target in
            try fm.moveItem(at: target, to: root.appendingPathComponent("previous"))
            try fm.copyItem(at: source, to: target)
        }
    }

    func testIdenticalReplacementAtSourceMustNotBeRemoved() throws {
        try interruptedMove { [fm, root] source, target in
            try fm.moveItem(at: source, to: root.appendingPathComponent("previous"))
            try fm.copyItem(at: target, to: source)
        }
    }

    func testSameFilesInDifferentDirectoryNeedFreshConfirmation() throws {
        try interruptedMove { [fm, root] _, target in
            let folder = target.deletingLastPathComponent()
            let previous = root.appendingPathComponent("previous")
            try fm.moveItem(at: folder, to: previous)
            try fm.createDirectory(at: folder, withIntermediateDirectories: false)
            try fm.moveItem(at: previous.appendingPathComponent(target.lastPathComponent), to: target)
        }
    }
}
