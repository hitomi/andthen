import AppKit
import SwiftUI
import XCTest

@testable import AndThen

private struct InertSettingsService: AICredentials, AITransport {
    func key(serviceID: UUID, endpoint: URL) throws -> String? {
        XCTFail("Settings must not request credentials to display a service")
        return nil
    }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws {
        XCTFail("Preview must not change credentials")
    }
    func complete(
        _ request: AIRequest, credentials: any AICredentials,
        receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        XCTFail("Preview must not contact a service")
    }
}

final class AISettingsPanelTests: XCTestCase {
    func testNewProviderDraftsAreIndependentAndUseChatEndpoints() throws {
        let local = AIServicePreset.ollama.draft(among: [])
        let remote = AIServicePreset.openRouter.draft(among: [local])
        XCTAssertEqual(local.name, "Ollama")
        XCTAssertEqual(local.endpoint?.absoluteString, "http://127.0.0.1:11434/v1/chat/completions")
        XCTAssertEqual(remote.name, "OpenRouter")
        XCTAssertEqual(remote.endpoint?.absoluteString, "https://openrouter.ai/api/v1/chat/completions")
        let another = AIServicePreset.openRouter.draft(among: [local, remote])
        XCTAssertNotEqual(another.id, remote.id)
        XCTAssertNotEqual(another.models.first?.id, remote.models.first?.id)
        XCTAssertNotEqual(another.name, remote.name)
        for var draft in [local, remote, another] {
            XCTAssertEqual(draft.models.map(\.name), [""])
            draft.models[0].name = "test-model"
            try draft.validate(services: [local, remote])
        }
    }

    @MainActor func testHiddenSettingsAtDefaultSizeAndServiceSheet() async throws {
        _ = NSApplication.shared
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        let inert = InertSettingsService()
        let controller = AIController(store: try LibraryStore(root: folder), credentials: inert, transport: inert)
        controller.readClipboard = {
            XCTFail("Unexpected pasteboard read")
            return (nil, nil)
        }
        func render(_ content: some View, name: String, size: CGSize = CGSize(width: 630, height: 478))
            async throws
        {
            let host = NSHostingView(rootView: content)
            let window = NSWindow(
                contentRect: CGRect(origin: .zero, size: size), styleMask: [.titled, .resizable],
                backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.appearance = NSAppearance(named: .aqua)
            window.contentView = host
            defer {
                window.contentView = nil
                window.close()
            }
            try await Task.sleep(for: .milliseconds(125))
            host.layoutSubtreeIfNeeded()
            XCTAssertFalse(window.isVisible)
            XCTAssertEqual(host.frame.size, size)
            try saveSnapshot(host, name: "settings-ai-" + name)
        }
        try await render(AISettingsView(controller: controller), name: "empty")
        let local = AIService(
            name: "本机 Ollama", address: "http://127.0.0.1:11434/v1",
            models: [AIModel(name: "qwen3.5:0.8b", maxImages: 4)])
        let primary = AIService(
            name: "设计工作室", address: "https://api.example.invalid/v1",
            models: [AIModel(name: "coast-mini"), AIModel(name: "coast-vision", maxImages: 12)])
        try controller.saveSettings(.init(services: [local, primary], defaultModelID: local.models.first?.id))
        try await render(AISettingsView(controller: controller), name: "overview")
        try await render(
            AIServiceEditor(controller: controller, service: primary), name: "edit",
            size: CGSize(width: 530, height: 570))
        var direct = local
        direct.models[0].directAnswers = .textTools
        try await render(AIServiceEditor(controller: controller, service: direct),
                         name: "direct", size: CGSize(width: 530, height: 570))
        let long = AIService(
            name: String(repeating: "超长服务名称", count: 10), address: "https://example.invalid/v1",
            models: [AIModel(name: String(repeating: "large-vision", count: 12), maxImages: 16)])
        try controller.saveSettings(.init(services: [long], defaultModelID: long.models.first?.id))
        try await render(AISettingsView(controller: controller), name: "long")
    }
}

private final class SettingsVault: AICredentials, @unchecked Sendable {
    private let lock = NSLock()
    private var values: [URL: String] = [:]
    private var blocked: URL?
    func refuseRemoval(_ endpoint: URL?) { lock.withLock { blocked = endpoint } }
    func key(serviceID: UUID, endpoint: URL) throws -> String? { lock.withLock { values[endpoint] } }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws {
        try lock.withLock {
            if key == nil && endpoint == blocked { throw AIError("无法移除旧凭据") }
            values[endpoint] = key
        }
    }
}

extension AISettingsPanelTests {
    @MainActor func testAddressChangeDoesNotPublishOrReuseStaleSecretsAfterFailure() throws {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        let vault = SettingsVault()
        let store = try LibraryStore(root: folder)
        let controller = AIController(store: store, credentials: vault, transport: InertSettingsService())
        var draft = AIService(name: "文字", address: "https://old.invalid/v1", models: [AIModel(name: "sample")])
        let old = try XCTUnwrap(draft.endpoint)
        let originalKey = UUID().uuidString
        let staleKey = UUID().uuidString
        let newKey = UUID().uuidString
        try controller.saveService(draft, key: originalKey)
        let original = controller.settings
        let data = try store.value(namespace: "ai", key: "settings")
        draft.address = "https://new.invalid/v1"
        draft.models[0].name = "other"
        let next = try XCTUnwrap(draft.endpoint)
        try vault.write(staleKey, serviceID: draft.id, endpoint: next)
        vault.refuseRemoval(old)
        XCTAssertThrowsError(try controller.saveService(draft, key: newKey))
        XCTAssertEqual(controller.settings, original)
        XCTAssertEqual(try store.value(namespace: "ai", key: "settings"), data)
        XCTAssertEqual(try vault.key(serviceID: draft.id, endpoint: old), originalKey)
        XCTAssertEqual(try vault.key(serviceID: draft.id, endpoint: next), staleKey)
        vault.refuseRemoval(nil)
        try store.db.run("PRAGMA query_only=ON")
        XCTAssertThrowsError(try controller.saveService(draft, key: newKey))
        XCTAssertEqual(try vault.key(serviceID: draft.id, endpoint: old), originalKey)
        XCTAssertEqual(try vault.key(serviceID: draft.id, endpoint: next), staleKey)
        try store.db.run("PRAGMA query_only=OFF")
        try controller.saveService(draft, key: "")
        XCTAssertNil(try vault.key(serviceID: draft.id, endpoint: old))
        XCTAssertNil(try vault.key(serviceID: draft.id, endpoint: next))
        XCTAssertNotEqual(controller.settings.services.first?.models.first?.id, draft.models.first?.id)
    }
}

extension AISettingsPanelTests {
    @MainActor func testLongSelectedServiceRetainsModelIdentityAndCapability() throws {
        let model = AIModel(name: "coast-" + String(repeating: "vision-", count: 15) + "latest", maxImages: 12)
        let service = AIService(
            name: String(repeating: "大型工作室", count: 20), address: "https://example.invalid/v1", models: [model])
        let settings = AISettings(services: [service], defaultModelID: model.id)
        let target = try XCTUnwrap(settings.target(model.id))
        let summary = AISettingsView.modelSummary(target)
        XCTAssertTrue(summary.contains("coast-"))
        XCTAssertTrue(summary.contains("latest"))
        XCTAssertTrue(summary.contains(model.capability))
        XCTAssertLessThan(summary.count, 50)
        XCTAssertTrue(target.label.contains(model.name))
    }
}
