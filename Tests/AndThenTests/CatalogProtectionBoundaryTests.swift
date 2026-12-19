import CoreGraphics
import XCTest

@testable import AndThen
@testable import struct AndThen.LibraryItem

@MainActor final class CatalogProtectionBoundaryTests: XCTestCase {
    @MainActor private final class OutputBoard: PasteboardAccess {
        var count = 0
        var sourceMarker: String? { nil }
        var denied: Bool { false }
        func read() throws -> PasteContent { throw InputFailure.clipboard }
        func write(_ value: PasteContent) throws {
            count += 1
            if count == 1 { throw InputFailure.clipboard }
        }
    }

    private func pixels(_ gray: CGFloat) throws -> Data {
        let size = CGSize(width: 68, height: 40)
        let context = try CaptureBitmap.context(size)
        context.setFillColor(CGColor(gray: gray, alpha: 1))
        context.fill(CGRect(origin: .zero, size: size))
        return try CaptureBitmap.png(XCTUnwrap(context.makeImage()))
    }

    private func isolated(_ work: (ImageCatalog, CaptureDocument, LibraryItem) async throws -> Void) async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let catalog = ImageCatalog(store: try LibraryStore(root: root), reader: UnavailableTextReader())
        let original = try pixels(0.9)
        let doc = CaptureDocument(original: original, composite: original)
        let item = try await catalog.save(doc)
        try await work(catalog, doc, item)
    }

    func testOldEditorCannotRestoreUnmaskedThumbnailAndSearchText() async throws {
        try await isolated { catalog, doc, item in
            var old = try item.document(in: catalog.store)
            old.editOrigin = CaptureEditRevision(item)
            var protected = doc
            protected.composite = try pixels(0)
            protected.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 1, height: 1)]).encoded()
            let saved = try await catalog.save(protected)
            XCTAssertTrue(try catalog.store.updateOCR(id: item.id, version: saved.version, text: "保留摘要"))
            do {
                try await catalog.save(old)
                XCTFail("旧编辑器不应覆盖已遮挡的记录")
            } catch InputFailure.deleted {}
            let current = try XCTUnwrap(catalog.store.item(id: item.id))
            XCTAssertEqual(current.thumbnail, saved.thumbnail)
            XCTAssertEqual(current.markup, saved.markup)
            XCTAssertEqual(try catalog.store.items(query: "保留摘要").first?.id, item.id)
        }
    }

    func testDeletedCaptureDoesNotReappearWhenOldEditorSaves() async throws {
        try await isolated { catalog, _, item in
            var old = try item.document(in: catalog.store)
            old.editOrigin = CaptureEditRevision(item)
            try catalog.store.delete(id: item.id)
            do {
                try await catalog.save(old)
                XCTFail("已删除的记录不应被旧窗口重新登记")
            } catch InputFailure.deleted {}
            XCTAssertNil(try catalog.store.item(id: item.id))
        }
    }

    func testSamePixelsAndVersionWithNewMasksInvalidatePreview() async throws {
        try await isolated { catalog, _, item in
            let request = LibraryPictureRequest(item)
            var changed = item
            changed.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 0, y: 0, width: 1, height: 1)]).encoded()
            try catalog.store.save(changed)
            XCTAssertThrowsError(try request.checkRevision(in: catalog.store))
        }
    }

    func testStaleHistoryAtExportConfirmationDoesNotOverwritePNG() async throws {
        try await isolated { catalog, doc, item in
            let url = catalog.store.root.appendingPathComponent("existing.png")
            let previous = try pixels(0.2)
            try previous.write(to: url)
            let canvas = try MarkupCanvas(document: doc)
            canvas.editOrigin = CaptureEditRevision(item)
            let output = CaptureOutput(catalog: catalog,
                clipboard: ClipboardEngine(store: catalog.store, board: OutputBoard()),
                chooseExport: {
                    // Simulate a new mask while the save dialog is open.
                    var current = item
                    current.markup = try CaptureMarkup(
                        sealedMasks: [CGRect(x: 0, y: 0, width: 1, height: 1)]).encoded()
                    try catalog.store.save(current)
                    return url
                }, pin: { _ in XCTFail() }, presentAI: { _, _ in XCTFail() }, notice: { _ in })
            for framed in [false, true] {
                if framed { canvas.setFrameStyle(CaptureBeauty(padding: 12)) }
                do {
                    try await output.save(canvas.snapshot(), action: .export, source: nil)
                    XCTFail("过期编辑不应覆盖文件")
                } catch InputFailure.deleted {}
                catch { XCTFail("不应先覆盖文件再提示资料库冲突：\(error)") }
                XCTAssertEqual(try Data(contentsOf: url), previous)
            }
            var edit = try canvas.snapshot()
            edit.id = UUID()
            try await output.save(edit, action: .export, source: nil)
            XCTAssertNotEqual(edit.composite, doc.composite)
            XCTAssertEqual(try Data(contentsOf: url), edit.composite)
            XCTAssertEqual(try catalog.store.items(kind: .capture).count, 2)
        }
    }

    func testIndependentPNGRemainsAvailableIfCatalogCannotRegisterNewCapture() async throws {
        try await isolated { catalog, doc, _ in
            let url = catalog.store.root.appendingPathComponent("backup.png")
            var standalone = doc
            standalone.id = UUID()
            try catalog.store.save(LibraryItem(id: standalone.id, kind: .note, text: "保留"))
            let output = CaptureOutput(catalog: catalog,
                clipboard: ClipboardEngine(store: catalog.store, board: OutputBoard()),
                chooseExport: { url }, pin: { _ in XCTFail() },
                presentAI: { _, _ in XCTFail() }, notice: { _ in XCTFail() })
            do {
                try await output.save(standalone, action: .export, source: nil)
                XCTFail("不允许覆盖已有的笔记")
            } catch is CaptureExportError {}
            XCTAssertEqual(try Data(contentsOf: url), standalone.composite)
            XCTAssertEqual(try catalog.store.item(id: standalone.id)?.text, "保留")
        }
    }

    func testRetryCopiesOnceAfterOCRThenRejectsChangedImageAndAllowsIndependentCopy() async throws {
        try await isolated { catalog, doc, item in
            let board = OutputBoard()
            let clipboard = ClipboardEngine(store: catalog.store, board: board)
            clipboard.allowed = { _ in false }
            let output = CaptureOutput(catalog: catalog, clipboard: clipboard,
                chooseExport: { throw CancellationError() }, pin: { _ in XCTFail() },
                presentAI: { _, _ in XCTFail() }, notice: { _ in })
            var edit = doc
            edit.editOrigin = CaptureEditRevision(item)
            edit.composite = try pixels(0.4)
            edit.receipt = CaptureSaveReceipt()
            XCTAssertTrue(try catalog.store.updateOCR(id: item.id, version: item.version, text: "晚到的文字"))
            do {
                try await output.save(edit, action: .copy, source: nil)
                XCTFail("首次复制应失败")
            } catch CaptureError.copyFailed {}
            let saved = try XCTUnwrap(edit.receipt?.saved)
            XCTAssertEqual(saved.version, item.version + 1)
            XCTAssertTrue(try catalog.store.updateOCR(id: item.id, version: saved.version, text: "当前文字"))
            let revision = catalog.store.recordRevision
            try await output.save(edit, action: .retryCopy, source: nil)
            XCTAssertEqual(catalog.store.recordRevision, revision)
            XCTAssertEqual(board.count, 2)

            var next = edit
            next.editOrigin = saved
            next.receipt = nil
            let same = try await catalog.save(next)
            XCTAssertEqual(same.ocr, "当前文字")
            let request = LibraryPictureRequest(same)
            XCTAssertThrowsError(try request.checkRevision(in: catalog.store, ocr: "晚到的文字"))
            XCTAssertNoThrow(try request.checkRevision(in: catalog.store, ocr: "当前文字"))
            next.composite = try pixels(0)
            let changed = try await catalog.save(next)
            XCTAssertEqual(changed.version, saved.version + 1)
            do {
                try await output.save(edit, action: .retryCopy, source: nil)
                XCTFail("重试不能复制过期图片")
            } catch InputFailure.deleted {}
            XCTAssertEqual(board.count, 2)

            next.id = UUID()
            let copy = try await catalog.save(next)
            XCTAssertEqual(copy.version, 1)
            XCTAssertEqual(try catalog.store.items(kind: .capture).count, 2)
            let restored = try PropertyListDecoder().decode(CaptureDocument.self,
                from: PropertyListEncoder().encode(edit))
            XCTAssertNil(restored.editOrigin)
            XCTAssertNil(restored.receipt)
        }
    }
}
