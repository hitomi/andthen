import AppKit
import SwiftUI
import XCTest

@testable import AndThen

final class InputBoundsTests: XCTestCase {
    @MainActor private func isolated(_ body: (InputCoordinator) async throws -> Void) async throws {
        _ = NSApplication.shared
        let key = "input.bounds." + UUID().uuidString
        let directory = FileManager.default.temporaryDirectory.appendingPathComponent(key)
        let defaults = try XCTUnwrap(UserDefaults(suiteName: key))
        let board = NSPasteboard.withUniqueName()
        defer {
            board.releaseGlobally()
            defaults.removePersistentDomain(forName: key)
            try? FileManager.default.removeItem(at: directory)
        }
        let count = board.changeCount
        let engine = ClipboardEngine(store: try LibraryStore(root: directory), board: SystemPasteboard(board))
        let input = InputCoordinator(
            engine: engine, prefs: Preferences(defaults), keys: ShortcutRegistry(defaults: defaults),
            notice: MessageBar())
        defer { input.close() }
        try await body(input)
        XCTAssertEqual(board.changeCount, count)
    }

    @MainActor private func render<V: View>(
        _ view: V, _ name: String, width: CGFloat, height: CGFloat? = nil, dark: Bool = false,
        inspect: (NSView) throws -> Void = { _ in }
    ) async throws {
        let host = NSHostingView(rootView: view)
        let panel = ToolPanel()
        panel.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        panel.contentView = host
        defer {
            panel.contentView = nil
            panel.close()
        }
        let fit = host.fittingSize
        if height == nil {
            XCTAssertLessThanOrEqual(fit.width, width, "\(name) natural \(fit)")
            XCTAssertLessThanOrEqual(fit.height, 45)
        }
        panel.setContentSize(.init(width: height == nil ? fit.width : width, height: height ?? fit.height))
        for _ in 0..<4 {
            host.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(18))
        }
        XCTAssertFalse(panel.isVisible)
        XCTAssertLessThanOrEqual(host.frame.width, width + 1, name)
        XCTAssertLessThanOrEqual(host.frame.height, (height ?? fit.height) + 1, name)
        try inspect(host)
        try saveSnapshot(host, name: name)
    }
    @MainActor private func children(_ root: NSView) -> [NSView] {
        [root] + root.subviews.flatMap(children)
    }
    @MainActor func testPreviewKeepsEntireLongInputAndNoLiveRTFLinks() async throws {
        try await isolated { input in
            let text = "首行\n" + String(repeating: "海风吹过 the shore 🌊\n", count: 4000) + "最后一行"
            let row = LibraryItem(kind: .clipboard, text: text)
            try await self.render(
                ScrollView { ClipboardPreview(item: row, store: input.store, reader: input.prefs.recognitionReader,
                    event: nil, plain: true) },
                "long-input", width: 340, height: 252
            ) { host in
                let editor = self.children(host).compactMap { $0 as? NSTextView }.first
                XCTAssertEqual(editor?.string.utf8.count, text.utf8.count)
                XCTAssertEqual(editor?.isEditable, false)
                XCTAssertEqual(editor?.isSelectable, true)
            }
            let phrase = "海岸不会自动打开链接"
            let rich = NSAttributedString(
                string: phrase,
                attributes: [
                    .foregroundColor: NSColor.white, .link: "https://example.invalid/",
                    .font: NSFont.boldSystemFont(ofSize: 16),
                ])
            let data = try rich.data(
                from: NSRange(location: 0, length: rich.length),
                documentAttributes: [.documentType: NSAttributedString.DocumentType.rtf])
            let event = UsageEvent(
                action: .copy, payload: PasteContent(text: phrase, formats: ["public.rtf": data]).serialized)
            let decoded = try ClipboardFormattedPreview.decode(XCTUnwrap(event.payload))
            let preview = try NSAttributedString(XCTUnwrap(decoded))
            XCTAssertEqual(preview.string, phrase)
            XCTAssertNil(preview.attribute(.link, at: 0, effectiveRange: nil))
            XCTAssertNil(preview.attribute(.foregroundColor, at: 0, effectiveRange: nil))
            XCTAssertNotNil(preview.attribute(.font, at: 0, effectiveRange: nil))
            try await self.render(
                ScrollView {
                    ClipboardPreview(
                        item: .init(kind: .clipboard, text: phrase), store: input.store, reader: input.prefs.recognitionReader,
                    event: event, plain: false
                    )
                }, "white-rtf", width: 340, height: 90)
        }
    }

    @MainActor func testReceiptKeepsFirstPinnedActionWhenOnlyOneFits() async throws {
        try await isolated { input in
            input.mode = .special
            let choices = ["翻译", "提炼要点"].map {
                FollowUpAction.ai(AITemplate(name: $0, body: "{{text}}"))
            }
            let source = ContentSource(value: PasteContent(text: "First light over the South China Sea"), origin: "专用复制")
            @MainActor func bar(_ count: Int) -> SelectionBar {
                SelectionBar(input: input, source: source, choices: Array(choices.prefix(count)), availableWidth: 438)
            }
            let one = NSHostingView(rootView: bar(1)).fittingSize
            XCTAssertGreaterThan(one.width, NSHostingView(rootView: bar(0)).fittingSize.width)
            try await self.render(bar(2), "special-one", width: 438, dark: true) { host in
                XCTAssertEqual(host.bounds.width, one.width, accuracy: 1)
            }
        }
    }

    @MainActor func testImageReceiptFitsWithoutResizingAfterDecoding() async throws {
        try await isolated { input in
            input.mode = .special
            let bytes = try QRArtwork(text: "海岸", side: 256).png
            let source = ContentSource(value: PasteContent(image: bytes), origin: "专用复制")
            for width: CGFloat in [224, 640] {
                try await self.render(
                    SelectionBar(input: input, source: source, choices: [], availableWidth: width),
                    width == 640 ? "special-image" : "special-image-short", width: width
                ) { host in
                    XCTAssertEqual(host.fittingSize.width, host.bounds.width, accuracy: 1)
                    XCTAssertEqual(host.bounds.height, 40, accuracy: 1)
                }
            }
        }
    }

    @MainActor func testReceiptAvoidsClippingWithTightWidthAndLongNames() async throws {
        try await isolated { input in
            input.mode = .special
            let choices = [String(repeating: "研究资料中英互译", count: 7), "提炼要点"].map {
                FollowUpAction.ai(AITemplate(name: $0, body: "{{text}}"))
            }
            for (text, width) in [
                ("#328B89", 224), ("1734606789123", 288), ("1734606789123", 650), ("1734606789", 600),
            ] {
                let source = ContentSource(value: PasteContent(text: text), origin: "专用复制")
                try await self.render(
                    SelectionBar(input: input, source: source, choices: choices, availableWidth: CGFloat(width)),
                    "receipt-\(width)", width: CGFloat(width))
            }
        }
    }

    @MainActor func testHistoryAndQuickSearchWithLimitedSpace() async throws {
        try await isolated { input in
            for i in 1...12 {
                _ = try input.store.addClipboard(
                    LibraryItem(kind: .clipboard, text: "第 \(i) 项\n" + String(repeating: "海岸线", count: 74)))
            }
            let text = "1734606789123"
            let value = PasteContent(text: text, formats: ["public.html": Data("<b>hello</b>".utf8)])
            let row = try input.store.addClipboard(
                LibraryItem(kind: .clipboard, text: text),
                event: UsageEvent(
                    action: .copy, app: String(repeating: "备忘录", count: 15), format: "原格式",
                    payload: value.serialized))
            try input.prepareMenu(cycle: nil)
            XCTAssertEqual(input.selected, row.id)
            try await self.render(QuickMenu(input: input, cycle: nil), "quick-two", width: 264, height: 128) {
                host in
                let viewport = try XCTUnwrap(self.children(host).compactMap { $0 as? NSScrollView }.first)
                XCTAssertEqual(viewport.documentVisibleRect.minY, 0, accuracy: 1)
            }
            input.searching = true
            input.updateQuery("不匹配的查询")
            try await self.render(QuickMenu(input: input, cycle: nil), "short-search", width: 300, height: 128)
            input.updateQuery("")
            input.prepareHistory(row.id)
            try await self.render(HistoryView(input: input), "thin-history", width: 390, height: 534, dark: true) {
                host in
                for viewport in self.children(host).compactMap({ $0 as? NSScrollView })
                where viewport.bounds.height > 80 {
                    let frame = viewport.convert(viewport.bounds, to: host)
                    XCTAssertLessThanOrEqual(frame.maxX, host.bounds.maxX + 1)
                }
            }
            try await self.render(HistoryView(input: input), "short-history", width: 512, height: 304)
            input.plans = input.visible.map(input.plan)
            try await self.render(HistoryView(input: input), "short-queue", width: 512, height: 304) { host in
                let scrolls = self.children(host).compactMap { $0 as? NSScrollView }
                XCTAssertGreaterThanOrEqual(scrolls.filter { $0.bounds.height > 64 }.count, 3)
            }
            XCTAssertEqual(input.plans?.first?.id, row.id)
            input.close()
            try input.prepareMenu(cycle: GlobalAction.defaultCycle)
            input.step(-1)
            try await self.render(
                QuickMenu(input: input, cycle: GlobalAction.defaultCycle),
                "cycle-two", width: 264, height: 128, dark: true)
            XCTAssertEqual(input.selected, input.visible.last?.id)
        }
    }
}
