import AppKit
import XCTest

@testable import AndThen

private struct TipVault: AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? { nil }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { XCTFail("离线测试不写入凭据") }
}

private actor TipProbe: AITransport {
    private(set) var requests = [AIRequest]()
    var blocked = false
    var fail = false
    func hold(_ value: Bool) { blocked = value }
    func failNext() { fail = true }
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        requests.append(request)
        await receive("第一段")
        while blocked { try await Task.sleep(for: .milliseconds(2)) }
        if fail {
            fail = false
            throw AIError("模拟连接中断")
        }
        await receive(" · 末段")
    }
}

@MainActor final class AITextTipLifecycleTests: XCTestCase {
    private let input = AIInput(text: "first light", origin: "划词")
    private let anchor = CGRect(x: 240, y: 250, width: 62, height: 18)

    private func isolated(_ work: (AIController, TipProbe) async throws -> Void) async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(
            "AndThen-tip-" + UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let probe = TipProbe()
        let ai = AIController(store: try LibraryStore(root: root), credentials: TipVault(), transport: probe)
        defer { ai.cancelAll() }
        var settings = ai.settings
        settings.services = [
            AIService(name: "甲", address: "https://one.invalid", models: [AIModel(name: "语言")]),
            AIService(name: "乙", address: "https://two.invalid", models: [AIModel(name: "文字")]),
        ]
        settings.defaultModelID = settings.targets.first?.id
        try ai.saveSettings(settings)
        try await work(ai, probe)
    }

    private func panel(_ ai: AIController, template: AITemplate? = nil) -> (AISession, AITextPanel) {
        let session = ai.makeSession(input, templateID: template?.id)
        session.quick = true
        let panel = ai.makeTextPanel(for: session, near: anchor)
        XCTAssertFalse(panel.isVisible)
        XCTAssertTrue(panel.becomesKeyOnlyIfNeeded)
        XCTAssertFalse(panel.canBecomeMain)
        return (session, panel)
    }

    private func wait(_ session: AISession) async throws {
        try await waitUntil { !session.busy }
        XCTAssertFalse(session.busy)
    }

    func testNextTipReplacesPickerAndRejectsStaleCallbacks() async throws {
        try await isolated { ai, probe in
            let (old, first) = panel(ai)
            let (current, next) = panel(ai)
            defer {
                first.close()
                next.close()
            }
            XCTAssertNil(ai.session(item: nil, draftID: old.id))
            ai.request(old)
            try await wait(old)
            XCTAssertTrue(old.history.isEmpty)
            XCTAssertTrue(current.template.isFree)
            let count = await probe.requests.count
            XCTAssertEqual(count, 0)
        }
    }

    func testCompletedBackgroundTurnWinsOverStaleLibraryRow() async throws {
        try await isolated { ai, probe in
            await probe.hold(true)
            let (session, first) = panel(ai, template: ai.templates[0])
            defer { first.close() }
            try await waitUntil { session.history.last?.answer == "第一段" }
            let pending = try XCTUnwrap(ai.store.item(id: session.id))
            XCTAssertEqual(try AIConversation.decode(pending).turns.last?.status, .running)
            let (current, next) = panel(ai)
            defer { next.close() }
            first.close()
            await probe.hold(false)
            try await wait(session)
            let reopened = try XCTUnwrap(ai.session(item: pending, draftID: nil))
            XCTAssertEqual(reopened.history.last?.status, .complete)
            XCTAssertEqual(reopened.history.last?.answer, "第一段 · 末段")
            XCTAssertTrue(current.history.isEmpty)
            XCTAssertNil(ai.activeDraftID)
        }
    }

    func testFailureAndRetryKeepBothTurnsAfterClose() async throws {
        try await isolated { ai, probe in
            await probe.failNext()
            let (session, tip) = panel(ai, template: ai.templates[1])
            try await wait(session)
            let failed = try XCTUnwrap(session.history.first)
            XCTAssertEqual(failed.status, .failed)
            let row = try XCTUnwrap(ai.store.item(id: session.id))
            ai.request(session, retry: failed)
            XCTAssertTrue(session.busy)
            tip.close()
            try await wait(session)
            let reopened = try XCTUnwrap(ai.session(item: row, draftID: nil))
            XCTAssertEqual(reopened.history.map(\.status), [.failed, .complete])
            XCTAssertEqual(reopened.history.last?.retryOf, failed.id)
            XCTAssertEqual(reopened.history.last?.prompt, failed.prompt)
            XCTAssertEqual(reopened.history.last?.answer, "第一段 · 末段")
        }
    }

