import AppKit
import SwiftUI
import XCTest

@testable import AndThen

extension WorkspaceTests {
    func testFollowUpEditorSwitchesTypesWithoutLosingUncommittedChanges() async throws {
        try await withWorkspace { w, board in
            let before = board.changeCount
            let editor = w.followUpEditor
            let initial = try XCTUnwrap(editor.saved)
            let script = FollowUpAction.script(try XCTUnwrap(w.scripts.scripts.first))
            guard case .ai(let template) = editor.draft else { return XCTFail() }
            template.current.body = "一段文字 {{text}}"
            template.composing = true
            XCTAssertFalse(editor.select(script) { XCTFail(); return .discard })
            template.composing = false
            XCTAssertFalse(editor.select(script) { .cancel })
            XCTAssertEqual(editor.saved, initial)
            w.library.navigate(.storage)
            w.library.navigate(.followUps)
            XCTAssertEqual(w.followUpEditor.current, .ai(template.current))
            XCTAssertTrue(editor.select(script) { .save })
            XCTAssertTrue(w.ai.templates.contains(template.current))
            guard case .script(let model) = editor.draft else { return XCTFail() }
            XCTAssertEqual(model.script.name, "Base64 编码")
            model.script.name = ""
            XCTAssertFalse(editor.select(initial) { .save })
            XCTAssertNotNil(model.error)
            model.script.name = "测试编码"
            XCTAssertFalse(w.canTerminate(scriptChoice: { active in
                XCTAssertTrue(active === model)
                return .cancel
            }))
            XCTAssertTrue(w.canTerminate(scriptChoice: { _ in .save }))
            XCTAssertTrue(ScriptController(store: w.store).scripts.contains(model.script))
            XCTAssertTrue(editor.select(initial) { XCTFail(); return .cancel })
            XCTAssertEqual(editor.current, .ai(template.current))
            XCTAssertEqual(board.changeCount, before)
            XCTAssertTrue(try w.store.items().isEmpty)
        }
    }

    func testFollowUpEditorCreateDuplicateRemoveAndHandleStaleDraft() async throws {
        try await withWorkspace { w, _ in
            let editor = w.followUpEditor
            let initial = try XCTUnwrap(editor.saved)
            editor.duplicate()
            XCTAssertNil(editor.saved)
            guard case .ai(let template) = editor.draft else { return XCTFail() }
            XCTAssertTrue(template.save(in: w.ai))
            let copy = try XCTUnwrap(editor.saved)
            XCTAssertNotEqual(copy.id, initial.id)
            editor.remove(copy)
            XCTAssertFalse(w.followUps.list.all.contains(copy))
            editor.create(.script(UserScript()))
            guard case .script(let script) = editor.draft else { return XCTFail() }
            script.script.name = "逐行处理"
            XCTAssertTrue(script.save())
            let saved = try XCTUnwrap(editor.saved)
            editor.duplicate()
            guard case .script(let duplicate) = editor.draft else { return XCTFail() }
            XCTAssertTrue(duplicate.isDirty)
            XCTAssertNotEqual(duplicate.script.id, script.script.id)
            XCTAssertEqual(duplicate.script.code, script.script.code)
            XCTAssertTrue(editor.select(saved) { .discard })
            guard case .script(let active) = editor.draft else { return XCTFail() }
            var external = w.scripts.scripts
            external[external.count - 1].code = "return input + '!'"
            try w.scripts.commit(external)
            editor.reconcile()
            XCTAssertEqual(active.script, external.last)
            active.script.code = "return input + '?'"
            external[external.count - 1].name = "外部修改"
            try w.scripts.commit(external)
            editor.reconcile()
            XCTAssertFalse(editor.select(initial) { .save })
            XCTAssertEqual(active.script.code, "return input + '?'")
            XCTAssertTrue(editor.select(initial) { .discard })
            XCTAssertTrue(editor.select(try XCTUnwrap(w.followUps.list.all.first { $0.id == saved.id })))
            editor.remove(try XCTUnwrap(editor.saved))
            XCTAssertFalse(w.scripts.scripts.contains { $0.id == active.script.id })
            XCTAssertTrue(w.followUps.list.all.contains(initial))
        }
    }

