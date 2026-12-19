import Foundation
import ImageIO
import Security

protocol AICredentials: Sendable {
    func key(serviceID: UUID, endpoint: URL) throws -> String?
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws
}

struct AIKeychain: AICredentials {
    private func query(_ id: UUID, _ url: URL) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: "AndThen.AI",
            kSecAttrAccount as String: id.uuidString + " " + url.absoluteString,
            kSecAttrSynchronizable as String: false,
        ]
    }
    func key(serviceID: UUID, endpoint: URL) throws -> String? {
        var search = query(serviceID, endpoint)
        search[kSecReturnData as String] = true
        search[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        let status = SecItemCopyMatching(search as CFDictionary, &result)
        if status == errSecItemNotFound { return nil }
        guard status == errSecSuccess, let data = result as? Data,
            let key = String(data: data, encoding: .utf8)
        else { throw AIError(String(localized: "钥匙串读取失败，请检查访问权限。")) }
        return key
    }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws {
        var search = query(serviceID, endpoint)
        guard let key, !key.isEmpty else {
            let status = SecItemDelete(search as CFDictionary)
            guard status == errSecSuccess || status == errSecItemNotFound else { throw AIError(String(localized: "钥匙串内的密钥未能移除。")) }
            return
        }
        let attributes = [kSecValueData as String: Data(key.utf8)]
        var status = SecItemUpdate(search as CFDictionary, attributes as CFDictionary)
        if status == errSecItemNotFound {
            search[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
            search[kSecValueData as String] = Data(key.utf8)
            status = SecItemAdd(search as CFDictionary, nil)
        }
        guard status == errSecSuccess else { throw AIError(String(localized: "钥匙串写入失败，密钥没有保存。")) }
    }
}

struct AIRequest: Sendable {
    var target: AITarget
    var history: [AITurn]
    var prompt: AIPrompt
    var images: [String: Data] = [:]

    private static func mimeType(_ bytes: Data) -> String? {
        if bytes.starts(with: [0x89, 0x50, 0x4e, 0x47]) { return "image/png" }
        if bytes.starts(with: [0xff, 0xd8]) { return "image/jpeg" }
        if bytes.starts(with: Data("GIF8".utf8)) { return "image/gif" }
        if bytes.starts(with: Data("RIFF".utf8)), bytes.dropFirst(8).starts(with: Data("WEBP".utf8)) {
            return "image/webp"
        }
        return nil
    }

    // Convert before committing the turn so the volume stores exactly the
    // bytes in the service payload. Already supported formats are reused.
    static func wireImage(_ bytes: Data, title: String) throws -> (data: Data, mime: String, converted: Bool) {
        if let mime = mimeType(bytes) { return (bytes, mime, false) }
        let encoded = NSMutableData()
        guard let source = CGImageSourceCreateWithData(bytes as CFData, nil),
            CGImageSourceGetCount(source) == 1,
            let destination = CGImageDestinationCreateWithData(encoded, "public.png" as CFString, 1, nil)
        else { throw AIError(String(localized: "「\(title)」图片格式不受支持，请先转换为 PNG 或 JPEG。")) }
        CGImageDestinationAddImageFromSource(destination, source, 0, nil)
        guard CGImageDestinationFinalize(destination) else { throw AIError(String(localized: "无法转换「\(title)」，请检查原件。")) }
        return (encoded as Data, "image/png", true)
    }

    func body() throws -> Data {
        func message(_ prompt: AIPrompt) throws -> [String: Any] {
            if prompt.images.isEmpty { return ["role": "user", "content": prompt.text] }
            var parts: [[String: Any]] = []
            if !prompt.before.isEmpty { parts.append(["type": "text", "text": prompt.before]) }
            for image in prompt.images {
                try Task.checkCancellation()
                guard let id = image.id, let bytes = images[id] else { throw AIError(String(localized: "缺少图片原件，已停止提交。")) }
                let part = try Self.wireImage(bytes, title: image.title)
                parts.append([
                    "type": "image_url", "image_url": ["url": "data:\(part.mime);base64," + part.data.base64EncodedString()],
                ])
            }
            if !prompt.after.isEmpty { parts.append(["type": "text", "text": prompt.after]) }
            return ["role": "user", "content": parts]
        }
        var messages: [[String: Any]] = []
        for turn in history where turn.status == .complete {
            try Task.checkCancellation()
            messages.append(try message(turn.prompt))
            messages.append(["role": "assistant", "content": turn.answer])
        }
        messages.append(try message(prompt))
        var body: [String: Any] = [
            "model": target.model.name, "messages": messages, "stream": true,
        ]
        if target.directAnswer == true { body["reasoning_effort"] = "none" }
        return try JSONSerialization.data(withJSONObject: body)
    }
}

protocol AITransport: Sendable {
    func complete(
        _ request: AIRequest, credentials: any AICredentials,
        receive: @escaping @Sendable (String) async -> Void) async throws
}

private final class AIConnectionPolicy: NSObject, URLSessionTaskDelegate {
    // A redirect would transfer a reviewed payload to an unreviewed URL.
    func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void
    ) {
        completionHandler(nil)
    }
}