    func testExpandDuringFirstSubmissionOpensLibraryOnce() async throws {
        try await isolated { ai, _ in
            var opened = [UUID]()
            ai.onOpen = { if let id = $0 { opened.append(id) } }
            let (session, tip) = panel(ai, template: ai.templates[0])
            defer { tip.close() }
            ai.expand(session)
            try await wait(session)
            XCTAssertEqual(opened, [session.id])
            XCTAssertEqual(session.history.count, 1)
        }
    }

    func testStopDuringPreparationCanBeRetriedWithoutBlankTip() async throws {
        try await isolated { ai, probe in
            let (session, tip) = panel(ai, template: ai.templates[0])
            defer { tip.close() }
            ai.stop(session)
            try await wait(session)
            XCTAssertTrue(session.history.isEmpty)
            XCTAssertTrue(session.error?.contains("已停止") == true)
            let count = await probe.requests.count
            XCTAssertEqual(count, 0)
            ai.request(session)
            try await wait(session)
            XCTAssertEqual(session.history.map(\.status), [.complete])
        }
    }

    func testSelectingAnotherServiceInActionTipUsesTemplateModel() async throws {
        try await isolated { ai, _ in
            var settings = ai.settings
            settings.templates[1].modelID = settings.targets[1].id
            try ai.saveSettings(settings)
            let (seed, first) = panel(ai, template: ai.templates[1])
            try await wait(seed)
            first.close()
            let (current, next) = panel(ai)
            defer { next.close() }
            ai.runTextAction(ai.templates[1], in: current)
            try await wait(current)
            XCTAssertEqual(current.history.first?.target.id, settings.targets[1].id)
            XCTAssertEqual(current.history.count, 1)
        }
    }

    func testActionPickerFollowsSettingsWithoutSubmitting() async throws {
        try await isolated { ai, probe in
            var settings = ai.settings
            settings.templates[1].modelID = settings.targets[1].id
            try ai.saveSettings(settings)
            let (seed, first) = panel(ai, template: ai.templates[1])
            try await wait(seed)
            first.close()
            let (current, tip) = panel(ai)
            defer { tip.close() }
            settings.defaultModelID = settings.targets[1].id
            try ai.saveSettings(settings)
            XCTAssertFalse(current.busy)
            XCTAssertEqual(current.targetID, settings.defaultModelID)
            ai.runTextAction(ai.templates[0], in: current)
            try await wait(current)
            XCTAssertEqual(current.history.first?.target.id, settings.defaultModelID)
            XCTAssertTrue(current.history.first?.prompt.text.contains("first light") == true)
            let count = await probe.requests.count
            XCTAssertEqual(count, 2)
            XCTAssertFalse(AITemplate(name: "未知变量", body: "{{text}} {{bad}}").canRunInTip(input))
        }
    }

    func testClosingTipPreservesModelSelectionInLibrary() async throws {
        try await isolated { ai, _ in
            let (session, tip) = panel(ai, template: ai.templates[0])
            try await wait(session)
            let saved = try XCTUnwrap(ai.store.item(id: session.id))
            let editing = try XCTUnwrap(ai.session(item: saved, draftID: nil))
            editing.question = "下一步"
            ai.switchModel(editing, to: ai.settings.targets[1].id)
            XCTAssertFalse(editing.busy)
            tip.close()
            XCTAssertEqual(editing.targetID, ai.settings.targets[1].id)
            XCTAssertEqual(editing.question, "下一步")
            XCTAssertFalse(editing.quick)
            XCTAssertEqual(editing.history.count, 1)
        }
    }

    func testLongAddressDoesNotEnlargeTip() async throws {
        try await isolated { ai, _ in
            var settings = ai.settings
            settings.services[0].address = "https://one.invalid/" + String(repeating: "team/path/", count: 100)
            try ai.saveSettings(settings)
            let (session, tip) = panel(ai, template: ai.templates[0])
            defer { tip.close() }
            try await wait(session)
            XCTAssertEqual(session.history.first?.target.url, settings.targets[0].url)
            for _ in 0..<4 {
                tip.contentView?.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(25))
            }
            XCTAssertLessThan(tip.frame.height, 400)
        }
    }
}
