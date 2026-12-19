import SwiftUI
import XCTest

@testable import AndThen
@testable import struct AndThen.LibraryItem

@MainActor final class LibraryCopySelectionTests: XCTestCase {
    @MainActor private final class Board: PasteboardAccess {
        let count = 0
        let denied = true
        let sourceMarker: String? = nil
        func read() throws -> PasteContent { XCTFail(); throw InputFailure.clipboard }
        func write(_ content: PasteContent) throws { XCTFail() }
    }

    private func isolated(_ work: (LibraryModel) async throws -> Void) async throws {
        _ = NSApplication.shared
        let suite = UUID().uuidString
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(suite)
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: root)
        }
        let workspace = Workspace(store: try LibraryStore(root: root), prefs: Preferences(defaults),
                                  board: Board(), trial: true)
        defer { workspace.shutdown() }
        try await work(workspace.library)
    }

    private func loaded(_ model: LibraryModel) async throws {
        for _ in 0..<150 where model.loading { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertFalse(model.loading)
    }

    func testDelayedOCRActionCannotUsePreviousSelectionOrOldText() async throws {
        try await isolated { model in
            let row = try model.store.saveWithImages(LibraryItem(kind: .capture, ocr: "原文"), image: Data([1, 2]))
            let other = try model.store.save(LibraryItem(kind: .note, text: "另一条"))
            model.navigate(.all, id: row.id)
            try await loaded(model)
            let selected = try XCTUnwrap(model.active)
            var count = 0
            model.withOCR(selected, "原文") { count += 1 }
            XCTAssertEqual(count, 1)
            model.select(other.id)
            model.withOCR(selected, "原文") { count += 1 }
            XCTAssertEqual(count, 1)
            model.select(row.id)
            _ = try model.store.updateOCR(id: row.id, version: row.version, text: "更新")
            model.withOCR(selected, "原文") { count += 1 }
            XCTAssertEqual(count, 1)
            model.navigate(.all, id: row.id)
            try await loaded(model)
            let refreshed = try XCTUnwrap(model.active)
            model.withOCR(refreshed, "更新") { count += 1 }
            XCTAssertEqual(count, 2)
        }
    }

    private func copies(_ model: LibraryModel) throws -> (UUID, UsageEvent, UsageEvent) {
        let date = Date(timeIntervalSince1970: 1_700_000_000)
        let bytes = PasteContent(text: "原文", formats: ["public.html": Data("<b>原文</b>".utf8)]).serialized
        let first = UsageEvent(action: .copy, date: date, app: "浏览器", url: "https://example.org/",
                               format: "原格式", payload: bytes)
        let row = try model.store.addClipboard(
            LibraryItem(kind: .clipboard, text: "原文", created: date, lastUsed: date,
                        source: first.app, url: first.url, favorite: true), event: first)
        let latest = UsageEvent(action: .copy, date: date + 365 * 86_400, app: "编辑器")
        try model.store.appendUsage(id: row.id, event: latest)
        try model.store.appendUsage(id: row.id, event: UsageEvent(action: .paste, date: latest.date + 1, app: "邮件"))
        return (row.id, first, latest)
    }

    func testGalleryDateAndSourceFollowSameCopyToCategoryDetail() async throws {
        try await isolated { model in
            let (id, first, latest) = try copies(model)
            model.navigate(.all)
            model.state.filter.byDate = true
            model.state.filter.start = first.date
            model.state.filter.end = first.date
            model.state.filter.source = "浏览器"
            model.filterChanged()
            try await loaded(model)
            let hit = try XCTUnwrap(model.page.items.first)
            XCTAssertEqual(model.event(hit)?.id, first.id)
            model.open(hit)
            try await loaded(model)
            let detail = try XCTUnwrap(model.active)
            XCTAssertEqual(detail.id, id)
            XCTAssertEqual(model.event(detail)?.id, first.id)
            XCTAssertEqual(model.ocrInput(detail, text: "原文").app, first.app)
            XCTAssertEqual(model.ocrInput(detail, text: "原文").url, first.url)
            XCTAssertEqual(BatchSelection(model.batchItems()).sources, ["浏览器"])
            XCTAssertEqual(try model.store.usageMetadata(id: id).count, 3)
            let history = model.workspace.input
            history.prepareHistory(id, copyEventID: model.event(detail)?.id)
            let displayed = try XCTUnwrap(history.active)
            XCTAssertEqual(displayed.events.count, 3)
            XCTAssertEqual(history.event(displayed)?.payload, first.payload)
            history.close()
            model.navigate(.clipboard, id: id)
            try await loaded(model)
            XCTAssertEqual(model.event(try XCTUnwrap(model.active))?.id, latest.id)
        }
    }

    func testFavoritesChoiceWinsOverPriorCategoryChoiceAndDoesNotInheritURL() async throws {
        try await isolated { model in
            let (id, first, latest) = try copies(model)
            model.navigate(.clipboard, id: id)
            try await loaded(model)
            model.state.selectedCopies[id] = first
            model.navigate(.favorites)
            try await loaded(model)
            let hit = try XCTUnwrap(model.page.items.first)
            XCTAssertEqual(model.event(hit)?.id, latest.id)
            model.open(hit)
            try await loaded(model)
            let detail = try XCTUnwrap(model.active)
            XCTAssertEqual(model.event(detail)?.id, latest.id)
            XCTAssertNil(model.ocrInput(detail, text: "原文").url)
            XCTAssertEqual(BatchSelection(model.batchItems()).sources, ["编辑器"])
        }
    }

    func testExplicitOlderSelectionSurvivesGalleryHandoff() async throws {
        try await isolated { model in
            let (id, first, _) = try copies(model)
            model.navigate(.all)
            try await loaded(model)
            let hit = try XCTUnwrap(model.page.items.first)
            model.state.selectedCopies[id] = first
            model.open(hit)
            try await loaded(model)
            let detail = try XCTUnwrap(model.active)
            XCTAssertEqual(model.event(detail)?.id, first.id)
            XCTAssertNil(model.state.selectedCopies[id]?.payload)
        }
    }

    func testOpeningVisibleFilteredResultWhileSearchClearsKeepsItsSource() async throws {
        try await isolated { model in
            let (_, first, _) = try copies(model)
            model.navigate(.all)
            model.state.filter.source = "浏览器"
            model.filterChanged()
            try await loaded(model)
            let visible = try XCTUnwrap(model.page.items.first)
            model.state.filter.source = ""
            model.filterChanged()
            XCTAssertTrue(model.loading)
            model.open(visible)
            try await loaded(model)
            let detail = try XCTUnwrap(model.active)
            XCTAssertEqual(model.event(detail)?.id, first.id)
        }
    }

    func testUnknownAppAndKnownURLNeverBorrowEarlierApp() async throws {
        try await isolated { model in
            let (id, _, latest) = try copies(model)
            let unknown = UsageEvent(action: .copy, date: latest.date + 2, url: "https://example.org/current")
            try model.store.appendUsage(id: id, event: unknown)
            model.navigate(.clipboard, id: id)
            try await loaded(model)
            let row = try XCTUnwrap(model.active)
            let input = try model.workspace.aiMaterial(row.librarySource(PasteContent(text: row.text)))
            XCTAssertNil(input.app)
            XCTAssertEqual(input.url, unknown.url)
            let template = AITemplate(name: "来源", body: "{{text}} {{app}} {{url}}")
            let session = AISession(input: input, template: template, targetID: nil)
            session.fields[.app] = "手动补充"
            session.fields[.url] = "https://example.org/old"
            let complete = session.values(language: "中文")
            XCTAssertEqual(complete[.app], "手动补充")
            XCTAssertEqual(complete[.url], unknown.url)
            XCTAssertTrue(BatchSelection(model.batchItems()).sources.isEmpty)
        }
    }

    func testTemplateReceivesOnlyChosenSourceAcrossAsyncReadAndManualReset() async throws {
        try await isolated { model in
            let (id, first, latest) = try copies(model)
            model.navigate(.clipboard, id: id)
            try await loaded(model)
            let row = try XCTUnwrap(model.active)
            model.selectCopy(first, for: id)
            model.selectCopy(UsageEvent(action: .paste, app: "邮件"), for: id)
            XCTAssertEqual(model.event(row)?.id, first.id)
            var source: ContentSource?
            model.read(row, copyID: model.event(row)?.id) { record, _ in
                let value = try PasteContent(record, store: model.store)
                source = record.librarySource(value)
            }
            model.selectCopy(nil, for: id)
            XCTAssertEqual(model.event(row)?.id, latest.id)
            for _ in 0..<100 where source == nil { try await Task.sleep(for: .milliseconds(5)) }
            let frozen = try XCTUnwrap(source)
            XCTAssertEqual(frozen.copyEventID, first.id)
            XCTAssertEqual(frozen.value.formats["public.html"], Data("<b>原文</b>".utf8))
            let browser = try model.workspace.aiMaterial(frozen)
            XCTAssertEqual(browser.app, first.app)
            XCTAssertEqual(browser.url, first.url)
            XCTAssertEqual(browser.text, row.text)
            let input = try model.workspace.aiMaterial(row.librarySource(PasteContent(text: row.text)))
            let template = AITemplate(name: "来源", body: "{{text}} {{app}} {{url}}")
            let session = AISession(input: input, template: template, targetID: nil)
            let values = session.values(language: "中文")
            XCTAssertEqual(values[.app], latest.app)
            XCTAssertNil(values[.url])
            XCTAssertThrowsError(try template.expand(values: values, images: []))
            session.fields[.app] = "错误的来源"
            session.fields[.url] = "https://example.org/manual"
            let completed = session.values(language: "中文")
            XCTAssertEqual(completed[.app], latest.app)
            XCTAssertEqual(completed[.url], session.fields[.url])
            XCTAssertNoThrow(try template.expand(values: completed, images: []))
        }
    }
}
