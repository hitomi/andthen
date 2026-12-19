import AppKit
import Combine
import SwiftUI
import XCTest

@testable import AndThen

extension WorkspaceTests {
    func testSelectionBarDismissalPublishesOnlyTransientState() async throws {
        try await withWorkspace { w, _ in
            let input = w.input
            for mode in [InputCoordinator.Mode.selection, .special] {
                let source = ContentSource(value: PasteContent(text: "海浪"), origin: "划词", anchor: .zero)
                input.mode = mode
                input.current = source
                var changes = 0
                let token = input.objectWillChange.sink { changes += 1 }
                input.dismissBubble(source)
                token.cancel()
                XCTAssertEqual(input.mode, .none)
                XCTAssertNil(input.current)
                XCTAssertLessThanOrEqual(changes, 3, "收起气泡只影响模式、选文与目标，不刷新历史数据")
            }
        }
    }

    func testSelectionRecommendationsUseActualSourceType() async throws {
        try await withWorkspace { w, board in
            let input = w.input
            let before = board.changeCount
            input.mode = .special
            input.current = ContentSource(value: PasteContent(text: "First light"), origin: "专用复制")
            @MainActor func choices() throws -> FollowUpList {
                input.followUps.applicable(to: try XCTUnwrap(input.current).value)
            }
            XCTAssertEqual(try choices().toolbar.map(\.name), ["翻译", "提炼要点", "Base64 编码", "Base64 解码"])
            input.current = ContentSource(value: PasteContent(image: try QRArtwork(text: "海浪", side: 256).png), origin: "专用复制")
            XCTAssertTrue(try choices().toolbar.isEmpty, "图片不应直接推荐仅接受文字的模板")
            input.current = ContentSource(value: PasteContent(text: "/folder/file", files: ["/folder/file"]), origin: "专用复制")
            XCTAssertTrue(try choices().toolbar.isEmpty, "文件不应自动推荐翻译")
            input.close()
            XCTAssertEqual(board.changeCount, before)
        }
    }

    func testSelectionBarAtNarrowDisplay() async throws {
        try await withWorkspace { w, board in
            let input = w.input
            let before = board.changeCount
            input.mode = .special
            let choices = ["翻译并解释技术含义和相关背景", "请提取会议下一步行动并总结"].map {
                FollowUpAction.ai(AITemplate(name: $0, body: "{{text}}"))
            }
            let source = ContentSource(value: PasteContent(text: "1700000000"), origin: "专用复制")
            let bar = SelectionBar(input: input, source: source, choices: choices, availableWidth: 308)
            let view = NSHostingView(rootView: bar)
            XCTAssertLessThanOrEqual(view.fittingSize.width, 308)
            XCTAssertEqual(board.changeCount, before)
        }
    }
}

@MainActor private final class SelectionDestination: PasteDestination {
    let name: String? = "浏览器"
    let bundle: String? = "test.browser"
    var selectedText: String? = "first light"
    var isCurrent = true
    var moveOnURLRead = false
    var duringURLRead: (() -> Void)?
    var documentURL: String? {
        duringURLRead?()
        if moveOnURLRead { isCurrent = false }
        return "https://example.invalid/page"
    }
    func validate() throws { XCTFail() }
    func send(_ key: Int) throws { XCTFail("读取选文不能模拟按键") }
}

extension WorkspaceTests {
    func testTemplateShortcutRejectsChangedTextInSameField() async throws {
        try await withWorkspace { w, board in
            let before = board.changeCount
            let target = SelectionDestination()
            for replacement in ["other", "e\u{301}", nil] {
                target.selectedText = "é"
                target.duringURLRead = { [weak target] in target?.selectedText = replacement }
                let input = try w.runner.aiMaterial(w.input.shortcutSource(from: target))
                XCTAssertNil(input.text)
                XCTAssertNil(input.app)
                XCTAssertNil(input.url)
            }
            XCTAssertEqual(board.changeCount, before)
            XCTAssertTrue(try w.store.items().isEmpty)
        }
    }

    func testSelectionBarShortcutHandoffAndKeyboardReselection() async throws {
        try await withWorkspace { w, board in
            board.setString("不应发送", forType: .string)
            let before = board.changeCount
            let target = SelectionDestination()
            w.input.mode = .selection
            w.input.current = ContentSource(value: PasteContent(text: "上一次"), origin: "划词", anchor: .zero)
            let material = try w.runner.aiMaterial(w.input.shortcutSource(from: target))
            XCTAssertEqual(material.text, "first light")
            XCTAssertEqual(material.app, "浏览器")
            XCTAssertEqual(material.url, "https://example.invalid/page")
            XCTAssertEqual(w.input.mode, .none)
            XCTAssertNil(w.input.current)
            let template = try XCTUnwrap(w.ai.textActions(material).first)
            let session = w.ai.makeSession(material, templateID: template.id)
            let panel = w.ai.makeTextPanel(for: session, near: .zero)
            defer { panel.close() }
            XCTAssertFalse(panel.isVisible)
            XCTAssertNotNil(panel.onDismiss)
            let willShow = try XCTUnwrap(w.input.onWillShowBubble)
            willShow()
            XCTAssertNil(panel.onDismiss)
            XCTAssertNil(panel.contentView)
            target.moveOnURLRead = true
            let stale = try w.runner.aiMaterial(w.input.shortcutSource(from: target))
            XCTAssertNil(stale.text)
            XCTAssertNil(stale.url)
            XCTAssertNil(stale.app)
            XCTAssertFalse(template.canRunInTip(stale))
            target.isCurrent = true
            target.moveOnURLRead = false
            target.selectedText = nil
            XCTAssertNil(try w.runner.aiMaterial(w.input.shortcutSource(from: target)).text)
            XCTAssertNil(try w.runner.aiMaterial(w.input.shortcutSource(from: nil)).text)
            XCTAssertEqual(board.changeCount, before)
            XCTAssertTrue(try w.store.items().isEmpty)
        }
    }

