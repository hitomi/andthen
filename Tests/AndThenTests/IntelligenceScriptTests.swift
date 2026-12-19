import Foundation
import XCTest

@testable import AndThen

/// Tests launch the same isolated worker as the app. No user code runs in XCTest.
final class IntelligenceScriptTests: XCTestCase {
    private func worker(timeout: TimeInterval = 3) throws -> ScriptRunner {
        let executable = Bundle(for: Self.self).bundleURL.deletingLastPathComponent().appendingPathComponent("AndThen")
        guard FileManager.default.isExecutableFile(atPath: executable.path) else {
            throw XCTSkip("需要 SwiftPM 构建的 AndThen 子进程。")
        }
        return ScriptRunner(executable: executable, timeout: timeout)
    }

    func testUnicodeAndJSON() async throws {
        let runner = try worker()
        let input = "\u{FEFF} \(String(repeating:"汉",count:25_001)) 👋🏽\r\n\t\n "
        let encoded = await runner.execute(ScriptJob(code: "return base64.encode(input)", text: input))
        XCTAssertEqual(encoded.text, Data(input.utf8).base64EncodedString())
        let decoded = await runner.execute(
            ScriptJob(code: "return base64.decode(input)", text: try XCTUnwrap(encoded.text)))
        XCTAssertEqual(decoded.text, input)
        let invalid = await runner.execute(ScriptJob(code: "return base64.decode(input)", text: "%%%"))
        XCTAssertTrue(invalid.error?.contains("Base64") == true)
        let json = #"{"n":9007199254740993,"n":1e400,"array":[-0,{},true,"A B","\"","\u1234"]}"#
        let formatted = await runner.execute(ScriptJob(code: "return json.format(input)", text: json))
        XCTAssertTrue(formatted.text?.contains("9007199254740993") == true)
        let original = await runner.execute(
            ScriptJob(code: "return json.compact(input)", text: try XCTUnwrap(formatted.text)))
        XCTAssertEqual(original.text, json)
        let broken = await runner.execute(ScriptJob(code: "return json.format(input)", text: "{x}"))
        XCTAssertTrue(broken.error?.contains("JSON") == true)
    }
    func testIsolatedScriptAndFailures() async throws {
        let runner = try worker()
        let source =
            "return [typeof fetch,typeof ObjC,typeof process,typeof require,typeof window,typeof XMLHttpRequest].join(',')"
        let isolated = await runner.execute(ScriptJob(code: source, text: ""))
        XCTAssertEqual(isolated.text, Array(repeating: "undefined", count: 6).joined(separator: ","))
        let input = "');throw new Error('数据被执行'); //"
        let echo = await runner.execute(ScriptJob(code: "return input", text: input))
        XCTAssertEqual(echo.text, input)
        let invalid = await runner.execute(ScriptJob(code: "throw Error('错误')", text: ""))
        XCTAssertTrue(invalid.error?.contains("错误") == true)
        let big = await runner.execute(ScriptJob(code: "return '汉'.repeat(1500000)", text: ""))
        XCTAssertTrue(big.error?.contains("4 MiB") == true)
        let loop = try await worker(timeout: 0.45).execute(ScriptJob(code: "while (true) {}", text: ""))
        XCTAssertTrue(loop.error?.contains("超时") == true)
        let task = Task { await runner.execute(ScriptJob(code: "while (true) {}", text: "")) }
        try await Task.sleep(for: .milliseconds(100))
        task.cancel()
        let stopped = await task.value
        XCTAssertTrue(stopped.error?.contains("停止") == true)
    }

    @MainActor func testManagementAndValidation() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = try LibraryStore(root: root)
        let controller = ScriptController(store: store)
        var script = UserScript(name: "清理", code: "return input.trim()", enabled: false)
        try controller.commit([script])
        XCTAssertEqual(ScriptController(store: store).scripts, [script])
        XCTAssertThrowsError(try controller.commit([script, UserScript(name: "清理")]))
        script.name = " "
        XCTAssertThrowsError(try controller.commit([script]))
        try controller.commit([])
        XCTAssertTrue(ScriptController(store: store).scripts.isEmpty)
    }
}

extension IntelligenceScriptTests {
    func testPairedBase64Limit() async throws {
        let runner = try worker()
        let raw = String(repeating: "汉", count: 1024 * 1024)
        let encoded = await runner.execute(ScriptJob(code: "return base64.encode(input)", text: raw))
        let text = try XCTUnwrap(encoded.text)
        XCTAssertEqual(text.utf8.count, ScriptWorker.outputLimit)
        let decoded = await runner.execute(ScriptJob(code: "return base64.decode(input)", text: text))
        XCTAssertTrue(decoded.text == raw)
        let over = await runner.execute(ScriptJob(code: "return base64.encode(input)", text: raw + "y"))
        XCTAssertTrue(over.error?.contains("超过") == true)
        for bad in ["/w==", "7aCA", "wIA=", "8J8="] {
            let invalid = await runner.execute(ScriptJob(code: "return base64.decode(input)", text: bad))
            XCTAssertTrue(invalid.error?.contains("UTF-8") == true)
        }
    }
}

private actor ControlledScriptRunner: ScriptExecuting {
    private(set) var calls = 0
    private var pending: CheckedContinuation<ScriptResult, Never>?
    func execute(_ job: ScriptJob) async -> ScriptResult {
        calls += 1
        return await withCheckedContinuation { pending = $0 }
    }
    func finish(_ text: String) {
        pending?.resume(returning: ScriptResult(text: text))
        pending = nil
    }
}

extension IntelligenceScriptTests {
    @MainActor func testMissingDisabledAndStaleScriptsDoNotRunAutomatically() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let runner = ControlledScriptRunner()
        let c = ScriptController(store: try LibraryStore(root: root), runner: runner)
        let initial = UserScript(name: "处理", code: "return input.trim()")
        try c.commit([initial])
        let missing = c.editor("原文", script: "已删除的脚本")
        XCTAssertNotNil(missing.error)
        missing.run()
        XCTAssertFalse(missing.running)
        XCTAssertEqual(missing.input, "原文")
        let stale = c.editor("原文", script: initial.name)
        var disabled = initial
        disabled.enabled = false
        try c.commit([disabled])
        stale.run()
        XCTAssertFalse(stale.running)
        XCTAssertFalse(stale.save())
        XCTAssertEqual(c.scripts, [disabled])
        let off = c.editor("原文", script: initial.name)
        off.run()
        XCTAssertNotNil(off.error)
        let calls = await runner.calls
        XCTAssertEqual(calls, 0)
    }
    @MainActor func testLateScriptReplyCannotOverwriteNewInput() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let runner = ControlledScriptRunner()
        let c = ScriptController(store: try LibraryStore(root: root), runner: runner)
        c.onCopy = { _ in XCTFail("不能自动复制") }
        c.onAI = { _ in XCTFail("不能自动发送") }
        let editor = c.editor("第一段")
        editor.run()
        for _ in 0..<100 {
            if await runner.calls > 0 { break }
            try await Task.sleep(for: .milliseconds(5))
        }
        let calls = await runner.calls
        XCTAssertEqual(calls, 1)
        editor.input = "稍后修改"
        await runner.finish("过期结果")
        try await Task.sleep(for: .milliseconds(10))
        XCTAssertNil(editor.output)
        XCTAssertEqual(editor.input, "稍后修改")
        XCTAssertFalse(editor.running)
    }
}
