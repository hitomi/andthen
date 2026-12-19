import AppKit
import XCTest

@testable import AndThen

private struct CompactReviewStub: AITransport, AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? { throw AIError("禁止访问") }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { throw AIError("禁止访问") }
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws { throw AIError("禁止发送") }
}

@MainActor final class AITipCompactReviewTests: XCTestCase {
    private let screen = CGRect(x: -800, y: -200, width: 800, height: 380)
    private let paragraph = String(repeating: "海面刚亮，岸上还静悄悄的。等第一艘渡轮靠岸，沿着港口往东走。\n", count: 32)
    private func setupTip(_ anchor: CGRect) throws -> (AIController, AISession, AITextPanel) {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try FileManager.default.removeItem(at: root) }
        let ai = AIController(
            store: try LibraryStore(root: root), credentials: CompactReviewStub(), transport: CompactReviewStub())
        var settings = ai.settings
        settings.services = [
            AIService(
                name: "海岸工作室", address: "https://harbor.invalid/" + String(repeating: "MmY82", count: 90),
                models: [AIModel(name: "Harbor-Translation-Local-Extended-Context-Preview")])
        ]
        settings.defaultModelID = settings.targets.first?.id
        try ai.saveSettings(settings)
        let session = ai.makeSession(AIInput(text: paragraph, origin: "划词"), templateID: ai.templates[0].id)
        ai.request(session)
        let panel = AITextPanel(anchor: anchor, visibleFrame: screen)
        panel.onDismiss = {}
        panel.install(controller: ai, session: session)
        return (ai, session, panel)
    }

    @discardableResult private func check(_ panel: AITextPanel, _ anchor: CGRect, _ name: String) async throws
        -> [NSScrollView]
    {
        let host = try XCTUnwrap(panel.contentView)
        for _ in 0..<5 {
            host.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertFalse(panel.isVisible || panel.isKeyWindow)
        try saveSnapshot(host, name: "tip-compact-" + name)
        XCTAssertTrue(screen.contains(panel.frame))
        XCTAssertFalse(panel.frame.intersects(anchor), "\(panel.frame) and \(anchor)")
        func find(_ view: NSView) -> [NSScrollView] {
            return ((view as? NSScrollView).map { [$0] } ?? []) + view.subviews.flatMap(find)
        }
        let scroll = find(host)
        for area in scroll {
            XCTAssertGreaterThanOrEqual(area.frame.height, 20)
            XCTAssertTrue(host.bounds.contains(area.convert(area.bounds, to: host)))
        }
        return scroll
    }

    func testTallSelectionLeavesReviewAndScrollingAnswerBesideIt() async throws {
        let anchor = CGRect(x: -680, y: -70, width: 120, height: 120)
        let (_, s, p) = try setupTip(anchor)
        defer { p.close() }
        let review = try XCTUnwrap(s.review)
        let areas = try await check(p, anchor, "review")
        XCTAssertEqual(areas.count, 2)
        XCTAssertEqual(p.frame.minX, anchor.maxX + 8)
        s.review = nil
        s.busy = true
        s.conversation = AIConversation(
            id: s.id, origin: "划词", template: s.template,
            turns: [AITurn(target: review.target, prompt: review.prompt, context: [], status: .running)])
        try await check(p, anchor, "waiting")
        s.conversation?.turns[0].answer = paragraph
        try await check(p, anchor, "stream")
        s.conversation?.turns[0].status = .failed
        s.conversation?.turns[0].failure = "连接中断，回答不完整。"
        s.busy = false
        try await check(p, anchor, "failed")
    }

    func testFullWidthSelectionStillLeavesReviewAndAnswerReadable() async throws {
        let anchor = CGRect(x: -790, y: -25, width: 766, height: 30)
        let (_, s, p) = try setupTip(anchor)
        defer { p.close() }
        let review = try XCTUnwrap(s.review)
        let areas = try await check(p, anchor, "wide-review")
        XCTAssertEqual(areas.count, 2)
        // A trailing newline can otherwise fill the entire prompt viewport.
        XCTAssertGreaterThanOrEqual(try XCTUnwrap(areas.map { $0.frame.height }.max()), 40)
        for area in areas {
            let height = try XCTUnwrap(area.documentView?.frame.height)
            XCTAssertGreaterThan(height, area.contentSize.height)
            area.contentView.scroll(to: CGPoint(x: 0, y: height - area.contentSize.height))
            area.reflectScrolledClipView(area.contentView)
            XCTAssertEqual(area.documentVisibleRect.maxY, height, accuracy: 1)
        }
        try await check(p, anchor, "wide-end")
        s.review = nil
        s.conversation = AIConversation(
            id: s.id, origin: "划词", template: s.template,
            turns: [
                AITurn(
                    target: review.target, prompt: review.prompt, context: [], status: .failed, answer: paragraph,
                    failure: "回复中断，请稍后重试。")
            ])
        try await check(p, anchor, "wide-failed")
    }

    func testDarkLeftSideRetryKeepsTheOriginalPromptAndScopesCopyToResult() async throws {
        let anchor = CGRect(x: -128, y: -116, width: 112, height: 220)
        let (ai, s, p) = try setupTip(anchor)
        defer { p.close() }
        p.appearance = NSAppearance(named: .darkAqua)
        let plan = try XCTUnwrap(s.review)
        s.review = nil
        let turn = AITurn(
            target: plan.target, prompt: plan.prompt, context: [], status: .failed, answer: paragraph,
            failure: "服务暂时不可用。请稍后再试。")
        s.conversation = AIConversation(id: s.id, origin: "划词", template: s.template, turns: [turn])
        var copied = [String]()
        ai.onCopy = { copied.append($0) }
        ai.readClipboard = {
            XCTFail("重试不重新读取")
            return (nil, nil)
        }
        func press(_ code: UInt16, _ key: String, _ flags: NSEvent.ModifierFlags) throws -> Bool {
            let event = try XCTUnwrap(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0,
                    windowNumber: p.windowNumber, context: nil, characters: key, charactersIgnoringModifiers: key,
                    isARepeat: false, keyCode: code))
            return p.handleKey(event)
        }
        try await check(p, anchor, "dark-failed")
        XCTAssertEqual(p.frame.maxX, anchor.minX - 8)
        XCTAssertFalse(try press(8, "c", .command))
        XCTAssertTrue(copied.isEmpty)
        XCTAssertTrue(try press(8, "C", [.command, .shift]))
        XCTAssertEqual(copied, [paragraph])
        XCTAssertTrue(try press(15, "r", .command))
        try await check(p, anchor, "dark-retry")
        XCTAssertEqual(s.review?.prompt, plan.prompt)
        XCTAssertEqual(s.review?.retryOf, turn.id)
        XCTAssertFalse(try press(8, "C", [.command, .shift]))
        XCTAssertFalse(try press(36, "\r", []))
        XCTAssertFalse(s.busy)
    }
}
