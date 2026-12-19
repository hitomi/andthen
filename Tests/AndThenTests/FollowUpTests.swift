import AppKit
import SwiftUI
import XCTest

@testable import AndThen

extension WorkspaceTests {
    func testFollowUpToolbarSharesOrderingAndRemembersEmptyLayout() async throws {
        try await withWorkspace { w, board in
            let before = board.changeCount
            let catalog = w.followUps
            let original = catalog.list.toolbar
            XCTAssertEqual(original.map(\.name), ["翻译", "提炼要点", "Base64 编码", "Base64 解码"])
            let encode = try XCTUnwrap(original.first { $0.name == "Base64 编码" })
            let trim = try XCTUnwrap(catalog.list.other.first { $0.name == "去除首尾空白" })
            catalog.move(encode, by: -1)
            catalog.setPinned(trim, true)
            catalog.setPinned(original[0], false)
            XCTAssertEqual(w.input.followUps.toolbar.map(\.name), ["Base64 编码", "提炼要点", "Base64 解码", "去除首尾空白"])
            @MainActor func restored() -> FollowUpList {
                let scripts = ScriptController(store: w.store)
                return FollowUpCatalog(store: w.store, ai: w.ai, scripts: scripts).list
            }
            XCTAssertEqual(restored().toolbar, catalog.list.toolbar)
            for item in catalog.list.toolbar { catalog.setPinned(item, false) }
            XCTAssertTrue(restored().toolbar.isEmpty)
            XCTAssertEqual(restored().all.count, w.ai.templates.count + w.scripts.scripts.count)
            XCTAssertEqual(before, board.changeCount)
        }
    }

    func testFollowUpImportsPreviousPinsOnceAndProtectsUnreadablePreferences() async throws {
        try await withWorkspace { w, _ in
            var scripts = w.scripts.scripts
            let first = try XCTUnwrap(scripts.first)
            scripts[0].name = "编码文字"
            try w.scripts.commit(scripts)
            let catalog = FollowUpCatalog(store: w.store, ai: w.ai, scripts: w.scripts)
            XCTAssertTrue(catalog.list.toolbar.contains(.script(scripts[0])))
            XCTAssertFalse(catalog.list.toolbar.contains(.script(first)))
            let damaged = Data("invalid".utf8)
            try w.store.setValue(damaged, namespace: "followUps", key: "toolbar")
            let fallback = FollowUpCatalog(store: w.store, ai: w.ai, scripts: w.scripts)
            XCTAssertNotNil(fallback.issue)
            fallback.setPinned(.script(scripts[0]), true)
            XCTAssertEqual(try w.store.value(namespace: "followUps", key: "toolbar"), damaged)
        }
    }

    func testFollowUpIdentitySurvivesRenameAndSeparatesSameNamedActions() async throws {
        try await withWorkspace { w, _ in
            let ai = try XCTUnwrap(w.ai.templates.first)
            var script = UserScript(id: ai.id, name: ai.name)
            try w.scripts.commit([script])
            let action = FollowUpAction.script(script)
            let template = FollowUpAction.ai(ai)
            XCTAssertNotEqual(action.id, template.id)
            XCTAssertNotEqual(action.symbol, template.symbol)
            XCTAssertTrue(GlobalAction.recognizes(action.id))
            XCTAssertTrue(GlobalAction.recognizes(template.id))
            XCTAssertFalse(GlobalAction.recognizes("script." + action.id))
            w.followUps.setPinned(action, true)
            XCTAssertTrue(w.input.followUps.toolbar.contains(action))
            script.name = "本地处理"
            try w.scripts.commit([script])
            XCTAssertTrue(w.input.followUps.toolbar.contains(.script(script)))
            XCTAssertFalse(w.input.followUps.all.contains(action))
            script.enabled = false
            try w.scripts.commit([script])
            let visible = w.input.followUps.applicable(to: PasteContent(text: "一段原文")).all
            XCTAssertFalse(visible.contains(.script(script)))
            XCTAssertTrue(visible.contains(template))
            try w.scripts.commit([])
            XCTAssertFalse(w.input.followUps.all.contains { $0.id == action.id })
            XCTAssertTrue(w.input.followUps.toolbar.contains(template))
        }
    }

    func testFollowUpSuggestionsPromoteOnceAndRespectContentType() async throws {
        try await withWorkspace { w, _ in
            let list = w.input.followUps
            for (text, names) in [("SGVsbG8=", ["Base64 解码"]), ("[1]", ["整理 JSON", "压缩 JSON"])] {
                let result = list.applicable(to: PasteContent(text: text), suggestion: ContentSuggestion.detect(text))
                XCTAssertEqual(result.toolbar.prefix(names.count).map(\.name), names)
                XCTAssertEqual(Set(result.all.map(\.id)).count, result.all.count)
                XCTAssertEqual(result.all, result.all.filter(\.enabled))
            }
            let image = list.applicable(to: PasteContent(image: Data([1])), suggestion: .script(UserScript.decodeBase64.id))
            XCTAssertTrue(image.all.contains(where: { $0.name == "解释报错" }))
            XCTAssertTrue(image.all.allSatisfy { if case .ai = $0 { return true }; return false })
            XCTAssertTrue(list.applicable(to: PasteContent(text: "path", files: ["path"])).all.isEmpty)
        }
    }

