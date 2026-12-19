import AppKit
import XCTest

@testable import AndThen

private struct ScreenTipStub: AITransport, AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? { throw AIError("禁止读取密钥") }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { XCTFail("禁止写入密钥") }
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        XCTFail("仅供核对，不发送")
    }
}

@MainActor final class AITipScreenContinuityTests: XCTestCase {
    private let text = String(repeating: "清晨的港口，第一班车还没来。\n", count: 55)
    private func makeTip(at anchor: CGRect, screen: CGRect) throws -> (AIController, AISession, AITextPanel) {
        _ = NSApplication.shared
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try FileManager.default.removeItem(at: directory) }
        let ai = AIController(
            store: try LibraryStore(root: directory), credentials: ScreenTipStub(), transport: ScreenTipStub())
        var settings = ai.settings
        settings.services = [
            AIService(
                name: "港口", address: "https://example.invalid/" + String(repeating: "path", count: 90),
                models: [AIModel(name: "翻译")])
        ]
        settings.defaultModelID = settings.targets.first?.id
        try ai.saveSettings(settings)
        let session = ai.makeSession(AIInput(text: text, origin: "划词"), templateID: ai.templates[0].id)
        return (ai, session, ai.makeTextPanel(for: session, near: anchor, visibleFrame: screen))
    }

    private func layout(_ panel: AITextPanel, in screen: CGRect, scrollCount: Int = 2) async throws {
        let view = try XCTUnwrap(panel.contentView)
        for _ in 0..<5 {
            view.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(15))
        }
        XCTAssertTrue(screen.contains(panel.frame))
        XCTAssertFalse(panel.isVisible || panel.isKeyWindow)
        var count = 0
        func check(_ child: NSView) {
            if let scroll = child as? NSScrollView {
                count += 1
                let box = scroll.convert(scroll.bounds, to: view)
                XCTAssertGreaterThanOrEqual(box.height, 20)
                XCTAssertTrue(
                    view.bounds.insetBy(dx: -1, dy: -1).contains(box), "scroll \(box) outside \(view.bounds)")
            } else {
                child.subviews.forEach(check)
            }
        }
        check(view)
        XCTAssertEqual(count, scrollCount)
    }

    func testFractionalSelectionAtThreeScreenJunctionAndRightHandGap() async throws {
        // One whole-point display beside two displays with half-point glyph bounds.
        let left = CGRect(x: -2160, y: -1680, width: 2160, height: 3840)
        let main = CGRect(x: 0, y: 0, width: 1920, height: 1080)
        let lower = CGRect(x: 0, y: -800, width: 1280, height: 800)
        let screens = [left, main, lower]
        for (selection, expected) in [
            (CGRect(x: -30, y: -5, width: 30, height: 11), left),
            (CGRect(x: -10, y: -5, width: 10.5, height: 11), lower),
            (CGRect(x: 1272.5, y: -80.5, width: 19, height: 13), lower)
        ] {
            let anchor = try XCTUnwrap(Placement.visibleCaret(selection, window: nil, frames: screens))
            XCTAssertTrue(expected.contains(anchor))
            let (_, _, panel) = try makeTip(at: anchor, screen: expected)
            defer { panel.close() }
            try await layout(panel, in: expected)
            XCTAssertFalse(panel.frame.intersects(anchor))
        }
    }

    func testShortSelectionBarAvoidsTallSelectedRangeOnOffsetDisplay() async {
        let screen = CGRect(x: -1050, y: -820, width: 880, height: 380)
        for x in [-948.5, -244.5] {
            let anchor = CGRect(x: x, y: -818.5, width: 42.5, height: 376)
            let frame = Placement.floating(
                CGSize(width: 245, height: 38), anchor: anchor, centered: true, in: screen)
            XCTAssertTrue(screen.contains(frame))
            XCTAssertFalse(frame.intersects(anchor), "\(frame) overlaps \(anchor)")
        }
    }

    func testTransferFromReviewToWaitingToStreamKeepsSameEdge() async throws {
        let screen = CGRect(x: 0, y: -800, width: 1280, height: 770)
        let anchor = CGRect(x: 1195.5, y: -694.5, width: 70.5, height: 15)
        let (_, session, panel) = try makeTip(at: anchor, screen: screen)
        defer { panel.close() }
        let review = try XCTUnwrap(session.review)
        try await layout(panel, in: screen)
        XCTAssertEqual(panel.frame.minY, anchor.maxY + 8, accuracy: 1)
        session.review = nil
        session.busy = true
        session.conversation = AIConversation(
            id: session.id, origin: "划词", template: session.template,
            turns: [AITurn(target: review.target, prompt: review.prompt, context: [], status: .running)])
        try await layout(panel, in: screen, scrollCount: 0)
        XCTAssertEqual(panel.frame.minY, anchor.maxY + 8, accuracy: 1)
        session.conversation?.turns[0].answer = text
        try await layout(panel, in: screen, scrollCount: 1)
        XCTAssertEqual(panel.frame.minY, anchor.maxY + 8, accuracy: 1)
    }

    func testNarrowPortraitConstrainsContentBeforeClampingPanel() async throws {
        let screen = CGRect(x: -300, y: -825, width: 285, height: 740)
        let anchor = CGRect(x: -84, y: -344, width: 54, height: 15)
        let (_, _, panel) = try makeTip(at: anchor, screen: screen)
        defer { panel.close() }
        try await layout(panel, in: screen)
        let fitting = try XCTUnwrap(panel.contentView).fittingSize
        XCTAssertLessThanOrEqual(fitting.width, panel.frame.width + 1)
    }

    func testScreenChangeReflowsAnUnchangedReviewAndKeepsTheSameHost() async throws {
        let upper = CGRect(x: 0, y: 0, width: 1920, height: 1050)
        let lower = CGRect(x: -20, y: -260, width: 300, height: 235)
        let anchor = CGRect(x: 95.5, y: 800.5, width: 90.5, height: 16)
        let (_, session, panel) = try makeTip(at: anchor, screen: upper)
        defer { panel.close() }
        let review = try XCTUnwrap(session.review)
        let host = try XCTUnwrap(panel.contentView)
        try await layout(panel, in: upper)
        let original = panel.frame
        panel.relayout(in: lower)
        try await layout(panel, in: lower)
        XCTAssertTrue(host === panel.contentView)
        XCTAssertEqual(session.review?.id, review.id)
        panel.relayout(in: upper)
        try await layout(panel, in: upper)
        XCTAssertEqual(panel.frame, original)
    }
}
