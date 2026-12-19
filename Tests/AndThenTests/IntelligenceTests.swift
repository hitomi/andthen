import XCTest
import struct AndThen.LibraryItem

@testable import AndThen

private struct EmptyVault: AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? { nil }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws {}
}
private actor TestAITransport: AITransport {
    enum Mode { case normal, broken, slow }
    var messages = [AIRequest]()
    var mode = Mode.normal
    func configure(_ mode: Mode) { self.mode = mode }
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        messages.append(request)
        await receive("第一段")
        switch mode {
        case .broken: throw AIError("连接中断")
        case .slow: try await Task.sleep(for: .seconds(20))
        case .normal: await receive(" 第二段")
        }
    }
}

final class IntelligenceTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent("AndThen-AI-" + UUID().uuidString)
    private let transport = TestAITransport()
    override func tearDownWithError() throws {
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }
    @MainActor private func configured() throws -> AIController {
        let controller = AIController(
            store: try LibraryStore(root: root), credentials: EmptyVault(), transport: transport)
        var config = controller.settings
        config.services = [
            AIService(name: "甲", address: "https://one.example/v1", models: [AIModel(name: "vision", maxImages: 3)]),
            AIService(name: "乙", address: "https://two.example/v1/chat/completions", models: [AIModel(name: "text")]),
        ]
        config.defaultModelID = config.targets.first?.id
        try controller.saveSettings(config)
        return controller
    }
    @MainActor private func wait(_ session: AISession) async throws {
        for _ in 0..<200 where session.busy { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertFalse(session.busy)
    }
    func testTemplatesAndRequests() throws {
        let template = AITemplate(name: "双语", body: "{{text}}\n{{image}}\n{{input}} {{text}}")
        let original = "第一行\n{{clipboard}}"
        let prompt = try template.expand(
            values: [.text: original, .input: "说明"], images: [AIImage(id: "A"), AIImage(id: "B")])
        XCTAssertEqual(prompt.before, original + "\n")
        XCTAssertEqual(prompt.after, "\n说明 " + original)
        for body in ["无变量", "{{missing}}", "{{text}", "{{image}}{{image}}", "{{{text}}}"] {
            XCTAssertThrowsError(try AITemplate(name: "无效", body: body).parts())
        }
        let service = AIService(name: "甲", address: "https://example.org/v1/", models: [AIModel(name: "model")])
        XCTAssertEqual(service.endpoint?.absoluteString, "https://example.org/v1/chat/completions")
        XCTAssertNotNil(AIService(address: "http://127.0.0.1:8888/v1").endpoint)
        for address in ["http://example.org", "https://a:b@example.org", "https://example.org?key=x", "file:///tmp/x"] {
            XCTAssertNil(AIService(address: address).endpoint)
        }
        let config = AISettings(services: [service])
        let target = try XCTUnwrap(config.targets.first)
        var withModel = template
        withModel.modelID = target.id
        XCTAssertThrowsError(try withModel.validate(in: config))
        let request = AIRequest(
            target: target, history: [], prompt: prompt,
            images: ["A": Data([0x89, 0x50, 0x4e, 0x47]), "B": Data([0xff, 0xd8])])
        let data = try request.body()
        let payload = try XCTUnwrap(try JSONSerialization.jsonObject(with: data) as? [String: Any])
        let messages = try XCTUnwrap(payload["messages"] as? [[String: Any]])
        let parts = try XCTUnwrap(messages.first?["content"] as? [[String: Any]])
        XCTAssertEqual(parts.compactMap { $0["type"] as? String }, ["text", "image_url", "image_url", "text"])
        XCTAssertEqual(parts[0]["text"] as? String, original + "\n")
        XCTAssertEqual(parts[3]["text"] as? String, "\n说明 " + original)
        for status in [301, 307, 400, 401, 403, 404, 429, 500] {
            XCTAssertThrowsError(try AIHTTPTransport.check(status))
        }
    }

    @MainActor func testPrivacyAndRetryUseFrozenClipboard() async throws {
        let c = try configured()
        var settings = c.settings
        let item = AITemplate(name: "引用", body: "资料 {{text}}\n附加 {{clipboard}}\n{{input}}")
        settings.templates.append(item)
        try c.saveSettings(settings)
        var text = "A"
        var reads = 0
        c.readClipboard = {
            reads += 1
            return (text, "Safari")
        }
        let s = c.makeSession(AIInput(text: "{{image}}", origin: "剪贴板"), templateID: item.id)
        s.question = "问题"
        XCTAssertNil(c.blockingReason(s))
        XCTAssertEqual(reads, 0)
        text = "B"
        c.request(s)
        XCTAssertEqual(reads, 1)
        XCTAssertEqual(s.review?.prompt.text, "资料 {{image}}\n附加 B\n问题")
        c.cancelReview(s)
        XCTAssertTrue(try c.store.items(kind: .conversation).isEmpty)
        text = "C"
        c.request(s)
        XCTAssertEqual(s.review?.reason, "核对引用内容")
        text = "D"
        c.confirm(s)
        XCTAssertNil(s.review)
        try await wait(s)
        let first = try XCTUnwrap(s.history.first)
        XCTAssertEqual(first.status, .complete)
        XCTAssertEqual(first.prompt.text, "资料 {{image}}\n附加 C\n问题")
        settings.templates.removeAll()
        try c.saveSettings(settings)
        s.question = "不该丢失的草稿"
        c.request(s, retry: first)
        XCTAssertEqual(s.review?.prompt, first.prompt)
        c.confirm(s)
        try await wait(s)
        XCTAssertEqual(reads, 2)
        XCTAssertEqual(s.question, "不该丢失的草稿")
        let record = try XCTUnwrap(c.store.item(id: s.id))
        let stored = try AIConversation.decode(record)
        XCTAssertEqual(stored.template, item)
        XCTAssertEqual(stored.turns.count, 2)
        XCTAssertEqual(stored.turns.last?.retryOf, first.id)
    }

    @MainActor func testChangesToReviewedFollowUpAndRetryContext() async throws {
        let c = try configured()
        let s = c.makeSession(AIInput())
        s.question = "原始"
        c.request(s)
        c.confirm(s)
        try await wait(s)
        let first = try XCTUnwrap(s.history.first)
        s.question = "追问一"
        c.switchModel(s, to: c.settings.targets[1].id)
        XCTAssertEqual(s.review?.history.map(\.id), [first.id])
        c.confirm(s)
        s.question = "改写追问"
        c.request(s)
        XCTAssertEqual(s.review?.reason, "核对变更后的输入")
        c.confirm(s)
        try await wait(s)
        c.request(s, retry: first)
        XCTAssertEqual(s.review?.target, first.target)
        c.confirm(s)
        try await wait(s)
        XCTAssertEqual(s.targetID, c.settings.targets[1].id)
        let retry = try XCTUnwrap(s.history.last)
        s.question = "继续"
        c.request(s)
        XCTAssertEqual(s.review?.foreign, [retry.id])
        c.cancelReview(s)
        XCTAssertEqual(s.question, "继续")
        c.request(s)
        c.confirm(s)
        try await wait(s)
        s.question = "同一地址"
        c.request(s)
        XCTAssertNil(s.review)
        try await wait(s)
        XCTAssertEqual(s.history.count, 5)
        let restored = AIController(store: c.store, credentials: EmptyVault(), transport: transport)
        let old = try XCTUnwrap(restored.session(item: c.store.item(id: s.id), draftID: nil))
        old.question = "重新打开"
        restored.request(old)
        XCTAssertNotNil(old.review)
    }

    @MainActor func testWriteBeforeSendAndRecovery() async throws {
        let c = try configured()
        let s = c.makeSession(AIInput())
        s.question = "事务"
        c.request(s)
        try c.store.db.run("PRAGMA query_only=ON")
        c.confirm(s)
        try await wait(s)
        XCTAssertTrue(s.history.isEmpty)
        XCTAssertNotNil(s.error)
        let calls = await transport.messages
        XCTAssertTrue(calls.isEmpty)
        try c.store.db.run("PRAGMA query_only=OFF")
        await transport.configure(.slow)
        c.request(s)
        c.confirm(s)
        for _ in 0..<100 where s.history.last?.answer.isEmpty != false { try await Task.sleep(for: .milliseconds(10)) }
        let item = try XCTUnwrap(c.store.item(id: s.id))
        XCTAssertEqual(try AIConversation.decode(item).turns.first?.status, .running)
        c.stop(s)
        try await wait(s)
        XCTAssertEqual(s.history.first?.status, .stopped)
        XCTAssertEqual(s.history.first?.answer, "第一段")
        await transport.configure(.broken)
        s.question = "再试"
        c.request(s)
        try await wait(s)
        XCTAssertEqual(s.history.last?.status, .failed)
        XCTAssertEqual(s.context.count, 0)
        var interrupted = try XCTUnwrap(s.conversation)
        interrupted.turns[1].status = .running
        try c.store.save(interrupted.record(merging: item))
        _ = AIController(store: c.store, credentials: EmptyVault(), transport: transport)
        let recovered = try AIConversation.decode(XCTUnwrap(c.store.item(id: s.id)))
        XCTAssertEqual(recovered.turns.last?.status, .interrupted)
        XCTAssertEqual(recovered.turns.last?.answer, "第一段")
    }

    @MainActor func testImageOrderAndMissingOriginal() async throws {
        let c = try configured()
        var settings = c.settings
        settings.services[1].models.append(AIModel(name: "single", maxImages: 1))
        try c.saveSettings(settings)
        let id = try XCTUnwrap(c.templates.first(where: { $0.name == "看图回答" })?.id)
        func sample(red: CGFloat, blue: CGFloat) throws -> Data {
            let context = try CaptureBitmap.context(CGSize(width: 192, height: 192))
            context.setFillColor(CaptureColor(red: red, green: 0, blue: blue).color)
            context.fill(CGRect(x: 0, y: 0, width: 192, height: 192))
            return try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
        }
        let a = try sample(red: 0, blue: 1)
        let b = try sample(red: 1, blue: 0)
        let s = c.makeSession(
            AIInput(images: [AIImage(data: b, title: "二"), AIImage(data: a, title: "一")]), templateID: id)
        XCTAssertNotNil(c.blockingReason(s))
        s.question = "比较"
        c.switchModel(s, to: c.settings.targets[1].id)
        c.confirm(s)
        XCTAssertNotNil(c.blockingReason(s))
        c.switchModel(s, to: c.settings.targets[2].id)
        XCTAssertNotNil(c.blockingReason(s))
        XCTAssertEqual(s.input.images.count, 2)
        c.switchModel(s, to: c.settings.targets[0].id)
        c.confirm(s)
        c.request(s)
        XCTAssertEqual(s.review?.reason, "确认图片与顺序")
        c.confirm(s)
        try await wait(s)
        let item = try XCTUnwrap(c.store.item(id: s.id))
        XCTAssertEqual(item.attachments.count, 2)
        XCTAssertEqual(try c.store.image(id: item.attachments[0]), b)
        XCTAssertEqual(try c.store.image(id: item.attachments[1]), a)
        let missing = c.makeSession(
            AIInput(images: [AIImage(id: item.attachments[0]), AIImage(id: "missing")]), templateID: id)
        missing.question = "离线"
        c.request(missing)
        c.confirm(missing)
        try await wait(missing)
        XCTAssertTrue(missing.history.isEmpty)
        XCTAssertEqual(missing.input.images.count, 2)
        XCTAssertNotNil(missing.error)
        let calls = await transport.messages
        XCTAssertEqual(calls.count, 1)
        // Validate the actual image parts separately from the model's wording.
        let body = try XCTUnwrap(calls.first).body()
        let payload = try XCTUnwrap(try JSONSerialization.jsonObject(with: body) as? [String: Any])
        let messages = try XCTUnwrap(payload["messages"] as? [[String: Any]])
        let parts = try XCTUnwrap(messages.last?["content"] as? [[String: Any]])
        let urls = parts.compactMap { ($0["image_url"] as? [String: String])?["url"] }
        let prefix = "data:image/png;base64,"
        let sent = try urls.map { url -> Data in
            XCTAssertTrue(url.hasPrefix(prefix))
            return try XCTUnwrap(Data(base64Encoded: String(url.dropFirst(prefix.count))))
        }
        XCTAssertEqual(sent, [b, a])
        let colors = try sent.map { data -> String in
            let bitmap = try CaptureBitmap.image(data)
            XCTAssertEqual(bitmap.captureSize, CGSize(width: 192, height: 192))
            return try XCTUnwrap(CaptureBitmap.pixel(bitmap, x: 96, yFromTop: 96)).hex
        }
        XCTAssertEqual(colors, ["#FF0000", "#0000FF"])
    }
    @MainActor func testCaptureAbandonBeforeSendAndErrors() async throws {
        let c = try configured()
        var restores = 0
        var saves = 0
        let input = AIInput(text: "文字", origin: "截图", beforeSend: { saves += 1 }, onAbandon: { restores += 1 })
        let s = c.makeSession(input)
        s.question = "测试"
        c.request(s)
        c.cancelReview(s)
        XCTAssertEqual(restores, 1)
        XCTAssertEqual(saves, 0)
        let submitted = c.makeSession(input)
        submitted.question = "提交"
        c.request(submitted)
        c.confirm(submitted)
        try await wait(submitted)
        XCTAssertEqual(saves, 1)
        c.request(submitted, retry: submitted.history[0])
        c.confirm(submitted)
        try await wait(submitted)
        XCTAssertEqual(saves, 1)
        XCTAssertEqual(restores, 1)
        var failed = input
        failed.beforeSend = { throw AIError("测试失败") }
        let bad = c.makeSession(failed)
        bad.question = "失败"
        c.request(bad)
        try await wait(bad)
        XCTAssertTrue(bad.history.isEmpty)
        c.discardDraft(bad.id)
        XCTAssertEqual(restores, 2)
    }
}

