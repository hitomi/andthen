import AppKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor func templateTestEditor(_ ai: AIController) -> FollowUpEditor {
    let scripts = ScriptController(store: ai.store)
    let catalog = FollowUpCatalog(store: ai.store, ai: ai, scripts: scripts)
    return FollowUpEditor(catalog: catalog, ai: ai, scripts: scripts)
}

@MainActor private func hiddenFollowUpWindow(_ editor: FollowUpEditor) -> NSWindow {
    let window = NSWindow(contentRect: .init(x: 0, y: 0, width: 760, height: 555),
                          styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
    window.contentView = NSHostingView(rootView: FollowUpLibrary(editor: editor, keys: ShortcutRegistry()))
    window.contentView?.layoutSubtreeIfNeeded()
    return window
}

@MainActor final class AITemplateEditingTests: XCTestCase {
    private func editor(in view: NSView) -> NSTextView? {
        if let text = view as? NSTextView, text.isEditable, !text.isFieldEditor { return text }
        for child in view.subviews {
            if let text = editor(in: child) { return text }
        }
        return nil
    }

    func testNarrowTemplateWindowWithLongTargetAndInvalidVariable() async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let controller = AIController(store: try LibraryStore(root: root))
        controller.readClipboard = { XCTFail("编辑模板时不应读取剪贴板"); return (nil, nil) }
        let model = AIModel(name: "coast-" + String(repeating: "multimodal-", count: 13) + "v2", maxImages: 4)
        let service = AIService(name: "海岸工作室的本地服务", address: "https://example.invalid/v1", models: [model])
        let template = AITemplate(name: "核对海报", body: "阅读图片，保留 \"quotes\" -- {{image}}\n{{clipboard}}", pinned: true)
        try controller.saveSettings(.init(services: [service], defaultModelID: model.id, templates: [template] + AITemplate.defaults))
        let size = CGSize(width: 630, height: 430)
        defer { controller.cancelAll() }
        let session = templateTestEditor(controller)
        let window = hiddenFollowUpWindow(session)
        defer { window.close() }
        window.setContentSize(size)
        let host = try XCTUnwrap(window.contentView)
        try await waitUntil {
            host.layoutSubtreeIfNeeded()
            return self.editor(in: host)?.string == template.body
        }
        host.layoutSubtreeIfNeeded()
        XCTAssertFalse(window.isVisible)
        XCTAssertEqual(host.frame.size, size)
        try saveSnapshot(host, name: "template-narrow")
        let body = try XCTUnwrap(editor(in: host))
        XCTAssertEqual(body.string, template.body)
        XCTAssertFalse(body.isAutomaticQuoteSubstitutionEnabled || body.isAutomaticDashSubstitutionEnabled)
        XCTAssertFalse(body.isAutomaticTextReplacementEnabled || body.isAutomaticTextCompletionEnabled)
        XCTAssertFalse(body.smartInsertDeleteEnabled)
        body.insertText("{{" + String(repeating: "示例", count: 390) + "}}",
                        replacementRange: NSRange(location: 0, length: body.string.utf16.count))
        try await Task.sleep(for: .milliseconds(180))
        host.layoutSubtreeIfNeeded()
        XCTAssertEqual(host.frame.size, size)
        XCTAssertGreaterThan(body.visibleRect.height, 65)
        try saveSnapshot(host, name: "template-error")
        XCTAssertEqual(controller.templates.first(where: { $0.id == template.id }), template)
    }

    func testInvalidPastedBlockDoesNotRepeatLargeTextInError() throws {
        for key in [String(repeating: "海", count: 800), "first\nsecond"] {
            XCTAssertThrowsError(try AITemplate(body: "{{" + key + "}}").parts()) {
                XCTAssertFalse($0.localizedDescription.contains(key))
                XCTAssertLessThan($0.localizedDescription.count, 50)
            }
        }
        XCTAssertThrowsError(try AITemplate(body: "{{txet}}").parts()) {
            XCTAssertTrue($0.localizedDescription.contains("txet"))
        }
    }

    func testVariableInsertionAcrossEmojiUndoAndMarkedText() async throws {
        _ = NSApplication.shared
        let initial = "e\u{301}海👨‍👩‍👧‍👦岛"
        var text = initial
        var composing = false
        let insertion = VerbatimTextArea.Insertion()
        let area = VerbatimTextArea(text: .init(get: { text }, set: { text = $0 }),
                                   composing: .init(get: { composing }, set: { composing = $0 }),
                                   insertion: insertion)
        let window = NSWindow(contentRect: .init(x: 0, y: 0, width: 350, height: 120),
                              styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.contentView = nil; window.close() }
        let host = NSHostingView(rootView: area)
        window.contentView = host
        host.layoutSubtreeIfNeeded()
        let field = try XCTUnwrap(editor(in: host))
        XCTAssertFalse(window.isVisible)
        let undo = try XCTUnwrap(field.undoManager)
        XCTAssertFalse(undo === window.undoManager)
        undo.groupsByEvent = false
        let selection = (initial as NSString).range(of: "👨‍👩‍👧‍👦")
        field.setSelectedRange(selection)
        undo.beginUndoGrouping()
        insertion.insert(AITemplate.Field.text.token)
        undo.endUndoGrouping()
        XCTAssertEqual(Array(text.utf8), Array("e\u{301}海{{text}}岛".utf8))
        XCTAssertEqual(field.selectedRange(), NSRange(location: selection.location + 8, length: 0))
        undo.undo()
        XCTAssertEqual(Array(text.utf8), Array(initial.utf8))
        undo.redo()
        XCTAssertEqual(text, "e\u{301}海{{text}}岛")
        undo.beginUndoGrouping()
        field.setMarkedText("hai", selectedRange: .init(location: 3, length: 0),
                            replacementRange: .init(location: 0, length: 2))
        XCTAssertTrue(composing)
        insertion.insert(AITemplate.Field.url.token)
        XCTAssertTrue(field.hasMarkedText())
        XCTAssertFalse(text.contains("{{url}}"))
        field.insertText("海", replacementRange: field.markedRange())
        XCTAssertEqual(text, "海海{{text}}岛")
        XCTAssertFalse(composing)
        undo.endUndoGrouping()
    }

    func testSelectingAnotherTemplateStartsSeparateUndoHistory() async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let controller = AIController(store: try LibraryStore(root: root))
        defer { controller.cancelAll() }
        let session = templateTestEditor(controller)
        let window = hiddenFollowUpWindow(session)
        let host = try XCTUnwrap(window.contentView)
        try await waitUntil {
            host.layoutSubtreeIfNeeded()
            return self.editor(in: host)?.string == controller.templates[0].body
        }
        XCTAssertFalse(window.isVisible)
        let initial = try XCTUnwrap(editor(in: host))
        XCTAssertEqual(initial.string, controller.templates[0].body)
        let oldUndo = try XCTUnwrap(initial.undoManager)
        @MainActor func list(_ view: NSView) -> NSTableView? {
            if let table = view as? NSTableView { return table }
            for subview in view.subviews {
                if let table = list(subview) { return table }
            }
            return nil
        }
        let table = try XCTUnwrap(list(host))
        let initialRow = try XCTUnwrap(table.selectedRowIndexes.first)
        table.selectRowIndexes(IndexSet(integer: initialRow + 1), byExtendingSelection: false)
        try await waitUntil {
            host.layoutSubtreeIfNeeded()
            return self.editor(in: host)?.string == controller.templates[1].body
        }
        let next = try XCTUnwrap(editor(in: host))
        XCTAssertEqual(next.string, controller.templates[1].body)
        XCTAssertFalse(next === initial)
        XCTAssertFalse(oldUndo === next.undoManager)
        next.insertText("补充", replacementRange: .init(location: 0, length: 0))
        window.close()
        window.contentView = nil
        let reopened = hiddenFollowUpWindow(session)
        defer { reopened.close() }
        let restored = try XCTUnwrap(reopened.contentView)
        try await waitUntil {
            restored.layoutSubtreeIfNeeded()
            return self.editor(in: restored) != nil
        }
        XCTAssertEqual(try XCTUnwrap(editor(in: restored)).string, "补充" + controller.templates[1].body)
        XCTAssertFalse(reopened.isVisible)
    }
}

