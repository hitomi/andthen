import AppKit
import SwiftUI
import XCTest

@testable import AndThen

private struct EchoEditorRunner: ScriptExecuting {
    func execute(_ job: ScriptJob) async -> ScriptResult { ScriptResult(text: job.text) }
}

@MainActor final class ScriptEditorInteractionTests: XCTestCase {
    private func editor() throws -> ScriptEditor {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try FileManager.default.removeItem(at: root) }
        let controller = ScriptController(store: try LibraryStore(root: root), runner: EchoEditorRunner())
        let reject: (String) -> Void = { _ in XCTFail("浏览或编辑不能触发输出") }
        controller.onAI = reject
        controller.onNote = reject
        controller.onQR = reject
        controller.onCopy = reject
        controller.onPin = reject
        return controller.editor("青岛海岸", script: "Base64 编码")
    }

    private func withPanel(
        _ model: ScriptEditor, size: CGSize = CGSize(width: 535, height: 445),
        check: (NSView) async throws -> Void
    ) async throws {
        let panel = NSPanel(
            contentRect: CGRect(origin: .zero, size: size), styleMask: [.borderless],
            backing: .buffered, defer: false)
        defer {
            panel.contentView = nil
            panel.close()
        }
        let content = NSHostingView(rootView: ScriptEditorView(model: model, controller: model.controller))
        panel.contentView = content
        panel.setContentSize(size)
        try await settle(content)
        try await check(content)
        XCTAssertFalse(panel.isVisible || panel.isKeyWindow)
        XCTAssertEqual(content.bounds.size, size)
    }

    private func settle(_ root: NSView) async throws {
        for _ in 0..<4 {
            root.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(18))
        }
    }

    private func editors(_ root: NSView) -> [NSTextView] {
        if let editor = root as? NSTextView, editor.isEditable { return [editor] }
        return root.subviews.flatMap { editors($0) }
    }

    func testMarkedInputAndCodeInvalidateOutputBeforeCommit() async throws {
        let model = try editor()
        try await withPanel(model) { view in
            for code in [false, true] {
                let expected = code ? model.script.code : model.input
                let field = try XCTUnwrap(self.editors(view).first { $0.string == expected })
                model.output = "上次输出"
                field.setMarkedText(
                    "hai", selectedRange: NSRange(location: 3, length: 0),
                    replacementRange: NSRange(location: 0, length: 1))
                XCTAssertTrue(field.hasMarkedText())
                XCTAssertNil(model.output)
                model.send(to: model.controller.onCopy)
                model.run()
                XCTAssertFalse(model.running)
                field.insertText("海", replacementRange: field.markedRange())
                XCTAssertEqual(code ? model.script.code : model.input, "海" + expected.dropFirst())
                try await self.settle(view)
            }
        }
    }

    func testSwitchingScriptsDetachesOldCodeFieldAndDeletedMenuChoices() async throws {
        let model = try editor()
        let list = model.controller.scripts
        let next = list[1]
        try await withPanel(model) { view in
            let code = try XCTUnwrap(self.editors(view).first { $0.string == model.script.code })
            model.select(next)
            code.insertText("已过期", replacementRange: NSRange(location: 0, length: 1))
            XCTAssertEqual(model.script, next)
            try model.controller.commit([next])
            model.select(list[0])
            XCTAssertEqual(model.script.id, next.id)
            model.run()
            XCTAssertNotEqual(model.script.id, list[0].id)
            model.cancel()
        }
    }

    func testMinimumSizeLongPreviewAndRuntimeFailure() async throws {
        let model = try editor()
        model.script.name = "提取航程与出发港口"
        model.script.code = "const trip = JSON.parse(input)\nreturn trip.ports.join(' → ')"
        model.input = #"{"ports":["青岛", "烟台", "威海", "大连"]}"#
        model.output = "青岛 → 烟台 → 威海 → 大连"
        try await withPanel(model, size: CGSize(width: 720, height: 570)) { view in
            try saveSnapshot(view, name: "scripts-route")
        }
        model.useOutput()
        model.input = String(repeating: "海天一色，海岸远行。", count: 1400)
        model.output = String(repeating: "5rW35bK45peF6KGM", count: 3000)
        try await withPanel(model) { view in
            try saveSnapshot(view, name: "scripts-limits")
            model.output = nil
            model.error = "执行异常：" + String(repeating: "无法解析当前输入，第 2 行缺少右括号。", count: 20)
            view.appearance = NSAppearance(named: .darkAqua)
            try await self.settle(view)
            try saveSnapshot(view, name: "scripts-exception")
            let code = try XCTUnwrap(self.editors(view).first { $0.string == model.script.code })
            let scroll = try XCTUnwrap(code.enclosingScrollView)
            XCTAssertTrue(view.bounds.contains(view.convert(scroll.bounds, from: scroll)))
        }
    }

    func testDelayedResultMenusNeverDeliverANewerRunOrRestartAClosedEditor() async throws {
        let model = try editor()
        let next = model.controller.scripts[1]
        var sent = [String]()
        model.controller.onCopy = { sent.append($0) }
        func run() async throws {
            model.run()
            for _ in 0..<100 where model.running { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertEqual(model.output, model.input)
        }
        try await run()
        let stale = model.outputID
        model.input = String(repeating: "海岸", count: 6000)
        try await run()
        let latest = model.outputID
        XCTAssertNotEqual(stale, latest)
        model.send(to: model.controller.onCopy, matching: stale)
        model.useOutput(next: next, matching: stale)
        XCTAssertTrue(sent.isEmpty)
        XCTAssertFalse(model.running)
        XCTAssertNil(model.originalInput)
        XCTAssertNotEqual(model.script, next)
        model.send(to: model.controller.onCopy, matching: latest)
        XCTAssertEqual(sent, [model.input])
        model.close()
        model.send(to: model.controller.onCopy, matching: latest)
        model.useOutput(next: next, matching: latest)
        model.run()
        XCTAssertFalse(model.running)
        XCTAssertNil(model.output)
        XCTAssertNil(model.originalInput)
        XCTAssertEqual(sent.count, 1)
    }

    func testTerminationAsksOnlyForDirtyScriptsAndKeepsAllEditorsAliveUntilShutdown() throws {
        let first = try editor()
        let scripts = first.controller
        let second = scripts.editor("输入二", script: "整理 JSON")
        let clean = scripts.editor("输入三", script: "Base64 解码")
        let panels = [first, second, clean].map { scripts.createWindow(for: $0) }
        defer { scripts.cancelAll() }
        clean.input = "测试输入更改，不应当作脚本修改"
        XCTAssertTrue(
            scripts.confirmTermination { _ in
                XCTFail("没有脚本修改")
                return .cancel
            })
        first.script.code = "return input"
        second.script.enabled = false
        clean.composingInput = true
        XCTAssertFalse(
            scripts.confirmTermination { _ in
                XCTFail("应先完成选字")
                return .cancel
            })
        clean.composingInput = false
        var decisions = 0
        XCTAssertFalse(
            scripts.confirmTermination { editor in
                XCTAssertFalse(editor === clean)
                decisions += 1
                return decisions == 1 ? .discard : .cancel
            })
        XCTAssertEqual(decisions, 2)
        XCTAssertTrue(first.isDirty && second.isDirty)
        XCTAssertTrue(
            scripts.confirmTermination { editor in
                XCTAssertFalse(editor === clean)
                return editor === first ? .save : .discard
            })
        XCTAssertFalse(first.isDirty)
        XCTAssertTrue(second.isDirty)
        let reloaded = ScriptController(store: scripts.store)
        XCTAssertEqual(reloaded.scripts.first, first.script)
        XCTAssertTrue(reloaded.scripts.first(where: { $0.id == second.script.id })?.enabled == true)
        XCTAssertTrue(panels.allSatisfy { !$0.isVisible && !$0.isKeyWindow })
        XCTAssertFalse(
            scripts.confirmTermination { editor in
                XCTAssertTrue(editor === second)
                return .cancel
            })
        scripts.cancelAll()
        XCTAssertTrue(
            scripts.confirmTermination { _ in
                XCTFail("不应再次询问")
                return .cancel
            })
    }

    func testUnsaveableOrChangedDraftPreventsTermination() throws {
        let model = try editor()
        let scripts = model.controller
        let window = scripts.createWindow(for: model)
        defer { scripts.cancelAll() }
        model.script.name = ""
        XCTAssertFalse(scripts.confirmTermination { _ in .save })
        XCTAssertNotNil(model.error)
        XCTAssertTrue(model.isDirty)
        XCTAssertFalse(
            scripts.confirmTermination { editor in
                editor.script.code = "return input.trim()"
                XCTAssertFalse(
                    scripts.confirmTermination { _ in
                        XCTFail("重复退出")
                        return .discard
                    })
                return .discard
            })
        XCTAssertFalse(window.isVisible)
    }
}
