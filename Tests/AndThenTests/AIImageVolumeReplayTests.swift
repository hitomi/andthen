import AppKit
import ImageIO
import SwiftUI
import XCTest

import struct AndThen.LibraryItem

@testable import AndThen

private struct ReplayVault: AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? {
        XCTFail("离线测试不访问凭据")
        return nil
    }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { XCTFail("离线测试不写入凭据") }
}

private actor ReplayReceiver: AITransport {
    private(set) var bodies = [Data]()
    private let answer: String
    init(answer: String = "合成图像已收到") { self.answer = answer }
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        bodies.append(try request.body())
        await receive(answer)
    }
}

@MainActor final class AIImageVolumeReplayTests: XCTestCase {
    private func controller(_ receiver: ReplayReceiver) throws -> AIController {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        addTeardownBlock { try FileManager.default.removeItem(at: root) }
        let ai = AIController(store: try LibraryStore(root: root), credentials: ReplayVault(), transport: receiver)
        var settings = ai.settings
        settings.services = [
            AIService(name: "演示", address: "https://example.invalid", models: [AIModel(name: "图片", maxImages: 8)])
        ]
        settings.defaultModelID = settings.targets.first?.id
        try ai.saveSettings(settings)
        return ai
    }

    private func submit(_ ai: AIController, _ session: AISession, retry: AITurn? = nil) async throws {
        ai.request(session, retry: retry)
        if session.review != nil { ai.confirm(session) }
        for _ in 0..<250 where session.busy { try await Task.sleep(for: .milliseconds(5)) }
        XCTAssertFalse(session.busy)
    }

    private func tiff(pages: Int = 1) throws -> Data {
        let bitmap = try CaptureBitmap.image(QRArtwork(text: "合成图", side: 256).png)
        let encoded = NSMutableData()
        let target = try XCTUnwrap(
            CGImageDestinationCreateWithData(encoded, "public.tiff" as CFString, pages, nil))
        for _ in 0..<pages { CGImageDestinationAddImage(target, bitmap, nil) }
        XCTAssertTrue(CGImageDestinationFinalize(target))
        return encoded as Data
    }

    private func images(_ body: Data) throws -> [Data] {
        let json = try XCTUnwrap(JSONSerialization.jsonObject(with: body) as? [String: Any])
        let messages = try XCTUnwrap(json["messages"] as? [[String: Any]])
        return try messages.flatMap { message -> [Data] in
            let parts = message["content"] as? [[String: Any]] ?? []
            return try parts.compactMap { part -> Data? in
                guard let source = part["image_url"] as? [String: String] else { return nil }
                let encoded = try XCTUnwrap(source["url"]?.split(separator: ",").last)
                return try XCTUnwrap(Data(base64Encoded: String(encoded)))
            }
        }
    }

    func testCommittedAttachmentsEqualTransmittedBytesWithSourceVolumeDetached() async throws {
        let receiver = ReplayReceiver()
        let ai = try controller(receiver)
        defer { ai.cancelAll() }
        let original = try tiff()
        let id = try ai.store.putImage(original)
        let record = try ai.store.save(LibraryItem(kind: .capture, imageID: id))
        let sourceVolume = try XCTUnwrap(ai.store.sealVolume())
        let extra = try QRArtwork(text: "第二张", side: 256).png
        let s = ai.makeSession(
            AIInput(images: [
                AIImage(id: id, sourceRecordID: record.id, sourceVersion: record.version), AIImage(data: extra),
                AIImage(data: original),
            ]))
        s.question = "对照图片"
        try await submit(ai, s)
        let bodies = await receiver.bodies
        let first = try images(XCTUnwrap(bodies.first))
        XCTAssertEqual(first.count, 3)
        let row = try XCTUnwrap(ai.store.item(id: s.id))
        XCTAssertEqual(try row.attachments.map { try ai.store.image(id: $0) }, first.map(Optional.some))
        XCTAssertEqual(try ai.store.image(id: id), original)
        let detached = sourceVolume.file.deletingLastPathComponent().appendingPathComponent("unplugged")
        try FileManager.default.moveItem(at: sourceVolume.file, to: detached)
        let reopened = AIController(store: ai.store, credentials: ReplayVault(), transport: receiver)
        defer { reopened.cancelAll() }
        let chat = try XCTUnwrap(reopened.session(item: row, draftID: nil))
        let turn = try XCTUnwrap(chat.history.first)
        chat.question = "继续"
        try await submit(reopened, chat)
        XCTAssertNil(chat.error)
        try await submit(reopened, chat, retry: turn)
        XCTAssertNil(chat.error)
        let calls = await receiver.bodies
        XCTAssertEqual(calls.count, 3)
        for call in calls.dropFirst() { XCTAssertEqual(try images(call), first) }
    }

