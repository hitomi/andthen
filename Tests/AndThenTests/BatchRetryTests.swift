import CoreGraphics
import ImageIO
import UniformTypeIdentifiers
import XCTest

@testable import AndThen

private actor BatchRetryTransport: AITransport {
    private(set) var calls: [AIRequest] = []
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        calls.append(request)
        if calls.count == 1 { throw AIError("模拟首次失败") }
        await receive("成功")
    }
}

private struct BatchNoCredentials: AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? {
        XCTFail("不允许读取密钥")
        return nil
    }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { XCTFail("不允许写入密钥") }
}

final class BatchRetryTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private var store: LibraryStore!
    override func setUpWithError() throws {
        store = try LibraryStore(root: root)
    }
    override func tearDownWithError() throws {
        store = nil
        try FileManager.default.removeItem(at: root)
    }

    private func png(_ gray: CGFloat) throws -> Data {
        let ctx = try CaptureBitmap.context(CGSize(width: 48, height: 36))
        ctx.setFillColor(CGColor(gray: gray, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: 48, height: 36))
        return try CaptureBitmap.png(XCTUnwrap(ctx.makeImage()))
    }

    @MainActor private func configured(_ transport: BatchRetryTransport) throws -> AIController {
        let controller = AIController(store: store, credentials: BatchNoCredentials(), transport: transport)
        var settings = controller.settings
        settings.services = [
            AIService(
                name: "本地替身", address: "https://example.invalid/v1", models: [AIModel(name: "图像", maxImages: 6)])
        ]
        settings.defaultModelID = settings.targets.first?.id
        try controller.saveSettings(settings)
        return controller
    }
    @MainActor private func submit(_ controller: AIController, _ session: AISession, retry: AITurn? = nil)
        async throws
    {
        controller.request(session, retry: retry)
        XCTAssertNotNil(session.review)
        controller.confirm(session)
        for _ in 0..<200 where session.busy { try await Task.sleep(for: .milliseconds(5)) }
        XCTAssertFalse(session.busy)
    }

    func testExportDirectoryReplacementDoesNotRedirectLaterRows() async throws {
        let folder = root.appendingPathComponent("导出", isDirectory: true)
        let moved = root.appendingPathComponent("移走", isDirectory: true)
        let other = root.appendingPathComponent("另一个目录", isDirectory: true)
        let files = FileManager.default
        try files.createDirectory(at: folder, withIntermediateDirectories: false)
        try files.createDirectory(at: other, withIntermediateDirectories: false)
        let one = try store.saveWithImages(LibraryItem(kind: .capture, title: "海面"), image: png(0.8))
        let two = try store.saveWithImages(LibraryItem(kind: .capture, title: "海面"), image: png(0.2))
        let writer = BatchExporter(folder: folder, store: store)
        _ = try await writer.write(one)
        try files.moveItem(at: folder, to: moved)
        try files.createSymbolicLink(at: folder, withDestinationURL: other)
        do {
            _ = try await writer.write(two)
            XCTFail("批次不可跟随被替换的目录")
        } catch LibraryError.conflict {}
        XCTAssertTrue(try files.contentsOfDirectory(atPath: other.path).isEmpty)
        try files.removeItem(at: folder)
        try files.moveItem(at: moved, to: folder)
        let retried = try await writer.write(two)
        XCTAssertEqual(retried.lastPathComponent, "海面 (2).png")
        XCTAssertEqual(try Data(contentsOf: retried), try png(0.2))
        XCTAssertEqual(try files.contentsOfDirectory(atPath: folder.path).count, 2)
    }

    @MainActor func testUnreadableImageFailsBeforeHistoryOrTransportAndRetainsDraft() async throws {
        let transport = BatchRetryTransport()
        let controller = try configured(transport)
        defer { controller.cancelAll() }
        let png = try png(0.4)
        let good = try store.saveWithImages(LibraryItem(kind: .capture, title: "港口"), image: png)
        let broken = try store.saveWithImages(
            LibraryItem(kind: .capture, title: "断图"), image: Data(png.dropLast(12)))
        for images in [
            try BatchSelection([good, broken]).images(), [AIImage(data: Data(png.prefix(32)), title: "断图")],
        ] {
            let session = controller.makeSession(AIInput(images: images))
            session.question = "核对图片"
            try await submit(controller, session)
            XCTAssertTrue(session.error?.contains("断图") == true)
            XCTAssertNil(try store.item(id: session.id))
            XCTAssertEqual(session.input.images, images)
        }
        let calls = await transport.calls
        XCTAssertTrue(calls.isEmpty)
    }

    @MainActor func testMaskChangeAfterReviewRejectsWholeBatch() async throws {
        let transport = BatchRetryTransport()
        let controller = try configured(transport)
        defer { controller.cancelAll() }
        let first = try store.saveWithImages(LibraryItem(kind: .capture, title: "甲"), image: png(0.1))
        var second = try store.saveWithImages(LibraryItem(kind: .capture, title: "乙"), image: png(0.9))
        let images = try BatchSelection([second, first]).images()
        let session = controller.makeSession(AIInput(images: images))
        session.question = "按顺序比较"
        controller.request(session)
        XCTAssertEqual(session.review?.prompt.images, images)
        second.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 0.25, height: 1)]).encoded()
        try store.save(second)
        controller.confirm(session)
        for _ in 0..<200 where session.busy { try await Task.sleep(for: .milliseconds(5)) }
        XCTAssertTrue(session.history.isEmpty)
        XCTAssertEqual(session.input.images, images)
        let calls = await transport.calls
        XCTAssertTrue(calls.isEmpty)
    }

    @MainActor func testValidNativeImageFormatsRemainUsableInOnePayload() async throws {
        let transport = BatchRetryTransport()
        let controller = try configured(transport)
        defer { controller.cancelAll() }
        let bitmap = try CaptureBitmap.image(png(0.75))
        var formats: [UTType] = [.jpeg, .gif, .tiff, .png, .webP]
        var expected = ["data:image/jpeg", "data:image/gif", "data:image/png", "data:image/png", "data:image/webp"]
        let writable = CGImageDestinationCopyTypeIdentifiers() as? [String] ?? []
        if writable.contains(UTType.heic.identifier) {
            formats.append(.heic)
            expected.append("data:image/png")
        }
        let images = try formats.map { type in
            if type == .webP {
                // ImageIO reads WebP but doesn't offer an encoder on this Mac.
                // Synthetic 48 × 36 flat gray, encoded once with cwebp -lossless.
                let sample = "UklGRiQAAABXRUJQVlA4TBcAAAAvL8AIAAdQ3OIWt/8BICH8P69G9D+1AAA="
                return AIImage(data: try XCTUnwrap(Data(base64Encoded: sample)), title: type.identifier)
            }
            let encoded = NSMutableData()
            let destination = try XCTUnwrap(
                CGImageDestinationCreateWithData(encoded, type.identifier as CFString, 1, nil))
            CGImageDestinationAddImage(destination, bitmap, nil)
            XCTAssertTrue(CGImageDestinationFinalize(destination))
            return AIImage(data: encoded as Data, title: type.identifier)
        }
        let session = controller.makeSession(AIInput(images: images))
        session.question = "比较格式"
        try await submit(controller, session)
        let calls = await transport.calls
        let request = try XCTUnwrap(calls.first)
        XCTAssertEqual(request.prompt.images.map(\.title), formats.map(\.identifier))
        let payload = try XCTUnwrap(try JSONSerialization.jsonObject(with: request.body()) as? [String: Any])
        let messages = try XCTUnwrap(payload["messages"] as? [[String: Any]])
        let content = try XCTUnwrap(messages.last?["content"] as? [[String: Any]])
        let imagesSent = content.compactMap { ($0["image_url"] as? [String: String])?["url"] }
        XCTAssertEqual(imagesSent.map { String($0.prefix { $0 != ";" }) }, expected)
        for value in imagesSent {
            let encoded = try XCTUnwrap(value.split(separator: ",").dropFirst().first)
            let data = try XCTUnwrap(Data(base64Encoded: String(encoded)))
            XCTAssertEqual(try CaptureBitmap.image(data).captureSize, bitmap.captureSize)
        }
    }

    @MainActor func testRetryAfterReconnectPreservesOrderIncludingRepeatedOriginal() async throws {
        let transport = BatchRetryTransport()
        let controller = try configured(transport)
        defer { controller.cancelAll() }
        let masks = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 0.25, height: 1)]).encoded()
        let first = try store.saveWithImages(
            LibraryItem(kind: .capture, title: "甲", markup: masks), image: png(0.2))
        let volume = try XCTUnwrap(store.sealVolume())
        let second = try store.saveWithImages(LibraryItem(kind: .capture, title: "乙"), image: png(0.9))
        let third = try store.saveWithImages(LibraryItem(kind: .clipboard, title: "丙"), image: png(0.9))
        let images = try BatchSelection([third, first, second]).images()
        let session = controller.makeSession(AIInput(images: images))
        session.question = "按顺序比较"
        try await submit(controller, session)
        let failed = try XCTUnwrap(session.history.first)
        XCTAssertEqual(failed.status, .failed)
        let away = root.appendingPathComponent("移走")
        try FileManager.default.moveItem(at: volume.file, to: away)
        try await submit(controller, session, retry: failed)
        XCTAssertEqual(session.history, [failed])
        XCTAssertTrue(session.error?.contains("离线") == true)
        try FileManager.default.moveItem(at: away, to: volume.file)
        try await submit(controller, session, retry: failed)
        let calls = await transport.calls
        XCTAssertEqual(calls.count, 2)
        XCTAssertEqual(calls.first?.prompt, calls.last?.prompt)
        XCTAssertEqual(calls.last?.prompt.images.map(\.title), ["丙", "甲", "乙"])
        XCTAssertEqual(calls.last?.prompt.images.map(\.id), images.map(\.id))
        XCTAssertTrue(calls.flatMap { $0.prompt.images }.allSatisfy { $0.sourceMarkup == nil })
        XCTAssertEqual(session.history.last?.status, .complete)
        let history = try AIConversation.decode(XCTUnwrap(store.item(id: session.id)))
        XCTAssertEqual(history.turns.last?.prompt.images.map(\.id), images.map(\.id))
    }
}
