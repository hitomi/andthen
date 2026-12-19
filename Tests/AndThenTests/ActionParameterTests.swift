import AppKit
import SwiftUI
import XCTest

@testable import AndThen

private let tone = ActionParameter(key: "tone", label: "语气", kind: .choice, options: ["正式", "轻松"], defaultValue: "正式")
private let prefix = ActionParameter(key: "prefix", label: "前缀", kind: .text)
private let flag = ActionParameter(key: "include", label: "保留原文", kind: .toggle, defaultValue: "false")

extension WorkspaceTests {
    func testParametersAcceptOnlyDeclaredValuesAndExpandOnce() throws {
        let template = AITemplate(name: "改写", body: "{{param.tone}}｜{{param.prefix}}｜{{param.include}}｜{{text}}",
                                  parameters: [tone, prefix, flag])
        let raw = "{{clipboard}}\n{{param.tone}}"
        XCTAssertTrue(template.canRunInTip(AIInput(text: raw, origin: "测试")))
        XCTAssertNil(FollowUpAction.ai(template).singleChoice(language: nil))
        XCTAssertThrowsError(try template.expand(values: [.text: raw], images: []))
        XCTAssertThrowsError(try ActionParameter.values([tone], overrides: ["tone": "未知"]))
        XCTAssertThrowsError(try ActionParameter.values([tone], overrides: ["other": "未知"]))
        XCTAssertThrowsError(try ActionParameter.values([flag], overrides: ["include": "yes"]))
        XCTAssertThrowsError(try ActionParameter.validate([tone, tone]))
        for key in ["a.b", "__proto__", "1x", "t one", ""] {
            var invalid = tone
            invalid.key = key
            XCTAssertThrowsError(try ActionParameter.validate([invalid]))
        }
        var invalid = tone
        invalid.options.append(invalid.defaultValue)
        XCTAssertThrowsError(try ActionParameter.validate([invalid]))
        let prompt = try template.expand(values: [.text: raw], images: [], arguments: ["prefix": raw])
        XCTAssertEqual(prompt.text, "正式｜" + raw + "｜false｜" + raw)
        var copy = template
        copy.parameters = [tone]
        XCTAssertThrowsError(try copy.parts())
        copy.body = "{{text}}"
        XCTAssertTrue(copy.inputs(language: nil).isEmpty)
        XCTAssertEqual(try copy.expand(values: [.text: raw], images: []).text, raw)
    }

    func testParameterUpgradeKeepsEditedPromptsAndGlobalLanguage() async throws {
        try await withWorkspace { w, _ in
            var settings = w.ai.settings
            let translation = AITemplate.defaults[0]
            let choice = try XCTUnwrap(FollowUpAction.ai(translation).singleChoice(language: settings.language))
            XCTAssertEqual(choice.options, ["英语", "简体中文", "日语"])
            settings.language = "德语"
            settings.templates[0].parameters = nil
            settings.templates[0].body = "将下文译成{{language}}，保留段落和代码。只输出译文。\n{{text}}"
            try w.ai.saveSettings(settings)
            let migrated = AIController(store: w.store)
            XCTAssertEqual(migrated.templates[0], translation)
            let field = try XCTUnwrap(translation.inputs(language: migrated.settings.language).first)
            XCTAssertEqual(field.defaultValue, "德语")
            XCTAssertTrue(field.options.contains("德语"))
            let prompt = try translation.expand(values: [.text: "hello", .language: "德语"], images: [],
                                                arguments: ["language": "日语"])
            XCTAssertTrue(prompt.text.contains("译成日语"))
            settings.templates[0].body += "！"
            try w.ai.saveSettings(settings)
            XCTAssertEqual(AIController(store: w.store).templates[0], settings.templates[0])
        }
    }

