import AppKit
import XCTest

@testable import AndThen

private struct TipWaitStub: AITransport, AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? { throw AIError("不访问凭据") }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { throw AIError("不访问凭据") }
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        await receive("  \n")
        try await Task.sleep(for: .seconds(30))
    }
}

@MainActor final class AITipWaitTests: XCTestCase {
    private func controller() throws -> AIController {
        _ = NSApplication.shared
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try FileManager.default.removeItem(at: dir) }
        let ai = AIController(
            store: try LibraryStore(root: dir), credentials: TipWaitStub(), transport: TipWaitStub())
        var settings = ai.settings
        settings.services = [
            AIService(name: "海岸", address: "https://harbor.invalid/v1", models: [AIModel(name: "Harbor")])
        ]
        settings.defaultModelID = settings.targets.first?.id
        try ai.saveSettings(settings)
        return ai
    }

    func testWaitingWhitespaceAndPreparingRetryRemainOneLine() async throws {
        let ai = try controller()
        let s = ai.makeSession(AIInput(text: "First light"), templateID: ai.templates[0].id)
        ai.request(s)
        let review = try XCTUnwrap(s.review)
        s.review = nil
        let panel = AITextPanel(
            anchor: CGRect(x: -180, y: 41, width: 170, height: 18),
            visibleFrame: CGRect(x: -960, y: -200, width: 960, height: 500))
        panel.onDismiss = {}
        panel.install(controller: ai, session: s)
        defer { panel.close() }
        func layout(_ name: String) async throws -> CGRect {
            let host = try XCTUnwrap(panel.contentView)
            for _ in 0..<4 {
                host.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(20))
            }
            XCTAssertFalse(panel.isVisible)
            XCTAssertFalse(panel.isKeyWindow)
            try saveSnapshot(host, name: "tip-wait-" + name)
            return panel.frame
        }
        s.busy = true
        s.conversation = AIConversation(
            id: s.id, origin: "划词", template: s.template,
            turns: [AITurn(target: review.target, prompt: review.prompt, context: [], status: .running)])
        let first = try await layout("first")
        XCTAssertLessThanOrEqual(first.height, 48)
        s.conversation?.turns[0].created = Date().addingTimeInterval(-72)
        s.conversation?.turns[0].answer = " \n\t"
        let waiting = try await layout("long")
        XCTAssertEqual(first, waiting)
        s.conversation?.turns[0].answer = "海面刚亮，桅杆在潮声里轻轻晃动。"
        s.conversation?.turns[0].status = .failed
        s.conversation?.turns[0].failure = "连接超时，回答不完整。"
        s.busy = false
        let failed = try await layout("failed")
        XCTAssertGreaterThan(failed.height, first.height)
        s.busy = true
        let retry = try await layout("retry")
        XCTAssertEqual(first, retry)
        s.conversation?.turns[0].status = .stopped
        s.conversation?.turns[0].failure = nil
        s.busy = false
        let stopped = try await layout("stopped")
        XCTAssertGreaterThan(stopped.height, first.height)
        s.conversation?.turns[0].status = .complete
        s.conversation?.turns[0].answer = " \t"
        let blank = try await layout("blank")
        XCTAssertGreaterThan(blank.height, first.height)
    }

    func testCancelBeforeReadableTextBlocksBlankCopyAndReusesTheOriginalSnapshot() async throws {
        let ai = try controller()
        let session = ai.makeSession(AIInput(text: "First light"), templateID: ai.templates[1].id)
        let panel = AITextPanel(anchor: .zero, visibleFrame: CGRect(x: -800, y: -50, width: 800, height: 550))
        panel.onDismiss = {}
        panel.install(controller: ai, session: session)
        defer { panel.close() }
        var copied: [String] = []
        ai.onCopy = { copied.append($0) }
        ai.request(session)
        let initial = try XCTUnwrap(session.review)
        ai.confirm(session)
        defer { if session.busy { ai.stop(session) } }
        for _ in 0..<150 where session.history.last?.answer.isEmpty != false {
            try await Task.sleep(for: .milliseconds(15))
        }
        XCTAssertEqual(session.history.last?.answer, "  \n")
        XCTAssertTrue(session.busy)
        ai.stop(session)
        for _ in 0..<100 where session.busy {
            try await Task.sleep(for: .milliseconds(15))
        }
        XCTAssertFalse(session.busy)
        XCTAssertEqual(session.history.last?.status, .stopped)
        func key(_ code: UInt16, _ text: String, _ modifiers: NSEvent.ModifierFlags) throws -> NSEvent {
            try XCTUnwrap(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: modifiers,
                    timestamp: 0, windowNumber: panel.windowNumber, context: nil,
                    characters: text, charactersIgnoringModifiers: text, isARepeat: false, keyCode: code))
        }
        XCTAssertFalse(panel.handleKey(try key(8, "C", [.command, .shift])))
        XCTAssertTrue(copied.isEmpty)
        XCTAssertTrue(panel.handleKey(try key(15, "r", .command)))
        XCTAssertEqual(session.review?.retryOf, session.history.last?.id)
        XCTAssertEqual(session.review?.prompt, initial.prompt)
        XCTAssertFalse(panel.handleKey(try key(15, "r", .command)))
        XCTAssertEqual(session.history.count, 1)
        XCTAssertFalse(panel.isVisible)
    }
}
