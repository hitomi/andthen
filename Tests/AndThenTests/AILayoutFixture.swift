import AppKit

@testable import AndThen

private struct LayoutStub: AITransport, AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? { throw AIError("不访问凭据") }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { throw AIError("不访问凭据") }
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws { throw AIError("不发送请求") }
}

enum AILayoutFixture {
    static let cjk = String(repeating: "海面刚亮，桅杆在潮声里轻轻晃动。岸上的渔民收起渔网，等第一艘渡轮靠岸。\n", count: 28)
    static let address = "https://harbor.invalid/" + String(repeating: "MnBv42pz", count: 68) + "/coast"

    @MainActor static func controller(root: URL) throws -> AIController {
        _ = NSApplication.shared
        let controller = AIController(
            store: try LibraryStore(root: root), credentials: LayoutStub(), transport: LayoutStub())
        var settings = controller.settings
        settings.services = [
            AIService(name: "海岸工作室", address: address, models: [AIModel(name: "Harbor Translation")])
        ]
        settings.defaultModelID = settings.targets.first?.id
        try controller.saveSettings(settings)
        return controller
    }
}