    func testUnsupportedConversionKeepsEditableBatchAndDoesNotPublishPartialTurn() async throws {
        let receiver = ReplayReceiver()
        let ai = try controller(receiver)
        defer { ai.cancelAll() }
        let parts = [
            AIImage(data: try QRArtwork(text: "可用", side: 256).png),
            AIImage(data: try tiff(pages: 2), title: "多页附件"),
        ]
        let s = ai.makeSession(AIInput(images: parts))
        s.question = "核对图片"
        try await submit(ai, s)
        XCTAssertTrue(s.history.isEmpty)
        XCTAssertEqual(s.input.images, parts)
        XCTAssertEqual(s.question, "核对图片")
        XCTAssertTrue(s.error?.contains("多页附件") == true)
        XCTAssertNil(try ai.store.item(id: s.id))
        XCTAssertTrue(try ai.store.volumes().isEmpty)
        let calls = await receiver.bodies
        XCTAssertTrue(calls.isEmpty)
    }

    func testDisconnectedSnapshotBlocksReplayAndFollowUpButNotExplicitTextOnlyContext() async throws {
        let receiver = ReplayReceiver()
        let ai = try controller(receiver)
        defer { ai.cancelAll() }
        let s = ai.makeSession(AIInput(images: [AIImage(data: try tiff())]))
        s.question = "第一帧"
        try await submit(ai, s)
        let turn = try XCTUnwrap(s.history.first)
        let volume = try XCTUnwrap(ai.store.sealVolume())
        let detached = volume.file.deletingLastPathComponent().appendingPathComponent("offline")
        try FileManager.default.moveItem(at: volume.file, to: detached)
        s.question = "追问草稿"
        try await submit(ai, s)
        XCTAssertTrue(s.error?.contains("卷 " + String(volume.number)) == true)
        try await submit(ai, s, retry: turn)
        XCTAssertEqual(s.question, "追问草稿")
        XCTAssertEqual(s.history, [turn])
        let old = try AIConversation.decode(XCTUnwrap(ai.store.item(id: s.id)))
        XCTAssertEqual(old.turns, [turn])
        s.excluded.insert(turn.id)
        try await submit(ai, s)
        XCTAssertEqual(s.history.last?.status, .complete)
        XCTAssertEqual(s.history.last?.context, [])
        try FileManager.default.moveItem(at: detached, to: volume.file)
        try await submit(ai, s, retry: turn)
        let calls = await receiver.bodies
        XCTAssertEqual(calls.count, 3)
        XCTAssertTrue(try images(XCTUnwrap(calls.dropFirst().first)).isEmpty)
        XCTAssertEqual(try images(XCTUnwrap(calls.last)), try images(XCTUnwrap(calls.first)))
        XCTAssertEqual(s.history.last?.retryOf, turn.id)
        XCTAssertEqual(s.history.last?.prompt, turn.prompt)
    }

    func testLegacyTIFFContextRemainsUsableWithoutRewritingTheOriginalTurn() async throws {
        let receiver = ReplayReceiver()
        let ai = try controller(receiver)
        defer { ai.cancelAll() }
        let id = try ai.store.putImage(tiff())
        let oldPrompt = AIPrompt(before: "旧图", images: [AIImage(id: id)])
        let oldTurn = AITurn(
            target: ai.settings.targets[0], prompt: oldPrompt, context: [], status: .complete, answer: "旧回答")
        let old = AIConversation(
            id: UUID(), origin: "截图", template: AITemplate.free(AIInput(images: oldPrompt.images)),
            turns: [oldTurn])
        let row = try ai.store.save(old.record(merging: nil))
        let session = try XCTUnwrap(ai.session(item: row, draftID: nil))
        session.question = "继续分析"
        try await submit(ai, session)
        try await submit(ai, session, retry: oldTurn)
        let calls = await receiver.bodies
        XCTAssertEqual(calls.count, 2)
        let replay = try images(XCTUnwrap(calls.last))
        XCTAssertEqual(try images(XCTUnwrap(calls.first)), replay)
        let saved = try AIConversation.decode(XCTUnwrap(ai.store.item(id: old.id)))
        XCTAssertEqual(saved.turns.first, oldTurn)
        let snapshotID = try XCTUnwrap(saved.turns.last?.prompt.images.first?.id)
        XCTAssertNotEqual(snapshotID, id)
        XCTAssertEqual(try ai.store.image(id: snapshotID), replay.first)
    }

