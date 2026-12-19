import AppKit
import Carbon.HIToolbox
import XCTest

@testable import AndThen

extension WorkspaceTests {
    private func drainStoreChanges() async {
        await withCheckedContinuation { continuation in
            DispatchQueue.main.async { continuation.resume() }
        }
    }

    func testQuickDeletionDropsOnlyRemovedRowsAndWaitsForDeliberateChoice() async throws {
        try await withWorkspace { w, board in
            let input = w.input
            let count = board.changeCount
            let rows = try ["甲", "乙", "丙"].map { try w.store.addClipboard(LibraryItem(kind: .clipboard, text: $0)) }
            try input.prepareMenu(cycle: nil)
            input.step(1)
            XCTAssertEqual(input.active?.id, rows[1].id)
            try w.store.appendUsage(id: rows[0].id, event: UsageEvent(action: .copy, app: "后来"))
            try w.store.delete(id: rows[1].id)
            let replacement = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "乙"))
            await drainStoreChanges()
            XCTAssertNotEqual(replacement.id, rows[1].id)
            XCTAssertEqual(input.visible.map(\.id), [rows[2].id, rows[0].id])
            XCTAssertEqual(input.visible.last?.recentCopy?.id, rows[0].recentCopy?.id)
            XCTAssertNil(input.selected)
            XCTAssertNil(input.active)
            XCTAssertTrue(input.needsSelection)
            input.prepareHistory(input.selected)
            XCTAssertNil(input.active)
            input.step(1)
            XCTAssertEqual(input.active?.id, replacement.id)
            XCTAssertEqual(board.changeCount, count)
        }
    }

    func testCycleCannotFallThroughToNeighbourAfterDeletingChosenRow() async throws {
        try await withWorkspace { w, board in
            let input = w.input
            let count = board.changeCount
            let rows = try ["甲", "乙", "丙"].map { try w.store.addClipboard(LibraryItem(kind: .clipboard, text: $0)) }
            try input.prepareMenu(cycle: GlobalAction.defaultCycle)
            try w.store.delete(id: rows[0].id)
            await drainStoreChanges()
            XCTAssertEqual(input.visible.map(\.id), [rows[2].id, rows[1].id])
            XCTAssertEqual(input.active?.id, rows[2].id)
            try w.store.delete(id: rows[2].id)
            await drainStoreChanges()
            XCTAssertEqual(input.mode, .none)
            XCTAssertNil(input.active)
            XCTAssertEqual(board.changeCount, count)
            XCTAssertEqual(try w.store.usageMetadata(id: rows[1].id).map(\.action), [.copy])
        }
    }

    func testSpecialHistoryStopsWaitingWhenItsCopyHasAlreadyBeenDeleted() async throws {
        try await withWorkspace { w, board in
            let input = w.input
            let count = board.changeCount
            let pin = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "常用", pinned: Date()))
            let event = UsageEvent(action: .copy, app: "编辑器")
            let row = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "临时"), event: event)
            try w.store.delete(id: row.id)
            input.prepareHistory(nil, copyEventID: event.id)
            w.clipboard.stop()
            await drainStoreChanges()
            XCTAssertFalse(input.waitingForCopy)
            XCTAssertTrue(input.needsSelection)
            XCTAssertNil(input.active)
            XCTAssertNotNil(input.failure)
            input.reload()
            XCTAssertNil(input.active)
            input.pick(pin, modifiers: [])
            XCTAssertEqual(input.active?.id, pin.id)
            XCTAssertNil(input.failure)
            XCTAssertEqual(board.changeCount, count)
        }
    }

    func testSpecialWriteCompletionCannotDisplaceManualSelectionOrLaterMenu() async throws {
        try await withWorkspace { w, board in
            let input = w.input
            let count = board.changeCount
            let row = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "手动选择"))
            input.prepareHistory(nil, copyEventID: UUID())
            input.pick(row, modifiers: [])
            w.clipboard.stop()
            await drainStoreChanges()
            XCTAssertEqual(input.active?.id, row.id)
            XCTAssertFalse(input.needsSelection)
            input.close()
            input.prepareHistory(nil, copyEventID: UUID())
            input.close()
            try input.prepareMenu(cycle: nil)
            w.clipboard.stop()
            await drainStoreChanges()
            XCTAssertEqual(input.mode, .quick)
            XCTAssertEqual(input.active?.id, row.id)
            XCTAssertNil(input.failure)
            XCTAssertEqual(board.changeCount, count)
        }
    }

    func testHistoryCommandsLoseAuthorityWithRowEventAndPresentation() async throws {
        try await withWorkspace { w, board in
            let count = board.changeCount
            let input = w.input
            let a = UsageEvent(action: .copy, app: "甲")
            let entry = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "正文"), event: a)
            let b = UsageEvent(action: .copy, app: "乙")
            try w.store.appendUsage(id: entry.id, event: b)
            let other = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "其他"))
            var actions = [String]()
            input.onAction = { _, source in actions.append(source.app ?? "") }
            input.prepareHistory(entry.id)
            let old = input.historyCommand(.pin, for: try XCTUnwrap(input.active))
            input.eventIDs[entry.id] = a.id
            old()
            let first = input.historyCommand(.chooseAI, for: try XCTUnwrap(input.active))
            input.pick(other, modifiers: [])
            first()
            input.close()
            input.prepareHistory(entry.id, copyEventID: a.id)
            first()
            XCTAssertTrue(actions.isEmpty)
            input.historyCommand(.chooseAI, for: try XCTUnwrap(input.active))()
            XCTAssertEqual(actions, ["甲"])
            input.prepareHistory(entry.id)
            let deleted = input.historyCommand(.pin, for: try XCTUnwrap(input.active))
            try w.store.delete(id: entry.id)
            deleted()
            XCTAssertNil(input.active)
            XCTAssertEqual(actions, ["甲"])
            XCTAssertEqual(board.changeCount, count)
        }
    }
}

