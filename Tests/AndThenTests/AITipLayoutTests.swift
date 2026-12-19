import AppKit
import XCTest

@testable import AndThen

@MainActor final class AITipLayoutTests: XCTestCase {
    private func measure(_ panel: AITextPanel, _ name: String) async throws -> CGSize {
        let view = try XCTUnwrap(panel.contentView)
        for _ in 0..<4 {
            view.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertFalse(panel.isVisible)
        XCTAssertFalse(panel.isKeyWindow)
        XCTAssertTrue(panel.styleMask.contains(.nonactivatingPanel))
        try saveSnapshot(view, name: "tip-" + name)
        return panel.frame.size
    }

    private func scrollingAreas(_ panel: AITextPanel) throws -> [NSScrollView] {
        func areas(_ node: NSView) -> [NSScrollView] {
            if let area = node as? NSScrollView { return [area] }
            return node.subviews.flatMap(areas)
        }
        return areas(try XCTUnwrap(panel.contentView)).filter { scroll in
            guard let document = scroll.documentView else { return false }
            XCTAssertLessThanOrEqual(document.frame.width, scroll.contentSize.width + 1)
            XCTAssertLessThanOrEqual(scroll.frame.width, panel.frame.width)
            return document.frame.height > scroll.contentSize.height
        }
    }

    func testLongAddressCJKAndLongUnbrokenResultStayInsideTip() async throws {
        let ai = try AILayoutFixture.controller(root: makeTestDirectory())
        let input = AIInput(text: AILayoutFixture.cjk, origin: "划词")
        let session = ai.makeSession(input, templateID: ai.templates[0].id)
        let panel = ai.makeTextPanel(for: session, near: CGRect(x: 440, y: 460, width: 110, height: 15))
        defer { panel.close() }
        let review = try XCTUnwrap(session.review)
        XCTAssertTrue(review.target.address.hasPrefix(AILayoutFixture.address))
        let preview = try await measure(panel, "review")
        XCTAssertEqual(preview.width, 316)
        XCTAssertLessThanOrEqual(preview.height, 385)
        let areas = try scrollingAreas(panel)
        XCTAssertEqual(areas.count, 2)
        for area in areas {
            let document = try XCTUnwrap(area.documentView)
            let end = document.frame.height - area.contentSize.height
            area.contentView.scroll(to: CGPoint(x: 0, y: end))
            area.reflectScrolledClipView(area.contentView)
            XCTAssertEqual(area.documentVisibleRect.maxY, document.frame.height, accuracy: 1)
        }
        _ = try await measure(panel, "review-end")
        session.review = nil
        let turn = AITurn(
            target: review.target, prompt: review.prompt, context: [], status: .complete, answer: "晨曦")
        session.conversation = AIConversation(
            id: session.id, origin: "划词", template: session.template, turns: [turn])
        let short = try await measure(panel, "short")
        XCTAssertLessThan(short.width, 250)
        XCTAssertEqual(short.height, 38)
        XCTAssertTrue(try scrollingAreas(panel).isEmpty)
        for (name, text) in [("cjk", AILayoutFixture.cjk), ("url", AILayoutFixture.address)] {
            session.conversation?.turns[0].answer = text
            let size = try await measure(panel, name)
            XCTAssertEqual(size.width, 316)
            XCTAssertLessThanOrEqual(size.height, 260)
            XCTAssertEqual(try scrollingAreas(panel).count, 1)
        }
        session.conversation?.turns[0].status = .failed
        session.conversation?.turns[0].answer = "海上起雾，渡轮将延误约 15 分钟。"
        session.conversation?.turns[0].failure = "与服务的连接中断，请稍后重试。"
        _ = try await measure(panel, "failure")
        panel.appearance = NSAppearance(named: .darkAqua)
        session.conversation?.turns[0].answer = ""
        _ = try await measure(panel, "dark-failure")
        session.conversation?.turns[0].failure = AILayoutFixture.cjk
        _ = try await measure(panel, "detail")
        XCTAssertEqual(try scrollingAreas(panel).count, 1)
        session.conversation?.turns[0].status = .running
        session.conversation?.turns[0].failure = nil
        session.busy = true
        let pending = try await measure(panel, "pending")
        XCTAssertLessThanOrEqual(pending.height, 48)
    }

    private func key(
        _ code: UInt16, _ text: String, _ modifiers: NSEvent.ModifierFlags, in panel: AITextPanel,
        repeatKey: Bool = false
    ) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: modifiers,
                timestamp: 0, windowNumber: panel.windowNumber, context: nil,
                characters: text, charactersIgnoringModifiers: text, isARepeat: repeatKey, keyCode: code))
    }

    func testFocusedPanelOnlyShortcutsNeverSendOrOverwriteSelectedText() async throws {
        let ai = try AILayoutFixture.controller(root: makeTestDirectory())
        var copied = [String]()
        var opened = [UUID]()
        ai.onCopy = { copied.append($0) }
        ai.onOpen = { if let id = $0 { opened.append(id) } }
        let input = AIInput(text: AILayoutFixture.cjk, origin: "划词")
        let session = ai.makeSession(input, templateID: ai.templates[1].id)
        let target = try XCTUnwrap(ai.settings.targets.first)
        let turn = AITurn(
            target: target, prompt: AIPrompt(before: AILayoutFixture.cjk), context: [], status: .failed,
            answer: AILayoutFixture.address, failure: "连接中断")
        session.conversation = AIConversation(
            id: session.id, origin: "划词", template: session.template, turns: [turn])
        let panel = ai.makeTextPanel(for: session, near: .zero)
        defer { panel.close() }
        let copy = try key(8, "C", [.command, .shift], in: panel)
        let retry = try key(15, "r", .command, in: panel)
        let expand = try key(36, "\r", .command, in: panel)
        let other = AITextPanel(anchor: .zero)
        defer { other.close() }
        XCTAssertFalse(panel.handleKey(try key(8, "C", [.command, .shift], in: other)))
        XCTAssertFalse(panel.handleKey(try key(8, "c", .command, in: panel)))
        XCTAssertFalse(panel.handleKey(try key(8, "C", [.command, .shift], in: panel, repeatKey: true)))
        XCTAssertTrue(copied.isEmpty)
        session.busy = true
        XCTAssertFalse(panel.handleKey(copy))
        XCTAssertFalse(panel.handleKey(retry))
        session.busy = false
        XCTAssertTrue(panel.handleKey(copy))
        XCTAssertEqual(copied, [AILayoutFixture.address])
        XCTAssertTrue(panel.handleKey(retry))
        XCTAssertEqual(session.review?.prompt, turn.prompt)
        XCTAssertEqual(session.review?.retryOf, turn.id)
        XCTAssertFalse(panel.handleKey(copy))
        XCTAssertFalse(panel.handleKey(retry))
        XCTAssertTrue(panel.handleKey(expand))
        XCTAssertEqual(opened, [session.id])
        XCTAssertEqual(session.history, [turn])
        XCTAssertEqual(session.review?.retryOf, turn.id)
        XCTAssertFalse(panel.handleKey(copy))
        XCTAssertFalse(panel.handleKey(expand))
        XCTAssertFalse(panel.isVisible)
        XCTAssertNil(panel.contentView)
    }

    func testEscapeClosesOnlyTheAddressedTipWithoutSubmittingAReview() async throws {
        let ai = try AILayoutFixture.controller(root: makeTestDirectory())
        let session = ai.makeSession(AIInput(text: "first light"), templateID: ai.templates[0].id)
        let panel = ai.makeTextPanel(for: session, near: .zero)
        defer { panel.close() }
        let escape = try key(53, "\u{1B}", [], in: panel)
        XCTAssertNotNil(session.review)
        XCTAssertFalse(panel.handleKey(try key(36, "\r", [], in: panel)))
        XCTAssertFalse(panel.handleKey(try key(15, "r", .command, in: panel)))
        XCTAssertTrue(panel.handleKey(escape))
        XCTAssertFalse(panel.handleKey(escape))
        XCTAssertNil(session.review)
        XCTAssertNil(panel.contentView)
        XCTAssertFalse(session.busy)
        XCTAssertTrue(session.history.isEmpty)
    }
}