    func testSelectionBarOldLinksAndDismissalsCannotActOnReplacement() async throws {
        try await withWorkspace { w, board in
            let input = w.input
            let before = board.changeCount
            let link = "https://example.invalid/page#first"
            let old = ContentSource(value: PasteContent(text: link), origin: "划词", anchor: .zero)
            let current = ContentSource(value: old.value, origin: "专用复制", anchor: .zero)
            input.current = current
            input.mode = .special
            input.onAction = { _, _ in XCTFail("过期工具栏不得打开应用、改写剪贴板或调用模板") }
            let destination = try XCTUnwrap(ContentSuggestion.detect(link)?.destination)
            input.dispatch(.open(destination), old)
            input.dispatch(.chooseAI, old)
            input.dispatch(.copyText(link), old)
            input.dismissBubble(old, exclude: true)
            input.dismissBubble(old)
            XCTAssertEqual(input.current?.id, current.id)
            XCTAssertEqual(input.mode, .special)
            XCTAssertTrue(input.prefs.ignoredSelections.isEmpty)
            input.dismissBubble(current)
            XCTAssertEqual(input.mode, .none)
            XCTAssertNil(input.current)
            XCTAssertEqual(board.changeCount, before)
            XCTAssertNil(ContentSuggestion.detect("example@sample.invalid\n")?.destination)
            XCTAssertNil(ContentSuggestion.detect("file:///tmp")?.destination)
        }
    }

    func testHistorySavesTextAsIndependentNoteWithoutWritingClipboard() async throws {
        try await withWorkspace { workspace, board in
            let before = board.changeCount
            let text = "# 海边\n- [ ] 等日落"
            let row = try workspace.store.addClipboard(LibraryItem(kind: .clipboard, text: text))
            let input = workspace.input
            input.prepareHistory(row.id)
            let save = input.historyCommand(.note, for: try XCTUnwrap(input.active))
            save()
            save()
            XCTAssertEqual(try workspace.store.items(kind: .note).map(\.text), [text])
            XCTAssertEqual(try workspace.store.item(id: row.id)?.text, text)
            XCTAssertEqual(board.changeCount, before)
        }
    }

    func testSelectionBarReceiptsAreSingleLineAndNeverReadFiles() async throws {
        XCTAssertEqual(SelectionBar.summary(PasteContent(text: "  First\nlight\t海边  ")), "First light 海边")
        XCTAssertEqual(SelectionBar.summary(PasteContent(text: String(repeating: "海", count: 4000))).count, 80)
        XCTAssertEqual(SelectionBar.summary(PasteContent(files: ["/none/海浪.png", "/none/日落.jpg"])), "海浪.png 等 2 项")
        try await withWorkspace { w, board in
            let before = board.changeCount
            let cases: [(String, PasteContent, CGFloat)] = [
                ("special-text", PasteContent(text: "First light over the South China Sea"), 640),
                ("special-compact", PasteContent(text: "https://example.invalid/" + String(repeating: "a", count: 200)), 308),
                ("special-time", PasteContent(text: "1700000000"), 640),
                ("special-image-initial", PasteContent(image: try QRArtwork(text: "测试", side: 256).png), 640),
                ("special-files", PasteContent(text: "/none/海岸旅行.pdf", files: ["/none/海岸旅行.pdf"]), 308),
                ("special-video", PasteContent(text: "/none/海岸旅行.mov", files: ["/none/海岸旅行.mov"]), 308)
            ]
            for (name, payload, width) in cases {
                let input = w.input
                input.mode = .special
                let source = ContentSource(value: payload, origin: "专用复制", anchor: .zero)
                input.current = source
                let panel = ToolPanel()
                defer { panel.contentView = nil; panel.close() }
                let choices = input.followUps.toolbar
                let bar = SelectionBar(input: input, source: source, choices: choices, availableWidth: width)
                if !payload.files.isEmpty { XCTAssertTrue(bar.choices.all.isEmpty) }
                let view = NSHostingView(rootView: bar)
                panel.contentView = view
                panel.setContentSize(view.fittingSize)
                view.layoutSubtreeIfNeeded()
                XCTAssertLessThanOrEqual(view.bounds.width, width)
                XCTAssertEqual(view.bounds.height, 40, accuracy: 1)
                XCTAssertFalse(panel.isVisible)
                XCTAssertFalse(panel.canBecomeKey)
                try saveSnapshot(view, name: name)
            }
            XCTAssertEqual(board.changeCount, before)
            XCTAssertTrue(try w.store.items().isEmpty)
        }
    }
}