private final class OfflineProtocol: URLProtocol {
    override class func canInit(with request: URLRequest) -> Bool { true }
    override class func canonicalRequest(for request: URLRequest) -> URLRequest { request }
    override func startLoading() {
        let url = request.url!
        let json = url.path.contains("json")
        let status = url.path.contains("auth") ? 401 : 200
        let response = HTTPURLResponse(
            url: url, statusCode: status, httpVersion: "HTTP/1.1",
            headerFields: ["Content-Type": json ? "application/json" : "text/event-stream"])!
        client?.urlProtocol(self, didReceive: response, cacheStoragePolicy: .notAllowed)
        if json {
            client?.urlProtocol(self, didLoad: Data(#"{"choices":[{"message":{"content":"单次回复"}}]}"#.utf8))
        } else {
            if url.path.contains("mixed") {
                let reasoning =
                    "data: {\"choices\":[{\"delta\":{\"reasoning\":\"忽略\",\"reasoning_content\":\"忽略\"}}]}\n\n"
                client?.urlProtocol(self, didLoad: Data(reasoning.utf8))
            }
            let reply =
                ": hello\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"哈\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"喽\"}}]}\n\n"
            for byte in reply.utf8 { client?.urlProtocol(self, didLoad: Data([byte])) }
            if url.path.contains("stall") { return }
            if !url.path.contains("drop") { client?.urlProtocol(self, didLoad: Data("data: [DONE]\n\n".utf8)) }
        }
        client?.urlProtocolDidFinishLoading(self)
    }
    override func stopLoading() {}
}

private actor ReplyText {
    var text = ""
    func append(_ fragment: String) { text += fragment }
}

extension IntelligenceTests {
    func testOfflineStreamingTransport() async throws {
        let http = AIHTTPTransport(protocolClass: OfflineProtocol.self)
        for path in ["sse", "json", "drop", "auth", "mixed"] {
            let service = AIService(
                name: "本地替身", address: "https://mock.invalid/" + path, models: [AIModel(name: "offline")])
            let target = try XCTUnwrap(AISettings(services: [service]).targets.first)
            let result = ReplyText()
            do {
                try await http.complete(
                    AIRequest(target: target, history: [], prompt: AIPrompt(before: "测试")), credentials: EmptyVault()
                ) {
                    await result.append($0)
                }
                XCTAssertTrue(path == "sse" || path == "json" || path == "mixed")
            } catch let error as AIError {
                XCTAssertTrue(path == "drop" || path == "auth")
                XCTAssertTrue(error.message.contains(path == "drop" ? "连接中断" : "认证"))
            }
            let text = await result.text
            XCTAssertEqual(text, path == "auth" ? "" : path == "json" ? "单次回复" : "哈喽")
        }
    }

    @MainActor func testAddressChangesAndCaptureShutdown() async throws {
        let c = try configured()
        let draft = c.makeSession(AIInput(text: "首轮素材"))
        draft.question = "说明"
        let known = c.makeSession(AIInput())
        known.question = "让第二个目标先通过核对"
        c.switchModel(known, to: c.settings.targets[1].id)
        c.confirm(known)
        c.request(known)
        c.confirm(known)
        try await wait(known)
        var updated = c.settings
        updated.services[0].address = updated.services[1].address
        try c.saveSettings(updated)
        c.request(draft)
        XCTAssertEqual(draft.review?.reason, "核对服务地址")
        c.cancelReview(draft)
        XCTAssertEqual(draft.question, "说明")
        var restores = 0
        var opens = 0
        c.onOpen = { _ in opens += 1 }
        let capture = c.makeSession(AIInput(onAbandon: { restores += 1 }))
        c.expand(capture)
        XCTAssertEqual(opens, 0)
        c.cancelAll()
        c.cancelAll()
        XCTAssertEqual(restores, 1)
    }
}

extension IntelligenceTests {
    @MainActor func testOriginsTemplateSnapshotAndOCR() async throws {
        let c = try configured()
        let translate = try XCTUnwrap(c.templates.first(where: { $0.name == "翻译" }))
        let literal = "原始 {{image}}\n{{url}}"
        let first = c.makeSession(AIInput(text: literal, origin: "划词"), templateID: translate.id)
        let second = c.makeSession(AIInput(text: literal, origin: "剪贴板"), templateID: translate.id)
        for s in [first, second] {
            c.request(s)
            c.confirm(s)
            try await wait(s)
        }
        XCTAssertEqual(first.history.first?.prompt, second.history.first?.prompt)
        XCTAssertTrue(first.history.first?.prompt.text.contains(literal) == true)
        let draft = c.makeSession(AIInput(text: literal, origin: "划词"), templateID: translate.id)
        var updated = c.settings
        let index = try XCTUnwrap(updated.templates.firstIndex(where: { $0.id == translate.id }))
        updated.templates[index].body = "新正文 {{text}}"
        updated.templates[index].modelID = updated.targets[1].id
        try c.saveSettings(updated)
        XCTAssertEqual(draft.review?.target.url, updated.targets[1].url)
        XCTAssertEqual(draft.review?.prompt.text, "新正文 " + literal)
        c.confirm(draft)
        XCTAssertEqual(draft.template, updated.templates[index])
        XCTAssertEqual(
            c.makeSession(AIInput(text: literal, origin: "剪贴板"), templateID: translate.id).template, draft.template)
        XCTAssertEqual(try AIConversation.decode(XCTUnwrap(c.store.item(id: first.id))).template, translate)

        let ocr = AITemplate(
            name: "字段组合", body: "{{ocr}}\n{{app}}\n{{url}}\n{{language}}\n{{input}}\n{{clipboard}}",
            modelID: updated.targets[1].id)
        updated.templates.append(ocr)
        try c.saveSettings(updated)
        var reads = 0
        c.readClipboard = {
            reads += 1
            return ("确认内容", "Safari")
        }
        let textOnly = c.makeSession(
            AIInput(
                images: [AIImage(id: "offline")], origin: "截图", app: "浏览器", url: "https://example.org", ocr: "离线 OCR"),
            templateID: ocr.id)
        textOnly.question = "请翻译"
        textOnly.fields[.language] = "英文"
        XCTAssertNil(c.blockingReason(textOnly))
        XCTAssertEqual(reads, 0)
        c.request(textOnly)
        XCTAssertEqual(textOnly.review?.prompt.text, "离线 OCR\n浏览器\nhttps://example.org\n英文\n请翻译\n确认内容")
        c.confirm(textOnly)
        try await wait(textOnly)
        XCTAssertEqual(reads, 1)
        let messages = await transport.messages
        XCTAssertEqual(messages.count, 3)
        XCTAssertTrue(messages[2].images.isEmpty)
        XCTAssertEqual(messages[2].target.model.maxImages, 0)
    }

    @MainActor func testBackgroundContinuationAndFourIndependentCalls() async throws {
        let c = try configured()
        let clip = try c.store.addClipboard(LibraryItem(kind: .clipboard, text: "仅保存已提交的素材"))
        let s = c.makeSession(AIInput(text: clip.text, origin: "剪贴板"))
        s.quick = true
        s.question = "第一轮"
        c.request(s)
        c.confirm(s)
        c.panelClosed(s)
        try await wait(s)
        XCTAssertEqual(s.history.map(\.status), [.complete])
        await transport.configure(.slow)
        s.question = "第二轮"
        c.request(s)
        for _ in 0..<200 where s.history.last?.answer != "第一段" { try await Task.sleep(for: .milliseconds(10)) }
        let loaded = try XCTUnwrap(c.session(item: c.store.item(id: s.id), draftID: nil))
        XCTAssertTrue(loaded === s)
        XCTAssertEqual(loaded.history.count, 2)
        let other = c.newDraft()
        XCTAssertTrue(c.session(item: nil, draftID: other)?.history.isEmpty == true)
        c.stop(s)
        try await wait(s)
        await transport.configure(.broken)
        s.question = "第三轮"
        c.request(s)
        try await wait(s)
        await transport.configure(.normal)
        let failed = try XCTUnwrap(s.history.last)
        c.request(s, retry: failed)
        c.confirm(s)
        try await wait(s)
        try c.store.delete(id: clip.id)
        let reopened = AIController(store: c.store, credentials: EmptyVault(), transport: transport)
        let restored = try XCTUnwrap(reopened.session(item: c.store.item(id: s.id), draftID: nil))
        XCTAssertEqual(restored.history.map(\.status), [.complete, .stopped, .failed, .complete])
        XCTAssertEqual(Set(restored.history.map(\.id)).count, 4)
        XCTAssertEqual(restored.history.first?.prompt.text, clip.text + "\n第一轮")
        XCTAssertEqual(restored.history[3].prompt, restored.history[2].prompt)
        XCTAssertEqual(restored.history[3].retryOf, restored.history[2].id)
        XCTAssertEqual(restored.history[3].context, [restored.history[0].id])
        let partial = restored.history[1]
        XCTAssertEqual(partial.replyInput(selection: "").text, "第一段")
        let selected = partial.replyInput(selection: "一段")
        XCTAssertEqual(selected.text, "一段")
        XCTAssertTrue(selected.images.isEmpty)
        XCTAssertNil(selected.app)
        XCTAssertTrue(reopened.makeSession(selected).history.isEmpty)
        let messages = await transport.messages
        XCTAssertEqual(messages.count, 4)
    }
}

private final class InMemoryCredentials: AICredentials, @unchecked Sendable {
    private let lock = NSLock()
    private var entries: [String: String] = [:]
    func key(serviceID: UUID, endpoint: URL) throws -> String? {
        lock.withLock { entries[serviceID.uuidString + endpoint.absoluteString] }
    }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws {
        lock.withLock { entries[serviceID.uuidString + endpoint.absoluteString] = key }
    }
}

extension IntelligenceTests {
    @MainActor func testCredentialIsolationAndRollback() async throws {
        let store = try LibraryStore(root: root)
        let vault = InMemoryCredentials()
        let c = AIController(store: store, credentials: vault, transport: transport)
        var service = AIService(name: "临时", address: "https://mock.invalid/v1", models: [AIModel(name: "mock")])
        let endpoint = try XCTUnwrap(service.endpoint)
        let key = UUID().uuidString
        try c.saveService(service, key: key)
        let settings = try XCTUnwrap(store.value(namespace: "ai", key: "settings"))
        XCTAssertNil(settings.range(of: Data(key.utf8)))
        let s = c.makeSession(AIInput())
        s.question = "测试"
        c.request(s)
        c.confirm(s)
        try await wait(s)
        let item = try XCTUnwrap(store.item(id: s.id))
        XCTAssertNil(item.metadata?.range(of: Data(key.utf8)))
        XCTAssertFalse(item.text.contains(key))
        try store.db.run("PRAGMA query_only=ON")
        XCTAssertThrowsError(try c.deleteService(service))
        XCTAssertThrowsError(try c.saveService(service, key: UUID().uuidString))
        XCTAssertEqual(try vault.key(serviceID: service.id, endpoint: endpoint), key)
        try store.db.run("PRAGMA query_only=OFF")
        service.address = "https://second.invalid/v1"
        try c.saveService(service, key: nil)
        XCTAssertNil(try vault.key(serviceID: service.id, endpoint: endpoint))
        XCTAssertNil(try vault.key(serviceID: service.id, endpoint: XCTUnwrap(service.endpoint)))
    }
}

extension IntelligenceTests {
    @MainActor func testOnlyReferencedVariablesAndUnsentQuestionSurvives() async throws {
        let c = try configured()
        let draft = c.makeSession(AIInput(text: "选文", origin: "划词"))
        draft.question = "另一个任务的保密问题"
        let template = try XCTUnwrap(c.templates.first { $0.name == "翻译" })
        c.choose(template, for: draft)
        c.request(draft)
        XCTAssertFalse(try XCTUnwrap(draft.review).prompt.text.contains(draft.question))
        c.confirm(draft)
        try await wait(draft)
        let sent = await transport.messages
        XCTAssertEqual(sent.first?.prompt.text, "将下文译成简体中文，保留段落和代码。只输出译文。\n选文")
        XCTAssertEqual(draft.question, "另一个任务的保密问题")
    }

    @MainActor func testNewTypingDuringPreparationAndMaterialDraft() async throws {
        let c = try configured()
        let s = c.makeSession(AIInput())
        s.question = "先提交"
        c.request(s)
        c.confirm(s)
        try await wait(s)
        s.question = "下一轮"
        c.request(s)
        s.question = "稍后还要问"
        try await wait(s)
        XCTAssertEqual(s.history.last?.prompt.text, "下一轮")
        XCTAssertEqual(s.question, "稍后还要问")

        let draft = c.makeSession(AIInput())
        draft.quick = true
        draft.input.images.append(AIImage(id: "draft-image"))
        c.panelClosed(draft)
        XCTAssertEqual(c.session(item: nil, draftID: draft.id)?.input.images.first?.id, "draft-image")
    }

    @MainActor func testRetryCannotImportAnotherConversationOrLoseItsContext() async throws {
        let c = try configured()
        let s = c.makeSession(AIInput())
        s.question = "会话甲"
        c.request(s)
        c.confirm(s)
        try await wait(s)
        let turn = try XCTUnwrap(s.history.first)
        let other = c.makeSession(AIInput())
        c.request(other, retry: turn)
        XCTAssertNil(other.review)
        XCTAssertNotNil(other.error)
        let missing = UUID()
        s.conversation?.turns[0].context = [missing]
        c.request(s, retry: try XCTUnwrap(s.history.first))
        XCTAssertNil(s.review)
        XCTAssertNotNil(s.error)
        let sent = await transport.messages
        XCTAssertEqual(sent.count, 1)
    }

    @MainActor func testShortClipboardIsMeasuredAfterReadingOnlyAtSubmit() async throws {
        let c = try configured()
        var settings = c.settings
        settings.services[0].models[0].contextCharacters = 1
        let template = AITemplate(name: "单字", body: "{{clipboard}}")
        settings.templates.append(template)
        try c.saveSettings(settings)
        var reads = 0
        var clipboard = "甲"
        c.readClipboard = {
            reads += 1
            return (clipboard, nil)
        }
        let s = c.makeSession(AIInput(), templateID: template.id)
        XCTAssertNil(c.blockingReason(s))
        XCTAssertEqual(reads, 0)
        c.request(s)
        XCTAssertEqual(s.review?.prompt.text, "甲")
        c.cancelReview(s)
        clipboard = "超长"
        c.request(s)
        XCTAssertNil(s.review)
        XCTAssertNotNil(s.error)
        XCTAssertEqual(reads, 2)
    }
}

extension IntelligenceTests {
    @MainActor func testRenamingProviderModelRequiresExplicitSelection() async throws {
        let c = try configured()
        let s = c.makeSession(AIInput())
        s.question = "已发送"
        c.request(s)
        c.confirm(s)
        try await wait(s)
        let previous = try XCTUnwrap(s.history.first)
        var service = c.settings.services[0]
        service.models[0].name = "replacement"
        try c.saveService(service, key: nil)
        XCTAssertNil(c.settings.target(previous.target.id))
        s.question = "待核对"
        XCTAssertNotNil(c.blockingReason(s))
        c.request(s, retry: previous)
        XCTAssertNotNil(s.error)
        XCTAssertNil(s.review)
        XCTAssertEqual(s.question, "待核对")
        c.switchModel(s, to: c.settings.targets[0].id)
        XCTAssertEqual(s.review?.target.model.name, "replacement")
        c.confirm(s)
        XCTAssertNil(c.blockingReason(s))
        let sent = await transport.messages
        XCTAssertEqual(sent.count, 1)
    }

    @MainActor func testEditedPictureInvalidatesPendingOCRButNotCommittedRetry() async throws {
        let c = try configured()
        let id = try c.store.putImage(Data("原图".utf8))
        var record = try c.store.save(LibraryItem(kind: .capture, imageID: id, ocr: "旧图文字"))
        let template = try XCTUnwrap(c.templates.first { $0.name == "整理截图文字" })
        let input = AIInput(
            images: [AIImage(id: id)], origin: "资料库", ocr: record.ocr,
            sourceRecordID: record.id, sourceVersion: record.version)
        let sent = c.makeSession(input, templateID: template.id)
        c.request(sent)
        c.confirm(sent)
        try await wait(sent)
        let first = try XCTUnwrap(sent.history.first)
        let fresh = AIController(store: c.store, credentials: EmptyVault(), transport: transport)
        let pending = fresh.makeSession(input, templateID: template.id)
        fresh.request(pending)
        XCTAssertEqual(pending.review?.reason, "首次使用此地址")
        record.version += 1
        record.imageID = try c.store.putImage(Data("重新遮挡".utf8))
        record.ocr = "新图文字"
        try c.store.save(record)
        fresh.confirm(pending)
        try await wait(pending)
        XCTAssertNotNil(pending.error)
        XCTAssertTrue(pending.history.isEmpty)
        XCTAssertNil(try c.store.item(id: pending.id))
        c.request(sent, retry: first)
        c.confirm(sent)
        try await wait(sent)
        let calls = await transport.messages
        XCTAssertEqual(calls.count, 2)
        XCTAssertEqual(calls[1].prompt, first.prompt)
        XCTAssertTrue(calls[1].images.isEmpty)
    }

    @MainActor func testPastedTextRetainsImageSourceWithoutMixingSourceFields() async throws {
        let c = try configured()
        let input = AIInput(
            images: [AIImage(data: Data("图".utf8))], origin: "剪贴板", app: "受限应用", url: "https://example.org/")
        let s = c.makeSession(input)
        s.pasteText("新文字", app: "另一应用")
        XCTAssertEqual(s.input.app, "另一应用")
        XCTAssertNil(s.input.url)
        s.question = "分析"
        c.request(s)
        XCTAssertEqual(s.review?.reason, "首次使用此地址")
        XCTAssertTrue(s.review?.sources.contains("受限应用") == true)
        c.cancelReview(s)
        XCTAssertTrue(s.history.isEmpty)
    }
}

extension IntelligenceTests {
    @MainActor func testStopWhileServerHasStoppedSendingBytes() async throws {
        let c = AIController(
            store: try LibraryStore(root: root), credentials: EmptyVault(),
            transport: AIHTTPTransport(protocolClass: OfflineProtocol.self))
        let service = AIService(name: "本地替身", address: "https://mock.invalid/stall", models: [AIModel(name: "mock")])
        try c.saveService(service, key: nil)
        let s = c.makeSession(AIInput())
        s.question = "停止"
        c.request(s)
        c.confirm(s)
        for _ in 0..<200 where s.history.last?.answer != "哈喽" { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertEqual(s.history.last?.answer, "哈喽")
        c.stop(s)
        try await wait(s)
        XCTAssertFalse(c.hasRunningTasks)
        XCTAssertEqual(s.history.last?.status, .stopped)
        XCTAssertEqual(s.history.last?.answer, "哈喽")
    }
}

extension IntelligenceTests {
    @MainActor func testOfflineVolumeRetainsOCRAndChecksReplacementAtConfirmation() async throws {
        let c = try configured()
        let imageID = try c.store.putImage(QRArtwork(text: "带标注的图像", side: 256).png)
        var item = try c.store.save(LibraryItem(kind: .capture, imageID: imageID, ocr: "最初识别的内容"))
        let volume = try XCTUnwrap(c.store.sealVolume())
        let detached = root.appendingPathComponent("unplugged")
        try FileManager.default.moveItem(at: volume.file, to: detached)
        XCTAssertFalse(try XCTUnwrap(c.store.volumes().first { $0.id == volume.id }).online)
        XCTAssertNil(try c.store.image(id: imageID))

        let source = AIInput(
            text: item.ocr, origin: "OCR", app: "受限应用", ocr: item.ocr,
            sourceRecordID: item.id, sourceVersion: item.version)
        let template = try XCTUnwrap(c.templates.first { $0.name == "翻译" })
        let accepted = c.makeSession(source, templateID: template.id)
        c.request(accepted)
        XCTAssertEqual(accepted.review?.reason, "首次使用此地址")
        c.confirm(accepted)
        try await wait(accepted)
        XCTAssertEqual(accepted.history.last?.status, .complete)
        let fresh = AIController(store: c.store, credentials: EmptyVault(), transport: transport)
        let old = fresh.makeSession(source, templateID: template.id)
        fresh.request(old)
        XCTAssertEqual(old.review?.reason, "首次使用此地址")
        item.ocr = "重新识别得到的文本"
        try c.store.save(item)
        fresh.confirm(old)
        try await wait(old)
        XCTAssertTrue(old.history.isEmpty)
        XCTAssertTrue(old.error?.contains("识别文字已更新") == true)
        let image = c.makeSession(AIInput(images: [AIImage(id: imageID)]))
        image.question = "描述图片"
        c.request(image)
        try await wait(image)
        XCTAssertTrue(image.error?.contains("卷 " + String(volume.number)) == true)
        try FileManager.default.moveItem(at: detached, to: volume.file)
        c.request(image)
        try await wait(image)
        XCTAssertEqual(image.history.last?.status, .complete)
        let calls = await transport.messages
        XCTAssertEqual(calls.count, 2)
        XCTAssertTrue(calls[0].images.isEmpty)
        XCTAssertEqual(calls[1].prompt.images.first?.id, imageID)
    }

    @MainActor func testBatchVersionChangeCannotSendPartialOrStaleImages() async throws {
        let c = try configured()
        let first = try c.store.save(
            LibraryItem(kind: .capture, title: "甲", imageID: try c.store.putImage(QRArtwork(text: "甲", side: 256).png)))
        var second = try c.store.save(
            LibraryItem(kind: .capture, title: "乙", imageID: try c.store.putImage(QRArtwork(text: "乙", side: 256).png)))
        let images = try BatchSelection([second, first]).images()
        let s = c.makeSession(AIInput(images: images))
        s.question = "对照"
        c.request(s)
        second.version += 1
        try c.store.save(second)
        c.confirm(s)
        try await wait(s)
        XCTAssertTrue(s.history.isEmpty)
        XCTAssertNotNil(s.error)
        XCTAssertEqual(s.input.images, images)
        let blocked = await transport.messages
        XCTAssertTrue(blocked.isEmpty)
        s.replaceImages(try BatchSelection([first, second]).images())
        c.request(s)
        c.confirm(s)
        try await wait(s)
        let sent = await transport.messages
        XCTAssertEqual(sent.count, 1)
        let turn = try XCTUnwrap(s.history.first)
        XCTAssertEqual(turn.prompt.images.compactMap(\.id), [first.imageID, second.imageID].compactMap { $0 })
        XCTAssertTrue(turn.prompt.images.allSatisfy { $0.sourceRecordID == nil && $0.sourceVersion == nil })
    }
}

extension IntelligenceTests {
    @MainActor private func savedChat(_ c: AIController, text: String) throws -> LibraryItem {
        let template = AITemplate.free(AIInput())
        let turn = AITurn(target: try XCTUnwrap(c.settings.targets.first), prompt: AIPrompt(before: text),
                          context: [], status: .complete, answer: "回复 " + text)
        let chat = AIConversation(id: UUID(), origin: "历史", template: template, turns: [turn])
        return try c.store.save(chat.record(merging: nil))
    }

    @MainActor func testBrowsingSavedHistoryReleasesTranscriptsAndReopensFromDisk() throws {
        let c = try configured()
        let first = try savedChat(c, text: "第一条")
        weak let previous = try XCTUnwrap(c.session(item: first, draftID: nil))
        XCTAssertNotNil(previous)
        let turnID = previous?.history.first?.id
        var last: AISession?
        for i in 0..<40 {
            let row = try savedChat(c, text: String(repeating: "资料\(i)", count: 512))
            last = c.session(item: row, draftID: nil)
            XCTAssertTrue(last === c.session(item: row, draftID: nil))
        }
        XCTAssertNil(previous)
        let reopened = try XCTUnwrap(c.session(item: first, draftID: nil))
        XCTAssertEqual(reopened.history.first?.id, turnID)
        XCTAssertEqual(reopened.history.first?.answer, "回复 第一条")
        XCTAssertEqual(try c.store.items(kind: .conversation).count, 41)
    }

    @MainActor func testBrowsingOtherChatsKeepsDraftReviewExclusionsAndUnsavedAnswer() async throws {
        let c = try configured()
        let rows = try (0..<5).map { try savedChat(c, text: "历史记录 \($0)") }
        let edit = try XCTUnwrap(c.session(item: rows[0], draftID: nil))
        edit.question = "未发出的追问"
        let excluded = try XCTUnwrap(c.session(item: rows[1], draftID: nil))
        excluded.excluded = [try XCTUnwrap(excluded.history.first?.id)]
        let review = try XCTUnwrap(c.session(item: rows[2], draftID: nil))
        c.request(review, retry: try XCTUnwrap(review.history.first))
        let reviewID = try XCTUnwrap(review.review?.id)
        let unsaved = try XCTUnwrap(c.session(item: rows[3], draftID: nil))
        unsaved.conversation?.turns[0].answer = "未保存的回复"
        try c.store.db.run("PRAGMA query_only=ON")
        c.checkpoint(unsaved)
        try c.store.db.run("PRAGMA query_only=OFF")
        XCTAssertTrue(unsaved.unsaved)
        let selected = try XCTUnwrap(c.session(item: rows[4], draftID: nil))
        c.switchModel(selected, to: c.settings.targets[1].id)
        c.confirm(selected)
        for i in 0..<24 {
            let row = try savedChat(c, text: "另一个会话 \(i)")
            XCTAssertNotNil(c.session(item: row, draftID: nil))
        }
        for (index, session) in [edit, excluded, review, unsaved, selected].enumerated() {
            XCTAssertTrue(c.session(item: rows[index], draftID: nil) === session)
        }
        XCTAssertEqual(edit.question, "未发出的追问")
        XCTAssertTrue(excluded.context.isEmpty)
        XCTAssertEqual(review.review?.id, reviewID)
        XCTAssertEqual(selected.targetID, c.settings.targets[1].id)
        c.checkpoint(unsaved)
        XCTAssertFalse(unsaved.unsaved)
        let saved = try XCTUnwrap(c.store.item(id: unsaved.id))
        XCTAssertEqual(try AIConversation.decode(saved).turns.last?.answer, "未保存的回复")
    }

    @MainActor func testExplicitlyUnsettingDefaultSurvivesEditingAndAddingServices() throws {
        let c = try configured()
        var settings = c.settings
        settings.defaultModelID = nil
        try c.saveSettings(settings)
        var edited = settings.services[0]
        edited.models[0].name = "edited"
        try c.saveService(edited, key: nil)
        XCTAssertNil(c.settings.defaultModelID)
        try c.saveService(AIService(name: "丙", address: "https://third.invalid/v1", models: [AIModel(name: "new")]), key: nil)
        XCTAssertNil(c.settings.defaultModelID)
        XCTAssertNil(c.makeSession(AIInput(text: "保留草稿")).targetID)
    }

    func testServicePortMustBeUsableIncludingIPv6() {
        for port in ["0", "65536", "99999999999999999999999999", "", "-1"] {
            XCTAssertNil(AIService(address: "http://127.0.0.1:\(port)/v1").endpoint, port)
        }
        XCTAssertNotNil(AIService(address: "https://example.invalid").endpoint)
        XCTAssertNotNil(AIService(address: "http://[::1]:11434/v1").endpoint)
        XCTAssertNotNil(AIService(address: "http://[::1]/v1").endpoint)
        XCTAssertNotNil(AIService(address: "https://example.invalid:65535/v1").endpoint)
    }
}

extension IntelligenceTests {
    @MainActor func testReopeningApprovedContextStillFlagsOnlyNewForeignRetry() async throws {
        let c = try configured()
        let s = c.makeSession(AIInput())
        s.question = "首次提问"
        c.request(s)
        c.confirm(s)
        try await wait(s)
        let first = try XCTUnwrap(s.history.first)
        s.question = "换到乙"
        c.switchModel(s, to: c.settings.targets[1].id)
        c.confirm(s)
        c.request(s)
        if s.review != nil { c.confirm(s) }
        try await wait(s)
        XCTAssertEqual(s.history.last?.context, [first.id])
        let row = try XCTUnwrap(c.store.item(id: s.id))
        let other = try savedChat(c, text: "另一个对话")
        XCTAssertNotNil(c.session(item: other, draftID: nil))
        let current = try XCTUnwrap(c.session(item: row, draftID: nil))
        XCTAssertFalse(current === s)
        current.question = "仍在乙"
        c.request(current)
        XCTAssertNil(current.review)
        try await wait(current)
        c.request(current, retry: first)
        XCTAssertEqual(current.review?.target, first.target)
        c.confirm(current)
        try await wait(current)
        let retried = try XCTUnwrap(current.history.last)
        XCTAssertEqual(retried.retryOf, first.id)
        c.checkpoint(s) // Late action from the old detail view cannot overwrite later turns.
        XCTAssertNotNil(c.session(item: other, draftID: nil))
        let back = try XCTUnwrap(c.session(item: row, draftID: nil))
        XCTAssertFalse(back === current)
        back.question = "再给乙"
        c.request(back)
        XCTAssertEqual(back.review?.foreign, [retried.id])
        XCTAssertEqual(back.review?.target.id, c.settings.targets[1].id)
        let messages = await transport.messages
        XCTAssertEqual(messages.count, 4)
    }
}
