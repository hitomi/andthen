import CoreGraphics
import ImageIO
import UniformTypeIdentifiers
import XCTest

@testable import AndThen

private actor BatchTransport: AITransport {
    private(set) var requests: [AIRequest] = []
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        requests.append(request)
        await receive("先后顺序已核对")
    }
}

private struct BatchVault: AICredentials {
    func key(serviceID: UUID, endpoint: URL) throws -> String? { nil }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws { XCTFail("不应写入任何密钥") }
}

private actor BatchScript: ScriptExecuting {
    private(set) var inputs: [Data] = []
    func execute(_ job: ScriptJob) async -> ScriptResult {
        inputs.append(Data(job.text.utf8))
        if inputs.count == 2 { return ScriptResult(error: "模拟脚本处理失败") }
        return ScriptResult(text: Data(job.text.utf8).base64EncodedString())
    }
}

final class BatchIntegrityTests: XCTestCase {
    private let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    private var folder: URL { root.appendingPathComponent("出口", isDirectory: true) }
    private var store: LibraryStore!
    override func setUpWithError() throws {
        store = try LibraryStore(root: root)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
    }
    override func tearDownWithError() throws {
        store = nil
        try FileManager.default.removeItem(at: root)
    }
    private func png(_ gray: CGFloat) throws -> Data {
        let ctx = try CaptureBitmap.context(CGSize(width: 20, height: 16))
        ctx.setFillColor(CGColor(gray: gray, alpha: 1))
        ctx.fill(CGRect(x: 0, y: 0, width: 20, height: 16))
        return try CaptureBitmap.png(XCTUnwrap(ctx.makeImage()))
    }

    func testUpdatedRedactionCannotExportOldCompositeEvenWhenShared() async throws {
        let data = try png(0.3)
        let first = try store.saveWithImages(LibraryItem(kind: .capture, title: "已编辑"), image: data)
        try store.saveWithImages(LibraryItem(kind: .clipboard), image: data)
        var edited = first
        edited.version += 1
        edited.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 1, height: 1)]).encoded()
        try store.saveWithImages(edited, image: png(0.1), original: data)
        XCTAssertNotNil(try store.image(id: XCTUnwrap(first.imageID)))
        do {
            _ = try await BatchExporter(folder: folder, store: store).write(first)
            XCTFail("不应导出遮挡前的旧图")
        } catch LibraryError.conflict {}
        XCTAssertTrue(try FileManager.default.contentsOfDirectory(atPath: folder.path).isEmpty)
    }

    func testTruncatedImageIsReportedWithoutWritingAFile() async throws {
        let data = try png(0.5)
        let broken = try store.saveWithImages(LibraryItem(kind: .capture), image: Data(data.prefix(32)))
        do {
            _ = try await BatchExporter(folder: folder, store: store).write(broken)
            XCTFail("不应导出截断的图片")
        } catch LibraryError.invalid {}
        XCTAssertTrue(try FileManager.default.contentsOfDirectory(atPath: folder.path).isEmpty)
    }

    func testJPEGFileAliasesDoNotAppendDuplicateExtension() async throws {
        let encoded = NSMutableData()
        let destination = try XCTUnwrap(
            CGImageDestinationCreateWithData(encoded, UTType.jpeg.identifier as CFString, 1, nil))
        CGImageDestinationAddImage(destination, try CaptureBitmap.image(png(0.5)), nil)
        XCTAssertTrue(CGImageDestinationFinalize(destination))
        let exporter = BatchExporter(folder: folder, store: store)
        for ext in ["jpeg", "jpg"] {
            let name = "海边-\(ext)"
            let item = try store.saveWithImages(
                LibraryItem(kind: .capture, title: name + "." + ext), image: encoded as Data)
            let file = try await exporter.write(item)
            XCTAssertEqual(file.deletingPathExtension().lastPathComponent, name)
            XCTAssertEqual(try Data(contentsOf: file), encoded as Data)
        }
    }

    @MainActor func testMergedScriptSeesExactFrozenInputOnlyAfterRun() async throws {
        let first = try store.addClipboard(LibraryItem(kind: .clipboard, text: " 海🌊\r\n岸\n", source: "甲"))
        let note = try store.save(LibraryItem(kind: .note, text: "\ne\u{301}\u{0000} \t"))
        var selection = BatchSelection([first, note, first])
        var changed = note
        changed.text = "已编辑"
        try store.save(changed)
        try store.addClipboard(LibraryItem(kind: .clipboard, text: first.text, source: "后来的来源"))
        try store.addClipboard(LibraryItem(kind: .clipboard, text: "新的内容"))
        selection.items.reverse()
        let text = try selection.merged(separator: "\n")
        XCTAssertEqual(selection.sources, ["甲"])
        XCTAssertEqual(Data(text.utf8), Data((note.text + "\n" + first.text).utf8))
        let runner = BatchScript()
        let controller = ScriptController(store: store, runner: runner)
        let editor = controller.editor(text, script: "Base64 编码")
        let before = await runner.inputs
        XCTAssertTrue(before.isEmpty)
        editor.run()
        for _ in 0..<100 where editor.running { try await Task.sleep(for: .milliseconds(5)) }
        let actual = await runner.inputs
        XCTAssertEqual(actual, [Data(text.utf8)])
        XCTAssertNotNil(editor.output)
        editor.run()
        for _ in 0..<100 where editor.running { try await Task.sleep(for: .milliseconds(5)) }
        XCTAssertNil(editor.output)
        XCTAssertNotNil(editor.error)
        XCTAssertEqual(Data(editor.input.utf8), Data(text.utf8))
        editor.send { _ in XCTFail("不能传出先前成功的结果") }
        XCTAssertEqual(try store.item(id: note.id)?.text, changed.text)
    }
}

