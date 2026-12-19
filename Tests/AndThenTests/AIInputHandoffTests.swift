import XCTest

@testable import AndThen

private struct HandoffVault: AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? { nil }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws {}
}

private actor HandoffTransport: AITransport {
    private(set) var requests = [AIRequest]()
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        requests.append(request)
        await receive("离线测试")
    }
}

final class AIInputHandoffTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private let service = HandoffTransport()
    private let template = AITemplate(
        name: "核对来源", body: "{{text}} | {{app}} | {{url}} | {{clipboard}} | {{input}}")

    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }

    @MainActor private func makeDraft() throws -> (AIController, AISession) {
        let c = AIController(store: try LibraryStore(root: root), credentials: HandoffVault(), transport: service)
        var settings = c.settings
        settings.services = ["a", "b"].map {
            AIService(name: $0, address: "https://\($0).invalid", models: [AIModel(name: "text")])
        }
        settings.defaultModelID = settings.targets[0].id
        settings.templates.append(template)
        try c.saveSettings(settings)
        c.readClipboard = { ("另一个事件", "程序乙") }
        let s = c.makeSession(
            AIInput(text: "选文 {{image}}", origin: "专用复制", app: "程序甲", url: "https://a.invalid/page"),
            templateID: template.id)
        s.question = "甲"
        return (c, s)
    }

    @MainActor func testClipboardReadCannotReplaceNewServiceReview() async throws {
        let (c, s) = try makeDraft()
        let next = c.settings.targets[1].id
        c.readClipboard = { [unowned c] in
            c.switchModel(s, to: next)
            return ("旧操作读到的内容", "新来源")
        }
        c.request(s)
        let review = try XCTUnwrap(s.review)
        XCTAssertTrue(review.switching)
        XCTAssertEqual(review.target.id, next)
        XCTAssertFalse(review.prompt.text.contains("旧操作读到的内容"))
        XCTAssertFalse(s.busy)
    }

    @MainActor func testClipboardReadChangingTemplateCannotMixTwoDrafts() async throws {
        let (c, s) = try makeDraft()
        let replacement = try XCTUnwrap(c.templates.first { $0.name == "翻译" })
        c.readClipboard = { [unowned c] in
            c.choose(replacement, for: s)
            return ("额外内容", "乙")
        }
        c.request(s)
        XCTAssertNil(s.review)
        XCTAssertNotNil(s.error)
        XCTAssertFalse(s.busy)
        c.readClipboard = {
            XCTFail("翻译不读取剪贴板")
            return (nil, nil)
        }
        c.request(s)
        XCTAssertEqual(s.review?.sources, ["程序甲"])
        XCTAssertEqual(s.review?.prompt.text, "将下文译成简体中文，保留段落和代码。只输出译文。\n选文 {{image}}")
    }

    @MainActor func testChangedQuestionDuringReviewIsNeverErasedOrSentWithoutReview() async throws {
        let (c, s) = try makeDraft()
        c.request(s)
        XCTAssertEqual(s.review?.prompt.text, "选文 {{image}} | 程序甲 | https://a.invalid/page | 另一个事件 | 甲")
        s.question = "乙"
        c.confirm(s)
        for _ in 0..<200 where s.busy { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertNil(s.conversation)
        XCTAssertEqual(s.question, "乙")
        XCTAssertNotNil(s.error)
        let sent = await service.requests
        XCTAssertTrue(sent.isEmpty)
    }

    @MainActor func testQueuedMenuCannotRedirectPendingConfirmation() async throws {
        let (c, s) = try makeDraft()
        c.request(s)
        let original = try XCTUnwrap(s.review)
        c.switchModel(s, to: c.settings.targets[1].id)
        XCTAssertEqual(s.review?.id, original.id)
        c.choose(try XCTUnwrap(c.templates.first), for: s)
        XCTAssertEqual(s.template, template)
    }
}

extension AIInputHandoffTests {
    @MainActor func testExplicitPasteOnlyReadsCurrentEmptyDraftAndClearsPreviousURL() async throws {
        let (c, s) = try makeDraft()
        let retired = c.makeSession(AIInput())
        c.discardDraft(retired.id)
        var reads = 0
        c.readClipboard = {
            reads += 1
            return ("另一份文字", "应用乙")
        }
        c.pasteText(in: s)
        c.pasteText(in: retired)
        XCTAssertEqual(reads, 0)
        let empty = c.makeSession(AIInput(origin: "快捷键", app: "甲", url: "https://a.invalid/page"))
        c.pasteText(in: empty)
        c.pasteText(in: empty)
        XCTAssertEqual(reads, 1)
        XCTAssertEqual(empty.input.text, "另一份文字")
        XCTAssertEqual(empty.input.app, "应用乙")
        XCTAssertNil(empty.input.url)
        empty.question = "翻译"
        c.request(empty)
        XCTAssertEqual(empty.review?.sources, ["应用乙"])
    }

    @MainActor func testExplicitPasteDoesNotOverwriteNewSelectionDuringProviderRead() async throws {
        let (c, _) = try makeDraft()
        let empty = c.makeSession(AIInput(origin: "快捷键"))
        c.readClipboard = {
            empty.input = AIInput(text: "更新的选文", origin: "划词", app: "甲", url: "https://a.invalid/page")
            return ("迟到的文字", "乙")
        }
        c.pasteText(in: empty)
        XCTAssertEqual(empty.input.text, "更新的选文")
        XCTAssertEqual(empty.input.app, "甲")
        XCTAssertEqual(empty.input.url, "https://a.invalid/page")
        XCTAssertNotNil(empty.error)
    }

    @MainActor func testNestedSubmissionReadsOnlyOnceAndSendsReviewedSnapshot() async throws {
        let (c, s) = try makeDraft()
        var reads = 0
        c.readClipboard = { [unowned c] in
            reads += 1
            if reads == 1 { c.request(s) }
            return ("读到第\(reads)次", "乙")
        }
        c.request(s)
        let plan = try XCTUnwrap(s.review)
        XCTAssertEqual(reads, 1)
        XCTAssertEqual(plan.prompt.text, "选文 {{image}} | 程序甲 | https://a.invalid/page | 读到第1次 | 甲")
        c.readClipboard = {
            XCTFail("确认不得重读")
            return (nil, nil)
        }
        c.confirm(s)
        for _ in 0..<200 where s.busy { try await Task.sleep(for: .milliseconds(10)) }
        let sent = await service.requests
        XCTAssertEqual(sent.map(\.prompt), [plan.prompt])
        XCTAssertEqual(sent.map(\.target), [plan.target])
    }
}