    func testParameterTipWaitsForExplicitRunAndChecksReviewRevision() async throws {
        try await withWorkspace { w, board in
            var settings = w.ai.settings
            let template = AITemplate(name: "改写", body: "{{param.tone}} {{param.prefix}} {{text}}", pinned: true,
                                      parameters: [tone, prefix])
            settings.templates.insert(template, at: 0)
            settings.services = [AIService(name: "测试", address: "https://example.invalid", models: [AIModel(name: "测试")])]
            settings.defaultModelID = settings.targets.first?.id
            try w.ai.saveSettings(settings)
            let before = board.changeCount
            let s = w.ai.makeSession(AIInput(text: "正文", origin: "测试"))
            let panel = w.ai.makeTextPanel(for: s, near: .zero, visibleFrame: CGRect(x: 0, y: 0, width: 600, height: 500))
            defer { panel.close() }
            w.ai.runTextAction(template, in: s, askForParameters: true)
            XCTAssertTrue(s.awaitingParameters)
            XCTAssertNil(s.review)
            XCTAssertFalse(s.busy)
            XCTAssertNotNil(w.ai.blockingReason(s))
            let view = try XCTUnwrap(panel.contentView)
            for _ in 0..<3 {
                view.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(35))
            }
            try saveSnapshot(view, name: "parameters-ai")
            XCTAssertFalse(panel.isVisible)
            XCTAssertLessThanOrEqual(view.bounds.width, 318)
            s.arguments = ["tone": "轻松", "prefix": "你好"]
            w.ai.request(s)
            XCTAssertEqual(s.review?.prompt.text, "轻松 你好 正文")
            s.arguments["prefix"] = "再见"
            w.ai.confirm(s)
            XCTAssertNil(s.review)
            XCTAssertFalse(s.busy)
            XCTAssertNil(s.conversation)
            w.ai.request(s)
            XCTAssertEqual(s.review?.prompt.text, "轻松 再见 正文")
            w.ai.confirm(s)
            for _ in 0..<100 where s.busy { try await Task.sleep(for: .milliseconds(20)) }
            XCTAssertEqual(s.history.first?.prompt.text, "轻松 再见 正文")
            XCTAssertTrue(s.arguments.isEmpty)
            XCTAssertEqual(board.changeCount, before)
        }
    }

    func testParameterScriptsKeepTypesAcrossWorkerAndClearStaleResults() async throws {
        try await withWorkspace { w, board in
            let script = UserScript(name: "标记", code: """
                if (typeof params.include !== 'boolean') throw Error('expected bool')
                return params.prefix + params.tone + (params.include ? input : '')
                """, parameters: [tone, prefix, flag])
            try w.scripts.commit(w.scripts.scripts + [script])
            let editor = w.followUpEditor
            XCTAssertTrue(editor.select(.script(script)))
            editor.duplicate()
            guard case .script(let copy) = editor.current else { return XCTFail() }
            XCTAssertEqual(copy.parameters, script.parameters)
            let executable = Bundle(for: Self.self).bundleURL.deletingLastPathComponent().appendingPathComponent("AndThen")
            let runner = ScriptRunner(executable: executable)
            let controller = ScriptController(store: w.store, runner: runner)
            XCTAssertEqual(controller.scripts.last, script)
            let before = board.changeCount
            let panel = controller.makeTip("原文", script: script.name, near: .zero,
                                           visibleFrame: CGRect(x: 0, y: 0, width: 480, height: 360))
            defer { panel.close() }
            let model = try XCTUnwrap(controller.tip?.editor)
            XCTAssertFalse(model.running)
            XCTAssertNil(model.output)
            let view = try XCTUnwrap(panel.contentView)
            for _ in 0..<3 {
                view.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(35))
            }
            try saveSnapshot(view, name: "parameters-script")
            XCTAssertLessThanOrEqual(view.bounds.width, 318)
            model.run()
            XCTAssertNotNil(model.error)
            let raw = "';throw Error(1);//\n{{text}} 🌊"
            model.arguments = ["prefix": raw, "include": "true"]
            model.run()
            for _ in 0..<200 where model.running { try await Task.sleep(for: .milliseconds(20)) }
            XCTAssertNil(model.error)
            XCTAssertEqual(model.output, raw + "正式原文")
            model.arguments["tone"] = "轻松"
            XCTAssertNil(model.output)
            let legacy = await runner.execute(ScriptJob(code: "let params = input; return params + arguments.length", text: "x"))
            XCTAssertEqual(legacy.text, "x1")
            let oversized = await runner.execute(ScriptJob(code: "return input", text: "x",
                arguments: ["value": .text(String(repeating: "a", count: ScriptWorker.outputLimit))]))
            XCTAssertNotNil(oversized.error)
            XCTAssertEqual(board.changeCount, before)
        }
    }

    func testParameterEditorsFitNarrowLibrary() async throws {
        try await withWorkspace { w, _ in
            let script = UserScript(name: "标记", code: "return params.tone + input", parameters: [tone, prefix, flag])
            try w.scripts.commit([script])
            let editor = w.followUpEditor
            XCTAssertTrue(editor.select(.script(script)))
            guard case .script(let model) = editor.draft else { return XCTFail() }
            model.run()
            XCTAssertNotNil(model.error)
            let panel = ToolPanel()
            defer { panel.contentView = nil; panel.close() }
            let host = NSHostingView(rootView: FollowUpLibrary(editor: editor, keys: w.keys).frame(width: 480, height: 410))
            panel.contentView = host
            panel.setContentSize(host.fittingSize)
            host.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(70))
            host.layoutSubtreeIfNeeded()
            XCTAssertEqual(host.fittingSize.width, 480, accuracy: 1)
            try saveSnapshot(host, name: "parameters-editor")
            let definitions = NSHostingView(rootView: ParameterEditor(definitions: .constant(script.parameters),
                                                                     script: true, insert: { _ in }))
            panel.contentView = definitions
            panel.setContentSize(definitions.fittingSize)
            definitions.layoutSubtreeIfNeeded()
            XCTAssertLessThan(definitions.fittingSize.height, 380)
            try saveSnapshot(definitions, name: "parameters-list")
        }
    }

    func testParameterSingleChoiceExecutesWithoutSecondPrompt() async throws {
        try await withWorkspace { w, _ in
            let script = UserScript(name: "语气", code: "return params.tone + input", parameters: [tone])
            let executable = Bundle(for: Self.self).bundleURL.deletingLastPathComponent().appendingPathComponent("AndThen")
            let controller = ScriptController(store: w.store, runner: ScriptRunner(executable: executable))
            try controller.commit([script])
            XCTAssertEqual(FollowUpAction.script(script).singleChoice(language: nil), tone)
            let panel = controller.makeTip("风", script: script.name, near: .zero, arguments: ["tone": "轻松"])
            defer { panel.close() }
            let model = try XCTUnwrap(controller.tip?.editor)
            for _ in 0..<200 where model.running { try await Task.sleep(for: .milliseconds(20)) }
            XCTAssertEqual(model.output, "轻松风")
            model.useOutput(next: script)
            XCTAssertFalse(model.running)
            XCTAssertNil(model.output)
            XCTAssertEqual(model.input, "轻松风")
        }
    }
}
