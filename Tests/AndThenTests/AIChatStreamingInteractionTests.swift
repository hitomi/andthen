import AppKit
import SwiftUI
import XCTest

@testable import AndThen

private struct ChatWaitingStub: AITransport, AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? { throw AIError("不访问凭据") }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { throw AIError("不访问凭据") }
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws { throw AIError("不发送请求") }
}

@MainActor final class AIChatStreamingInteractionTests: XCTestCase {
    private func layout(_ root: NSView, _ name: String) async throws -> NSScrollView {
        for _ in 0..<5 {
            root.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(22))
        }
        XCTAssertFalse(root.window?.isVisible == true)
        try saveSnapshot(root, name: "chat-wait-" + name)
        func scroll(in view: NSView) -> NSScrollView? {
            if let result = view as? NSScrollView { return result }
            for child in view.subviews { if let result = scroll(in: child) { return result } }
            return nil
        }
        return try XCTUnwrap(scroll(in: root))
    }

    func testSaveRecoverySurvivesModelChangeAndNewTurnFollowsBottom() async throws {
        _ = NSApplication.shared
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try FileManager.default.removeItem(at: dir) }
        let ai = AIController(
            store: try LibraryStore(root: dir), credentials: ChatWaitingStub(), transport: ChatWaitingStub())
        var settings = ai.settings
        settings.services = [
            AIService(name: "海岸工作室", address: "https://coast.invalid/", models: [
                AIModel(name: "Harbor"), AIModel(name: "Harbor Preview")])
        ]
        settings.defaultModelID = settings.targets.first?.id
        try ai.saveSettings(settings)
        let action: (String) -> Void = { _ in XCTFail("浏览回复时不应触发内容操作") }
        ai.onCopy = action
        ai.onPin = { text, _ in action(text) }
        ai.onNote = action
        ai.onScript = action
        ai.onQR = action
        let target = try XCTUnwrap(ai.settings.targets.first)
        let s = ai.makeSession(AIInput(text: "First light"), templateID: nil)
        let prompt = AIPrompt(before: "请描述清晨的海岸。")
        let first = AITurn(target: target, prompt: prompt, context: [], status: .failed,
            answer: String(repeating: "海面泛起微光。\n", count: 46), failure: "连接超时，已保留部分回答。")
        s.conversation = AIConversation(id: s.id, origin: "划词", template: s.template, turns: [first])
        _ = try ai.store.save(try XCTUnwrap(s.conversation).record(merging: nil))
        s.question = "再写一段"
        s.unsaved = true
        s.error = "回答尚未写入资料库。"
        let panel = ToolPanel()
        defer { panel.contentViewController = nil; panel.close() }
        let host = NSHostingController(rootView: AISessionView(controller: ai, session: s, embedded: true))
        host.sizingOptions = []
        panel.contentViewController = host
        let size = CGSize(width: 315, height: 360)
        panel.setContentSize(size)
        let initialHeight = try await layout(host.view, "unsaved").frame.height
        ai.switchModel(s, to: try XCTUnwrap(ai.settings.targets.last?.id))
        XCTAssertTrue(s.unsaved)
        let view = host.rootView
        XCTAssertEqual(view.displayedTarget?.id, ai.settings.targets.last?.id)
        let area = try await layout(host.view, "switched")
        XCTAssertEqual(area.frame.height, initialHeight, accuracy: 2, "切换模型后仍显示保存重试栏")
        ai.checkpoint(s)
        XCTAssertFalse(s.unsaved)
        XCTAssertEqual(s.history.map(\.id), [first.id])
        area.contentView.scroll(to: CGPoint(x: 0, y: 50))
        area.reflectScrolledClipView(area.contentView)
        _ = try await layout(host.view, "reading")
        let retry = AITurn(created: Date().addingTimeInterval(-75), target: target,
            prompt: prompt, context: [], retryOf: first.id)
        s.busy = true
        _ = try await layout(host.view, "preparing")
        XCTAssertEqual(area.documentVisibleRect.minY, 50, accuracy: 2)
        s.conversation?.turns.append(retry)
        _ = try await layout(host.view, "retry")
        let doc = try XCTUnwrap(area.documentView)
        XCTAssertEqual(area.documentVisibleRect.maxY, doc.frame.height, accuracy: 2)
        XCTAssertEqual(view.displayedTarget?.id, target.id)
        let pendingHeight = doc.frame.height
        s.conversation?.turns[1].answer = "  \n\t\u{3000}\n"
        _ = try await layout(host.view, "whitespace")
        XCTAssertEqual(doc.frame.height, pendingHeight, accuracy: 2, "空白片段不应展示空的回答文本框")
        s.conversation?.turns[1].answer = "风从港口吹来，白帆向远处驶去。"
        _ = try await layout(host.view, "stream")
        XCTAssertEqual(area.documentVisibleRect.maxY, doc.frame.height, accuracy: 2)
        s.conversation?.turns[1].status = .stopped
        s.busy = false
        _ = try await layout(host.view, "stopped")
        XCTAssertEqual(view.displayedTarget?.id, ai.settings.targets.last?.id)
        XCTAssertEqual(area.documentVisibleRect.maxY, doc.frame.height, accuracy: 2)
        XCTAssertEqual(s.question, "再写一段")
        XCTAssertLessThanOrEqual(host.sizeThatFits(in: size).width, size.width + 1)
    }
}