struct AIHTTPTransport: AITransport {
    var protocolClass: URLProtocol.Type?
    static func check(_ code: Int) throws {
        switch code {
        case 200..<300: break
        case 300..<400: throw AIError(String(localized: "已拒绝地址重定向。请在设置里填写最终服务地址。"))
        case 401, 403: throw AIError(String(localized: "认证失败，请在设置中检查 API Key。"))
        case 408, 504: throw AIError(String(localized: "服务响应超时，请稍后重试。"))
        case 404, 400, 415, 422: throw AIError(String(localized: "模型或请求格式不受支持，请核对模型名、图片数量和输入长度。"))
        case 429: throw AIError(String(localized: "服务限流，请稍后再试。"))
        default: throw AIError(String(localized: "服务暂时不可用（HTTP \(code)）。"))
        }
    }

    struct Chunk: Decodable {
        // Never copy a provider's message into history. It can include private
        // prompts, credentials, or debugging detail echoed by an upstream proxy.
        struct Failure: Decodable {
            enum Field: String, CodingKey { case code, status, type }
            var status: Int?

            init(from decoder: Decoder) throws {
                guard let fields = try? decoder.container(keyedBy: Field.self) else { return }
                for name in [Field.status, .code, .type] {
                    let value = try? fields.decode(String.self, forKey: name)
                    if let number = (try? fields.decode(Int.self, forKey: name)) ?? value.flatMap(Int.init),
                        (400...599).contains(number) {
                        status = number
                        return
                    }
                    switch value {
                    case "invalid_api_key", "authentication_error": status = 401
                    case "rate_limit_exceeded", "rate_limit_error", "insufficient_quota": status = 429
                    case "model_not_found", "context_length_exceeded", "invalid_request_error": status = 400
                    default: continue
                    }
                    return
                }
            }
        }
        struct Choice: Decodable {
            struct Message: Decodable { var content: String? }
            var delta: Message?
            var message: Message?
            var finish_reason: String?
            var error: Failure?
        }
        var choices: [Choice]?
        var error: Failure?

        func checkedChoice() throws -> Choice? {
            if let failure = error ?? choices?.first?.error {
                if let status = failure.status { try AIHTTPTransport.check(status) }
                throw AIError(String(localized: "服务处理失败，请核对模型与输入后重试。"))
            }
            guard let choices else { throw AIError(String(localized: "无法解析服务响应，请核对接口格式。")) }
            return choices.first
        }
    }

