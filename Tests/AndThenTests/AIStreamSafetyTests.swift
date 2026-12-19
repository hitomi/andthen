import Foundation
import XCTest
@testable import AndThen

private struct StreamCredentials: AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? { nil }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { XCTFail() }
}

private actor StreamFragments {
    var text = ""
    func add(_ value: String) { text += value }
}

/// Every request is intercepted here. The response is made entirely in memory.
private final class StreamFixture: URLProtocol {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func stopLoading() {}
    override func startLoading() {
        let url = request.url!
        let kind = url.lastPathComponent
        let json = kind.hasPrefix("json")
        let response = HTTPURLResponse(url: url, statusCode: Int(kind) ?? 200, httpVersion: "HTTP/1.1",
            headerFields: ["Content-Type": json ? "application/json" : "text/event-stream; charset=utf-8"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        func send(_ value: String) { client?.urlProtocol(self, didLoad: Data(value.utf8)) }
        let part = "data: {\"choices\":[{\"delta\":{\"content\":\"海🌊\"}}]}\r\n\r\n"
        let done = "data: [DONE]\r\n\r\n"
        switch kind {
        case "400", "422":
            send(#"{"error":{"message":"sensitive"}}"#)
        case "delayedAnswer":
            let metadata = "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"sensitive\"}}]}\n\n"
            for _ in 0..<256 { send(metadata) }
            send(part + done)
        case "jsonOK":
            send(#"{"choices":[{"message":{"content":"完整"}}]}"#)
        case "jsonError":
            send(#"{"error":{"message":"sensitive","code":401},"choices":[{"message":{"content":"错误"}}]}"#)
        case "jsonLimit":
            send(#"{"choices":[{"message":{"content":"海🌊"},"finish_reason":"length"}]}"#)
        case "jsonBroken":
            send("{\"choices\":[{\"message\":{\"content\":\"未\n闭合\"}}]}")
        case "multiline":
            send("\u{FEFF}: stream\r\nevent: message\r\ndata: {\"choices\":\r\n")
            send("data: [{\"delta\":{\"content\":\"海🌊\"}}]}\r\n\r\n" + done)
        case "inlineError":
            send(part + "data: {\"choices\":[],\"error\":{\"code\":429,\"message\":\"sensitive\"}}\n\n" + done)
        case "choiceError":
            send(part + "data: {\"choices\":[{\"error\":{\"type\":\"model_not_found\"}}]}\n\n" + done)
        case "lateError":
            send(part + "data: {\"choices\":[{\"finish_reason\":\"stop\"}]}\n\n")
            send("data: {\"error\":{\"code\":\"invalid_api_key\",\"message\":\"sensitive\"}}\n\n" + done)
        case "namedError":
            send(part + "event: error\ndata: {\"choices\":[]}\n\n" + done)
        case "timeout":
            send(part)
            client?.urlProtocol(self, didFailWithError: URLError(.timedOut))
            return
        case "incomplete":
            send(part + "data: {\"choices\":[{\"finish_reason\":\"length\"}]}\n\n" + done)
        case "abrupt":
            send(part)
        case "metadata":
            send(part + "data: {\"choices\":[{\"finish_reason\":\"stop\"}]}\n\n")
            send("data: {\"choices\":[],\"usage\":{\"total_tokens\":33},\"error\":null}\n\n" + done)
        default: XCTFail("未预期的替身请求")
        }
        client?.urlProtocolDidFinishLoading(self)
    }
}

final class AIStreamSafetyTests: XCTestCase {
    private func run(_ kind: String, cancel: Bool = false, direct: Bool? = nil) async -> (String, String?) {
        let target = AITarget(serviceID: UUID(), service: "模拟", url: URL(string: "https://in-memory.invalid/" + kind)!,
                              model: AIModel(name: "测试"), directAnswer: direct)
        let request = AIRequest(target: target, history: [], prompt: AIPrompt(before: "测试"))
        let fragments = StreamFragments()
        let task = Task {
            try await AIHTTPTransport(protocolClass: StreamFixture.self).complete(request, credentials: StreamCredentials()) {
                await fragments.add($0)
                if cancel { withUnsafeCurrentTask { $0?.cancel() } }
            }
        }
        do {
            try await task.value
            return (await fragments.text, nil)
        } catch is CancellationError {
            return (await fragments.text, "已取消")
        } catch {
            XCTAssertFalse(error.localizedDescription.contains("sensitive"))
            return (await fragments.text, error.localizedDescription)
        }
    }

    func testRejectedDirectOptionExplainsHowToRestoreDefault() async {
        for code in ["400", "422"] {
            let (text, issue) = await run(code, direct: true)
            XCTAssertTrue(text.isEmpty)
            XCTAssertTrue(issue?.contains("服务默认") == true)
            let (_, plain) = await run(code)
            XCTAssertFalse(plain?.contains("直接回答") == true)
        }
    }

    func testMetadataDoesNotReachTheAnswerBeforeVisibleContent() async {
        let (text, issue) = await run("delayedAnswer")
        XCTAssertEqual(text, "海🌊")
        XCTAssertNil(issue)
    }

    func testHTTP200ProviderErrorsNeverCompleteOrLeakServerMessages() async {
        for (kind, expected) in [("jsonError", "认证"), ("inlineError", "限流"), ("namedError", "失败"),
                                 ("choiceError", "模型"), ("lateError", "认证")] {
            let (text, issue) = await run(kind)
            XCTAssertEqual(text, kind == "jsonError" ? "" : "海🌊", kind)
            XCTAssertTrue(issue?.contains(expected) == true, "\(kind) \(issue ?? "成功")")
        }
    }

    func testStopDuringLastDeliveryCannotReportSuccess() async {
        for kind in ["metadata", "jsonOK"] {
            let (text, issue) = await run(kind, cancel: true)
            XCTAssertEqual(text, kind == "jsonOK" ? "完整" : "海🌊")
            XCTAssertEqual(issue, "已取消")
        }
    }

    func testFramingAndUsageTrailersPreserveOnlyTheAnswer() async {
        for kind in ["metadata", "multiline"] {
            let (text, issue) = await run(kind)
            XCTAssertNil(issue, kind)
            XCTAssertEqual(text, "海🌊", kind)
        }
        let (text, issue) = await run("jsonBroken")
        XCTAssertNotNil(issue)
        XCTAssertTrue(text.isEmpty)
    }

    func testTruncationAndTimeoutCannotComplete() async {
        for (kind, expected) in [("abrupt", "中断"), ("incomplete", "未完整"), ("jsonLimit", "未完整"), ("timeout", "超时")] {
            let (text, issue) = await run(kind)
            XCTAssertTrue(issue?.contains(expected) == true, "\(kind) \(issue ?? "成功")")
            if kind != "timeout" { XCTAssertEqual(text, "海🌊") }
        }
    }
}
