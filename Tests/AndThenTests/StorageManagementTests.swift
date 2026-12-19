import AppKit
import SwiftUI
import XCTest
@testable import AndThen

final class StorageManagementTests: XCTestCase {
    private func directory() throws -> URL {
        let path = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: path, withIntermediateDirectories: false)
        addTeardownBlock { try? FileManager.default.removeItem(at: path) }
        return path
    }
    private func image(_ byte: UInt8, _ store: LibraryStore) throws -> UUID {
        try store.saveWithImages(.init(kind: .capture), image: Data(repeating: byte, count: 9800)).id
    }

    func testSameCountCanConcealDifferentPendingOriginals() throws {
        let store = try LibraryStore(root: directory())
        let a = try image(1, store)
        let b = try image(2, store)
        try store.delete(id: a)
        let approved = try XCTUnwrap(store.volumes().first)
        XCTAssertEqual(approved.pendingDeletionCount, 1)
        let request = try StoragePurge(approved, store: store)
        _ = try image(1, store)
        try store.delete(id: b)
        XCTAssertEqual(try store.volumes().first, approved, "A changed set can have an identical volume summary")
        XCTAssertThrowsError(try request.confirm(store))
        XCTAssertEqual(try store.volumes().first?.count, 2)
        let reviewed = try StoragePurge(approved, store: store)
        XCTAssertEqual(try reviewed.confirm(store), 1)
        XCTAssertEqual(try store.volumes().first?.count, 1)
        XCTAssertThrowsError(try reviewed.confirm(store))
    }

    func testPlatformSupportsCatalogAllocation() throws {
        let store = try LibraryStore(root: directory())
        XCTAssertFalse(try StorageSummary.allocation(store).isEmpty)
    }
}

extension StorageManagementTests {
    func testReconnectAtSameDirectoryPathCannotAuthoriseSourceRemoval() throws {
        let store = try LibraryStore(root: directory())
        _ = try image(42, store)
        let source = try XCTUnwrap(store.sealVolume())
        let root = try directory()
        let mount = root.appendingPathComponent("目标盘", isDirectory: true)
        let detached = root.appendingPathComponent("离线", isDirectory: true)
        try FileManager.default.createDirectory(at: mount, withIntermediateDirectories: false)
        let transfer = StorageTransfer(volume: source, folder: try StorageSelection(mount, directory: true))
        try transfer.copy(store)
        XCTAssertTrue(FileManager.default.fileExists(atPath: source.file.path))
        try FileManager.default.moveItem(at: mount, to: detached)
        XCTAssertThrowsError(try transfer.copy(store))
        XCTAssertFalse(FileManager.default.fileExists(atPath: mount.path))
        try FileManager.default.createDirectory(at: mount, withIntermediateDirectories: false)
        try FileManager.default.copyItem(at: source.file, to: transfer.destination)
        XCTAssertThrowsError(try transfer.commit(store))
        XCTAssertTrue(FileManager.default.fileExists(atPath: source.file.path))
        XCTAssertEqual(try store.volumes().first?.file.path, source.file.path)
        let second = StorageTransfer(volume: source, folder: try StorageSelection(mount, directory: true))
        try second.copy(store)
        try second.commit(store)
        XCTAssertFalse(FileManager.default.fileExists(atPath: source.file.path))
        XCTAssertEqual(try store.volumes().first?.file.path, transfer.destination.path)
    }

    func testSnapshotCountsAreFrozenAndRestoreKeepsSourceAndCopyStatesSeparate() throws {
        let store = try LibraryStore(root: directory())
        _ = try image(3, store)
        let first = try XCTUnwrap(store.sealVolume())
        let parent = try directory()
        let folder = try StorageSelection(parent, directory: true)
        let catalog = try StorageSnapshot(store.backup(to: parent.appendingPathComponent("catalog"), includeImages: false))
        let full = try StorageSnapshot(store.backup(to: parent.appendingPathComponent("full"), includeImages: true))
        _ = try image(4, store)
        XCTAssertEqual(catalog.count, 1)
        XCTAssertEqual(catalog.records, 1)
        XCTAssertFalse(catalog.full)
        XCTAssertTrue(full.full)
        XCTAssertEqual(try StorageSummary.read(store).imageCount, 2)
        XCTAssertThrowsError(try StorageSnapshot(store.root.appendingPathComponent("AndThen.sqlite")))
        let textOnly = try catalog.restore(in: folder, name: "text", current: store)
        XCTAssertEqual(textOnly.rows.first?.source, "在线")
        XCTAssertEqual(textOnly.store.root.path, parent.appendingPathComponent("text").path)
        XCTAssertFalse(try StorageSummary.read(textOnly.store).canBackUpFully)
        try FileManager.default.moveItem(at: first.file, to: parent.appendingPathComponent("offline"))
        let report = try full.restore(in: folder, name: "complete", current: store)
        XCTAssertEqual(report.rows.first?.source, "离线或待核对")
        XCTAssertTrue(report.rows.first?.result.contains("校验通过") == true)
        XCTAssertTrue(try StorageSummary.read(report.store).canBackUpFully)
        XCTAssertFalse(try StorageSummary.read(store).canBackUpFully)
    }

