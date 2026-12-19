import Carbon.HIToolbox
import SwiftUI
import XCTest

@testable import AndThen
@testable import struct AndThen.LibraryItem

extension WorkspaceTests {
    func testHandoffCancelQueueKeepsUnfocusedRichCopyWhenRecopied() async throws {
        try await withWorkspace { w, board in
            let before = board.changeCount
            let input = w.input
            let rich = PasteContent(text: "航线", formats: ["public.html": Data("<b>航线</b>".utf8)])
            let copy = UsageEvent(action: .copy, app: "浏览器", url: "https://example.org/sea",
                                  format: rich.format, payload: rich.serialized)
            let first = try w.store.addClipboard(.init(kind: .clipboard, text: rich.text), event: copy)
            let second = try w.store.addClipboard(.init(kind: .clipboard, text: "码头"))
            input.prepareHistory(first.id)
            input.plans = []
            input.pick(first, modifiers: [])
            input.pick(second, modifiers: [])
            let choice = try XCTUnwrap(input.plans?.first)
            XCTAssertEqual(choice.eventID, copy.id)
            _ = try w.store.addClipboard(.init(kind: .clipboard, text: rich.text),
                                         event: .init(action: .copy, app: "文本编辑"))
            input.reload()
            XCTAssertEqual(input.active?.id, second.id)
            let summary = try XCTUnwrap(input.visible.first { $0.id == first.id })
            XCTAssertEqual(input.event(summary)?.id, copy.id)
            XCTAssertNil(input.event(summary)?.payload)
            let escape = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [],
                timestamp: 0, windowNumber: 0, context: nil, characters: "", charactersIgnoringModifiers: "",
                isARepeat: false, keyCode: UInt16(kVK_Escape)))
            XCTAssertTrue(input.handle(escape, marked: false))
            XCTAssertNil(input.plans)
            input.pick(try XCTUnwrap(input.visible.first { $0.id == first.id }), modifiers: [])
            let active = try XCTUnwrap(input.active)
            XCTAssertEqual(input.event(active)?.id, copy.id)
            XCTAssertEqual(input.plan(active), choice)
            XCTAssertEqual(try input.content(input.plan(active)).1.formats, rich.formats)
            var captured: AIInput?
            input.onAction = { _, source in captured = try? w.runner.aiMaterial(source) }
            input.historyCommand(.chooseAI, for: active)()
            XCTAssertEqual(captured?.app, copy.app)
            XCTAssertEqual(captured?.url, copy.url)
            XCTAssertEqual(captured?.text, rich.text)
            XCTAssertEqual(board.changeCount, before)
            XCTAssertEqual(try w.store.item(id: first.id)?.events.count, 2)
        }
    }

    func testHandoffRejectsClearedOrByteChangedOCRAndAllowsFreshImage() async throws {
        try await withWorkspace { w, _ in
            let item = try w.store.saveWithImages(.init(kind: .clipboard, ocr: "e\u{301}"),
                                                  image: QRArtwork(text: "海岸", side: 256).png)
            let source = ContentSource(value: PasteContent(), item: item, origin: "剪贴板")
            let material = try w.runner.aiMaterial(source)
            let ocr = AITemplate(name: "整理", body: "{{ocr}}")
            let image = AITemplate(name: "看图", body: "{{image}}")
            XCTAssertNoThrow(try material.verifySource(in: w.store, template: ocr))
            for replacement in ["é", nil] {
                XCTAssertTrue(try w.store.updateOCR(id: item.id, version: item.version, text: replacement))
                XCTAssertThrowsError(try material.verifySource(in: w.store, template: ocr))
                XCTAssertNoThrow(try material.verifySource(in: w.store, template: image))
            }
        }
    }

    func testHandoffRejectsChangedSingleImageMarkupWithoutReadingPixels() async throws {
        try await withWorkspace { w, _ in
            var item = try w.store.saveWithImages(.init(kind: .clipboard, ocr: "示例"),
                                                  image: QRArtwork(text: "海岸", side: 256).png)
            let source = ContentSource(value: PasteContent(), item: item, origin: "剪贴板")
            let material = try w.runner.aiMaterial(source)
            let volume = try XCTUnwrap(w.store.sealVolume())
            let offline = w.store.root.appendingPathComponent("offline")
            try FileManager.default.moveItem(at: volume.file, to: offline)
            let ocr = AITemplate(body: "{{ocr}}")
            XCTAssertNoThrow(try material.verifySource(in: w.store, template: ocr))
            item.markup = try CaptureMarkup(marks: [
                CaptureMark(tool: .mask, start: CGPoint(x: 6, y: 8), end: CGPoint(x: 34, y: 64))
            ]).encoded()
            _ = try w.store.save(item)
            XCTAssertThrowsError(try material.verifySource(in: w.store, template: ocr))
            XCTAssertThrowsError(try material.verifySource(in: w.store, template: .init(body: "{{image}}")))
            XCTAssertThrowsError(try w.runner.aiMaterial(source))
        }
    }

    func testHandoffQueueCommandsAndDragsCannotCrossReorderCancelOrRestart() async throws {
        try await withWorkspace { w, board in
            let before = board.changeCount
            let input = w.input
            let rows = try ["港口", "灯塔", "栈桥"].map {
                try w.store.addClipboard(.init(kind: .clipboard, text: $0))
            }
            input.prepareHistory(rows[0].id)
            let plans = rows.map(input.plan)
            input.plans = plans
            var calls = 0
            let stale = input.queueAction { _ in calls += 1 }
            let drag = input.dragValue(plans[0])
            XCTAssertFalse(input.dropPlan([plans[0].id.uuidString], onto: plans[1]))
            XCTAssertFalse(input.dropPlan([drag, drag], onto: plans[1]))
            XCTAssertTrue(input.dropPlan([drag], onto: plans[1]))
            stale()
            XCTAssertEqual(input.plans?.map(\.id), [rows[1].id, rows[0].id, rows[2].id])
            input.plans = nil
            input.plans = plans
            stale()
            XCTAssertFalse(input.dropPlan([drag], onto: plans[1]))
            let cancelled = input.queueAction { _ in calls += 1 }
            let oldDrag = input.dragValue(plans[1])
            input.close()
            input.prepareHistory(rows[0].id)
            input.plans = plans
            cancelled()
            XCTAssertFalse(input.dropPlan([oldDrag], onto: plans[2]))
            XCTAssertEqual(calls, 0)
            input.queueAction { _ in calls += 1 }()
            XCTAssertEqual(calls, 1)
            XCTAssertEqual(board.changeCount, before)
        }
    }

    func testHandoffQueuePreviewAndOldFormatSelectionStayOnTheirEvent() async throws {
        try await withWorkspace { w, board in
            let before = board.changeCount
            let input = w.input
            let labels = ["出发时间 08:15", "青岛 → 大连", "乘船凭证"]
            let rows = try labels.map { text in
                let copy = PasteContent(text: text, formats: ["public.html": Data("<b>\(text)</b>".utf8)])
                return try w.store.addClipboard(.init(kind: .clipboard, text: text),
                    event: .init(action: .copy, app: "浏览器", format: copy.format, payload: copy.serialized))
            }
            input.prepareHistory(rows[0].id)
            input.plans = []
            for row in rows { input.pick(row, modifiers: []) }
            let plans = try XCTUnwrap(input.plans)
            let oldBinding = input.formatBinding(for: rows[2])
            XCTAssertTrue(plans.allSatisfy(\.hasOriginalFormat))
            input.previewPlan(plans[1])
            oldBinding.wrappedValue = true
            XCTAssertEqual(input.selected, rows[1].id)
            XCTAssertEqual(input.plans, plans)
            let binding = input.formatBinding(for: try XCTUnwrap(input.active))
            binding.wrappedValue = true
            XCTAssertEqual(input.plans?.map(\.plain), [false, true, false])
            XCTAssertEqual(input.plans?.map(\.id), rows.map(\.id))
            let panel = ToolPanel()
            let host = NSHostingView(rootView: HistoryView(input: input))
            panel.contentView = host
            defer { panel.contentView = nil; panel.close() }
            for width in [490, 805] {
                panel.setContentSize(CGSize(width: width, height: width == 490 ? 365 : 555))
                try await Task.sleep(for: .milliseconds(155))
                host.layoutSubtreeIfNeeded()
                XCTAssertFalse(panel.isVisible)
                XCTAssertEqual(host.frame.width, CGFloat(width), accuracy: 1)
                try saveSnapshot(host, name: "queue-review-\(width)")
            }
            let fresh = UsageEvent(action: .copy, app: "文本编辑")
            _ = try w.store.addClipboard(.init(kind: .clipboard, text: labels[1]), event: fresh)
            input.reload()
            input.eventIDs[rows[1].id] = fresh.id
            input.plainIDs.remove(rows[1].id)
            input.updatePlan(try XCTUnwrap(input.active))
            binding.wrappedValue = true
            XCTAssertEqual(input.plans?[1].eventID, fresh.id)
            XCTAssertEqual(input.plans?.map(\.hasOriginalFormat), [true, false, true])
            XCTAssertFalse(input.plainIDs.contains(rows[1].id))
            input.close()
            input.prepareHistory(rows[1].id, copyEventID: plans[1].eventID)
            binding.wrappedValue = true
            XCTAssertTrue(input.plainIDs.isEmpty)
            XCTAssertEqual(board.changeCount, before)
        }
    }

    func testHandoffTemporaryRecognitionCanPrecedeLibraryResult() async throws {
        try await withWorkspace { w, _ in
            let row = try w.store.saveWithImages(.init(kind: .clipboard),
                image: QRArtwork(text: "行程", side: 256).png)
            var input = try w.runner.aiMaterial(.init(value: PasteContent(), item: row, origin: "专用复制"))
            input.ocr = "当日有效"
            input.temporaryOCR = true
            let template = AITemplate(body: "{{ocr}}")
            XCTAssertNoThrow(try input.verifySource(in: w.store, template: template))
            XCTAssertTrue(try w.store.updateOCR(id: row.id, version: row.version, text: input.ocr))
            XCTAssertNoThrow(try input.verifySource(in: w.store, template: template))
            XCTAssertTrue(try w.store.updateOCR(id: row.id, version: row.version, text: "一周有效"))
            XCTAssertThrowsError(try input.verifySource(in: w.store, template: template))
        }
    }
}