    func testVisibleConversationRefreshesPreviewWithoutReopeningOrReplacingDraft() async throws {
        _ = NSApplication.shared
        let receiver = ReplayReceiver(answer: String(repeating: "这是合成的绿色色板。\n", count: 80))
        let ai = try controller(receiver)
        defer { ai.cancelAll() }
        let context = try CaptureBitmap.context(CGSize(width: 90, height: 60))
        context.setFillColor(CaptureColor(red: 0, green: 1, blue: 0).color)
        context.fill(CGRect(x: 0, y: 0, width: 90, height: 60))
        let png = try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        let s = ai.makeSession(AIInput(images: [AIImage(data: png)]))
        s.question = "图片"
        try await submit(ai, s)
        s.question = "未发送草稿"
        let item = try XCTUnwrap(ai.store.item(id: s.id))
        let volume = try XCTUnwrap(ai.store.sealVolume())
        let detached = volume.file.deletingLastPathComponent().appendingPathComponent("away")
        try FileManager.default.moveItem(at: volume.file, to: detached)
        func chat(_ generation: UInt64) -> AIChatView {
            AIChatView(controller: ai, item: item, volumeGeneration: generation)
        }
        let host = NSHostingController(rootView: chat(0))
        host.sizingOptions = []
        let panel = ToolPanel()
        defer {
            panel.contentViewController = nil
            panel.close()
        }
        // Compare the sRGB fixture in its own space even on profiled external displays.
        panel.colorSpace = .sRGB
        panel.contentViewController = host
        panel.setContentSize(CGSize(width: 430, height: 510))
        func layout() async throws {
            for _ in 0..<8 {
                host.view.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(20))
            }
            XCTAssertFalse(panel.isVisible)
        }
        func thread(_ view: NSView) -> NSScrollView? {
            if let scroll = view as? NSScrollView, let doc = scroll.documentView,
                doc.frame.height > scroll.frame.height + 100
            {
                return scroll
            }
            for child in view.subviews { if let result = thread(child) { return result } }
            return nil
        }
        func hasGreenPreview() async throws -> Bool {
            try await layout()
            let view = host.view
            let bitmap = try XCTUnwrap(view.bitmapImageRepForCachingDisplay(in: view.bounds))
            view.cacheDisplay(in: view.bounds, to: bitmap)
            for x in stride(from: 0, to: bitmap.pixelsWide, by: 9) {
                for y in stride(from: 0, to: bitmap.pixelsHigh, by: 9) {
                    if let color = bitmap.colorAt(x: x, y: y)?.usingColorSpace(.sRGB), color.greenComponent > 0.92,
                        color.redComponent < 0.1, color.blueComponent < 0.1
                    {
                        return true
                    }
                }
            }
            return false
        }
        try await layout()
        let scroll = try XCTUnwrap(thread(host.view))
        scroll.contentView.scroll(to: CGPoint(x: 0, y: 30))
        scroll.reflectScrolledClipView(scroll.contentView)
        let before = try await hasGreenPreview()
        XCTAssertFalse(before)
        XCTAssertEqual(scroll.documentVisibleRect.minY, 30, accuracy: 1)
        try FileManager.default.moveItem(at: detached, to: volume.file)
        host.rootView = chat(1)
        var mounted = try await hasGreenPreview()
        for _ in 0..<5 where !mounted { mounted = try await hasGreenPreview() }
        XCTAssertTrue(mounted)
        try FileManager.default.moveItem(at: volume.file, to: detached)
        host.rootView = chat(2)
        let after = try await hasGreenPreview()
        XCTAssertFalse(after)
        XCTAssertEqual(s.question, "未发送草稿")
        XCTAssertTrue(scroll === thread(host.view))
        XCTAssertEqual(scroll.documentVisibleRect.minY, 30, accuracy: 1)
        let count = await receiver.bodies.count
        XCTAssertEqual(count, 1)
    }
}
