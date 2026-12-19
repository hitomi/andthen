import AppKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor final class StorageArchiveInteractionTests: XCTestCase {
    private func directory() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: false)
        addTeardownBlock { try FileManager.default.removeItem(at: url) }
        return url
    }

    private func settle(_ activity: StorageActivity) async throws {
        for _ in 0..<300 where activity.busy || activity.refreshing { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertFalse(activity.busy || activity.refreshing)
    }

    private func startArchive() async throws -> (StorageActivity, LibraryStore, StorageTransfer) {
        let current = try directory()
        let store = try LibraryStore(root: current.appendingPathComponent("当前资料库"))
        _ = try store.saveWithImages(.init(kind: .capture), image: Data(repeating: 41, count: 31245))
        let volume = try XCTUnwrap(store.sealVolume())
        let target = current.appendingPathComponent("归档副本 · 海岸风景与旅行笔记", isDirectory: true)
        try FileManager.default.createDirectory(at: target, withIntermediateDirectories: false)
        let plan = StorageTransfer(volume: volume, folder: try StorageSelection(target, directory: true))
        let activity = StorageActivity()
        activity.startTransfer(plan, store: store)
        try await settle(activity)
        XCTAssertEqual(activity.transfer?.id, plan.id)
        XCTAssertTrue(activity.transferReady)
        return (activity, store, plan)
    }

    func testDestinationReplacedDuringRemovalConfirmationKeepsSource() async throws {
        let (activity, store, plan) = try await startArchive()
        let detached = plan.folder.url.appendingPathComponent("原副本")
        try FileManager.default.moveItem(at: plan.destination, to: detached)
        try FileManager.default.copyItem(at: detached, to: plan.destination)
        activity.finishTransfer(plan, store: store) { XCTFail("同名替换文件不可继承移除源卷的确认") }
        try await settle(activity)
        XCTAssertTrue(FileManager.default.fileExists(atPath: plan.volume.file.path))
        XCTAssertEqual(try store.volumes().first?.file, plan.volume.file)
        XCTAssertFalse(activity.error.isEmpty)
        XCTAssertEqual(activity.transfer?.id, plan.id)
        XCTAssertFalse(activity.transferReady)
    }

    func testSourceReplacedWhileAwaitingRemovalDoesNotInheritApproval() async throws {
        let (activity, store, plan) = try await startArchive()
        let source = plan.volume.file
        let original = source.deletingLastPathComponent().appendingPathComponent("原文件")
        try FileManager.default.moveItem(at: source, to: original)
        try FileManager.default.copyItem(at: original, to: source)
        activity.finishTransfer(plan, store: store) { XCTFail("同名替换的源文件不应被移除") }
        try await settle(activity)
        XCTAssertTrue(FileManager.default.fileExists(atPath: source.path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: plan.destination.path))
        XCTAssertEqual(try store.volumes().first?.file, source)
        XCTAssertFalse(activity.error.isEmpty)
        XCTAssertFalse(activity.destinationUnavailable)
        XCTAssertFalse(activity.transferReady)
        activity.keepBoth()
        activity.startTransfer(plan, store: store)
        try await settle(activity)
        XCTAssertTrue(activity.transferReady)
    }

    func testOfflineDestinationAndNarrowRecoveryReport() async throws {
        _ = NSApplication.shared
        let (activity, store, plan) = try await startArchive()
        for i in 0..<2 {
            _ = try store.saveWithImages(.init(kind: .capture), image: Data(repeating: UInt8(i), count: 18520))
            _ = try store.sealVolume()
        }
        let temp = try directory()
        let backup = try StorageSnapshot(store.backup(to: temp.appendingPathComponent("海岸备份"), includeImages: false))
        let report = try backup.restore(in: StorageSelection(temp, directory: true),
            name: "在独立目录恢复的海岸旅行手记", current: store)
        XCTAssertEqual(report.missingOriginals, 3)
        activity.restoration = try report.reconnect(StorageSelection(plan.volume.file, directory: false),
            confirmed: try XCTUnwrap(report.rows.first?.volume))
        let panel = NSWindow(contentRect: CGRect(x: 0, y: 0, width: 360, height: 680),
            styleMask: [.closable, .titled, .resizable, .fullSizeContentView], backing: .buffered, defer: false)
        panel.isReleasedWhenClosed = false
        panel.title = "存储管理"
        panel.toolbarStyle = .unified
        defer { panel.contentViewController = nil; panel.close() }
        let host = NSHostingController(rootView: StorageManagementView(store: store, activity: activity,
            onChange: {}, onRestore: { _ in XCTFail("恢复操作不应自行切换") }))
        host.sizingOptions = []
        panel.contentViewController = host
        func snapshot(_ name: String, section: Int, width: CGFloat) async throws {
            activity.section = section
            panel.setContentSize(CGSize(width: width, height: 680))
            try await settle(activity)
            for _ in 0..<4 {
                host.view.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(55))
            }
            XCTAssertFalse(panel.isVisible)
            XCTAssertEqual(host.view.frame.width, width, accuracy: 1)
            try saveSnapshot(panel.contentView?.superview ?? host.view, name: "archive-ui-" + name)
        }
        try await snapshot("pending", section: 0, width: 360)
        let mount = plan.folder.url
        let hidden = mount.deletingLastPathComponent().appendingPathComponent("暂离", isDirectory: true)
        try FileManager.default.moveItem(at: mount, to: hidden)
        activity.refresh(store)
        try await settle(activity)
        XCTAssertTrue(activity.destinationUnavailable)
        XCTAssertFalse(activity.transferReady)
        try await snapshot("offline", section: 0, width: 360)
        try await snapshot("narrow", section: 1, width: 360)
        try await snapshot("minimum", section: 1, width: 300)
        try await snapshot("wide", section: 1, width: 670)
        XCTAssertEqual(activity.restoration?.rows.filter { !$0.volume.online }.count, 2)
        XCTAssertEqual(activity.restoration?.missingOriginals, 2)
        try FileManager.default.moveItem(at: hidden, to: mount)
        activity.refresh(store)
        try await settle(activity)
        XCTAssertEqual(activity.transfer?.id, plan.id)
        XCTAssertTrue(activity.transferReady)
    }
}