    func complete(
        _ request: AIRequest, credentials: any AICredentials,
        receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        try Task.checkCancellation()
        var post = URLRequest(url: request.target.url)
        post.httpMethod = "POST"
        post.httpBody = try request.body()
        try Task.checkCancellation()
        post.setValue("application/json", forHTTPHeaderField: "Content-Type")
        post.setValue("text/event-stream, application/json", forHTTPHeaderField: "Accept")
        if let key = try credentials.key(serviceID: request.target.serviceID, endpoint: request.target.url),
            !key.isEmpty
        {
            guard !key.contains(where: \.isNewline) else { throw AIError(String(localized: "密钥格式不正确，请重新输入。")) }
            post.setValue("Bearer " + key, forHTTPHeaderField: "Authorization")
        }
        try Task.checkCancellation()
        let configuration = URLSessionConfiguration.ephemeral
        if let protocolClass { configuration.protocolClasses = [protocolClass] }
        configuration.httpCookieStorage = nil
        configuration.urlCredentialStorage = nil
        configuration.urlCache = nil
        configuration.httpShouldSetCookies = false
        configuration.timeoutIntervalForRequest = 90
        post.timeoutInterval = configuration.timeoutIntervalForRequest
        let session = URLSession(configuration: configuration, delegate: AIConnectionPolicy(), delegateQueue: nil)
        defer { session.invalidateAndCancel() }
        do {
            let (bytes, response) = try await session.bytes(for: post)
            guard let http = response as? HTTPURLResponse else { throw AIError(String(localized: "未收到有效的 HTTP 响应。")) }
            if request.target.directAnswer == true, [400, 422].contains(http.statusCode) {
                throw AIError(String(localized: "服务拒绝了请求。请检查模型和输入。若不支持直接回答，请在 AI 服务中改回「服务默认」并新建会话。"))
            }
            try Self.check(http.statusCode)
            try await read(bytes, receive: receive)
        } catch {
            try Task.checkCancellation()
            if let network = error as? URLError {
                switch network.code {
                case .timedOut: throw AIError(String(localized: "服务响应超时，请稍后重试。"))
                case .networkConnectionLost: throw AIError(String(localized: "连接中断，已保留收到的片段。"))
                default: break
                }
            }
            throw error
        }
    }

    private func read(_ bytes: URLSession.AsyncBytes, receive: @Sendable (String) async -> Void) async throws {
        let decoder = JSONDecoder()
        var plain = ""
        var payload = ""
        var finished = false
        var received = false
        var streaming = false
        var first = true
        let malformed = AIError(String(localized: "无法解析服务响应，请核对接口格式。"))
        for try await var line in bytes.lines {
            try Task.checkCancellation()
            if first && line.first == "\u{FEFF}" { line.removeFirst() }
            first = false
            if line.isEmpty {
                guard payload.isEmpty else { throw malformed }
                continue
            }
            if line.hasPrefix("event:") {
                if line.dropFirst(6).trimmingCharacters(in: .whitespaces) == "error" {
                    throw AIError(String(localized: "服务处理失败，已保留收到的片段。"))
                }
                continue
            }
            if line.hasPrefix(":") || line.hasPrefix("id:") || line.hasPrefix("retry:") { continue }
            if !line.hasPrefix("data:") {
                guard !streaming else { throw malformed }
                plain += line + "\n"
                continue
            }
            guard plain.isEmpty else { throw malformed }
            streaming = true
            let raw = String(line.dropFirst(5)).aiTrimmed
            if raw == "[DONE]" {
                guard payload.isEmpty else { throw malformed }
                finished = true
                break
            }
            if raw.isEmpty { continue }
            // SSE joins consecutive data fields with a newline. Also accept
            // compatible servers which omit the blank line between chunks.
            if !payload.isEmpty { payload += "\n" }
            payload += raw
            guard payload.last == "}" else { continue }
            let part: Chunk
            do { part = try decoder.decode(Chunk.self, from: Data(payload.utf8)) }
            catch DecodingError.dataCorrupted { continue }
            payload = ""
            guard let choice = try part.checkedChoice() else { continue }
            if let value = choice.delta?.content ?? choice.message?.content, !value.isEmpty {
                guard !finished else { throw malformed }
                received = true
                await receive(value)
                try Task.checkCancellation()
            }
            if let reason = choice.finish_reason {
                guard reason == "stop" else { throw AIError(String(localized: "回答未完整生成，已保留收到的片段。")) }
                finished = true
            }
        }
        try Task.checkCancellation()
        guard payload.isEmpty else { throw malformed }
        if !streaming, !plain.isEmpty {
            let choice = try decoder.decode(Chunk.self, from: Data(plain.utf8)).checkedChoice()
            if let result = choice?.message?.content, !result.isEmpty {
                received = true
                await receive(result)
                try Task.checkCancellation()
            }
            if let reason = choice?.finish_reason, reason != "stop" {
                throw AIError(String(localized: "回答未完整生成，已保留收到的片段。"))
            }
            finished = true
        }
        guard received else { throw AIError(String(localized: "服务没有返回文字内容。")) }
        guard finished else { throw AIError(String(localized: "连接中断，已保留收到的片段。")) }
    }
}
