import AppKit
import XCTest

@testable import AndThen

@MainActor final class ScriptTipTests: XCTestCase {
    private let screen = CGRect(x: -1280, y: -120, width: 1280, height: 900)
    private let anchor = CGRect(x: -800, y: 410, width: 92, height: 18)

    private func controller() throws -> ScriptController {
        _ = NSApplication.shared
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try FileManager.default.removeItem(at: dir) }
        let executable = Bundle(for: Self.self).bundleURL.deletingLastPathComponent().appendingPathComponent("AndThen")
        return ScriptController(store: try LibraryStore(root: dir), runner: ScriptRunner(executable: executable))
    }

    private func settle(_ controller: ScriptController) async throws -> ScriptEditor {
        let (panel, editor) = try XCTUnwrap(controller.tip)
        try await waitUntil(timeout: .seconds(4)) { !editor.running }
        XCTAssertFalse(editor.running)
        for _ in 0..<4 {
            panel.contentView?.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertFalse(panel.isKeyWindow)
        XCTAssertTrue(panel.styleMask.contains(.nonactivatingPanel))
        XCTAssertTrue(screen.contains(panel.frame))
        XCTAssertFalse(panel.frame.intersects(anchor))
        return editor
    }

    private func key(_ code: UInt16, _ characters: String, in panel: TextTipPanel,
                     modifiers: NSEvent.ModifierFlags = []) throws -> NSEvent {
        try XCTUnwrap(NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: modifiers, timestamp: 0,
            windowNumber: panel.windowNumber, context: nil, characters: characters,
            charactersIgnoringModifiers: characters, isARepeat: false, keyCode: code))
    }

    func testSuggestedBase64RunsImmediatelyAndOnlyCopiesOnRequest() async throws {
        let c = try controller()
        defer { c.cancelAll() }
        var copies = [String]()
        c.onCopy = { copies.append($0) }
        c.onAI = { _ in XCTFail("不应自动发送") }
        let text = "你好，世界"
        let encoded = Data(text.utf8).base64EncodedString()
        guard case .script(let id) = ContentSuggestion.detect(encoded) else { return XCTFail("缺少快捷操作") }
        let panel = c.makeTip(encoded, script: id, near: anchor, visibleFrame: screen)
        let editor = try await settle(c)
        XCTAssertEqual(editor.output, text)
        XCTAssertEqual(editor.input, encoded)
        XCTAssertEqual(panel.frame.height, 38)
        XCTAssertTrue(copies.isEmpty)
        XCTAssertTrue(try c.store.items().isEmpty)
        XCTAssertFalse(panel.handleKey(try key(8, "c", in: panel, modifiers: .command)))
        XCTAssertTrue(panel.handleKey(try key(8, "c", in: panel, modifiers: [.command, .shift])))
        XCTAssertEqual(copies, [text])
        XCTAssertTrue(panel.handleKey(try key(53, "\u{1b}", in: panel)))
        XCTAssertNil(c.tip)
        XCTAssertNil(editor.output)
    }

    func testChooserWaitsForExplicitSelectionAndRefusesReplacedScripts() async throws {
        let c = try controller()
        defer { c.cancelAll() }
        var script = UserScript(name: "自定义", code: "return input + '!'")
        try c.commit([script])
        _ = c.makeTip("原文", script: nil, near: anchor, visibleFrame: screen)
        let editor = try await settle(c)
        XCTAssertNil(editor.output)
        XCTAssertNil(editor.error)
        editor.runSelected(script)
        _ = try await settle(c)
        XCTAssertEqual(editor.output, "原文!")
        let previous = script
        script.code = "return '已修改'"
        try c.commit([script])
        XCTAssertNil(editor.output)
        editor.runSelected(previous)
        XCTAssertFalse(editor.running)
        XCTAssertNotNil(editor.error)
        script.enabled = false
        try c.commit([script])
        _ = c.makeTip("原文", script: script.id, near: anchor, visibleFrame: screen)
        XCTAssertFalse(try XCTUnwrap(c.tip).editor.running)
        XCTAssertNotNil(c.tip?.editor.error)
        _ = c.makeTip("原文", script: UUID(), near: anchor, visibleFrame: screen)
        XCTAssertFalse(try XCTUnwrap(c.tip).editor.running)
        XCTAssertNotNil(c.tip?.editor.error)
    }

    func testLargeOutputCopiesWholeValueAcrossDisplayChangesAndErrorDoesNotReplaceInput() async throws {
        let c = try controller()
        defer { c.cancelAll() }
        var copy: String?
        c.onCopy = { copy = $0 }
        let input = String(repeating: "中文👋\r\n", count: 3000)
        let panel = c.makeTip(input, script: UserScript.encodeBase64.id, near: anchor, visibleFrame: screen)
        let editor = try await settle(c)
        XCTAssertTrue(ScriptPreview.isLong(try XCTUnwrap(editor.output)))
        XCTAssertEqual(panel.frame.width, 316)
        XCTAssertGreaterThan(panel.frame.height, 100)
        XCTAssertLessThanOrEqual(panel.frame.height, 280)
        let other = CGRect(x: 0, y: 0, width: 900, height: 1200)
        panel.relayout(in: other)
        XCTAssertTrue(other.contains(panel.frame), "气泡未移入新屏幕，当前坐标 \(panel.frame)")
        XCTAssertTrue(panel.handleKey(try key(8, "c", in: panel, modifiers: [.command, .shift])))
        XCTAssertEqual(copy, Data(input.utf8).base64EncodedString())
        _ = c.makeTip("bad!", script: UserScript.decodeBase64.id, near: anchor, visibleFrame: screen)
        XCTAssertNil(panel.contentView)
        XCTAssertNil(editor.output)
        let failed = try await settle(c)
        XCTAssertEqual(failed.input, "bad!")
        XCTAssertNil(failed.output)
        XCTAssertTrue(failed.error?.contains("Base64") == true)
    }

    func testExpansionTransfersTheSameResultAndDetachesPanelShortcuts() async throws {
        let c = try controller()
        defer { c.cancelAll() }
        let panel = c.makeTip(" hello ", script: UserScript.trim.id, near: anchor, visibleFrame: screen)
        let editor = try await settle(c)
        let resultID = editor.outputID
        let event = try key(8, "c", in: panel, modifiers: [.command, .shift])
        let window = c.createWindow(for: editor)
        defer { window.close() }
        XCTAssertNil(c.tip)
        XCTAssertNil(panel.contentView)
        XCTAssertFalse(panel.handleKey(event))
        XCTAssertEqual(editor.input, " hello ")
        XCTAssertEqual(editor.output, "hello")
        XCTAssertEqual(editor.outputID, resultID)
        XCTAssertFalse(editor.running)
        var pinned: String?
        editor.send(to: { pinned = $0 }, matching: resultID)
        XCTAssertEqual(pinned, "hello")
    }

    func testReplacingRunningTipCancelsJobAndDropsLateResult() async throws {
        let c = try controller()
        defer { c.cancelAll() }
        try c.commit(c.scripts + [UserScript(name: "慢", code: "while(true) {}")])
        let old = c.makeTip("旧", script: try XCTUnwrap(c.scripts.last).id, near: anchor, visibleFrame: screen)
        let previous = try XCTUnwrap(c.tip?.editor)
        try await Task.sleep(for: .milliseconds(40))
        XCTAssertTrue(previous.running)
        let panel = c.makeTip("[1, 2]", script: UserScript.compactJSON.id, near: anchor, visibleFrame: screen)
        old.close()
        XCTAssertTrue(c.tip?.panel === panel)
        let current = try await settle(c)
        XCTAssertFalse(previous.running)
        XCTAssertNil(previous.output)
        XCTAssertNil(previous.error)
        XCTAssertEqual(current.output, "[1,2]")
    }
}
