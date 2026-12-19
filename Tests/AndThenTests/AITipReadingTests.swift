import AppKit
import XCTest

@testable import AndThen

private struct TipReadingStub: AITransport, AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? { throw AIError("不访问凭据") }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { throw AIError("不访问凭据") }
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws { throw AIError("不发送请求") }
}

@MainActor final class AITipReadingTests: XCTestCase {
    private let cjk = String(repeating: "海面刚亮，桅杆在潮声里轻轻晃动。岸上的渔民收起渔网，等第一艘渡轮靠岸。\n", count: 28)
    private let address = "https://harbor.invalid/" + String(repeating: "MnBv42pz", count: 68) + "/coast"
    private func controller() throws -> AIController {
        _ = NSApplication.shared
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try FileManager.default.removeItem(at: dir) }
        let controller = AIController(
            store: try LibraryStore(root: dir), credentials: TipReadingStub(), transport: TipReadingStub())
        var settings = controller.settings
        settings.services = [
            AIService(name: "海岸工作室", address: address, models: [AIModel(name: "Harbor Translation")])
        ]
        settings.defaultModelID = settings.targets.first?.id
        try controller.saveSettings(settings)
        return controller
    }

    private func layout(_ tip: AITextPanel, _ name: String) async throws -> [NSScrollView] {
        let host = try XCTUnwrap(tip.contentView)
        for _ in 0..<5 {
            host.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(22))
        }
        XCTAssertFalse(tip.isVisible)
        XCTAssertFalse(tip.isKeyWindow)
        try saveSnapshot(host, name: "reading-" + name)
        func find(_ view: NSView) -> [NSScrollView] {
            if let area = view as? NSScrollView { return [area] }
            return view.subviews.flatMap(find)
        }
        return find(host)
    }

    func testReviewAndResultStayClearOfSelectionOnShallowDisplay() async throws {
        let ai = try controller()
        let s = ai.makeSession(AIInput(text: cjk), templateID: ai.templates[0].id)
        let desk = CGRect(x: -960, y: -200, width: 960, height: 500)
        let anchor = CGRect(x: -180, y: 41, width: 170, height: 18)
        ai.request(s)
        let tip = AITextPanel(anchor: anchor, visibleFrame: desk)
        tip.onDismiss = {}
        tip.install(controller: ai, session: s)
        defer { tip.close() }
        func check() {
            let frame = tip.frame
            XCTAssertFalse(frame.intersects(anchor), "\(frame) and \(anchor)")
            XCTAssertLessThanOrEqual(frame.height, 227)
        }
        let review = try XCTUnwrap(s.review)
        let areas = try await layout(tip, "review")
        XCTAssertEqual(areas.count, 2)
        check()
        s.review = nil
        s.conversation = AIConversation(
            id: s.id, origin: "划词", template: s.template,
            turns: [
                AITurn(target: review.target, prompt: review.prompt, context: [], status: .complete, answer: cjk)
            ])
        _ = try await layout(tip, "complete")
        check()
        s.conversation?.turns[0].status = .failed
        s.conversation?.turns[0].failure = "生成中断。" + cjk
        let failed = try await layout(tip, "partial")
        check()
        XCTAssertEqual(failed.count, 2)
        for area in failed + areas { XCTAssertGreaterThanOrEqual(area.frame.height, 30) }
    }

    func testDetachedReviewCannotActOnSamePlanInLibrary() throws {
        let ai = try controller()
        let session = ai.makeSession(AIInput(text: "First light"), templateID: ai.templates[0].id)
        let panel = ai.makeTextPanel(for: session, near: .zero)
        defer { panel.close() }
        let tip = AITextTip(
            controller: ai, session: session, heightLimit: 380,
            active: { panel.onDismiss != nil }, dismiss: { panel.close() })
        let plan = try XCTUnwrap(session.review)
        XCTAssertTrue(tip.canReview(plan))
        ai.expand(session)
        XCTAssertEqual(session.review?.id, plan.id)
        XCTAssertFalse(tip.canReview(plan))
        XCTAssertNil(panel.contentView)
        XCTAssertTrue(session.history.isEmpty)
    }

    func testReadingAtBottomFollowsNewChunksWhileEarlierReadingPositionStaysPut() async throws {
        let ai = try controller()
        let s = ai.makeSession(AIInput(text: cjk), templateID: ai.templates[1].id)
        let tip = ai.makeTextPanel(for: s, near: CGRect(x: 380, y: 510, width: 90, height: 20))
        defer { tip.close() }
        let review = try XCTUnwrap(s.review)
        s.review = nil
        s.busy = true
        s.conversation = AIConversation(
            id: s.id, origin: "划词", template: s.template,
            turns: [
                AITurn(target: review.target, prompt: review.prompt, context: [], status: .running, answer: cjk)
            ])
        let areas = try await layout(tip, "stream")
        let area = try XCTUnwrap(areas.first)
        let doc = try XCTUnwrap(area.documentView)
        func scroll(_ top: CGFloat) {
            area.contentView.scroll(to: CGPoint(x: 0, y: top))
            area.reflectScrolledClipView(area.contentView)
        }
        scroll(doc.frame.height - area.contentSize.height)
        _ = try await layout(tip, "end")
        s.conversation?.turns[0].answer += "\n第二天 08:00 开始涨潮。\n第三天在渔港集合。"
        _ = try await layout(tip, "new-end")
        XCTAssertEqual(area.documentVisibleRect.maxY, doc.frame.height, accuracy: 1)
        scroll(100)
        _ = try await layout(tip, "up")
        s.conversation?.turns[0].answer += cjk
        _ = try await layout(tip, "reading")
        XCTAssertEqual(area.documentVisibleRect.minY, 100, accuracy: 1)
        s.busy = false
    }
}