    func testReplacedSnapshotDeniedBeforeCreatingAnyLibrary() throws {
        let store = try LibraryStore(root: directory())
        _ = try image(45, store)
        let chosen = try directory()
        let dest = try StorageSelection(chosen, directory: true)
        let file = try store.backup(to: chosen.appendingPathComponent("snapshot"), includeImages: false)
        let original = try StorageSnapshot(file)
        let moved = chosen.appendingPathComponent("old.sqlite")
        try FileManager.default.moveItem(at: file, to: moved)
        try FileManager.default.copyItem(at: moved, to: file)
        XCTAssertThrowsError(try original.restore(in: dest, name: "unused", current: store))
        XCTAssertFalse(FileManager.default.fileExists(atPath: chosen.appendingPathComponent("unused").path))
    }

    @MainActor private func settle(_ activity: StorageActivity) async throws {
        for _ in 0..<250 where activity.busy || activity.refreshing { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertFalse(activity.busy)
        XCTAssertFalse(activity.refreshing)
    }

    @MainActor func testOperationsStaySingleAndCoalesceRefreshAcrossNavigationAndFailure() async throws {
        let store = try LibraryStore(root: directory())
        let activity = StorageActivity()
        var successes = 0
        activity.refresh(store)
        activity.perform("测试", store: store, work: { store in
            try store.save(.init(kind: .note, text: "写入"))
        }) { _ in
            XCTAssertFalse(store.hasActiveMaintenance)
            successes += 1
        }
        XCTAssertTrue(store.hasActiveMaintenance)
        activity.section = 1
        activity.perform("重复", store: store, work: { _ in XCTFail("不应重复开始") }) { _ in successes += 1 }
        activity.refresh(store)
        try await settle(activity)
        XCTAssertEqual(activity.summary.records, 1)
        XCTAssertEqual(activity.section, 1)
        XCTAssertEqual(successes, 1)
        activity.perform("失败", store: store, work: { _ -> Void in throw LibraryError.conflict("模拟失败") }) {
            _ in XCTFail("不应报告成功")
        }
        try await settle(activity)
        XCTAssertTrue(activity.error.contains("模拟失败"))
        XCTAssertFalse(store.hasActiveMaintenance)
        XCTAssertTrue(activity.status.isEmpty)
    }

    @MainActor func testVerifiedTransferSurvivesNavigationAndRejectsNewOrStaleCommit() async throws {
        let store = try LibraryStore(root: directory())
        _ = try image(4, store)
        let volume = try XCTUnwrap(store.sealVolume())
        let plan = StorageTransfer(volume: volume, folder: try StorageSelection(directory(), directory: true))
        let second = StorageTransfer(volume: volume, folder: try StorageSelection(directory(), directory: true))
        let activity = StorageActivity()
        activity.startTransfer(plan, store: store)
        activity.section = 1
        try await settle(activity)
        activity.section = 0
        XCTAssertEqual(activity.transfer?.id, plan.id)
        activity.startTransfer(second, store: store)
        try await settle(activity)
        XCTAssertEqual(activity.transfer?.id, plan.id)
        XCTAssertFalse(FileManager.default.fileExists(atPath: second.destination.path))
        activity.keepBoth()
        XCTAssertTrue(FileManager.default.fileExists(atPath: plan.destination.path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: volume.file.path))
        activity.startTransfer(second, store: store)
        try await settle(activity)
        activity.finishTransfer(plan, store: store) { XCTFail("旧确认不应切换当前卷") }
        XCTAssertEqual(activity.transfer?.id, second.id)
        XCTAssertFalse(activity.busy)
        var committed = false
        activity.finishTransfer(second, store: store) { committed = true }
        try await settle(activity)
        XCTAssertTrue(committed)
        XCTAssertNil(activity.transfer)
        XCTAssertFalse(FileManager.default.fileExists(atPath: volume.file.path))
        XCTAssertEqual(try store.volumes().first?.file.path, second.destination.path)
    }

    @MainActor func testOffscreenStorageAndRestoreReview() async throws {
        _ = NSApplication.shared
        let store = try LibraryStore(root: directory())
        _ = try image(2, store)
        let dir = try directory()
        let snap = try StorageSnapshot(store.backup(to: dir.appendingPathComponent("copy"), includeImages: true))
        let volume = try XCTUnwrap(store.volumes().first)
        try FileManager.default.moveItem(at: volume.file, to: dir.appendingPathComponent("detached"))
        let activity = StorageActivity()
        activity.refresh(store)
        try await settle(activity)
        let frame = CGRect(x: 0, y: 0, width: 640, height: 610)
        let windowHost = WindowHost()
        let content = StorageManagementView(
            store: store, activity: activity, onChange: {}, onRestore: { _ in XCTFail("不应自动切换") })
        windowHost.show(content, title: "存储管理", size: frame.size, present: false)
        let panel = try XCTUnwrap(windowHost.window)
        defer {
            panel.contentViewController = nil
            panel.close()
        }
        let host = try XCTUnwrap(panel.contentViewController?.view)
        activity.restoration = try snap.restore(in: StorageSelection(dir, directory: true),
            name: "restore", current: store)
        for section in [1, 0, 1] {
            activity.section = section
            try await Task.sleep(for: .milliseconds(480))
            host.layoutSubtreeIfNeeded()
            XCTAssertFalse(panel.isVisible)
            XCTAssertGreaterThanOrEqual(panel.toolbar?.items.count ?? 0, 2)
            XCTAssertEqual(activity.restoration?.store.root.lastPathComponent, "restore")
            XCTAssertEqual(activity.restoration?.rows.count, 1)
            XCTAssertEqual(host.bounds.size, frame.size)
            try saveSnapshot(panel.contentView?.superview ?? host, name: section == 0 ? "storage-volumes" : "storage-restore")
        }
    }
}
