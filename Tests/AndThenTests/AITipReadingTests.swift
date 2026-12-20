import AppKit
import XCTest

@testable import AndThen

@MainActor final class AITipReadingTests: XCTestCase {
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

    func testResultAndPartialErrorStayClearOfSelectionOnShallowDisplay() async throws {
        let ai = try AILayoutFixture.controller(root: makeTestDirectory())
        let s = ai.makeSession(AIInput(text: AILayoutFixture.cjk), templateID: ai.templates[0].id)
        let desk = CGRect(x: -960, y: -200, width: 960, height: 500)
        let anchor = CGRect(x: -180, y: 41, width: 170, height: 18)
        let tip = AITextPanel(anchor: anchor, visibleFrame: desk)
        tip.onDismiss = {}
        tip.install(controller: ai, session: s)
        defer { tip.close() }
        func check() {
            let frame = tip.frame
            XCTAssertFalse(frame.intersects(anchor), "\(frame) and \(anchor)")
            XCTAssertLessThanOrEqual(frame.height, 227)
        }
        s.conversation = AIConversation(
            id: s.id, origin: "划词", template: s.template,
            turns: [
                AITurn(target: try XCTUnwrap(ai.settings.targets.first), prompt: AIPrompt(before: AILayoutFixture.cjk),
                       context: [], status: .complete, answer: AILayoutFixture.cjk)
            ])
        let areas = try await layout(tip, "complete")
        XCTAssertEqual(areas.count, 1)
        check()
        s.conversation?.turns[0].status = .failed
        s.conversation?.turns[0].failure = "生成中断。" + AILayoutFixture.cjk
        let failed = try await layout(tip, "partial")
        check()
        XCTAssertEqual(failed.count, 2)
        for area in failed + areas { XCTAssertGreaterThanOrEqual(area.frame.height, 30) }
    }

    func testReadingAtBottomFollowsNewChunksWhileEarlierReadingPositionStaysPut() async throws {
        let ai = try AILayoutFixture.controller(root: makeTestDirectory())
        let s = ai.makeSession(AIInput(text: AILayoutFixture.cjk), templateID: ai.templates[1].id)
        s.busy = true
        s.conversation = AIConversation(
            id: s.id, origin: "划词", template: s.template,
            turns: [
                AITurn(target: try XCTUnwrap(ai.settings.targets.first), prompt: AIPrompt(before: AILayoutFixture.cjk),
                       context: [], status: .running, answer: AILayoutFixture.cjk)
            ])
        let tip = ai.makeTextPanel(for: s, near: CGRect(x: 380, y: 510, width: 90, height: 20))
        defer { tip.close() }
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
        s.conversation?.turns[0].answer += AILayoutFixture.cjk
        _ = try await layout(tip, "reading")
        XCTAssertEqual(area.documentVisibleRect.minY, 100, accuracy: 1)
        s.busy = false
    }
}