@MainActor private final class QueueReceiver: PasteDestination {
    let board: NSPasteboard
    let name: String? = "离屏测试文稿"
    let bundle: String? = "org.example.andthen.clipboard-test"
    let documentURL: String? = nil
    var isCurrent = true
    var received = [String]()
    var rejectAfterWrite = false
    init(_ board: NSPasteboard) { self.board = board }
    func validate() throws {
        guard isCurrent else { throw InputFailure.noTarget }
    }
    func send(_ key: Int) throws {
        XCTAssertEqual(key, kVK_ANSI_V)
        if rejectAfterWrite { throw InputFailure.noTarget }
        received.append(try XCTUnwrap(board.string(forType: .string)))
    }
}

extension WorkspaceTests {
    func testBatchDeliversReorderedCopiesOnceAndSkipsOnlyDeletedIdentity() async throws {
        try await withWorkspace { w, board in
            w.clipboard.allowed = { _ in true }
            let rows = try ["甲", "乙", "丙"].map { try w.store.addClipboard(LibraryItem(kind: .clipboard, text: $0)) }
            let input = w.input
            input.prepareHistory(rows[0].id)
            input.plans = rows.map(input.plan)
            XCTAssertTrue(input.movePlan(rows[2].id, to: rows[0].id))
            var batch = PasteSequence(entries: try XCTUnwrap(input.plans))
            let receiver = QueueReceiver(board)
            let entries = batch.entries
            let first = entries[0], second = entries[1], third = entries[2]
            try batch.deliver(first, using: w.clipboard, to: receiver)
            input.close()
            _ = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "丁"))
            XCTAssertThrowsError(try batch.deliver(first, using: w.clipboard, to: receiver))
            XCTAssertEqual(receiver.received, ["丙"])
            let count = board.changeCount
            try batch.skipMissing(second, in: w.store)
            XCTAssertEqual(batch.current, second)
            try w.store.delete(id: second.id)
            let replacement = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "甲"))
            XCTAssertNil(try second.caption(in: w.store))
            XCTAssertThrowsError(try batch.deliver(second, using: w.clipboard, to: receiver))
            XCTAssertEqual(batch.current, second)
            try batch.skipMissing(second, in: w.store)
            XCTAssertEqual(batch.current, third)
            XCTAssertEqual(board.changeCount, count)
            XCTAssertEqual(receiver.received, ["丙"])
            try batch.deliver(third, using: w.clipboard, to: receiver)
            XCTAssertNil(batch.current)
            XCTAssertEqual(receiver.received, ["丙", "乙"])
            for id in [first.id, third.id] {
                XCTAssertEqual(try w.store.usageMetadata(id: id).map(\.action), [.paste, .copy])
            }
            XCTAssertEqual(try w.store.usageMetadata(id: replacement.id).map(\.action), [.copy])
        }
    }

    func testBatchReadErrorIsRetryableAndCannotEraseAQueueEntry() async throws {
        try await withWorkspace { w, board in
            let row = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "保留这一项"))
            let plan = PastePlan(row)
            var batch = PasteSequence(entries: [plan])
            let receiver = QueueReceiver(board)
            let count = board.changeCount
            // A temporary shadow table makes the metadata query fail without
            // deleting or modifying a single catalog row.
            try w.store.db.run("CREATE TEMP TABLE events(unavailable INTEGER)")
            XCTAssertThrowsError(try plan.caption(in: w.store))
            XCTAssertThrowsError(try batch.skipMissing(plan, in: w.store))
            XCTAssertThrowsError(try batch.deliver(plan, using: w.clipboard, to: receiver))
            XCTAssertEqual(batch.current, plan)
            XCTAssertEqual(board.changeCount, count)
            try w.store.db.run("DROP TABLE temp.events")
            XCTAssertEqual(try plan.caption(in: w.store), row.text)
            try batch.deliver(plan, using: w.clipboard, to: receiver)
            XCTAssertEqual(receiver.received, [row.text])
            XCTAssertNil(batch.current)
        }
    }

    func testBatchRetriesSameCopyAcrossFocusLossAndRecordsOnlyCompletedSteps() async throws {
        try await withWorkspace { w, board in
            w.clipboard.allowed = { _ in true }
            let html = Data("<strong>乙</strong>".utf8)
            let styled = PasteContent(text: "乙", formats: [NSPasteboard.PasteboardType.html.rawValue: html])
            let old = UsageEvent(action: .copy, format: styled.format, payload: styled.serialized)
            let first = PastePlan(try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "甲")))
            let row = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "乙"), event: old)
            let second = PastePlan(row)
            let final = PastePlan(try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "丙")))
            let receiver = QueueReceiver(board)
            var batch = PasteSequence(entries: [first, second, final])
            try batch.deliver(first, using: w.clipboard, to: receiver)
            let count = board.changeCount
            _ = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "乙"))
            receiver.isCurrent = false
            XCTAssertThrowsError(try batch.deliver(second, using: w.clipboard, to: receiver))
            XCTAssertEqual(board.changeCount, count)
            XCTAssertEqual(batch.current, second)
            receiver.isCurrent = true
            receiver.rejectAfterWrite = true
            XCTAssertThrowsError(try batch.deliver(second, using: w.clipboard, to: receiver)) { error in
                guard case InputFailure.copiedOnly = error else { return XCTFail(error.localizedDescription) }
            }
            XCTAssertEqual(batch.current, second)
            XCTAssertEqual(board.data(forType: .html), html)
            XCTAssertEqual(receiver.received, ["甲"])
            receiver.rejectAfterWrite = false
            try batch.deliver(second, using: w.clipboard, to: receiver)
            XCTAssertEqual(receiver.received, ["甲", "乙"])
            XCTAssertEqual(board.data(forType: .html), html)
            XCTAssertEqual(batch.current, final)
            XCTAssertEqual(try w.store.usageMetadata(id: second.id).map(\.action), [.paste, .copy, .copy, .copy])
            XCTAssertThrowsError(try batch.deliver(final, using: w.clipboard, to: receiver) { throw CancellationError() })
            XCTAssertEqual(try w.store.usageMetadata(id: final.id).map(\.action), [.copy])
            XCTAssertEqual(receiver.received, ["甲", "乙"])
        }
    }
}

extension WorkspaceTests {
    func testClipboardRowsKeepIndentationWhileQuickMenuStaysOnOneLine() {
        let example = "    let x = 42\n    return x"
        let entry = LibraryItem(kind: .clipboard, text: "\r\n\n" + example)
        XCTAssertEqual(entry.historyExcerpt, example)
        XCTAssertTrue(entry.isCodeExcerpt)
        XCTAssertEqual(entry.inputSummary, "let x = 42 return x")
        let prose = LibraryItem(kind: .clipboard, text: "\n\t海岸线\n\t灯塔")
        XCTAssertEqual(prose.historyExcerpt, "\t海岸线\n\t灯塔")
        XCTAssertFalse(prose.isCodeExcerpt)
        let empty = LibraryItem(kind: .clipboard, text: "\r\n\t ")
        XCTAssertEqual(empty.historyExcerpt, "空白文本")
    }
}
