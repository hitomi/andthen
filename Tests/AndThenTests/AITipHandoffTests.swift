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
        try await waitUntil { !session.busy }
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

    func testDirectAndPickedTemplatesUseNondefaultServiceDirectly() async throws {
        try await isolated { ai, transport in
            let template = ai.templates[1]
            let direct = ai.makeSession(input, templateID: template.id)
            let panel = ai.makeTextPanel(for: direct, near: .zero, visibleFrame: screen)
            defer { panel.close() }
            let picked = ai.makeSession(input)
            ai.runTextAction(template, in: picked)
            for session in [direct, picked] {
                try await waitForCompletion(session)
                XCTAssertEqual(session.history.first?.target.id, template.modelID)
                XCTAssertEqual(session.history.count, 1)
            }
            XCTAssertEqual(direct.history.first?.prompt, picked.history.first?.prompt)
            let count = await transport.count
            XCTAssertEqual(count, 2)
        }
    }

    func testSameEndpointKeepsOneClickAcrossDifferentModels() async throws {
        try await isolated { ai, transport in
            var settings = ai.settings
            settings.services[0].models.append(AIModel(name: "另一模型"))
            settings.templates[1].modelID = settings.services[0].models.last?.id
            try ai.saveSettings(settings)
            let first = ai.makeSession(input, templateID: ai.templates[0].id)
            ai.request(first)
            XCTAssertTrue(first.busy)
            try await waitForCompletion(first)
            let next = ai.makeSession(input, templateID: ai.templates[1].id)
            let panel = ai.makeTextPanel(for: next, near: .zero, visibleFrame: screen)
            defer { panel.close() }
            XCTAssertTrue(next.busy)
            try await waitForCompletion(next)
            XCTAssertEqual(next.history.first?.target.model.name, "另一模型")
            let count = await transport.count
            XCTAssertEqual(count, 2)
        }
    }

    func testMoreTemplatesUsesUpdatedDefaultWithoutSendingOnSwitch() async throws {
        try await isolated { ai, transport in
            let s = ai.makeSession(input)
            let tip = ai.makeTextPanel(for: s, near: .zero, visibleFrame: screen)
            defer { tip.close() }
            var settings = ai.settings
            settings.defaultModelID = settings.targets[1].id
            try ai.saveSettings(settings)
            XCTAssertEqual(s.targetID, settings.defaultModelID)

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
            let calls = await transport.count
            XCTAssertEqual(calls, 0)
            ai.request(editor)
            try await waitForCompletion(editor)
            let row = try XCTUnwrap(ai.store.item(id: s.id))
            let conversation = try AIConversation.decode(row)
            XCTAssertEqual(conversation.origin, input.origin)
            XCTAssertEqual(conversation.turns.count, 1)
            XCTAssertEqual(conversation.turns.first?.prompt.text, "海岸 {{clipboard}}\n译成英文")
            XCTAssertEqual(conversation.turns.first?.target.id, settings.defaultModelID)
            XCTAssertEqual(conversation.turns.first?.sources, ["示例"])
            let submittedCalls = await transport.count
            XCTAssertEqual(submittedCalls, 1)
        }
    }

    func testExpandingDraftDoesNotSendUntilRequested() async throws {
        try await isolated { ai, transport in
            let s = ai.makeSession(input)
            let tip = ai.makeTextPanel(for: s, near: .zero, visibleFrame: screen)
            defer { tip.close() }
            let panel = try XCTUnwrap(ai.makeQuickPanel(for: s))
            defer { panel.close() }
            s.question = "提取要点"
            ai.expand(s)
            XCTAssertFalse(s.quick)
            XCTAssertNil(panel.onClose)
            XCTAssertEqual(ai.activeDraftID, s.id)
            XCTAssertEqual(ai.session(item: nil, draftID: s.id)?.question, s.question)
            XCTAssertNil(ai.makeQuickPanel(for: s))
            let calls = await transport.count
            XCTAssertEqual(calls, 0)
            ai.request(s)
            try await waitForCompletion(s)
            XCTAssertEqual(s.history.first?.prompt.text, "海岸 {{clipboard}}\n提取要点")
        }
    }

    func testDelayedMoreActionCannotDisplaceAnotherPickerOrRequest() async throws {
        try await isolated { ai, _ in
            let first = ai.makeSession(input)
            let old = ai.makeTextPanel(for: first, near: .zero, visibleFrame: screen)
            defer { old.close() }
            let other = ai.makeSession(AIInput(text: "另一段", origin: "专用复制"))
            let current = ai.makeTextPanel(for: other, near: .zero, visibleFrame: screen)
            defer { current.close() }
            XCTAssertNil(ai.makeQuickPanel(for: first))
            ai.runTextAction(ai.templates[0], in: other)
            XCTAssertTrue(other.busy)
            XCTAssertNil(ai.makeQuickPanel(for: other))
            XCTAssertNotNil(current.onDismiss)
            try await waitForCompletion(other)
            XCTAssertEqual(other.history.count, 1)
            XCTAssertTrue(other.history.first?.prompt.text.contains("另一段") == true)
        }
    }
}
