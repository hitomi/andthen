import AppKit
import Combine
import Synchronization
import XCTest

@testable import AndThen

// Optional end-to-end exercise. It never uses the user's service configuration,
// system pasteboard, Keychain, or library. No model is downloaded.
private struct LocalCredentials: AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? {
        guard endpoint.absoluteString == "http://127.0.0.1:11434/v1/chat/completions" else {
            throw AIError("测试只允许本机 Ollama")
        }
        return nil
    }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws {
        throw AIError("本地验收不写入密钥")
    }
}

/// Time only the first decoded answer chunk, never the response payload.
private final class TimedLoopback: AITransport {
    let first = Mutex<ContinuousClock.Instant?>(nil)

    func complete(
        _ request: AIRequest, credentials: any AICredentials,
        receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        guard request.target.directAnswer == true,
              request.target.address == "http://127.0.0.1:11434/v1/chat/completions"
        else { throw AIError("应当只向本机发送直接回答请求") }
        try await AIHTTPTransport().complete(request, credentials: credentials) { text in
            self.first.withLock { if $0 == nil { $0 = .now } }
            await receive(text)
        }
    }
}

@MainActor final class OllamaTests: XCTestCase {
    private func settle(_ stage: String, _ session: AISession, controller: AIController) async throws -> AITurn {
        let start = ContinuousClock.now
        let deadline = start.advanced(by: .seconds(120))
        var firstText: Duration?
        while session.busy && ContinuousClock.now < deadline {
            if firstText == nil, let latest = session.history.last, latest.status == .running, !latest.answer.isEmpty {
                firstText = start.duration(to: .now)
            }
            try await Task.sleep(for: .milliseconds(30))
        }
        let observed = firstText.map { String(describing: $0) } ?? "未采到中间正文"
        print("Ollama stage \(stage) · first observed text=\(observed) · elapsed=\(start.duration(to: .now))")
        if session.busy {
            controller.stop(session)
            throw AIError("本地推理超时（\(stage)）")
        }
        XCTAssertNil(session.error)
        XCTAssertFalse(session.unsaved)
        let turn = try XCTUnwrap(session.history.last)
        XCTAssertEqual(turn.status, .complete, turn.failure ?? "未完成")
        XCTAssertFalse(turn.answer.aiTrimmed.isEmpty)
        return turn
    }