    func testFollowUpLibraryKeepsBothEditorsInTheSameWindow() async throws {
        try await withWorkspace { w, board in
            let count = board.changeCount
            let host = WindowHost()
            w.library.navigate(.followUps)
            host.show(LibraryRoot(model: w.library, ai: w.ai), title: "资料库",
                      size: .init(width: 1110, height: 740), min: .init(width: 690, height: 470), present: false)
            let window = try XCTUnwrap(host.window)
            let content = try XCTUnwrap(window.contentView)
            defer { host.close() }
            let editor = w.followUpEditor
            for width in [1110, 690] {
                window.setContentSize(.init(width: width, height: width == 690 ? 470 : 740))
                for item in [FollowUpAction.ai(w.ai.templates[0]), .script(w.scripts.scripts[0])] {
                    XCTAssertTrue(editor.select(item))
                    try await Task.sleep(for: .milliseconds(120))
                    content.layoutSubtreeIfNeeded()
                    XCTAssertTrue(host.window === window)
                    XCTAssertFalse(window.isVisible)
                    XCTAssertEqual(content.frame.width, CGFloat(width), accuracy: 1)
                    XCTAssertEqual(editor.current, item)
                    try saveSnapshot(content, name: "library-actions-\(item.symbol)-\(width)")
                }
            }
            editor.create(.ai(AITemplate()))
            XCTAssertNil(editor.saved)
            editor.cancelDraft()
            XCTAssertNotNil(editor.saved)
            XCTAssertEqual(board.changeCount, count)
            XCTAssertNil(w.scripts.tip)
        }
    }

    func testFollowUpEmbeddedScriptShowsLiveOutputAndChangesSelectionWhenChaining() async throws {
        try await withWorkspace { w, board in
            let count = board.changeCount
            let worker = Bundle(for: Self.self).bundleURL.deletingLastPathComponent().appendingPathComponent("AndThen")
            let scripts = ScriptController(store: w.store, runner: ScriptRunner(executable: worker))
            let catalog = FollowUpCatalog(store: w.store, ai: w.ai, scripts: scripts)
            let editor = FollowUpEditor(catalog: catalog, ai: w.ai, scripts: scripts)
            let host = NSHostingView(rootView: FollowUpLibrary(editor: editor, keys: w.keys))
            let panel = ToolPanel()
            panel.contentView = host
            defer { panel.contentView = nil; panel.close(); editor.close() }
            panel.setContentSize(CGSize(width: 900, height: 635))
            host.layoutSubtreeIfNeeded()
            XCTAssertTrue(editor.select(.script(scripts.scripts[0])))
            guard case .script(let model) = editor.draft else { return XCTFail() }
            model.input = "Hello"
            model.run()
            for _ in 0..<300 where model.running { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertEqual(model.output, "SGVsbG8=")
            model.useOutput(next: scripts.scripts[1])
            for _ in 0..<300 where model.running { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertEqual(model.output, "Hello")
            XCTAssertEqual(editor.saved, .script(scripts.scripts[1]))
            for size in [CGSize(width: 900, height: 635), CGSize(width: 480, height: 410)] {
                panel.setContentSize(size)
                try await Task.sleep(for: .milliseconds(130))
                host.layoutSubtreeIfNeeded()
                XCTAssertFalse(panel.isVisible)
                XCTAssertEqual(host.frame.size, size)
                try saveSnapshot(host, name: "inline-script-\(Int(size.width))")
            }
            XCTAssertEqual(board.changeCount, count)
            XCTAssertTrue(try w.store.items().isEmpty)
        }
    }
}
