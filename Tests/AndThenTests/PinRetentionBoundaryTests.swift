import AppKit
import XCTest
@testable import AndThen
@testable import struct AndThen.LibraryItem

@MainActor private final class RetentionBoard: PasteboardAccess {
    let count = 0
    let denied = true
    var sourceMarker: String? { nil }
    func read() throws -> PasteContent { XCTFail("删除不得读取剪贴板"); throw InputFailure.clipboard }
    func write(_ content: PasteContent) throws { XCTFail("删除不得改写剪贴板") }
}

final class PinRetentionBoundaryTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private let placement = PinPlacement(CGRect(x: 30, y: 50, width: 300, height: 200), screens: [
        PinScreen(id: "virtual", area: CGRect(x: 0, y: 0, width: 1024, height: 768))
    ])
    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    @MainActor func testDeleteRetriesOnlyLinkedPinsAndPreservesSourceWhenOneCopyIsUnwritable() throws {
        _ = NSApplication.shared
        let name = "PinRecovery-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer { defaults.removePersistentDomain(forName: name) }
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let item = try store.addClipboard(LibraryItem(kind: .clipboard, text: "同一条历史"))
        let first = PinState(sourceID: item.id, text: item.text, placement: placement, hidden: true)
        let second = PinState(sourceID: item.id, text: item.text, placement: placement, hidden: true)
        let unrelated = PinState(sourceID: UUID(), text: "其他来源", placement: placement, hidden: true)
        let engine = ClipboardEngine(store: store, board: RetentionBoard())
        let input = InputCoordinator(engine: engine, prefs: Preferences(defaults),
                                     keys: ShortcutRegistry(defaults: defaults), notice: MessageBar())
        input.preservePins = { try recovery.retryFailedWrites(forSources: $0) }
        try recovery.save(first, document: nil)
        for pin in [second, unrelated] {
            try store.db.run("""
                CREATE TEMP TRIGGER reject_\(pin.id.uuidString.prefix(8)) BEFORE INSERT ON preferences
                WHEN NEW.namespace='pin-state' AND NEW.key='\(pin.id.uuidString)'
                BEGIN SELECT RAISE(ABORT, '模拟贴窗保存失败'); END
                """)
            XCTAssertThrowsError(try recovery.save(pin, document: nil))
        }
        input.remove = [item.id]
        input.delete()
        XCTAssertNotNil(input.failure)
        XCTAssertNotNil(try store.item(id: item.id))
        try store.db.run("DROP TRIGGER reject_\(second.id.uuidString.prefix(8))")
        input.remove = [item.id]
        input.delete()
        XCTAssertNil(input.failure)
        XCTAssertNil(try store.item(id: item.id))
        let restored = try PinRecovery(store: LibraryStore(root: root)).restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(Set(restored.map { $0.0.id }), [first.id, second.id])
        XCTAssertTrue(restored.allSatisfy { $0.0.text == item.text })
        XCTAssertThrowsError(try recovery.retryFailedWrites())
        try store.db.run("DROP TRIGGER reject_\(unrelated.id.uuidString.prefix(8))")
        try recovery.retryFailedWrites()
        XCTAssertEqual(try recovery.restore { XCTFail($0.localizedDescription) }.count, 3)
    }

    func testOfflineDeleteKeepsBothCopiesThroughBackupAndSingleCloseAfterPurge() throws {
        let store = try LibraryStore(root: root)
        let recovery = PinRecovery(store: store)
        let bounds = CGRect(x: 0, y: 0, width: 160, height: 80)
        let context = try CaptureBitmap.context(bounds.size)
        let original = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        context.setFillColor(CaptureColor.scarlet.color)
        context.fill(bounds)
        let composite = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        let mark = CaptureMark(tool: .mask, start: .zero, end: CGPoint(x: 160, y: 80))
        let markup = try CaptureMarkup(marks: [mark]).encoded()
        let item = try store.saveWithImages(LibraryItem(kind: .capture), image: original)
        let volume = try XCTUnwrap(store.sealVolume())
        let unplugged = root.appendingPathComponent("离线")
        let plain = PinState(sourceID: item.id, placement: placement, hidden: true)
        var edited = PinState(sourceID: item.id, placement: placement, hidden: true)
        let doc = CaptureDocument(id: item.id, original: original, composite: original)
        try recovery.save(plain, document: doc)
        try recovery.save(edited, document: doc)
        try FileManager.default.moveItem(at: volume.file, to: unplugged)
        try store.db.run("""
            CREATE TEMP TRIGGER fail_document_update BEFORE UPDATE ON preferences
            WHEN NEW.namespace='pin-document' BEGIN SELECT RAISE(ABORT, '写入失败'); END
            """)
        let masked = CaptureDocument(id: item.id, original: original, composite: composite, markup: markup)
        XCTAssertThrowsError(try recovery.save(edited, document: masked))
        edited.icon = placement
        edited.opacity = 0.7
        XCTAssertThrowsError(try recovery.save(edited, document: nil))
        XCTAssertThrowsError(try recovery.retryFailedWrites(forSources: [item.id]))
        try store.db.run("DROP TRIGGER fail_document_update")
        try recovery.retryFailedWrites(forSources: [item.id])
        try store.delete(id: item.id)
        let snapshot = try store.backup(to: root.appendingPathComponent("backup"), includeImages: false)
        let restored = try LibraryStore.restore(from: snapshot, to: root.appendingPathComponent("restored"))
        let copies = try PinRecovery(store: restored).restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(copies.count, 2)
        XCTAssertEqual(copies.first { $0.0.id == plain.id }?.1?.composite, original)
        let second = try XCTUnwrap(copies.first { $0.0.id == edited.id })
        XCTAssertEqual(second.1?.composite, composite)
        XCTAssertEqual(second.1?.markup, markup)
        XCTAssertEqual(second.0.opacity, 0.7)
        XCTAssertTrue(second.0.folded)
        try FileManager.default.moveItem(at: unplugged, to: volume.file)
        XCTAssertEqual(try store.purgePending(volumeID: volume.id), 1)
        try recovery.remove(plain.id)
        let remaining = try PinRecovery(store: LibraryStore(root: root)).restore { XCTFail($0.localizedDescription) }
        XCTAssertEqual(remaining.map { $0.0.id }, [edited.id])
        XCTAssertEqual(remaining.first?.1?.original, original)
        XCTAssertEqual(remaining.first?.1?.composite, composite)
        XCTAssertTrue(try store.items().isEmpty)
    }
}
