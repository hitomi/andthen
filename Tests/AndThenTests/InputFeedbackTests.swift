import AppKit
import SwiftUI
import XCTest

@testable import AndThen

final class InputFeedbackTests: XCTestCase {
    @MainActor private func withPanel<V: View>(
        _ content: V, name: String, size: CGSize? = nil, check: (NSView) async throws -> Void
    ) async throws {
        _ = NSApplication.shared
        let panel = ToolPanel()
        let host = NSHostingView(rootView: content)
        panel.contentView = host
        defer {
            panel.contentView = nil
            panel.close()
        }
        panel.setContentSize(size ?? host.fittingSize)
        host.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(90))
        host.layoutSubtreeIfNeeded()
        try await check(host)
        XCTAssertFalse(panel.isVisible)
        XCTAssertFalse(panel.canBecomeKey)
        try saveSnapshot(host, name: name)
    }

    @MainActor private func descendants(_ view: NSView) -> [NSView] {
        [view] + view.subviews.flatMap(descendants)
    }

    @MainActor func testProgressFitsNarrowScreenWithPermissionAndRetry() async throws {
        for mode in ["access", "retry", "deleted", "ready"] {
            let progress = PasteProgress(
                position: 12, count: 120,
                caption: mode == "deleted" ? nil : String(repeating: "海岸 • 参考图", count: 40),
                failure: mode == "retry" ? InputFailure.unavailable.localizedDescription : nil,
                blocked: mode == "access", needsPermission: mode == "access", availableWidth: 280
            ) { _ in XCTFail("展示进度不应触发队列操作") }
            try await withPanel(progress, name: "narrow-progress-" + mode) { host in
                XCTAssertLessThanOrEqual(host.bounds.width, 280)
                XCTAssertLessThanOrEqual(host.bounds.height, 140)
            }
        }
    }

    @MainActor func testQueueShowsCopyOutcomeEvenAfterTargetDisappears() async throws {
        let copied = InputFailure.copiedOnly.localizedDescription
        let progress = PasteProgress(position: 2, count: 3, caption: "沪杭高铁", failure: copied,
                                     blocked: true, needsPermission: false, availableWidth: 280) { _ in
            XCTFail("仅显示复制结果不能再次发出操作")
        }
        XCTAssertEqual(progress.statusMessage, copied)
        try await withPanel(progress, name: "narrow-progress-copied") { host in
            XCTAssertLessThanOrEqual(host.bounds.width, 280)
            XCTAssertLessThanOrEqual(host.bounds.height, 140)
        }
        let deleted = PasteProgress(position: 2, count: 3, caption: nil, failure: copied,
                                    blocked: true, needsPermission: false) { _ in XCTFail() }
        XCTAssertNil(deleted.statusMessage)
    }

    @MainActor func testLongRTFIsBoundedSelectableAndDoesNotLoseFontOrLastLine() async throws {
        _ = NSApplication.shared
        let text = String(repeating: "海岸线与灯塔 • 旅程记录\n", count: 680) + "最后一行"
        let value = NSAttributedString(string: text, attributes: [.font: NSFont.boldSystemFont(ofSize: 17)])
        let bytes = try value.data(from: NSRange(location: 0, length: value.length),
            documentAttributes: [.documentType: NSAttributedString.DocumentType.rtf])
        let payload = try XCTUnwrap(PasteContent(text: text, formats: ["public.rtf": bytes]).serialized)
        let preview = ClipboardFormattedPreview(bytes: payload, text: text)
        try await withPanel(ScrollView { preview }, name: "narrow-rich", size: CGSize(width: 258, height: 250)) { host in
            var found: NSTextView?
            for _ in 0..<30 {
                let views = self.descendants(host).compactMap { $0 as? NSTextView }
                if let view = views.first(where: { $0.isRichText }) {
                    found = view
                    break
                }
                try await Task.sleep(for: .milliseconds(20))
                host.layoutSubtreeIfNeeded()
            }
            let editor = try XCTUnwrap(found)
            XCTAssertEqual(editor.string, text)
            XCTAssertTrue(editor.isSelectable)
            XCTAssertFalse(editor.isEditable)
            XCTAssertEqual((editor.textStorage?.attribute(.font, at: 0, effectiveRange: nil) as? NSFont)?.pointSize, 17)
            XCTAssertLessThanOrEqual(try XCTUnwrap(editor.enclosingScrollView).bounds.height, 240)
        }
    }

    func testListAndProgressNeverPresentAnEmptyLeadingParagraph() {
        let item = LibraryItem(kind: .clipboard, text: String(repeating: "\t\r\n ", count: 80) + "海岸\u{2028}灯塔")
        XCTAssertEqual(item.inputSummary, "海岸 灯塔")
        XCTAssertFalse(LibraryItem(kind: .clipboard, text: " \r\n\t").inputSummary.trimmingCharacters(
            in: .whitespacesAndNewlines).isEmpty)
    }

    @MainActor func testAddingLastItemKeepsItVisibleInShortQueue() async throws {
        _ = NSApplication.shared
        let key = "InputFeedback." + UUID().uuidString
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(key)
        let prefs = try XCTUnwrap(UserDefaults(suiteName: key))
        let board = NSPasteboard.withUniqueName()
        let before = board.changeCount
        defer {
            XCTAssertEqual(board.changeCount, before)
            board.releaseGlobally()
            prefs.removePersistentDomain(forName: key)
            try? FileManager.default.removeItem(at: root)
        }
        let engine = ClipboardEngine(store: try LibraryStore(root: root), board: SystemPasteboard(board))
        let input = InputCoordinator(engine: engine, prefs: Preferences(prefs),
            keys: ShortcutRegistry(defaults: prefs), notice: MessageBar())
        defer { input.close() }
        for id in 1...12 {
            _ = try input.store.addClipboard(.init(kind: .clipboard, text: "海岸线第 \(id) 站"))
        }
        input.prepareHistory(nil)
        input.plans = input.visible.prefix(11).map(input.plan)
        let last = try XCTUnwrap(input.visible.last)
        try await withPanel(HistoryView(input: input), name: "queue-follow", size: CGSize(width: 490, height: 320)) { host in
            input.pick(last, modifiers: [])
            try await Task.sleep(for: .milliseconds(120))
            host.layoutSubtreeIfNeeded()
            let scroll = try XCTUnwrap(self.descendants(host).compactMap { $0 as? NSScrollView }
                .first { $0.bounds.height == 80 })
            let document = try XCTUnwrap(scroll.documentView)
            XCTAssertEqual(input.plans?.last?.id, last.id)
            XCTAssertGreaterThan(scroll.documentVisibleRect.minY, 0)
            XCTAssertEqual(scroll.documentVisibleRect.maxY, document.bounds.maxY, accuracy: 3)
            input.step(-11)
            try await Task.sleep(for: .milliseconds(120))
            host.layoutSubtreeIfNeeded()
            XCTAssertEqual(input.selected, input.plans?.first?.id)
            XCTAssertEqual(scroll.documentVisibleRect.minY, 0, accuracy: 3)
        }
    }

    func testDamagedRTFRequiresARealFallbackFormat() throws {
        let data = Data(#"{\rtf1 cut off"#.utf8)
        var copy = PasteContent(text: "海岸", formats: ["public.rtf": data])
        let bad = try XCTUnwrap(copy.serialized)
        XCTAssertThrowsError(try ClipboardFormattedPreview.decode(bad)) { error in
            XCTAssertEqual(error.localizedDescription, InputFailure.originalFormat.localizedDescription)
        }
        copy.formats["public.html"] = Data("<strong>海岸</strong>".utf8)
        XCTAssertNil(try ClipboardFormattedPreview.decode(XCTUnwrap(copy.serialized)))
    }
}