    func testLocalStreamFollowupRetryVisionAndReopen() async throws {
        try XCTSkipUnless(
            ProcessInfo.processInfo.environment["ANDTHEN_TEST_OLLAMA"] == "1",
            "仅在显式启用时请求本机 qwen3.5:0.8b")
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(
            "AndThen-Ollama-" + UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let model = AIModel(name: "qwen3.5:0.8b", maxImages: 1)
        let service = AIService(name: "Ollama", address: "http://127.0.0.1:11434/v1", models: [model])
        let text = AITemplate(name: "本地复述", body: "原样输出以下两行，不解释。\n{{text}}")
        let vision = AITemplate(name: "色彩", body: "图中纯色是什么颜色？只回答一个颜色名。{{image}}")
        let sample = "AndThen 569\n杭州东站"
        let image = try CaptureBitmap.context(CGSize(width: 192, height: 192))
        // Use explicit sRGB primaries so a device profile cannot change the sample.
        image.setFillColor(CaptureColor(red: 1, green: 0, blue: 0).color)
        image.fill(CGRect(x: 0, y: 0, width: 192, height: 192))
        let png = try CaptureBitmap.png(XCTUnwrap(image.makeImage()))
        XCTAssertEqual(try CaptureBitmap.pixel(CaptureBitmap.image(png), x: 96, yFromTop: 96)?.hex, "#FF0000")
        var snapshot: [AITurn] = []
        let id: UUID
        let imageID: UUID
        do {
            let store = try LibraryStore(root: root)
            let controller = AIController(
                store: store, credentials: LocalCredentials(), transport: AIHTTPTransport())
            defer { controller.cancelAll() }
            controller.readClipboard = {
                XCTFail("不应读取剪贴板")
                return (nil, nil)
            }
            var settings = controller.settings
            settings.services = [service]
            settings.defaultModelID = model.id
            settings.templates = [text, vision]
            try controller.saveSettings(settings)
            let session = controller.makeSession(AIInput(text: sample, origin: "剪贴板"), templateID: text.id)
            id = session.id
            var fragments = Set<String>()
            let observer = session.$conversation.sink { conversation in
                if let turn = conversation?.turns.first, turn.status == .running, !turn.answer.isEmpty {
                    fragments.insert(turn.answer)
                }
            }
            defer { observer.cancel() }
            controller.request(session)
            XCTAssertEqual(session.review?.target.url, service.endpoint)
            XCTAssertTrue(try store.items(kind: .conversation).isEmpty)
            controller.confirm(session)
            let first = try await settle("首轮", session, controller: controller)
            XCTAssertTrue(first.prompt.text.contains(sample))
            XCTAssertGreaterThan(fragments.count, 1)
            session.question = "上一条的三位数字是什么？只回答数字。"
            controller.request(session)
            if session.review != nil { controller.confirm(session) }
            let second = try await settle("追问", session, controller: controller)
            XCTAssertEqual(second.context, [first.id])
            controller.request(session, retry: first)
            XCTAssertEqual(session.review?.prompt, first.prompt)
            controller.confirm(session)
            let retry = try await settle("重试", session, controller: controller)
            XCTAssertEqual(retry.retryOf, first.id)
            XCTAssertEqual(retry.context, first.context)
            XCTAssertEqual(Set(session.history.map(\.id)).count, 3)
            snapshot = session.history

            let other = controller.makeSession(
                AIInput(images: [AIImage(data: png)], origin: "截图"), templateID: vision.id)
            imageID = other.id
            controller.request(other)
            if other.review != nil { controller.confirm(other) }
            let result = try await settle("图片", other, controller: controller)
            XCTAssertEqual(result.prompt.images.count, 1)
            print(
                "Ollama · fragments=\(fragments.count) · echo=\(first.answer.contains("569")) · context=\(second.answer.contains("569")) · red=\(result.answer.contains("红") || result.answer.lowercased().contains("red"))"
            )
        }
        let reopened = try LibraryStore(root: root)
        let history = try XCTUnwrap(reopened.item(id: id))
        let restored = AIController(store: reopened, credentials: LocalCredentials(), transport: AIHTTPTransport())
        XCTAssertEqual(restored.session(item: history, draftID: nil)?.history, snapshot)
        XCTAssertEqual(try reopened.items(kind: .conversation, query: "杭州东站").map(\.id), [id])
        let picture = try AIConversation.decode(XCTUnwrap(reopened.item(id: imageID)))
        XCTAssertEqual(try reopened.image(id: XCTUnwrap(picture.imageIDs.first)), png)
    }
}

extension OllamaTests {
    func testDirectTextActionsUsingHiddenPanels() async throws {
        try XCTSkipUnless(ProcessInfo.processInfo.environment["ANDTHEN_TEST_OLLAMA"] == "1",
                          "仅在显式启用时请求本机 qwen3.5:0.8b")
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = try LibraryStore(root: root)
        let transport = TimedLoopback()
        let controller = AIController(store: store, credentials: LocalCredentials(), transport: transport)
        defer { controller.cancelAll() }
        let model = AIModel(name: "qwen3.5:0.8b", directAnswers: .textTools)
        let service = AIService(name: "本机", address: "http://127.0.0.1:11434/v1", models: [model])
        try controller.saveSettings(AISettings(services: [service], defaultModelID: model.id))
        controller.readClipboard = { XCTFail("不能读取剪贴板"); return (nil, nil) }
        let samples = ["First light on the coast.", "展览上午 9 点开门，下午 5 点闭馆。周二休息。"]
        for (template, sample) in zip(AITemplate.defaults.prefix(2), samples) {
            let session = controller.makeSession(AIInput(text: sample, origin: "划词"), templateID: template.id)
            transport.first.withLock { $0 = nil }
            var published: ContinuousClock.Instant?
            let observe = session.$conversation.sink { current in
                if published == nil, current?.turns.first?.answer.isEmpty == false { published = .now }
            }
            defer { observe.cancel() }
            let start = ContinuousClock.now
            let panel = controller.makeTextPanel(for: session, near: CGRect(x: 90, y: 80, width: 60, height: 20))
            defer { panel.close() }
            XCTAssertFalse(panel.isVisible)
            if session.review != nil { controller.confirm(session) }
            let turn = try await settle(template.name, session, controller: controller)
            let received = try XCTUnwrap(transport.first.withLock { $0 })
            let visible = try XCTUnwrap(published)
            XCTAssertGreaterThanOrEqual(visible, received)
            XCTAssertEqual(turn.target.directAnswer, true)
            XCTAssertEqual(session.history.count, 1)
            let row = try XCTUnwrap(store.item(id: session.id))
            XCTAssertEqual(try AIConversation.decode(row).turns, [turn])
            print("Direct tip \(template.name) · first=\(start.duration(to: received)) · publish=\(received.duration(to: visible))")
        }
    }
}
