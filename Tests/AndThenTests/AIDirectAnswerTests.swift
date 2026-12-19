import AppKit
import XCTest
@testable import AndThen

private struct DirectAnswerVault: AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? { nil }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { XCTFail("本测试不写入凭据") }
}

private actor DirectAnswerProbe: AITransport {
    var bodies = [Data]()
    private var chunks = ["海岸"]
    func reply(_ chunks: [String]) { self.chunks = chunks }
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        bodies.append(try request.body())
        for chunk in chunks { await receive(chunk) }
    }
}

@MainActor final class AIDirectAnswerTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private let transport = DirectAnswerProbe()

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    private func open() throws -> AIController {
        try AIController(store: LibraryStore(root: root), credentials: DirectAnswerVault(), transport: transport)
    }

    private func configure(_ controller: AIController, _ mode: AIModel.DirectAnswers?) throws {
        var settings = controller.settings
        if settings.services.isEmpty {
            let model = AIModel(name: "coast")
            settings.services = [AIService(name: "测试", address: "https://example.invalid/v1", models: [model])]
            settings.defaultModelID = model.id
        }
        settings.services[0].models[0].directAnswers = mode
        try controller.saveSettings(settings)
    }

    private func complete(_ session: AISession, _ controller: AIController) async throws -> AITurn {
        if session.review != nil { controller.confirm(session) }
        for _ in 0..<300 where session.busy { try await Task.sleep(for: .milliseconds(5)) }
        XCTAssertFalse(session.busy)
        XCTAssertNil(session.error)
        let turn = try XCTUnwrap(session.history.last)
        XCTAssertEqual(turn.status, .complete)
        return turn
    }

    private func modes() async throws -> [String?] {
        try await transport.bodies.map { data in
            let json = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
            XCTAssertEqual(json["model"] as? String, "coast")
            XCTAssertEqual(json["stream"] as? Bool, true)
            if json.keys.contains("reasoning_effort") {
                return try XCTUnwrap(json["reasoning_effort"] as? String)
            }
            XCTAssertEqual(Set(json.keys), ["model", "stream", "messages"])
            return nil
        }
    }

    func testOldModelAndHistoryDoNotOptInWhenPreferencesChange() async throws {
        let controller = try open()
        try configure(controller, nil)
        let session = controller.makeSession(AIInput(text: "first light", origin: "划词"),
                                             templateID: AITemplate.defaults[0].id)
        controller.request(session)
        let first = try await complete(session, controller)
        let encoded = try JSONEncoder().encode(first)
        let json = try XCTUnwrap(JSONSerialization.jsonObject(with: encoded) as? [String: Any])
        let target = try XCTUnwrap(json["target"] as? [String: Any])
        let model = try XCTUnwrap(target["model"] as? [String: Any])
        XCTAssertNil(target["directAnswer"])
        XCTAssertNil(model["directAnswers"])
        let original = try JSONDecoder().decode(AITurn.self, from: encoded)
        try configure(controller, .all)
        controller.request(session, retry: original)
        XCTAssertEqual(session.review?.reason, "确认重试")
        _ = try await complete(session, controller)
        session.question = "换个说法"
        controller.request(session)
        _ = try await complete(session, controller)
        let sent = try await modes()
        XCTAssertEqual(sent, [nil, nil, "none"])
    }

    func testOnlyFirstTextActionRequestsDirectOutputAndRetryRestoresIt() async throws {
        _ = NSApplication.shared
        let controller = try open()
        try configure(controller, .textTools)
        let reopened = try open()
        XCTAssertEqual(reopened.settings.services.first?.models.first?.directAnswers, .textTools)
        let s = reopened.makeSession(AIInput(text: "coast", origin: "剪贴板"),
                                     templateID: AITemplate.defaults[1].id)
        let panel = reopened.makeTextPanel(for: s, near: CGRect(x: 200, y: 180, width: 42, height: 14))
        defer { panel.close() }
        XCTAssertFalse(panel.isVisible)
        XCTAssertNotNil(s.review)
        let first = try await complete(s, reopened)
        XCTAssertEqual(first.target.directAnswer, true)
        s.question = "再解释一句"
        reopened.request(s)
        XCTAssertNil(s.review)
        let next = try await complete(s, reopened)
        XCTAssertEqual(next.context, [first.id])
        XCTAssertNil(next.target.directAnswer)
        try configure(reopened, nil)
        let store = try LibraryStore(root: root)
        let history = try XCTUnwrap(store.item(id: s.id))
        let restored = try open()
        let session = try XCTUnwrap(restored.session(item: history, draftID: nil))
        restored.request(session, retry: first)
        XCTAssertEqual(session.review?.target.directAnswer, true)
        let retry = try await complete(session, restored)
        XCTAssertEqual(retry.retryOf, first.id)
        XCTAssertEqual(retry.prompt, first.prompt)
        let sent = try await modes()
        XCTAssertEqual(sent, ["none", nil, "none"])
    }

    func testFreeQuestionsAndAdditionalInputKeepProviderDefault() async throws {
        let controller = try open()
        try configure(controller, .textTools)
        var settings = controller.settings
        let custom = AITemplate(name: "翻译", body: "{{input}} {{text}}")
        let quick = AITemplate(name: "改写", body: "{{text}}")
        settings.templates = [custom, quick]
        try controller.saveSettings(settings)
        for id in [nil, custom.id, quick.id] {
            let s = controller.makeSession(AIInput(text: "coast", origin: "划词"), templateID: id)
            if id != quick.id { s.question = "解释" }
            controller.request(s)
            _ = try await complete(s, controller)
        }
        let sent = try await modes()
        XCTAssertEqual(sent, [nil, nil, "none"])
    }

    func testWhitespaceAloneDoesNotCompleteOrJoinNextContextButIndentationSurvives() async throws {
        let controller = try open()
        try configure(controller, .textTools)
        let s = controller.makeSession(AIInput(text: "first light", origin: "划词"),
                                       templateID: AITemplate.defaults[0].id)
        var completions = 0
        controller.onCompleted = { completions += 1 }
        await transport.reply([" ", "\r\n", "　", "\t"])
        controller.request(s)
        controller.confirm(s)
        for _ in 0..<300 where s.busy { try await Task.sleep(for: .milliseconds(5)) }
        XCTAssertFalse(s.busy)
        let first = try XCTUnwrap(s.history.first)
        XCTAssertEqual(first.status, .failed)
        XCTAssertNotNil(first.failure)
        XCTAssertFalse(first.hasAnswerText)
        XCTAssertEqual(completions, 0)
        let db = try LibraryStore(root: root)
        let row = try XCTUnwrap(db.item(id: s.id))
        XCTAssertEqual(try AIConversation.decode(row).turns.first?.status, .failed)
        await transport.reply(["    ", "if ready:", "\n", "        pass\n"])
        s.question = "保留缩进"
        controller.request(s)
        let next = try await complete(s, controller)
        XCTAssertTrue(next.context.isEmpty)
        XCTAssertEqual(next.answer, "    if ready:\n        pass\n")
        XCTAssertEqual(completions, 1)
    }
}
