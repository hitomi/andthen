import AppKit
import SwiftUI
import XCTest

@testable import AndThen

extension WorkspaceTests {
    private func renderQuick(_ input: InputCoordinator, name: String, width: CGFloat = 320, dark: Bool = false) async throws {
        let panel = ToolPanel()
        let host = NSHostingView(rootView: QuickMenu(input: input, cycle: nil))
        panel.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        panel.contentView = host
        defer { panel.contentView = nil; panel.close() }
        let size = CGSize(width: width, height: QuickMenu.size(count: input.visible.count).height)
        panel.setContentSize(size)
        try await Task.sleep(for: .milliseconds(120))
        host.layoutSubtreeIfNeeded()
        XCTAssertFalse(panel.isVisible)
        XCTAssertEqual(host.frame.size, size)
        try saveSnapshot(host, name: name)
    }

    func testQuickSurfaceFailedRowBecomesRetryAndHistorySelection() async throws {
        try await withWorkspace { w, board in
            let input = w.input
            let count = board.changeCount
            let rich = UsageEvent(action: .copy, app: "邮件", format: "原格式", payload: Data([1, 2, 3]))
            let chosen = try w.store.addClipboard(.init(kind: .clipboard, text: "靠窗的座位"), event: rich)
            let other = try w.store.addClipboard(.init(kind: .clipboard, text: "窗边的光线"))
            try input.prepareMenu(cycle: nil)
            input.focusSearch()
            input.updateQuery(" 窗 ")
            XCTAssertEqual(input.active?.id, other.id)
            let row = try XCTUnwrap(input.visible.first(where: { $0.id == chosen.id }))
            // Exercise the real button callback without a desktop target.
            input.rowConfirmation(for: row)()
            XCTAssertEqual(input.active?.id, chosen.id)
            XCTAssertThrowsError(try input.content(input.plan(row))) { error in
                XCTAssertEqual(error.localizedDescription, InputFailure.originalFormat.localizedDescription)
                input.reportPasteFailure(error, for: input.plan(row))
            }
            let staleRetry = try XCTUnwrap(input.plainRetry)
            try await renderQuick(input, name: "quick-format")
            try await renderQuick(input, name: "quick-format-narrow", width: 224, dark: true)
            _ = try w.store.addClipboard(.init(kind: .clipboard, text: chosen.text),
                                         event: .init(action: .copy, app: "文本编辑"))
            input.prepareHistory(input.selected)
            XCTAssertNil(input.takePlainRetry(staleRetry))
            let preview = try XCTUnwrap(input.active)
            XCTAssertEqual(preview.id, chosen.id)
            XCTAssertEqual(input.event(preview)?.id, rich.id)
            XCTAssertEqual(input.query, " 窗 ")
            input.formatBinding(for: preview).wrappedValue = true
            XCTAssertNil(input.failure)
            XCTAssertEqual(try input.content(input.plan(preview)).1.text, chosen.text)
            XCTAssertEqual(board.changeCount, count)
        }
    }

    func testQuickSurfacePlainRetryRequiresSpecificFailedAttempt() async throws {
        try await withWorkspace { w, board in
            let input = w.input
            let before = board.changeCount
            try w.store.addClipboard(.init(kind: .clipboard, text: "清单"))
            let rich = UsageEvent(action: .copy, app: "邮件", format: "原格式", payload: Data([1, 2, 3]))
            let text = "  甲板\n乘船凭证  "
            try w.store.addClipboard(.init(kind: .clipboard, text: text), event: rich)
            try input.prepareMenu(cycle: nil)
            let expected = input.plan(try XCTUnwrap(input.active))
            input.reportPasteFailure(InputFailure.originalFormat, for: expected)
            let stale = try XCTUnwrap(input.plainRetry)
            input.step(1)
            XCTAssertNil(input.takePlainRetry(stale))
            input.step(-1)
            input.reportPasteFailure(InputFailure.originalFormat, for: expected)
            XCTAssertNil(input.takePlainRetry(stale))
            let retry = try XCTUnwrap(input.plainRetry)
            let plain = try XCTUnwrap(input.takePlainRetry(retry))
            XCTAssertTrue(plain.plain)
            XCTAssertEqual(plain.eventID, rich.id)
            XCTAssertNil(input.takePlainRetry(retry))
            let resolved = try input.content(plain).1
            XCTAssertEqual(resolved.text, text)
            XCTAssertTrue(resolved.formats.isEmpty)
            XCTAssertThrowsError(try input.content(expected))
            input.reportPasteFailure(InputFailure.unavailable, for: expected)
            XCTAssertNil(input.plainRetry)
            try await renderQuick(input, name: "quick-unavailable")
            XCTAssertEqual(board.changeCount, before)

            let receiver = TestDestination()
            var sends = 0
            receiver.sendKey = { _ in
                sends += 1
                XCTAssertEqual(board.string(forType: .string), text)
                XCTAssertNil(board.data(forType: .rtf))
                XCTAssertNil(board.data(forType: .html))
            }
            w.prefs.record = true
            var batch = PasteSequence(entries: [plain])
            try batch.deliver(plain, using: input.engine, to: receiver)
            XCTAssertThrowsError(try batch.deliver(plain, using: input.engine, to: receiver))
            XCTAssertEqual(sends, 1)
            let events = try XCTUnwrap(w.store.item(id: plain.id)?.events)
            XCTAssertEqual(events.filter { $0.action == .paste }.map(\.format), ["纯文本"])
            XCTAssertEqual(events.first { $0.id == rich.id }?.payload, rich.payload)
        }
    }

    func testQuickSurfaceSummariesStayShortAndKeepSelectionIntact() async throws {
        try await withWorkspace { w, board in
            let input = w.input
            let count = board.changeCount
            let files = ["/离线/海岸\n线 01.tif"] + (2...250).map { "/离线/风景-\($0).jpg" }
            let original = files.joined(separator: "\n")
            let group = try w.store.addClipboard(.init(kind: .clipboard, text: original, filePaths: files))
            for text in ["#FFFFFF", "let frame = view.bounds", "https://example.org/walk", "沿着山路到海边"] {
                try w.store.addClipboard(.init(kind: .clipboard, text: text))
            }
            try input.prepareMenu(cycle: nil)
            let row = try XCTUnwrap(input.visible.first(where: { $0.id == group.id }))
            XCTAssertEqual(row.inputSummary, "海岸 线 01.tif 等 250 项")
            XCTAssertEqual(SelectionBar.summary(.init(text: original, files: files)), row.inputSummary)
            XCTAssertEqual(try input.content(input.plan(row)).1.files, files)
            try await renderQuick(input, name: "quick-types")
            input.step(2)
            try await renderQuick(input, name: "quick-types-dark", dark: true)
            XCTAssertEqual(input.active?.text, "let frame = view.bounds")
            XCTAssertEqual(board.changeCount, count)
        }
    }
}
