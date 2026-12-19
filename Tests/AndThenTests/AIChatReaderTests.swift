import AppKit
import SwiftUI
import XCTest

@testable import AndThen

private struct ChatReaderStub: AITransport, AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? { throw AIError("不访问凭据") }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { throw AIError("不访问凭据") }
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws { throw AIError("不发送请求") }
}

@MainActor final class AIChatReaderTests: XCTestCase {
    private let cjk = String(repeating: "海面刚亮，桅杆在潮声里轻轻晃动。岸上的渔民收起渔网，等第一艘渡轮靠岸。\n", count: 28)
    private let address = "https://harbor.invalid/" + String(repeating: "MnBv42pz", count: 68) + "/coast"
    private func controller() throws -> AIController {
        _ = NSApplication.shared
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try FileManager.default.removeItem(at: dir) }
        let controller = AIController(
            store: try LibraryStore(root: dir), credentials: ChatReaderStub(), transport: ChatReaderStub())
        var settings = controller.settings
        settings.services = [
            AIService(name: "海岸工作室", address: address, models: [AIModel(name: "Harbor Translation")])
        ]
        settings.defaultModelID = settings.targets.first?.id
        try controller.saveSettings(settings)
        return controller
    }

    private func layout(_ root: NSView, _ name: String) async throws {
        for _ in 0..<5 {
            root.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(22))
        }
        XCTAssertFalse(root.window?.isVisible == true)
        try saveSnapshot(root, name: "chat-" + name)
    }
    private func find<T: NSView>(_ type: T.Type, in view: NSView) -> T? {
        if let found = view as? T { return found }
        for child in view.subviews { if let found = find(type, in: child) { return found } }
        return nil
    }

    func testStreamingPreservesExistingSelectionAndExactUTF8OnReplacement() async throws {
        _ = NSApplication.shared
        var selected = ""
        let binding = Binding<String>(get: { selected }, set: { selected = $0 })
        let text = "看海🌊 **First light** café"
        let panel = ToolPanel()
        defer {
            panel.contentViewController = nil
            panel.close()
        }
        let host = NSHostingController(rootView: AIAnswerText(text: text, selection: binding))
        host.sizingOptions = []
        panel.contentViewController = host
        panel.setContentSize(CGSize(width: 310, height: 120))
        try await layout(host.view, "partial")
        let answer = try XCTUnwrap(find(NSTextView.self, in: host.view))
        let range = (answer.string as NSString).range(of: "🌊 First light")
        answer.setSelectedRange(range)
        XCTAssertEqual(selected, "🌊 First light")
        host.rootView = AIAnswerText(text: text + " 与晨光", selection: binding)
        try await layout(host.view, "selected")
        XCTAssertEqual(answer.selectedRange(), range)
        XCTAssertEqual(selected, "🌊 First light")
        let changed = "café"
        host.rootView = AIAnswerText(text: changed, selection: binding)
        try await layout(host.view, "changed")
        XCTAssertTrue(selected.isEmpty)
        let exact = "cafe\u{301}"
        host.rootView = AIAnswerText(text: exact, selection: binding)
        try await layout(host.view, "utf8")
        XCTAssertEqual(Array(answer.string.utf8), Array(exact.utf8))
    }

    func testExpandedThreadProtectsReadingPositionAndRetryInNarrowColumn() async throws {
        let ai = try controller()
        let s = ai.makeSession(AIInput(text: "First light"), templateID: ai.templates[1].id)
        let bubble = ai.makeTextPanel(for: s, near: .zero)
        defer { bubble.close() }
        let plan = try XCTUnwrap(s.review)
        s.review = nil
        let turn = AITurn(target: plan.target, prompt: plan.prompt, context: [], status: .running, answer: cjk)
        s.conversation = AIConversation(id: s.id, origin: "划词", template: s.template, turns: [turn])
        s.busy = true
        ai.expand(s)
        XCTAssertNil(bubble.contentView)
        let panel = ToolPanel()
        defer {
            panel.contentViewController = nil
            panel.close()
        }
        let host = NSHostingController(
            rootView: AISessionView(controller: ai, session: s, embedded: true).background(
                Color(nsColor: .windowBackgroundColor)))
        host.sizingOptions = []
        panel.contentViewController = host
        let size = CGSize(width: 315, height: 360)
        panel.setContentSize(size)
        try await layout(host.view, "expanded")
        let area = try XCTUnwrap(find(NSScrollView.self, in: host.view))
        let doc = try XCTUnwrap(area.documentView)
        XCTAssertGreaterThan(doc.frame.height, area.frame.height + 300)
        XCTAssertEqual(area.documentVisibleRect.maxY, doc.frame.height, accuracy: 2)
        area.contentView.scroll(to: CGPoint(x: 0, y: 60))
        area.reflectScrolledClipView(area.contentView)
        try await layout(host.view, "before")
        s.conversation?.turns[0].answer += cjk
        try await layout(host.view, "after")
        XCTAssertEqual(area.documentVisibleRect.minY, 60, accuracy: 1)
        s.busy = false
        s.conversation?.turns[0].status = .stopped
        ai.request(s, retry: try XCTUnwrap(s.history.last))
        try await layout(host.view, "retry")
        XCTAssertEqual(s.review?.retryOf, turn.id)
        XCTAssertLessThanOrEqual(host.sizeThatFits(in: size).width, size.width + 1)
    }

    func testSwitchingHistoryClearsSelectionAndLeavesDraftInOriginalConversation() async throws {
        let ai = try controller()
        let target = try XCTUnwrap(ai.settings.targets.first)
        let forward: (String) -> Void = { _ in XCTFail("查看记录时不应复用内容") }
        ai.onCopy = forward
        ai.onPin = { text, _ in forward(text) }
        ai.onNote = forward
        ai.onScript = forward
        ai.onQR = forward
        let rows = try ["海港日落", "晨光"].map { answer in
            let turn = AITurn(target: target, prompt: AIPrompt(before: "翻译"), context: [],
                              status: .complete, answer: answer)
            let chat = AIConversation(id: UUID(), origin: "划词", template: ai.templates[0], turns: [turn])
            return try ai.store.save(chat.record(merging: nil))
        }
        let panel = ToolPanel()
        defer { panel.contentViewController = nil; panel.close() }
        let first = try XCTUnwrap(ai.session(item: rows[0], draftID: nil))
        first.question = "保留此追问"
        let host = NSHostingController(rootView: AIChatView(controller: ai, item: rows[0]))
        host.sizingOptions = []
        panel.contentViewController = host
        let size = CGSize(width: 300, height: 295)
        panel.setContentSize(size)
        try await layout(host.view, "first")
        let answer = try XCTUnwrap(find(NSTextView.self, in: host.view))
        XCTAssertEqual(answer.string, "海港日落")
        answer.setSelectedRange(NSRange(location: 0, length: 2))
        host.rootView = AIChatView(controller: ai, item: rows[1])
        try await layout(host.view, "second")
        let other = try XCTUnwrap(find(NSTextView.self, in: host.view))
        XCTAssertEqual(other.string, "晨光")
        XCTAssertEqual(other.selectedRange().length, 0)
        XCTAssertEqual(first.question, "保留此追问")
        XCTAssertLessThanOrEqual(host.sizeThatFits(in: size).width, size.width + 1)
    }
}
