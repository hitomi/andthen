import Foundation

struct AIImage: Codable, Equatable, Sendable {
    var id: String?
    var data: Data?
    var title = "图片"
    var sourceRecordID: UUID?
    var sourceVersion: Int?
    var sourceMarkup: Data?

    // Bytes belong to the image volume. Never duplicate them in archive metadata.
    enum CodingKeys: CodingKey { case id, title }

    func offlineLabel(in store: LibraryStore) -> String {
        guard let id, let volumes = try? store.volumeNumbers(imageID: id), !volumes.isEmpty else { return String(localized: "原图缺失") }
        return String(localized: "离线 · 卷 ") + volumes.map(String.init).joined(separator: "、")
    }
}

struct AIInput {
    var text: String?
    var images: [AIImage] = []
    var origin = "对话"
    var originLabel: String {
        switch origin {
        case "对话", "回答", "截图", "贴图", "二维码", "剪贴板", "专用复制", "划词", "快捷键", "资料库", "合并文本":
            L10n.text(origin)
        default: origin
        }
    }
    var app: String?
    var url: String?
    var ocr: String?
    // Local recognition of the current preview can finish before the catalog job.
    var temporaryOCR = false
    var sourceApps: [String] = []
    var sourceRecordID: UUID?
    var sourceVersion: Int?
    var beforeSend: (() async throws -> Void)?
    var onAbandon: (() -> Void)?

    /// An unsent material can outlive a library edit. A retry uses the original
    /// conversation snapshot instead of referring back to a mutable library item.
    func verifySource(in store: LibraryStore, template: AITemplate) throws {
        let fields = template.fields
        var checkedSource: LibraryItem?
        if fields.contains(.image) || fields.contains(.ocr) {
            for image in images {
                guard let id = image.sourceRecordID else { continue }
                guard let record = try store.item(id: id, withEvents: false), record.version == image.sourceVersion,
                    record.imageID == image.id, record.markup == image.sourceMarkup
                else { throw AIError(String(localized: "「\(image.title)」已更新或移除，请重新选择后发送。")) }
                if id == sourceRecordID { checkedSource = record }
            }
        }
        guard let sourceRecordID else { return }
        // The independent OCR action supplies text without attaching an image.
        let sourceImage = images.first(where: { $0.id != nil })
        let textFromOCR = fields.contains(.text) && text != nil && sourceImage == nil
        guard textFromOCR || (sourceImage != nil && fields.contains(.image)) || fields.contains(.ocr) else { return }
        guard let item = try checkedSource ?? store.item(id: sourceRecordID, withEvents: false), item.version == sourceVersion,
            let imageID = item.imageID, sourceImage == nil || sourceImage?.id == imageID
        else { throw AIError(String(localized: "来源图片已更新或移除，请重新选择后发送。")) }
        let usesOCR = fields.contains(.ocr)
        guard textFromOCR || usesOCR else { return }
        if usesOCR, temporaryOCR, !textFromOCR, sourceImage != nil, item.ocr == nil { return }
        guard let saved = item.ocr,
              !textFromOCR || text.map({ saved.utf8.elementsEqual($0.utf8) }) == true,
              !usesOCR || ocr.map({ saved.utf8.elementsEqual($0.utf8) }) == true else {
            throw AIError(String(localized: "识别文字已更新，请重新选择图片并核对文字。"))
        }
    }
}

struct AIModel: Codable, Identifiable, Equatable, Sendable {
    enum DirectAnswers: String, Codable, Sendable {
        case textTools, all
    }

    var id = UUID()
    var name = ""
    var maxImages = 0
    var contextCharacters = 128_000
    // Absent for existing models and providers that use their own defaults.
    var directAnswers: DirectAnswers?
    var capability: String {
        switch maxImages {
        case 0: return String(localized: "仅文字")
        case 1: return String(localized: "单图")
        default: return String(localized: "最多 \(maxImages) 张图片")
        }
    }
}

struct AIService: Codable, Identifiable, Equatable, Sendable {
    var id = UUID()
    var name = ""
    var address = ""
    var models = [AIModel()]

    var endpoint: URL? {
        let trimmed = address.trimmingCharacters(in: .whitespacesAndNewlines)
        guard var c = URLComponents(string: trimmed), let host = c.host?.lowercased(), !host.isEmpty,
            c.user == nil, c.password == nil, c.query == nil, c.fragment == nil,
            c.scheme?.lowercased() == "https"
                || (c.scheme?.lowercased() == "http" && ["localhost", "127.0.0.1", "[::1]", "::1"].contains(host))
        else { return nil }
        // URLComponents also accepts empty ports and numbers too large to
        // represent as Int. Reject them before URL normalization drops them.
        if let range = c.rangeOfHost, let string = c.string, string[range.upperBound...].hasPrefix(":") {
            guard let port = c.port, (1...65535).contains(port) else { return nil }
        }
        c.host = host
        c.scheme = c.scheme?.lowercased()
        while c.path.hasSuffix("/") { c.path.removeLast() }
        if !c.path.hasSuffix("/chat/completions") { c.path += "/chat/completions" }
        return c.url
    }

