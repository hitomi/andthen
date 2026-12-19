import XCTest
@testable import AndThen

final class PinSharedBaseTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private let placement = PinPlacement(CGRect(x: 40, y: 30, width: 320, height: 180), screens: [
        PinScreen(id: "test", area: CGRect(x: 0, y: 0, width: 1280, height: 720))
    ])

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    private func image() throws -> Data {
        let context = try CaptureBitmap.context(placement.frame.size)
        var bytes = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        // Padding provides a stable size independent of ImageIO compression.
        bytes.append(Data(count: 512 * 1024))
        return bytes
    }

    func testSameBaseIsStoredOnceAndEditsNeverRewriteIt() throws {
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let original = try image()
        let doc = CaptureDocument(original: original, composite: original)
        let windows = (0..<3).map { _ in PinState(placement: placement, hidden: true) }
        for pin in windows { try recovery.save(pin, document: doc) }
        let size = try store.db.scalar("SELECT SUM(length(value)) FROM preferences WHERE namespace LIKE 'pin-%'")
        XCTAssertLessThan(size, Int64(original.count + 16_384))
        try store.db.run("""
            CREATE TEMP TRIGGER forbid_base_write BEFORE INSERT ON preferences
            WHEN NEW.namespace LIKE 'pin-%' AND length(NEW.value) >= \(original.count)
            BEGIN SELECT RAISE(ABORT, '底图不得重写'); END
            """)
        let context = try CaptureBitmap.context(placement.frame.size)
        context.setFillColor(CaptureColor.scarlet.color)
        context.fill(placement.frame)
        let edited = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        try recovery.save(windows[1], document: CaptureDocument(original: original, composite: edited))
        try recovery.remove(windows[0].id)
        let restored = try PinRecovery(store: LibraryStore(root: root)).restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(restored.count, 2)
        XCTAssertEqual(restored.first { $0.0.id == windows[1].id }?.1?.composite, edited)
        XCTAssertEqual(restored.first { $0.0.id == windows[2].id }?.1?.composite, original)
        XCTAssertTrue(restored.allSatisfy { $0.1?.original == original })
        for pin in windows.dropFirst() { try recovery.remove(pin.id) }
        XCTAssertEqual(try store.db.scalar("SELECT COUNT(*) FROM preferences WHERE namespace LIKE 'pin-%'"), 0)
    }

    func testLegacyInlineBaseRestoresAndOnlyMovesToSharedStorageOnEdit() throws {
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let original = try image()
        let doc = CaptureDocument(original: original, composite: original)
        var pin = PinState(placement: placement, hidden: true)
        let key = pin.id.uuidString
        try recovery.save(pin, document: doc)
        let data = try XCTUnwrap(store.value(namespace: "pin-document", key: key))
        var fields = try XCTUnwrap(PropertyListSerialization.propertyList(from: data, format: nil) as? [String: Any])
        fields["original"] = original
        let old = try PropertyListSerialization.data(fromPropertyList: fields, format: .binary, options: 0)
        try store.setValues([("pin-document", key, old), ("pin-base-ref", key, nil),
                             ("pin-base", LibraryDigest.hash(original), nil)])
        pin.opacity = 0.5
        try recovery.save(pin, document: nil)
        XCTAssertEqual(try store.value(namespace: "pin-document", key: key), old)
        XCTAssertEqual(try recovery.restore { XCTFail($0.localizedDescription) }.first?.1?.original, original)
        try recovery.save(pin, document: doc)
        XCTAssertEqual(try store.values(namespace: "pin-base").count, 1)
        XCTAssertEqual(try recovery.restore { XCTFail($0.localizedDescription) }.first?.1?.original, original)
    }

    func testCorruptSharedBaseIsQuarantinedAndLastRemovalRollsBackTogether() throws {
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let second = PinRecovery(store: store)
        let original = try image()
        let hash = LibraryDigest.hash(original)
        let doc = CaptureDocument(original: original, composite: original)
        let a = PinState(placement: placement, hidden: true)
        let b = PinState(placement: placement, hidden: true)
        try recovery.save(a, document: doc)
        try second.save(b, document: doc)
        var damaged = original
        damaged[damaged.count - 1] ^= 1
        try store.setValue(damaged, namespace: "pin-base", key: hash)
        var issues = 0
        XCTAssertTrue(try recovery.restore { _ in issues += 1 }.isEmpty)
        XCTAssertEqual(issues, 2)
        XCTAssertEqual(try store.values(namespace: "pin-state").count, 2)
        try second.save(b, document: doc)
        try store.db.run("""
            CREATE TEMP TRIGGER fail_last_close BEFORE DELETE ON preferences
            WHEN OLD.namespace='pin-base'
            BEGIN SELECT RAISE(ABORT, '模拟关闭失败'); END
            """)
        try recovery.remove(a.id)
        XCTAssertThrowsError(try second.remove(b.id))
        let restored = try recovery.restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(restored.map { $0.0.id }, [b.id])
        XCTAssertEqual(restored.first?.1?.original, original)
        try store.db.run("DROP TRIGGER fail_last_close")
        try second.retryFailedWrites()
        XCTAssertEqual(try store.db.scalar("SELECT COUNT(*) FROM preferences WHERE namespace LIKE 'pin-%'"), 0)
    }

    func testConcurrentRecoveryInstancesCannotDiscardANewReferenceOrLeakTheLastOne() throws {
        let store = try LibraryStore(root: root)
        let original = try image()
        let doc = CaptureDocument(original: original, composite: original)
        let instances = (0..<8).map { _ in PinRecovery(store: store) }
        let windows = instances.map { _ in PinState(placement: placement, hidden: true) }
        let retained = PinState(placement: placement, hidden: true)
        try instances[0].save(windows[0], document: doc)
        DispatchQueue.concurrentPerform(iterations: instances.count) { i in
            do {
                if i == 0 {
                    try instances[i].remove(windows[i].id)
                } else {
                    try instances[i].save(windows[i], document: doc)
                }
            } catch { XCTFail(error.localizedDescription) }
        }
        let survivors = try instances[0].restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(survivors.count, windows.count - 1)
        XCTAssertTrue(survivors.allSatisfy { $0.1?.original == original })
        try instances[0].save(retained, document: doc)
        DispatchQueue.concurrentPerform(iterations: instances.count) { i in
            do { try instances[i].remove(i == 0 ? retained.id : windows[i].id) }
            catch { XCTFail(error.localizedDescription) }
        }
        XCTAssertEqual(try store.db.scalar("SELECT COUNT(*) FROM preferences WHERE namespace LIKE 'pin-%'"), 0)
    }
}
