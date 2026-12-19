import Foundation
import XCTest
@testable import AndThen

@MainActor final class StorageRetryBoundaryTests: XCTestCase {
    private func library() throws -> LibraryStore {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: root) }
        let store = try LibraryStore(root: root.appendingPathComponent("当前库"))
        _ = try store.saveWithImages(.init(kind: .capture), image: Data(repeating: 3, count: 32_000))
        return store
    }

    private func settle(_ activity: StorageActivity, refreshOnly: Bool = false) async throws {
        let end = ContinuousClock.now + .seconds(5)
        while activity.refreshing || (!refreshOnly && activity.busy) {
            guard ContinuousClock.now < end else { throw LibraryError.conflict("等待存储状态更新超时") }
            try await Task.sleep(for: .milliseconds(10))
        }
    }

    func testInterruptedSealExposesRecoveryWithoutRestart() async throws {
        let store = try library()
        let selected = try XCTUnwrap(store.volumes().first)
        try store.db.run("""
            CREATE TEMP TRIGGER interrupt BEFORE UPDATE OF sealed ON volumes
            BEGIN SELECT RAISE(ABORT, 'interrupted seal registration'); END
            """)
        let activity = StorageActivity()
        activity.perform("正在封卷", store: store, work: {
            try $0.sealVolume(id: selected.id, confirmed: selected)
        }) { _ in XCTFail("登记中断时不应报告成功") }
        try await settle(activity)
        try store.db.run("DROP TRIGGER interrupt")
        XCTAssertFalse(activity.error.isEmpty)
        XCTAssertEqual(activity.summary.pendingWrites, 1)
        XCTAssertFalse(activity.summary.canBackUpFully)
        XCTAssertFalse(activity.summary.issues.isEmpty, "核对入口不能依赖重启时生成的错误")
        activity.perform("重新核对", store: store, work: { try $0.recoverPendingWrites() }) {}
        try await settle(activity)
        XCTAssertTrue(activity.error.isEmpty)
        XCTAssertTrue(activity.summary.issues.isEmpty)
        XCTAssertTrue(activity.summary.canBackUpFully)
        let sealed = try XCTUnwrap(activity.summary.volumes.first)
        XCTAssertTrue(sealed.sealed)
        XCTAssertEqual(sealed.id, selected.id)
        XCTAssertEqual(sealed.count, 1)
        try store.verifyVolume(id: sealed.id)
    }

    func testRefreshDuringSelectionCheckRetainsDisconnect() async throws {
        let store = try library()
        let activity = StorageActivity()
        activity.refresh(store)
        try await settle(activity)
        let volume = try XCTUnwrap(activity.summary.volumes.first)
        try FileManager.default.moveItem(at: volume.file, to: store.root.appendingPathComponent("断开"))
        let gate = DispatchSemaphore(value: 0)
        defer { gate.signal() }
        activity.refresh(store)
        activity.perform("正在核对所选内容", store: store, refreshAfter: false, work: { _ in
            guard gate.wait(timeout: .now() + 8) == .success else { throw LibraryError.conflict("等待超时") }
        }) {}
        try await settle(activity, refreshOnly: true)
        XCTAssertTrue(activity.busy)
        gate.signal()
        try await settle(activity)
        XCTAssertTrue(activity.error.isEmpty)
        XCTAssertEqual(activity.summary.missing.map(\.id), [volume.id])
        XCTAssertFalse(activity.summary.canBackUpFully)
    }

    func testFailedSelectionRefreshesBeforeRelocatingVolume() async throws {
        let store = try library()
        let original = try XCTUnwrap(store.sealVolume())
        let activity = StorageActivity()
        activity.refresh(store)
        try await settle(activity)
        let moved = store.root.deletingLastPathComponent().appendingPathComponent(original.name)
        try FileManager.default.moveItem(at: original.file, to: moved)
        activity.perform("正在核对所选内容", store: store, refreshAfter: false, work: { _ in
            try StorageSelection(original.file, directory: false)
        }) { _ in XCTFail("原位置已失效") }
        try await settle(activity)
        XCTAssertFalse(activity.error.isEmpty)
        let offline = try XCTUnwrap(activity.summary.missing.first)
        let selection = try StorageSelection(moved, directory: false)
        activity.perform("重新关联", store: store, work: {
            try $0.attachVolume(selection, copyToLibrary: false, confirmed: offline)
        }) { linked in XCTAssertEqual(linked.id, original.id) }
        try await settle(activity)
        XCTAssertTrue(activity.error.isEmpty)
        XCTAssertTrue(activity.summary.canBackUpFully)
        XCTAssertEqual(activity.summary.volumes.map(\.file), [moved])
        XCTAssertEqual(activity.summary.records, 1)
    }

    func testRefreshOffersReconnectWhenVerifiedRestoredCopyDisappears() async throws {
        let store = try library()
        let root = store.root.deletingLastPathComponent()
        let snapshot = try StorageSnapshot(store.backup(to: root.appendingPathComponent("备份"), includeImages: true))
        let report = try snapshot.restore(in: StorageSelection(root, directory: true), name: "恢复", current: store)
        let verified = try XCTUnwrap(report.rows.first)
        XCTAssertTrue(verified.volume.online)
        let activity = StorageActivity()
        activity.section = 1
        activity.restoration = report
        try FileManager.default.moveItem(at: verified.volume.file, to: root.appendingPathComponent("移出"))
        activity.refresh(store)
        try await settle(activity)
        let refreshed = try XCTUnwrap(activity.restoration)
        XCTAssertEqual(refreshed.missingOriginals, 1)
        let row = try XCTUnwrap(refreshed.rows.first)
        XCTAssertFalse(row.volume.online)
        XCTAssertEqual(row.source, verified.source)
        let original = try XCTUnwrap(activity.summary.volumes.first)
        XCTAssertTrue(original.online)
        let fixed = try refreshed.reconnect(StorageSelection(original.file, directory: false), confirmed: row.volume)
        XCTAssertEqual(fixed.missingOriginals, 0)
        XCTAssertEqual(fixed.rows.first?.volume.file, verified.volume.file)
        XCTAssertEqual(try store.volumes(), [original])
    }
}