    func validate(services: [AIService]) throws {
        guard endpoint != nil else { throw AIError(String(localized: "请使用 HTTPS 或本地回环地址，地址中不得包含密钥、查询参数或片段。")) }
        guard !name.aiTrimmed.isEmpty, !services.contains(where: { $0.id != id && $0.name == name }) else {
            throw AIError(String(localized: "请输入未使用的服务名称。"))
        }
        guard !models.isEmpty, Set(models.map(\.name)).count == models.count,
            models.allSatisfy({ !$0.name.aiTrimmed.isEmpty && $0.contextCharacters > 0 && $0.maxImages >= 0 })
        else { throw AIError(String(localized: "请填写不同的模型名称和有效的上下文长度。")) }
    }
}

struct AITarget: Identifiable, Codable, Equatable, Sendable {
    var serviceID: UUID
    var service: String
    var url: URL
    var model: AIModel
    // Freeze the effective request option separately from the model preference.
    // Follow-ups, new text actions and retries may all use the same model.
    var directAnswer: Bool?
    var id: UUID { model.id }
    var label: String { service + " · " + model.name + (directAnswer == true ? String(localized: " · 直接回答") : "") }
    var address: String { url.absoluteString }
}

struct AISettings: Codable, Equatable, Sendable {
    var services: [AIService] = []
    var defaultModelID: UUID?
    var language = "简体中文"
    var templates = AITemplate.defaults

    var targets: [AITarget] {
        services.flatMap { service -> [AITarget] in
            guard let url = service.endpoint else { return [] }
            return service.models.map { AITarget(serviceID: service.id, service: service.name, url: url, model: $0) }
        }
    }
    func target(_ id: UUID?) -> AITarget? { targets.first(where: { $0.id == id }) }
    func preferred(_ template: AITemplate) -> UUID? { template.modelID ?? defaultModelID }

    func destinationLabel(for template: AITemplate) -> String {
        guard let id = preferred(template) else { return String(localized: "未设置模型") }
        return target(id)?.label ?? String(localized: "指定的模型不可用")
    }

    func changesAddress(from initial: UUID?, to chosen: UUID?) -> Bool {
        guard initial != chosen, let from = target(initial), let to = target(chosen) else { return false }
        return from.url != to.url
    }
}

struct AIError: LocalizedError, Equatable, Sendable {
    let message: String
    init(_ message: String) { self.message = message }
    var errorDescription: String? { message }
}

extension String {
    var aiTrimmed: String { trimmingCharacters(in: .whitespacesAndNewlines) }
}

struct AIPrompt: Codable, Equatable, Sendable {
    var before = ""
    var images: [AIImage] = []
    var after = ""
    var characterCount: Int { before.count + after.count }
    var text: String {
        images.isEmpty ? before + after : before + String(localized: "〔\(images.count) 张图片〕") + after
    }
}

struct AITurn: Identifiable, Codable, Equatable, Sendable {
    enum Status: String, Codable, CaseIterable, Sendable {
        var label: String { L10n.text(rawValue) }
        case running = "生成中"
        case complete = "已完成"
        case stopped = "已停止"
        case failed = "失败"
        case interrupted = "已中断"
    }
    var id = UUID()
    var created = Date()
    var target: AITarget
    var prompt: AIPrompt
    var context: [UUID]
    var retryOf: UUID?
    var status = Status.running
    var answer = ""
    var failure: String?
    var sources: [String] = []

    var hasAnswerText: Bool { answer.unicodeScalars.contains { !$0.properties.isWhitespace } }

    func replyInput(selection: String) -> AIInput {
        AIInput(text: selection.isEmpty ? answer : selection, origin: "回答")
    }
}

struct AIConversation: Codable, Identifiable, Equatable, Sendable {
    var id: UUID
    var origin: String
    var template: AITemplate
    var turns: [AITurn] = []
    var targetID: UUID? { turns.last(where: { $0.retryOf == nil })?.target.id }
    var imageIDs: [String] { turns.flatMap { $0.prompt.images.compactMap(\.id) } }
    var title: String {
        let prefix = turns.first?.prompt.text.aiTrimmed.split(whereSeparator: \.isNewline).first.map(String.init)
        let subject = template.isFree ? prefix : template.name
        return String((subject ?? origin).prefix(42))
    }
    func record(merging stored: LibraryItem?) throws -> LibraryItem {
        var item =
            stored ?? LibraryItem(id: id, kind: .conversation, title: title, created: turns.first?.created ?? Date())
        item.lastUsed = turns.last?.created ?? item.created
        item.metadata = try JSONEncoder().encode(self)
        item.source = origin
        item.attachments = imageIDs
        item.searchTerms =
            [template.name, template.body, origin] + turns.flatMap { [$0.target.label, $0.status.rawValue] }
        item.text = turns.map { [$0.prompt.text, $0.answer, $0.failure ?? ""].joined(separator: "\n") }.joined(
            separator: "\n\n")
        return item
    }
    static func decode(_ item: LibraryItem) throws -> AIConversation {
        guard item.kind == .conversation, let data = item.metadata,
            let decoded = try? JSONDecoder().decode(Self.self, from: data), decoded.id == item.id
        else {
            throw AIError(String(localized: "无法读取此会话。原记录已保留。"))
        }
        return decoded
    }
}

struct AIDraftSummary: Identifiable {
    var id: UUID
    var title: String
    var text: String
    var created: Date
}
