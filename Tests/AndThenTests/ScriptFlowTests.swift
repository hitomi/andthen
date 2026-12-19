import AppKit
import SwiftUI
import XCTest

@testable import AndThen

final class ScriptFlowTests: XCTestCase {
    private func runner(timeout: TimeInterval = 3) throws -> ScriptRunner {
        let url = Bundle(for: Self.self).bundleURL.deletingLastPathComponent().appendingPathComponent(
            "AndThen")
        XCTAssertTrue(FileManager.default.isExecutableFile(atPath: url.path))
        return ScriptRunner(executable: url, timeout: timeout)
    }

    func testInvalidSurrogatesFailAndUnicodeBytesSurvive() async throws {
        let worker = try runner()
        let text = "世界\r\n🧑🏽‍🎨\u{0}e\u{301}\t\u{2028}尾"
        let echo = await worker.execute(ScriptJob(code: "return input", text: text))
        XCTAssertTrue(try XCTUnwrap(echo.text).utf8.elementsEqual(text.utf8))
        let broken = await worker.execute(ScriptJob(code: #"return "\ud800""#, text: ""))
        XCTAssertNil(broken.text)
        XCTAssertTrue(broken.error?.contains("Unicode") == true)
        var changed = UserScript(name: "字符", code: "return 'é'")
        let saved = changed
        changed.code = "return 'e\u{301}'"
        XCTAssertNotEqual(changed, saved)
    }

    @MainActor func testChangingSharedScriptInvalidatesPendingAndVisibleResults() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let delayed = SlowReply()
        let controller = ScriptController(store: try LibraryStore(root: root), runner: delayed)
        var script = UserScript(name: "处理")
        try controller.commit([script])
        let editor = controller.editor("原文")
        editor.run()
        try await Task.sleep(for: .milliseconds(10))
        script.enabled = false
        try controller.commit([script])
        try await Task.sleep(for: .milliseconds(120))
        XCTAssertFalse(editor.running)
        XCTAssertNotNil(editor.error)
        XCTAssertNil(editor.output)
        XCTAssertEqual(editor.input, "原文")
        script.enabled = true
        try controller.commit([script])
        editor.select(script)
        editor.run()
        try await Task.sleep(for: .milliseconds(120))
        XCTAssertEqual(editor.output, "返回值")
        XCTAssertThrowsError(try controller.commit([script, UserScript(id: script.id, name: "另一项")]))
        try controller.commit([])
        XCTAssertNil(editor.output)
    }
}

private struct SlowReply: ScriptExecuting {
    func execute(_ job: ScriptJob) async -> ScriptResult {
        try? await Task.sleep(for: .milliseconds(75))
        return ScriptResult(text: "返回值")
    }
}

extension ScriptFlowTests {
    func testVeryLongExceptionAndEarlyCancellationAreBounded() async throws {
        let worker = try runner()
        let error = await worker.execute(ScriptJob(code: #"throw 'a' + '\u0301'.repeat(100000)"#, text: ""))
        XCTAssertLessThan(try XCTUnwrap(error.error).utf8.count, 3_000)
        XCTAssertTrue(error.error?.hasSuffix("…") == true)
        let task = Task {
            withUnsafeCurrentTask { $0?.cancel() }
            return await worker.execute(ScriptJob(code: "while(true) {}", text: ""))
        }
        let result = await task.value
        XCTAssertTrue(result.error?.contains("停止") == true)
    }

    @MainActor func testChainRestoresInputAndRoutesWholeResult() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let controller = ScriptController(store: try LibraryStore(root: root), runner: try runner())
        let original = String(repeating: "沿海的松林👋🏽\r\ne\u{301}", count: 4000)
        let editor = controller.editor(original, script: "Base64 编码")
        func waitForResult() async throws -> String {
            for _ in 0..<400 where editor.running { try await Task.sleep(for: .milliseconds(10)) }
            return try XCTUnwrap(editor.output, editor.error ?? "")
        }
        var sent: [String] = []
        let receive: (String) -> Void = { sent.append($0) }
        controller.onCopy = receive
        controller.onPin = receive
        controller.onNote = receive
        controller.onQR = receive
        controller.onAI = receive
        editor.run()
        let encoded = try await waitForResult()
        XCTAssertTrue(sent.isEmpty)
        XCTAssertTrue(ScriptPreview(encoded).shortened)
        XCTAssertEqual(ScriptPreview(encoded).text.utf8.count, 4096)
        XCTAssertEqual(encoded, Data(original.utf8).base64EncodedString())
        editor.script.name = "编码测试"
        XCTAssertTrue(editor.save())
        for route in [
            controller.onCopy, controller.onPin, controller.onNote, controller.onQR, controller.onAI,
        ] {
            editor.send(to: route)
        }
        XCTAssertEqual(sent, Array(repeating: encoded, count: 5))
        let decoder = try XCTUnwrap(controller.scripts.first { $0.name == "Base64 解码" })
        editor.useOutput(next: decoder)
        let result = try await waitForResult()
        XCTAssertTrue(result.utf8.elementsEqual(original.utf8))
        XCTAssertEqual(editor.input, encoded)
        editor.useOutput(next: decoder)
        for _ in 0..<400 where editor.running { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertNotNil(editor.error)
        XCTAssertNil(editor.output)
        XCTAssertTrue(editor.input.utf8.elementsEqual(original.utf8))
        editor.input = "重试"
        editor.restoreInput()
        XCTAssertTrue(editor.input.utf8.elementsEqual(original.utf8))
        XCTAssertNil(editor.originalInput)
        XCTAssertEqual(sent.count, 5)
    }

    @MainActor func testCompactEditorFitsOffscreen() throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let controller = ScriptController(store: try LibraryStore(root: root))
        let receive: (String) -> Void = { _ in XCTFail("不应自动执行结果操作") }
        controller.onCopy = receive
        controller.onPin = receive
        controller.onNote = receive
        controller.onQR = receive
        controller.onAI = receive
        let editor = controller.editor("沿海的松林")
        editor.output = Data(editor.input.utf8).base64EncodedString()
        let panel = NSPanel(
            contentRect: NSRect(x: 0, y: 0, width: 535, height: 445),
            styleMask: [.borderless], backing: .buffered, defer: false)
        let view = NSHostingView(rootView: ScriptEditorView(model: editor, controller: controller))
        panel.contentView = view
        view.layoutSubtreeIfNeeded()
        XCTAssertFalse(panel.isVisible)
        // fittingSize describes the unwrapped ideal, not the actual compact layout.
        XCTAssertEqual(view.bounds.size, NSSize(width: 535, height: 445))
        func textAreas(_ host: NSView) -> [NSTextView] {
            if let editor = host as? NSTextView, editor.isEditable { return [editor] }
            return host.subviews.flatMap { textAreas($0) }
        }
        let fields = textAreas(view).filter { $0.string == editor.input || $0.string == editor.script.code }
        XCTAssertEqual(fields.count, 2)
        for field in fields {
            let scroll = try XCTUnwrap(field.enclosingScrollView)
            let rect = view.convert(scroll.bounds, from: scroll)
            XCTAssertTrue(view.bounds.contains(rect))
            XCTAssertGreaterThan(rect.width, 200)
            XCTAssertGreaterThan(rect.height, 60)
            XCTAssertFalse(field.isAutomaticQuoteSubstitutionEnabled)
            XCTAssertFalse(field.isAutomaticDashSubstitutionEnabled)
            XCTAssertFalse(field.isRichText)
        }
        try saveSnapshot(view, name: "scripts-compact")
    }
}