    func testFollowUpScanAndMergeKeepInputUntilAnExplicitChoice() async throws {
        try await withWorkspace { w, board in
            let count = board.changeCount
            let doc = try QRArtwork(text: "Hello", side: 256).document
            w.scan(doc, codes: [CaptureQR(payload: "Hello", bounds: .zero)], present: false)
            defer { w.scanHost.close() }
            let scan = try XCTUnwrap(w.scanHost.window)
            XCTAssertFalse(scan.isVisible)
            let controller = try XCTUnwrap(scan.contentViewController as? NSHostingController<ScanCodeView>)
            XCTAssertTrue(controller.rootView.input === w.input)
            scan.setContentSize(CGSize(width: 425, height: 380))
            let items = [LibraryItem(kind: .note, text: "First"), LibraryItem(kind: .note, text: "Second")]
            let source = ContentSource(value: PasteContent(text: "First\nSecond"), origin: "合并文本",
                                       sourceApps: ["A", "B"])
            XCTAssertEqual(try w.runner.aiMaterial(source).sourceApps, ["A", "B"])
            let host = NSHostingView(rootView: LibraryBatch(workspace: w, items: items, mode: .merge))
            let panel = ToolPanel()
            panel.contentView = host
            defer { panel.contentView = nil; panel.close() }
            panel.setContentSize(host.fittingSize)
            try await Task.sleep(for: .milliseconds(140))
            host.layoutSubtreeIfNeeded()
            controller.view.layoutSubtreeIfNeeded()
            XCTAssertLessThanOrEqual(controller.view.bounds.width, 426)
            XCTAssertLessThanOrEqual(host.fittingSize.width, 558)
            try saveSnapshot(host, name: "follow-ups-merge")
            try saveSnapshot(controller.view, name: "follow-ups-scan")
            XCTAssertNil(w.scripts.tip)
            XCTAssertEqual(board.changeCount, count)
            XCTAssertTrue(try w.store.items().isEmpty)
        }
    }

    func testFollowUpNavigationAndToolbarLayout() async throws {
        try await withWorkspace { w, _ in
            XCTAssertEqual(Array(LibrarySection.allCases.suffix(2)), [.followUps, .storage])
            w.library.navigate(.followUps)
            XCTAssertEqual(w.library.section, .followUps)
            XCTAssertFalse(w.library.loading)
            XCTAssertTrue(w.library.page.items.isEmpty)
            let view = FollowUpLibrary(editor: w.followUpEditor, keys: w.keys)
            let host = NSHostingView(rootView: view.frame(width: 540, height: 480))
            let panel = ToolPanel()
            panel.contentView = host
            defer { panel.contentView = nil; panel.close() }
            panel.setContentSize(host.fittingSize)
            host.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(70))
            host.layoutSubtreeIfNeeded()
            XCTAssertEqual(host.fittingSize.width, 540, accuracy: 1)
            XCTAssertFalse(panel.isVisible)
            try saveSnapshot(host, name: "follow-ups")
            let strip = FollowUpStrip(input: w.input, text: "hello") { _ in {} }
            let narrow = NSHostingView(rootView: InputRowSize(width: 160) { strip }).fittingSize
            let wide = NSHostingView(rootView: InputRowSize(width: 540) { strip }).fittingSize
            XCTAssertLessThanOrEqual(narrow.width, 160)
            XCTAssertGreaterThan(wide.width, narrow.width)
            XCTAssertLessThanOrEqual(wide.height, 44)
            let source = ContentSource(value: PasteContent(text: String(repeating: "原文", count: 20)), origin: "专用复制")
            for mode in [InputCoordinator.Mode.selection, .special] {
                w.input.mode = mode
                @MainActor func width(_ count: Int) -> CGFloat {
                    let items = Array(w.input.followUps.toolbar.prefix(count))
                    let bar = SelectionBar(input: w.input, source: source, choices: items, availableWidth: 640)
                    return NSHostingView(rootView: bar).fittingSize.width
                }
                XCTAssertGreaterThan(width(3), width(2), "默认工具栏同时显示 AI 和脚本")
                XCTAssertGreaterThan(width(4), width(3), "默认宽度可见两个 Base64 操作")
                XCTAssertLessThanOrEqual(width(4), 640)
            }
        }
    }
}