extension BatchIntegrityTests {
    func testUncommittedOrMissingSelectionCannotOpenOldBatch() throws {
        let first = try store.save(LibraryItem(kind: .note, text: "旧值"))
        let second = try store.save(LibraryItem(kind: .note, text: "二"))
        let chosen: Set<UUID> = [first.id, second.id]
        XCTAssertThrowsError(
            try FrozenBatch.checked(items: [first, second], chosen: chosen, unsaved: [first.id], mode: .merge))
        XCTAssertThrowsError(try FrozenBatch.checked(items: [first], chosen: chosen, unsaved: [], mode: .merge))
        let frozen = try FrozenBatch.checked(
            items: [second, first], chosen: chosen, unsaved: [UUID()], mode: .merge)
        XCTAssertEqual(frozen.items.map(\.id), [second.id, first.id])
    }

    func testDeletedSharedImageNeverExportsAndRecheckSkipsCompletedRows() async throws {
        let bytes = try png(0.2)
        let first = try store.saveWithImages(LibraryItem(kind: .capture, title: "第一张"), image: bytes)
        let second = try store.saveWithImages(LibraryItem(kind: .capture, title: "第二张"), image: bytes)
        let third = try store.saveWithImages(LibraryItem(kind: .clipboard), image: bytes)
        let mixed = BatchSelection([first, second, third, LibraryItem(kind: .note, text: "混合")])
        let writer = BatchExporter(folder: folder, store: store)
        let exported = try await writer.write(first)
        try store.delete(id: second.id)
        do {
            _ = try await writer.write(second)
            XCTFail("被移除的图片不应再导出")
        } catch LibraryError.missingRecord {}
        let volume = try XCTUnwrap(store.sealVolume())
        let away = root.appendingPathComponent("移走")
        try FileManager.default.moveItem(at: volume.file, to: away)
        let issues = mixed.inspect(for: .export, in: store, excluding: [first.id])
        XCTAssertEqual(Set(issues.keys), [second.id, third.id])
        XCTAssertTrue(issues[third.id]?.contains("离线") == true)
        XCTAssertTrue(issues[third.id]?.contains(String(volume.number)) == true)
        XCTAssertEqual(try Data(contentsOf: exported), bytes)
        XCTAssertThrowsError(try mixed.images())
        try FileManager.default.moveItem(at: away, to: volume.file)
        let restored = mixed.inspect(for: .export, in: store, excluding: [first.id])
        XCTAssertEqual(Set(restored.keys), [second.id])
        _ = try await writer.write(third)
        XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: folder.path).count, 2)
    }

    func testRepeatedExportRechecksConcurrentNamesAndDoesNotClobber() async throws {
        let original = Data("旧文件".utf8)
        try original.write(to: folder.appendingPathComponent("海边.png"))
        let writer = BatchExporter(folder: folder, store: store)
        let first = try store.saveWithImages(LibraryItem(kind: .capture, title: "海边.PNG"), image: png(0.25))
        let initial = try await writer.write(first)
        XCTAssertEqual(initial.lastPathComponent, "海边 (2).png")
        let incoming = folder.appendingPathComponent("海边 (3).png")
        try original.write(to: incoming)
        let second = try store.saveWithImages(LibraryItem(kind: .capture, title: "海边"), image: png(0.4))
        let next = try await writer.write(second)
        XCTAssertEqual(next.lastPathComponent, "海边 (4).png")
        XCTAssertEqual(try Data(contentsOf: initial), try png(0.25))
        XCTAssertEqual(try Data(contentsOf: next), try png(0.4))
        XCTAssertEqual(try Data(contentsOf: incoming), original)
        XCTAssertEqual(try Data(contentsOf: folder.appendingPathComponent("海边.png")), original)
    }

    @MainActor func testAIReorderedBatchRejectsPartialSubmissionAndRetainsBothImages() async throws {
        let first = try store.saveWithImages(LibraryItem(kind: .capture, title: "原先第一张"), image: png(0.3))
        let volume = try XCTUnwrap(store.sealVolume())
        let second = try store.saveWithImages(LibraryItem(kind: .capture, title: "原先第二张"), image: png(0.8))
        var selected = BatchSelection([first, second, first])
        selected.move(second.id, by: -1)
        let expected = try selected.images()
        XCTAssertEqual(expected.map(\.sourceRecordID), [second.id, first.id])
        XCTAssertTrue(selected.inspect(for: .ai, in: store, excluding: []).isEmpty)
        let transport = BatchTransport()
        let controller = AIController(store: store, credentials: BatchVault(), transport: transport)
        defer { controller.cancelAll() }
        var settings = controller.settings
        settings.services = [
            AIService(
                name: "工作室", address: "https://batch.invalid/v1",
                models: [AIModel(name: "单图", maxImages: 1), AIModel(name: "多图", maxImages: 3)])
        ]
        settings.defaultModelID = settings.targets.first?.id
        try controller.saveSettings(settings)
        let template = try XCTUnwrap(
            controller.templates.first {
                $0.body.contains("{{image}}") && !$0.body.contains("{{input}}") && !$0.body.contains("{{ocr}}")
            })
        let session = controller.makeSession(AIInput(images: expected, origin: "资料库"), templateID: template.id)
        controller.request(session)
        XCTAssertNotNil(session.error)
        XCTAssertNil(session.review)
        controller.switchModel(session, to: settings.targets[1].id)
        controller.request(session)
        XCTAssertEqual(session.review?.prompt.images, expected)
        let away = root.appendingPathComponent("移走")
        try FileManager.default.moveItem(at: volume.file, to: away)
        controller.confirm(session)
        for _ in 0..<200 where session.busy { try await Task.sleep(for: .milliseconds(5)) }
        let partial = await transport.requests
        XCTAssertTrue(partial.isEmpty)
        XCTAssertTrue(session.history.isEmpty)
        XCTAssertTrue(session.error?.contains("离线") == true)
        XCTAssertEqual(session.input.images, expected)
        XCTAssertEqual(Set(selected.inspect(for: .ai, in: store, excluding: []).keys), [first.id])
        try FileManager.default.moveItem(at: away, to: volume.file)
        controller.request(session)
        controller.confirm(session)
        for _ in 0..<200 where session.busy { try await Task.sleep(for: .milliseconds(5)) }
        XCTAssertFalse(session.busy)
        let sent = await transport.requests
        XCTAssertEqual(sent.count, 1)
        XCTAssertEqual(sent.first?.prompt.images.map(\.id), [second.imageID, first.imageID])
        let history = try AIConversation.decode(XCTUnwrap(store.item(id: session.id)))
        XCTAssertEqual(history.turns.first?.prompt.images.map(\.id), [second.imageID, first.imageID])
    }
}
