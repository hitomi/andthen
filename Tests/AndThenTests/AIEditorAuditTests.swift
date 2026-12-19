import AppKit
import SwiftUI
import XCTest

@testable import AndThen

private struct EditorNoCredentials: AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? { XCTFail("设置预览不能读取密钥"); return nil }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { XCTFail("预览不能修改密钥") }
}
private struct EditorNoTransport: AITransport {
    func complete(_ request: AIRequest, credentials: any AICredentials,
                  receive: @escaping @Sendable (String) async -> Void) async throws {
        XCTFail("预览不能发起请求")
    }
}

final class AIEditorAuditTests: XCTestCase {
    func testEditorEligibilityReflectsParsedFieldsAndAvailableInput() throws {
        let text = AIInput(text: "正文", origin: "划词")
        for body in ["{{text}} {{missing}}", "{{image}}{{image}}", "没有变量", "{{text}"] {
            XCTAssertFalse(AITemplate(name: "错误配置", body: body).allows(text))
        }
        let image = AIImage(title: "海岸")
        let template = AITemplate(name: "识别", body: "{{ocr}} {{image}}")
        XCTAssertFalse(template.allows(text))
        XCTAssertFalse(template.allows(.init(images: [image])))
        XCTAssertFalse(template.allows(.init(ocr: "只有识别文字")))
        XCTAssertFalse(template.allows(.init(images: [image, image], ocr: "海岸")))
        XCTAssertTrue(template.allows(.init(images: [image], ocr: "海岸")))
        XCTAssertTrue(AITemplate(body: "{{ocr}}").allows(.init(ocr: "可用的离线识别结果")))
        XCTAssertTrue(AITemplate(body: "{{image}}").allows(.init()))
    }

    func testCombinedRequirementsAndInheritedTargetWarnings() throws {
        let service = AIService(name: "文字", address: "https://example.invalid/v1",
                                models: [AIModel(name: "text-only"), AIModel(name: "image", maxImages: 1)])
        var settings = AISettings(services: [service], defaultModelID: service.models[0].id)
        let image = AITemplate(name: "看图核对", body: "{{image}} {{input}} {{ocr}} {{clipboard}}")
        XCTAssertEqual(image.inputSummary, "单图 · OCR 文字 · 问题 · 剪贴板文字")
        XCTAssertNotNil(image.defaultWarning(settings))
        XCTAssertNoThrow(try image.validate(in: settings))
        let ocr = AITemplate(name: "本地识别", body: "{{ocr}}")
        XCTAssertNil(ocr.defaultWarning(settings))
        XCTAssertTrue(ocr.inputSummary.contains("不发图"))
        settings.defaultModelID = service.models[1].id
        XCTAssertNil(image.defaultWarning(settings))
        settings.defaultModelID = UUID()
        XCTAssertNotNil(image.defaultWarning(settings))
    }

    @MainActor func testContextEditsAreBoundToModelAndMustBePositiveIntegers() throws {
        let first = AIModel(name: "alpha")
        let second = AIModel(name: "beta")
        let service = AIService(name: " 测试 ", models: [second, first])
        for invalid in ["", "12x", "0", "-1", "1.5", "99999999999999999999999999999"] {
            XCTAssertThrowsError(try AIServiceEditor.normalized(service, limits: [first.id: invalid]))
        }
        let result = try AIServiceEditor.normalized(service, limits: [first.id: " 3000 ", UUID(): "无效"])
        XCTAssertEqual(result.name, "测试")
        XCTAssertEqual(result.models.map(\.contextCharacters), [second.contextCharacters, 3000])
    }

    @MainActor func testOffscreenEditorShowsCombinedImageAndTextRequirements() async throws {
        _ = NSApplication.shared
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let controller = AIController(store: try LibraryStore(root: root), credentials: EditorNoCredentials(),
                                      transport: EditorNoTransport())
        controller.readClipboard = { XCTFail("预览不能读取剪贴板"); return (nil, nil) }
        let service = AIService(name: "文字服务", address: "https://example.invalid/v1",
                                models: [AIModel(name: "coast-text"), AIModel(name: "coast-vision", maxImages: 4)])
        let template = AITemplate(name: "看图核对", body: "{{image}}\n{{ocr}}\n{{clipboard}}\n问题是 {{input}}", pinned: true)
        try controller.saveSettings(.init(services: [service], defaultModelID: service.models[0].id,
                                          templates: [template] + AITemplate.defaults))
        func render(_ view: some View, size: CGSize, name: String) async throws {
            let host = NSHostingView(rootView: view)
            let window = NSWindow(contentRect: CGRect(origin: .zero, size: size),
                                  styleMask: [.titled, .resizable], backing: .buffered, defer: false)
            window.isReleasedWhenClosed = false
            window.contentView = host
            defer { window.contentView = nil; window.close() }
            try await Task.sleep(for: .milliseconds(210))
            host.layoutSubtreeIfNeeded()
            XCTAssertFalse(window.isVisible)
            XCTAssertEqual(host.frame.size, size)
            try saveSnapshot(host, name: name)
        }
        try await render(FollowUpLibrary(editor: templateTestEditor(controller), keys: ShortcutRegistry()), size: CGSize(width: 760, height: 555), name: "template")
        try await render(AISettingsView(controller: controller), size: CGSize(width: 570, height: 445), name: "settings")
        try await render(AIServiceEditor(controller: controller, service: service),
                         size: CGSize(width: 530, height: 570), name: "service")
    }
}