extension WorkspaceTests {
    @MainActor private func templateBody(_ view: NSView) -> NSTextView? {
        if let field = view as? NSTextView, field.isEditable, !field.isFieldEditor { return field }
        for child in view.subviews {
            if let field = templateBody(child) { return field }
        }
        return nil
    }

    func testExitChecksScriptAndTemplateWithoutDiscardingOnCancel() async throws {
        try await withWorkspace { workspace, _ in
            let script = workspace.scripts.editor()
            let scriptWindow = workspace.scripts.createWindow(for: script)
            let editorWindow = hiddenFollowUpWindow(workspace.followUpEditor)
            defer { editorWindow.close() }
            let content = try XCTUnwrap(editorWindow.contentView)
            content.layoutSubtreeIfNeeded()
            let field = try XCTUnwrap(self.templateBody(content))
            let template = try XCTUnwrap(workspace.ai.templates.first)
            let sample = "保留 \"示例\" -- e\u{301}\n{{text}}"
            field.insertText(sample, replacementRange: .init(location: 0, length: field.string.utf16.count))
            script.script.code = "return input + '!'"
            var prompts = [String]()
            XCTAssertFalse(workspace.canTerminate(scriptChoice: { _ in
                prompts.append("script")
                return .discard
            }, templateChoice: { item in
                prompts.append("template")
                XCTAssertEqual(item.body, sample)
                XCTAssertFalse(workspace.canTerminate())
                return .cancel
            }))
            XCTAssertEqual(prompts, ["script", "template"])
            XCTAssertTrue(script.isDirty)
            XCTAssertEqual(field.string, sample)
            XCTAssertFalse(editorWindow.isVisible || scriptWindow.isVisible)
            XCTAssertEqual(workspace.ai.templates.first, template)
            XCTAssertFalse(workspace.canTerminate(scriptChoice: { _ in .discard }, templateChoice: { _ in
                script.script.code = "return input + '?'"
                return .discard
            }))
            XCTAssertTrue(workspace.canTerminate(scriptChoice: { _ in .save }, templateChoice: { _ in .save }))
            let restored = AIController(store: workspace.store)
            XCTAssertEqual(Array(try XCTUnwrap(restored.templates.first).body.utf8), Array(sample.utf8))
            XCTAssertFalse(script.isDirty)
            XCTAssertTrue(workspace.canTerminate(scriptChoice: { _ in XCTFail(); return .cancel },
                                                 templateChoice: { _ in XCTFail(); return .cancel }))
            XCTAssertTrue(try workspace.store.items(kind: .conversation).isEmpty)
        }
    }

