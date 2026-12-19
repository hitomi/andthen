import AppKit
import SwiftUI
import XCTest

@testable import AndThen

private struct TipTransport: AITransport {
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        await receive("晨曦")
    }
}

@MainActor final class AITextTipTests: XCTestCase {
    func testTextOnlyTemplateEligibility() async throws {
        let text = AIInput(text: "first light")
        for item in AITemplate.defaults.prefix(2) {
            XCTAssertTrue(item.canRunInTip(text))
            XCTAssertFalse(item.canRunInTip(AIInput(text: "  ")))
            XCTAssertFalse(item.canRunInTip(AIInput(text: "搭配", images: [AIImage(data: Data([1]))])))
            XCTAssertFalse(item.canRunInTip(AIInput(text: "需要保存", beforeSend: {})))
        }
        XCTAssertTrue(AITemplate(name: "短释", body: "解释 {{text}}").canRunInTip(text))
        for extra in ["input", "image", "ocr", "clipboard", "url", "app"] {
            XCTAssertFalse(AITemplate(name: "其他", body: "{{text}} {{\(extra)}}").canRunInTip(text))
        }
    }

    func testClosedTipReleasesSavedSessionUnlessLibraryIsEditingIt() async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let controller = AIController(store: try LibraryStore(root: root), transport: TipTransport())
        try controller.saveService(
            AIService(name: "测试", address: "https://example.invalid", models: [AIModel(name: "test")]), key: nil)
        let input = AIInput(text: "first light")
        let template = try XCTUnwrap(controller.textActions(input).first)
        for mode in ["完成后收起", "生成中收起", "在资料库追问", "尚未落盘"] {
            let session = controller.makeSession(input, templateID: template.id)
            session.quick = true
            let panel = controller.makeTextPanel(for: session, near: .zero)
            XCTAssertFalse(panel.isVisible)
            if session.review != nil { controller.confirm(session) }
            if mode == "生成中收起" { panel.close() }
            for _ in 0..<100 where session.busy { try await Task.sleep(for: .milliseconds(10)) }
            let saved = try XCTUnwrap(controller.store.item(id: session.id))
            if mode == "在资料库追问" {
                let editing = try XCTUnwrap(controller.session(item: saved, draftID: nil))
                editing.question = "继续"
            }
            if mode == "尚未落盘" { session.unsaved = true }
            if mode != "生成中收起" { panel.close() }
            let reopened = try XCTUnwrap(controller.session(item: saved, draftID: nil))
            XCTAssertEqual(reopened === session, mode == "在资料库追问" || mode == "尚未落盘", mode)
            XCTAssertEqual(reopened.history.last?.answer, "晨曦")
            if mode == "在资料库追问" { XCTAssertEqual(reopened.question, "继续") }
        }
    }

    func testOffscreenTipFitsTextAndExpandsSameConversation() async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let controller = AIController(store: try LibraryStore(root: root), transport: TipTransport())
        let model = AIModel(name: "tiny")
        try controller.saveService(AIService(name: "本机", address: "http://127.0.0.1:11434/v1", models: [model]), key: nil)
        var opened: [UUID] = []
        controller.onOpen = { if let id = $0 { opened.append(id) } }
        let input = AIInput(text: "first light", origin: "划词")
        let session = controller.makeSession(input)
        session.quick = true
        let panel = controller.makeTextPanel(for: session, near: CGRect(x: 610, y: 560, width: 80, height: 22))
        defer { panel.close() }
        XCTAssertTrue(panel.styleMask.contains(.nonactivatingPanel))
        XCTAssertFalse(panel.styleMask.contains(.titled))
        XCTAssertFalse(panel.canBecomeMain)
        let view = try XCTUnwrap(panel.contentView)
        @MainActor func measure(_ label: String) async throws -> CGSize {
            for _ in 0..<4 {
                view.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(25))
            }
            XCTAssertFalse(panel.isVisible)
            try saveSnapshot(view, name: label)
            return panel.frame.size
        }
        let actions = try await measure("轻量动作")
        XCTAssertGreaterThan(actions.width, 140)
        XCTAssertLessThan(actions.width, 316)
        XCTAssertLessThanOrEqual(actions.height, 48)
        let templates = controller.textActions(input)
        XCTAssertEqual(templates.prefix(2).map(\.name), ["翻译", "提炼要点"])
        controller.runTextAction(try XCTUnwrap(templates.first), in: session)
        XCTAssertEqual(session.review?.reason, "首次使用此地址")
        XCTAssertTrue(session.history.isEmpty)
        let preview = try await measure("初次使用")
        XCTAssertLessThanOrEqual(preview.height, 386)
        XCTAssertEqual(preview.width, 316)
        controller.confirm(session)
        for _ in 0..<100 where session.busy { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertEqual(session.history.last?.answer, "晨曦")
        let short = try await measure("短译文")
        XCTAssertTrue((36...48).contains(short.height), "实际高度 \(short.height)")
        XCTAssertLessThan(short.width, 250)
        XCTAssertLessThan(short.height, preview.height)
        let saved = try XCTUnwrap(controller.store.item(id: session.id))
        let turn = try XCTUnwrap(session.history.first)
        session.conversation?.turns[0].answer = String(repeating: "这是一段需要滚动查看的译文。\n", count: 60)
        let long = try await measure("长译文")
        XCTAssertEqual(long.width, 316)
        XCTAssertGreaterThan(long.height, short.height)
        XCTAssertLessThanOrEqual(long.height, 280)
        session.conversation?.turns[0].answer = turn.answer
        XCTAssertTrue(opened.isEmpty)
        controller.expand(session)
        XCTAssertEqual(opened, [session.id])
        XCTAssertTrue(controller.session(item: saved, draftID: nil) === session)
        XCTAssertEqual(session.history, [turn])
        let next = controller.makeSession(input)
        next.quick = true
        controller.runTextAction(templates[1], in: next)
        XCTAssertNil(next.review)
        for _ in 0..<100 where next.busy { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertEqual(next.history.last?.status, .complete)
        XCTAssertEqual(opened, [session.id])
    }
}

@MainActor func saveSnapshot(_ view: NSView, name: String) throws {
    guard let dir = ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"],
        let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds)
    else { return }
    view.cacheDisplay(in: view.bounds, to: rep)
    guard let context = NSGraphicsContext(bitmapImageRep: rep) else { return }
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = context
    let color: NSColor = view.effectiveAppearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
        ? .init(white: 0.15, alpha: 1) : .init(white: 0.96, alpha: 1)
    color.setFill()
    view.bounds.fill(using: .destinationOver)
    NSGraphicsContext.restoreGraphicsState()
    try rep.representation(using: .png, properties: [:])?.write(
        to: URL(fileURLWithPath: dir).appendingPathComponent(name + ".png"))
}
