import SwiftUI
import XCTest
@testable import AndThen
@testable import struct AndThen.LibraryItem

extension WorkspaceTests {
    func testLibraryClearChecksScopeAndTimelineEvenWhenLastUsedIsUnchanged() async throws {
        try await withWorkspace { w, board in
            let count = board.changeCount
            let model = w.library
            let row = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "周六去海边"))
            let note = try w.store.save(LibraryItem(kind: .note, text: "独立记录"))
            model.requestClear(.clipboard)
            let initial = try XCTUnwrap(model.removal)
            try w.store.updateDetails(id: row.id) { $0.favorite = true; $0.pinned = Date() }
            model.delete(initial.records, requestID: initial.id)
            XCTAssertTrue(model.error?.contains("重新确认") == true)
            XCTAssertNotNil(try w.store.item(id: row.id))
            model.error = nil
            model.requestClear(.clipboard)
            let snapshot = try XCTUnwrap(model.removal)
            XCTAssertEqual(snapshot.clipboard?.favorites, 1)
            XCTAssertEqual(snapshot.clipboard?.pinned, 1)
            XCTAssertEqual(snapshot.title, "清空全部 1 条剪贴板历史？")
            if ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"] != nil {
                let panel = ToolPanel()
                let host = NSHostingView(rootView: RemovalView(model: model, request: snapshot))
                panel.contentView = host
                defer { panel.contentView = nil; panel.close() }
                panel.setContentSize(host.fittingSize)
                for _ in 0..<5 {
                    host.layoutSubtreeIfNeeded()
                    try await Task.sleep(for: .milliseconds(40))
                }
                try saveSnapshot(host, name: "library-clear-clipboard")
            }

            let next = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: row.text),
                event: UsageEvent(action: .copy, date: row.lastUsed, app: "备忘录"))
            XCTAssertEqual(next.id, row.id)
            model.delete(snapshot.records, requestID: snapshot.id)
            XCTAssertTrue(model.error?.contains("重新确认") == true)
            XCTAssertEqual(try w.store.item(id: row.id)?.events.count, 2)
            model.error = nil
            model.requestClear(.clipboard)
            let confirmed = try XCTUnwrap(model.removal)
            model.delete(snapshot.records, requestID: snapshot.id)
            XCTAssertEqual(model.removal?.id, confirmed.id)
            XCTAssertNotNil(try w.store.item(id: row.id))
            model.delete(confirmed.records, requestID: confirmed.id)
            try await loaded(model)
            XCTAssertNil(model.error)
            XCTAssertNil(try w.store.item(id: row.id))
            XCTAssertNotNil(try w.store.item(id: note.id))
            XCTAssertEqual(board.changeCount, count)
        }
    }

    func testSavingConflictingNoteCopyRefreshesAllPinsOrDetachesDeletedSource() async throws {
        try await withWorkspace { w, _ in
            let model = w.library
            let original = try w.store.save(LibraryItem(kind: .note, text: "原稿"))
            model.navigate(.notes, id: original.id)
            try await loaded(model)
            let placement = PinPlacement(CGRect(x: 32, y: 32, width: 300, height: 216), screens: PinScreen.all)
            let recovery = PinRecovery(store: w.store)
            for _ in 0..<2 {
                let pin = PinState(sourceID: original.id, text: original.text, placement: placement, hidden: true)
                try recovery.save(pin, document: nil)
            }
            w.pins.restore()
            defer { for pin in w.pins.sessions { w.pins.close(pin) } }
            XCTAssertEqual(w.pins.sessions.count, 2)
            let first = try XCTUnwrap(w.pins.sessions.first)
            first.editNote("本地草稿")
            var newer = original
            newer.text = "已在别处更新"
            try w.store.save(newer)
            model.flush(original.id)
            XCTAssertNotNil(model.noteErrors[original.id])
            model.saveNoteCopy(original.id)
            try await loaded(model)
            let copy = try XCTUnwrap(model.active)
            XCTAssertNotEqual(copy.id, original.id)
            XCTAssertEqual(copy.text, "本地草稿")
            XCTAssertTrue(w.pins.sessions.allSatisfy { $0.noteID == original.id && $0.state.text == newer.text })
            first.editNote("继续改原稿")
            model.flush(original.id)
            XCTAssertNil(model.noteErrors[original.id])
            XCTAssertEqual(try w.store.item(id: original.id)?.text, "继续改原稿")
            XCTAssertEqual(try w.store.item(id: copy.id)?.text, copy.text)
            try w.pins.flushSafely()
            let saved = try recovery.restore { XCTFail($0.localizedDescription) }
            XCTAssertEqual(saved.count, 2)
            XCTAssertTrue(saved.allSatisfy { $0.0.sourceID == original.id && $0.0.text == "继续改原稿" })

            first.editNote("删除前的新草稿")
            try w.store.delete(id: original.id)
            model.flush(original.id)
            model.saveNoteCopy(original.id)
            XCTAssertTrue(w.pins.sessions.allSatisfy { $0.noteID == nil && $0.state.sourceID == nil && $0.state.text == "删除前的新草稿" })
            try await loaded(model)
            XCTAssertEqual(model.active?.text, "删除前的新草稿")
            XCTAssertNil(try w.store.item(id: original.id))
        }
    }

    func testRestoreCountsReferencedOriginalsOnceAcrossOfflineCopies() async throws {
        try await withWorkspace { w, _ in
            let temp = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
            defer { try? FileManager.default.removeItem(at: temp) }
            let bytes = Data(repeating: 21, count: 8192)
            let item = try w.store.saveWithImages(LibraryItem(kind: .clipboard), image: bytes)
            let digest = try XCTUnwrap(item.imageID)
            let first = try XCTUnwrap(w.store.sealVolume())
            try FileManager.default.moveItem(at: first.file, to: temp.appendingPathComponent("移出"))
            _ = try w.store.saveWithImages(LibraryItem(kind: .clipboard), image: bytes)
            let second = try XCTUnwrap(w.store.sealVolume())
            let snap = try StorageSnapshot(w.store.backup(to: temp.appendingPathComponent("备份"), includeImages: false))
            let report = try snap.restore(in: StorageSelection(temp, directory: true), name: "恢复", current: w.store)
            XCTAssertEqual(report.rows.count, 2)
            XCTAssertEqual(report.missingOriginals, 1)
            let volume = try XCTUnwrap(report.rows.first { $0.volume.id == second.id }?.volume)
            let fixed = try report.reconnect(StorageSelection(second.file, directory: false), confirmed: volume)
            XCTAssertEqual(try fixed.store.image(id: digest), bytes)
            XCTAssertEqual(fixed.missingOriginals, 0)
            XCTAssertEqual(fixed.rows.filter { !$0.volume.online }.count, 1)
            XCTAssertEqual(try fixed.refreshed().missingOriginals, 0)
        }
    }
}