    func testExitWaitsForCompositionAndRechecksTemplateAtDecision() async throws {
        try await withWorkspace { workspace, _ in
            let window = hiddenFollowUpWindow(workspace.followUpEditor)
            defer { window.close() }
            let host = try XCTUnwrap(window.contentView)
            host.layoutSubtreeIfNeeded()
            let field = try XCTUnwrap(self.templateBody(host))
            let before = workspace.ai.templates
            field.setMarkedText("hai", selectedRange: .init(location: 3, length: 0),
                                replacementRange: .init(location: 0, length: 0))
            XCTAssertFalse(workspace.canTerminate(templateChoice: { _ in XCTFail(); return .discard }))
            field.insertText("海", replacementRange: field.markedRange())
            XCTAssertFalse(workspace.canTerminate(templateChoice: { _ in
                field.insertText("{{未知}}", replacementRange: .init(location: 0, length: 1))
                return .discard
            }))
            XCTAssertFalse(workspace.canTerminate(templateChoice: { _ in .save }))
            XCTAssertTrue(workspace.canTerminate(templateChoice: { _ in .discard }))
            XCTAssertEqual(workspace.ai.templates, before)
            XCTAssertTrue(field.string.hasPrefix("{{未知}}"))
        }
    }

    func testExitRestartApprovalExpiresEvenWhenLaunchFails() async throws {
        try await withWorkspace { workspace, _ in
            let script = workspace.scripts.editor()
            let panel = workspace.scripts.createWindow(for: script)
            XCTAssertFalse(panel.isVisible)
            var attempts = 0
            workspace.requestRestart {
                attempts += 1
                throw CancellationError()
            } terminate: {
                XCTAssertFalse(workspace.canTerminate())
            }
            XCTAssertEqual(attempts, 1)
            script.script.code = "return input + 'x'"
            var questions = 0
            workspace.requestRestart {
                attempts += 1
            } terminate: {
                XCTAssertFalse(workspace.canTerminate(scriptChoice: { _ in .cancel }))
            }
            XCTAssertEqual(attempts, 1)
            XCTAssertTrue(workspace.canTerminate(scriptChoice: { _ in .discard }))
            XCTAssertEqual(attempts, 1)
            workspace.requestRestart {
                attempts += 1
            } terminate: {
                XCTAssertTrue(workspace.canTerminate(scriptChoice: { _ in
                    questions += 1
                    return .save
                }))
            }
            XCTAssertEqual(attempts, 2)
            XCTAssertEqual(questions, 1)
            XCTAssertTrue(workspace.canTerminate())
            XCTAssertEqual(attempts, 2)
        }
    }
}
