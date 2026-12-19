import AppKit
import SwiftUI
import XCTest

@testable import AndThen

final class StoragePanelReviewTests: XCTestCase {
    private func folder() throws -> URL {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: false)
        addTeardownBlock { try? FileManager.default.removeItem(at: root) }
        return root
    }

    @discardableResult private func save(_ byte: UInt8, to store: LibraryStore) throws -> UUID {
        try store.saveWithImages(.init(kind: .capture), image: Data(repeating: byte, count: 32000)).id
    }

    func testRestoredRowsDescribeTheVerifiedCopyAndDistinguishChangedOriginal() throws {
        let root = try folder()
        let store = try LibraryStore(root: root.appendingPathComponent("当前资料库"))
        let first = try save(3, to: store)
        try save(8, to: store)
        let snapshot = try StorageSnapshot(store.backup(to: root.appendingPathComponent("备份"), includeImages: true))
        try store.delete(id: first)
        let before = try XCTUnwrap(store.volumes().first)
        _ = try StoragePurge(before, store: store).confirm(store)
        let new = try XCTUnwrap(store.volumes().first)
        XCTAssertNotEqual(new.version, before.version)
        let report = try snapshot.restore(in: StorageSelection(root, directory: true), name: "新库", current: store)
        let row = try XCTUnwrap(report.rows.first)
        XCTAssertEqual(row.source, "在线 · 版本已变")
        XCTAssertEqual(row.volume, try report.store.volumes().first)
        XCTAssertTrue(row.volume.online)
        XCTAssertEqual(row.volume.count, 2)
        XCTAssertEqual(new.count, 1)
    }
}

extension StoragePanelReviewTests {
    func testReconnectTargetsOnlyNewLibraryAndRequiresTheSelectedVolume() throws {
        let root = try folder()
        let store = try LibraryStore(root: root.appendingPathComponent("当前资料库"))
        try save(2, to: store)
        let sealed = try XCTUnwrap(store.sealVolume())
        try save(3, to: store)
        let snapshot = try StorageSnapshot(store.backup(to: root.appendingPathComponent("文字备份"), includeImages: false))
        let report = try snapshot.restore(in: StorageSelection(root, directory: true), name: "新资料库", current: store)
        try save(4, to: store)
        let original = try store.volumes()
        let second = try XCTUnwrap(original.last)
        let a = try StorageSelection(sealed.file, directory: false)
        let b = try StorageSelection(second.file, directory: false)
        let firstRow = try XCTUnwrap(report.rows.first)
        XCTAssertThrowsError(try report.reconnect(b, confirmed: firstRow.volume))
        let partial = try report.reconnect(a, confirmed: firstRow.volume)
        XCTAssertTrue(partial.rows[0].volume.online)
        XCTAssertFalse(partial.rows[1].volume.online)
        XCTAssertThrowsError(try partial.reconnect(a, confirmed: firstRow.volume))
        let complete = try partial.reconnect(b, confirmed: partial.rows[1].volume)
        XCTAssertTrue(complete.rows.allSatisfy { $0.volume.online && !$0.volume.externalSource })
        XCTAssertEqual(try StorageSummary.read(complete.store).imageCount, 2)
        XCTAssertEqual(try store.volumes(), original)
        XCTAssertEqual(try StorageSummary.read(store).imageCount, 3)
    }

    @MainActor func testSmallWindowWithRestoredMissingVolumeAndPendingMigration() async throws {
        _ = NSApplication.shared
        let root = try folder()
        let store = try LibraryStore(root: root.appendingPathComponent("旅行手记"))
        let id = try save(2, to: store)
        try save(5, to: store)
        try store.delete(id: id)
        let sealed = try XCTUnwrap(store.sealVolume())
        try save(3, to: store)
        let snapshot = try StorageSnapshot(store.backup(to: root.appendingPathComponent("备份"), includeImages: false))
        let destination = try StorageSelection(root, directory: true)
        let report = try snapshot.restore(in: destination, name: "旅行手记 · 恢复", current: store)
        let activity = StorageActivity()
        activity.restoration = try report.reconnect(StorageSelection(sealed.file, directory: false),
                                                  confirmed: report.rows[0].volume)
        let plan = StorageTransfer(volume: sealed, folder: destination)
        activity.startTransfer(plan, store: store)
        for _ in 0..<250 where activity.busy || activity.refreshing { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertEqual(activity.transfer?.id, plan.id)
        let host = WindowHost()
        let view = StorageManagementView(store: store, activity: activity,
            onChange: {}, onRestore: { _ in XCTFail("不能自动切换资料库") })
        host.show(view, title: "存储管理", size: CGSize(width: 500, height: 750), present: false)
        let window = try XCTUnwrap(host.window)
        defer { window.contentViewController = nil; window.close() }
        let content = try XCTUnwrap(window.contentViewController?.view)
        for section in [1, 0] {
            activity.section = section
            try await Task.sleep(for: .milliseconds(430))
            content.layoutSubtreeIfNeeded()
            XCTAssertFalse(window.isVisible)
            XCTAssertEqual(activity.restoration?.rows.filter { !$0.volume.online }.count, 1)
            XCTAssertEqual(activity.transfer?.volume.pendingDeletionCount, 1)
            try saveSnapshot(window.contentView?.superview ?? content,
                             name: section == 1 ? "storage-reconnect" : "storage-transfer")
        }
    }
}
