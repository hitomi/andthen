import AppKit
import XCTest

@testable import AndThen

private struct TipHandoffVault: AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? { nil }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { XCTFail("不应写入凭据") }
}

private actor TipHandoffTransport: AITransport {
    private(set) var count = 0
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        count += 1
        await receive("离线答复")
    }
}

@MainActor final class AITipHandoffTests: XCTestCase {
    private let input = AIInput(text: "海岸 {{clipboard}}", origin: "划词", app: "示例", url: "https://demo.invalid")
    private let screen = CGRect(x: -1440, y: 20, width: 1440, height: 900)

    private func waitForCompletion(_ session: AISession) async throws {
        for _ in 0..<150 where session.busy { try await Task.sleep(for: .milliseconds(5)) }
        XCTAssertFalse(session.busy)
        XCTAssertEqual(session.history.last?.status, .complete)
    }

    private func isolated(_ body: (AIController, TipHandoffTransport) async throws -> Void) async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let transport = TipHandoffTransport()
        let ai = AIController(
            store: try LibraryStore(root: root), credentials: TipHandoffVault(), transport: transport)
        defer { ai.cancelAll() }
        ai.readClipboard = {
            XCTFail("选文中的占位符应按原文处理")
            return (nil, nil)
        }
        var settings = ai.settings
        settings.services = [
            AIService(name: "甲", address: "https://one.invalid", models: [AIModel(name: "语言")]),
            AIService(name: "乙", address: "https://two.invalid", models: [AIModel(name: "文字")]),
        ]
        settings.defaultModelID = settings.targets[0].id
        settings.templates[1].modelID = settings.targets[1].id
        try ai.saveSettings(settings)
        try await body(ai, transport)
    }

    func testDirectAndPickedTemplatesBothReviewTrustedNondefaultAddress() async throws {
        try await isolated { ai, transport in
            let template = ai.templates[1]
            let seed = ai.makeSession(input, templateID: template.id)
            ai.request(seed)
            ai.confirm(seed)
            try await waitForCompletion(seed)

            let direct = ai.makeSession(input, templateID: template.id)
            let panel = ai.makeTextPanel(for: direct, near: .zero, visibleFrame: screen)
            defer { panel.close() }
            let picked = ai.makeSession(input)
            ai.runTextAction(template, in: picked)
            for session in [direct, picked] {
                let plan = try XCTUnwrap(session.review)
                XCTAssertEqual(plan.reason, "核对服务地址")
                XCTAssertEqual(plan.target.id, template.modelID)
                XCTAssertFalse(session.busy)
                XCTAssertTrue(session.history.isEmpty)
            }
            XCTAssertEqual(direct.review?.prompt, picked.review?.prompt)
            ai.cancelReview(direct)
            ai.request(direct)
            XCTAssertEqual(direct.review?.reason, "核对服务地址")
            let count = await transport.count
            XCTAssertEqual(count, 1)
        }
    }

    func testTrustedSameEndpointKeepsOneClickAcrossDifferentModels() async throws {
        try await isolated { ai, transport in
            var settings = ai.settings
            settings.services[0].models.append(AIModel(name: "另一模型"))
            settings.templates[1].modelID = settings.services[0].models.last?.id
            try ai.saveSettings(settings)
            let first = ai.makeSession(input, templateID: ai.templates[0].id)
            ai.request(first)
            XCTAssertEqual(first.review?.reason, "首次使用此地址")
            ai.confirm(first)
            try await waitForCompletion(first)
            let next = ai.makeSession(input, templateID: ai.templates[1].id)
            let panel = ai.makeTextPanel(for: next, near: .zero, visibleFrame: screen)
            defer { panel.close() }
            XCTAssertNil(next.review)
            try await waitForCompletion(next)
            XCTAssertEqual(next.history.first?.target.model.name, "另一模型")
            let count = await transport.count
            XCTAssertEqual(count, 2)
        }
    }

    func testMoreTemplatesKeepsReviewAfterDefaultChangesToTrustedAddress() async throws {
        try await isolated { ai, transport in
            let seed = ai.makeSession(input, templateID: ai.templates[1].id)
            ai.request(seed)
            ai.confirm(seed)
            try await waitForCompletion(seed)

            let s = ai.makeSession(input)
            let tip = ai.makeTextPanel(for: s, near: .zero, visibleFrame: screen)
            defer { tip.close() }
            var settings = ai.settings
            settings.defaultModelID = settings.targets[1].id
            try ai.saveSettings(settings)
            XCTAssertTrue(s.destinationChanged)

            let panel = try XCTUnwrap(ai.makeQuickPanel(for: s))
            defer { panel.close() }
            XCTAssertFalse(panel.isVisible)
            XCTAssertNil(tip.onDismiss)
            XCTAssertNil(ai.makeQuickPanel(for: s))
            tip.close()
            let editor = try XCTUnwrap(ai.session(item: nil, draftID: s.id))
            XCTAssertTrue(editor === s)
            XCTAssertEqual(editor.input.url, input.url)
            XCTAssertEqual(editor.input.app, input.app)
            editor.question = "译成英文"
            ai.request(editor)
            let review = try XCTUnwrap(editor.review)
            XCTAssertEqual(review.reason, "核对服务地址")
            XCTAssertEqual(review.target.id, settings.defaultModelID)
            XCTAssertEqual(review.prompt.text, "海岸 {{clipboard}}\n译成英文")
            XCTAssertFalse(editor.busy)
            let calls = await transport.count
            XCTAssertEqual(calls, 1)
            ai.confirm(editor)
            try await waitForCompletion(editor)
            let row = try XCTUnwrap(ai.store.item(id: s.id))
            let conversation = try AIConversation.decode(row)
            XCTAssertEqual(conversation.origin, input.origin)
            XCTAssertEqual(conversation.turns.count, 1)
            XCTAssertEqual(conversation.turns.first?.prompt, review.prompt)
            XCTAssertEqual(conversation.turns.first?.target.url, review.target.url)
            XCTAssertEqual(conversation.turns.first?.sources, ["示例"])
            let confirmedCalls = await transport.count
            XCTAssertEqual(confirmedCalls, 2)
        }
    }

    func testCancelledReviewExpandsSameDraftAndStillRequiresConsent() async throws {
        try await isolated { ai, transport in
            let s = ai.makeSession(input)
            let tip = ai.makeTextPanel(for: s, near: .zero, visibleFrame: screen)
            defer { tip.close() }
            let panel = try XCTUnwrap(ai.makeQuickPanel(for: s))
            defer { panel.close() }
            s.question = "提取要点"
            ai.request(s)
            let review = try XCTUnwrap(s.review)
            ai.cancelReview(s)
            ai.expand(s)
            XCTAssertFalse(s.quick)
            XCTAssertNil(panel.onClose)
            XCTAssertEqual(ai.activeDraftID, s.id)
            XCTAssertEqual(ai.session(item: nil, draftID: s.id)?.question, s.question)
            XCTAssertNil(ai.makeQuickPanel(for: s))
            ai.request(s)
            XCTAssertEqual(s.review?.prompt, review.prompt)
            XCTAssertEqual(s.review?.target.url, review.target.url)
            let calls = await transport.count
            XCTAssertEqual(calls, 0)
        }
    }

    func testDelayedMoreActionCannotDisplaceAnotherPickerOrReview() async throws {
        try await isolated { ai, _ in
            let first = ai.makeSession(input)
            let old = ai.makeTextPanel(for: first, near: .zero, visibleFrame: screen)
            defer { old.close() }
            let other = ai.makeSession(AIInput(text: "另一段", origin: "专用复制"))
            let current = ai.makeTextPanel(for: other, near: .zero, visibleFrame: screen)
            defer { current.close() }
            XCTAssertNil(ai.makeQuickPanel(for: first))
            ai.runTextAction(ai.templates[0], in: other)
            let pending = try XCTUnwrap(other.review)
            XCTAssertNil(ai.makeQuickPanel(for: other))
            XCTAssertNotNil(current.onDismiss)
            XCTAssertEqual(other.review?.id, pending.id)
            XCTAssertTrue(pending.prompt.text.contains("另一段"))
        }
    }
}
