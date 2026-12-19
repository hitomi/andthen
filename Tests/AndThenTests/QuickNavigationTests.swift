import Carbon.HIToolbox
import SwiftUI
import XCTest

@testable import AndThen

/// Liquid Glass can leave a semantic .blue as a white mask until on-screen
/// composition. Use a fixed blue for offscreen selection and glyph checks.
@MainActor struct OffscreenAccent {
    static let blue = Color(.sRGB, red: 0, green: 120 / 255, blue: 240 / 255)
    private let rgba: Data
    private let rowBytes: Int
    private let width: Int
    private let scale: CGFloat

    init(_ view: NSView) throws {
        let rep = try XCTUnwrap(view.bitmapImageRepForCachingDisplay(in: view.bounds))
        view.cacheDisplay(in: view.bounds, to: rep)
        let cached = try XCTUnwrap(rep.cgImage)
        // Convert once from the cache profile to premultiplied sRGB. Reading
        // individual NSColors can interpret device RGB as a different space.
        let context = try CaptureBitmap.context(cached.captureSize)
        context.draw(cached, in: CGRect(origin: .zero, size: cached.captureSize))
        let image = try XCTUnwrap(context.makeImage())
        rgba = try XCTUnwrap(image.dataProvider?.data) as Data
        rowBytes = image.bytesPerRow
        width = image.width
        scale = CGFloat(image.width) / view.bounds.width
    }

    func isBlue(x: Int, y: Int, minimumAlpha: Double, minimumDifference: Double) -> Bool {
        let column = Int(CGFloat(x) * scale), row = Int(CGFloat(y) * scale)
        guard (0..<width).contains(column), (0..<(rgba.count / rowBytes)).contains(row) else {
            XCTFail("取样点超出离屏画面，坐标为 (\(x), \(y))")
            return false
        }
        let offset = row * rowBytes + column * 4
        let alpha = Double(rgba[offset + 3])
        let difference = Double(rgba[offset + 2]) - Double(rgba[offset])
        return alpha > minimumAlpha * 255 && difference > minimumDifference * alpha
    }
}

@MainActor private final class QuickNavigationBoard: PasteboardAccess {
    var count = 0
    var denied = false
    var sourceMarker: String?
    func read() throws -> PasteContent {
        XCTFail("Unexpected read")
        throw InputFailure.clipboard
    }
    func write(_ value: PasteContent) throws {
        count += 1
        XCTFail("Unexpected write")
    }
}

final class QuickNavigationTests: XCTestCase {
    @MainActor private func isolated(_ perform: (InputCoordinator) async throws -> Void) async throws {
        _ = NSApplication.shared
        let suite = "QuickNavigationTests." + UUID().uuidString
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(suite)
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: folder)
        }
        let board = QuickNavigationBoard()
        let engine = ClipboardEngine(store: try LibraryStore(root: folder), board: board)
        let input = InputCoordinator(
            engine: engine, prefs: Preferences(defaults),
            keys: ShortcutRegistry(defaults: defaults), notice: MessageBar())
        defer {
            input.close()
            XCTAssertEqual(board.count, 0)
        }
        try await perform(input)
    }

    @MainActor private func key(_ key: Int) throws -> NSEvent {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [],
                timestamp: 0, windowNumber: 0, context: nil, characters: "", charactersIgnoringModifiers: "",
                isARepeat: false, keyCode: UInt16(key)))
    }

    @MainActor func testDeletedQuickSelectionNeverBecomesAPinnedItemOnHandoff() async throws {
        try await isolated { input in
            let pin = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "海岸", pinned: Date()))
            let row = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "海边"))
            try input.prepareMenu(cycle: nil)
            input.focusSearch()
            input.updateQuery("  海 ")
            XCTAssertEqual(input.selected, row.id)
            try input.store.delete(id: row.id)
            input.prepareHistory(input.selected)
            XCTAssertNil(input.active)
            XCTAssertNil(input.selected)
            input.reload()
            XCTAssertNil(input.active)
            input.step(1)
            XCTAssertEqual(input.active?.id, pin.id)
        }
    }

    @MainActor func testCancelMultiSelectionDoesNotChangePreviewCopyOrFormat() async throws {
        try await isolated { input in
            let rich = PasteContent(text: "海边", formats: ["public.html": Data("<b>海边</b>".utf8)])
            let copy = UsageEvent(action: .copy, app: "备忘录", format: rich.format, payload: rich.serialized)
            let row = try input.store.addClipboard(
                LibraryItem(kind: .clipboard, text: rich.text), event: copy)
            let other = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "海岸"))
            input.prepareHistory(row.id)
            input.plans = []
            input.pick(row, modifiers: [])
            input.pick(other, modifiers: [])
            _ = try input.store.addClipboard(
                LibraryItem(kind: .clipboard, text: rich.text),
                event: UsageEvent(action: .copy, app: "纯文本"))
            input.reload()
            input.step(-1)
            XCTAssertEqual(input.active?.id, row.id)
            XCTAssertEqual(input.event(try XCTUnwrap(input.active))?.id, copy.id)
            XCTAssertTrue(try input.handle(key(kVK_Escape), marked: false))
            XCTAssertNil(input.plans)
            let active = try XCTUnwrap(input.active)
            XCTAssertEqual(input.event(active)?.id, copy.id)
            XCTAssertEqual(try input.content(input.plan(active)).1.formats, rich.formats)
        }
    }

    @MainActor func testQuickSearchExitSkipsEntireDeletedFirstPage() async throws {
        try await isolated { input in
            for i in 0..<20 {
                _ = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "海岸 \(i)"))
            }
            try input.prepareMenu(cycle: nil)
            let deleted = input.visible.map(\.id)
            input.focusSearch()
            input.updateQuery("没有匹配")
            XCTAssertNil(input.active)
            try input.store.delete(ids: deleted)
            XCTAssertTrue(try input.handle(key(kVK_Escape), marked: false))
            XCTAssertEqual(input.active?.text, "海岸 7")
            XCTAssertFalse(input.searching)
        }
    }

    @MainActor func testChangedFilterReplacesMissingResultButBackgroundDeletionWaitsForChoice() async throws {
        try await isolated { input in
            let favorite = try input.store.addClipboard(
                LibraryItem(kind: .clipboard, text: "收藏的海岸", favorite: true))
            let other = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "松树"))
            input.prepareHistory(other.id)
            input.filter = .favorites
            XCTAssertEqual(input.active?.id, favorite.id)
            input.filter = .all
            XCTAssertEqual(input.active?.id, favorite.id)
            input.query = " 松树 "
            input.refresh()
            XCTAssertEqual(input.active?.id, other.id)
            input.updateQuery("")
            try input.store.delete(id: other.id)
            input.reload()
            XCTAssertNil(input.active)
            XCTAssertTrue(input.needsSelection)
            input.pick(other, modifiers: [])
            XCTAssertNil(input.active)
            input.pick(favorite, modifiers: [])
            XCTAssertEqual(input.active?.id, favorite.id)
            XCTAssertFalse(input.needsSelection)
        }
    }

    @MainActor func testReorderUsesLiveIdentitiesAndRetryStaysOnCurrentItem() async throws {
        try await isolated { input in
            let rows = try ["松树", "海风", "礁石"].map {
                try input.store.addClipboard(LibraryItem(kind: .clipboard, text: $0))
            }
            input.prepareHistory(rows[0].id)
            input.plans = rows.map(input.plan)
            XCTAssertTrue(input.movePlan(rows[2].id, to: rows[0].id))
            XCTAssertEqual(input.plans?.map(\.id), [rows[2].id, rows[0].id, rows[1].id])
            var batch = PasteSequence(entries: try XCTUnwrap(input.plans))
            input.plans?.removeFirst()
            XCTAssertFalse(input.movePlan(rows[1].id, to: rows[2].id))
            XCTAssertFalse(input.movePlan(rows[2].id, to: rows[0].id))
            XCTAssertEqual(input.plans?.map(\.id), [rows[0].id, rows[1].id])
            batch.advance()
            batch.pause("原件不可读")
            input.reload()
            XCTAssertEqual(batch.current?.id, rows[0].id)
            XCTAssertEqual(batch.failure, "原件不可读")
            try input.store.delete(id: rows[0].id)
            input.reload()
            XCTAssertEqual(input.planTitle(try XCTUnwrap(batch.current)), "此项已删除或变更")
            batch.advance()
            XCTAssertEqual(batch.current?.id, rows[1].id)
            XCTAssertNil(batch.failure)
        }
    }

    @MainActor private func inspect<V: View>(
        _ root: V, size: CGSize, name: String,
        change: () -> Void
    ) async throws {
        let panel = ToolPanel()
        defer {
            panel.contentView = nil
            panel.close()
        }
        let host = NSHostingView(rootView: root.accentColor(OffscreenAccent.blue))
        panel.contentView = host
        panel.setContentSize(size)
        host.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(80))
        change()
        host.layoutSubtreeIfNeeded()
        try await Task.sleep(for: .milliseconds(120))
        host.layoutSubtreeIfNeeded()
        XCTAssertFalse(panel.isVisible)
        XCTAssertEqual(host.bounds.size, size)
        try saveSnapshot(host, name: name)
        // Sample the leading list only. Icons and thin strips of a clipped
        // row must not pass as a fully visible selection.
        let snapshot = try OffscreenAccent(host)
        let band = (0..<Int(size.height)).filter { y in
            let blue = stride(from: 24, through: 180, by: 24).filter { x in
                snapshot.isBlue(x: x, y: y, minimumAlpha: 0.7, minimumDifference: 0.25)
            }
            return blue.count >= 5
        }
        XCTAssertGreaterThan(band.count, 24, "Expected a visible selected row in " + name)
    }

    @MainActor func testSearchExpansionAndPinReorderingKeepSelectionInView() async throws {
        try await isolated { input in
            for i in 0..<30 {
                _ = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "海岸步道 · 第 \(i+1) 站"))
            }
            try input.prepareMenu(cycle: nil)
            input.step(4)
            try await inspect(
                QuickMenu(input: input, cycle: nil), size: QuickMenu.size(count: 12),
                name: "quick-expand"
            ) { input.focusSearch() }
            XCTAssertEqual(input.active?.text, "海岸步道 · 第 26 站")
            let last = try XCTUnwrap(input.store.clipboardIDs().last)
            input.prepareHistory(last)
            let row = try XCTUnwrap(input.active)
            try await inspect(
                HistoryView(input: input), size: CGSize(width: 740, height: 456),
                name: "history-pin"
            ) { input.mark(row, star: false) }
            XCTAssertEqual(input.active?.id, last)
            XCTAssertEqual(input.visible.first?.id, last)
            try await inspect(
                HistoryView(input: input), size: CGSize(width: 740, height: 456),
                name: "history-unpin"
            ) { input.mark(row, star: false) }
            XCTAssertEqual(input.active?.id, last)
            XCTAssertEqual(input.visible.last?.id, last)
        }
    }

    @MainActor func testProgressIsNonactivatingAndRemainsCompactAcrossPausedStates() throws {
        _ = NSApplication.shared
        let long = String(repeating: "沿海步道 · 观景台 ", count: 15)
        for state in ["ready", "deleted", "blocked", "retry"] {
            let panel = ToolPanel()
            defer {
                panel.contentView = nil
                panel.close()
            }
            let progress = PasteProgress(
                position: 2, count: 3, caption: state == "deleted" ? nil : long,
                failure: state == "retry" ? InputFailure.unavailable.localizedDescription : nil,
                blocked: state == "blocked", needsPermission: state == "blocked"
            ) { _ in XCTFail("No action without an explicit click") }
            let host = NSHostingView(rootView: progress)
            panel.contentView = host
            panel.setContentSize(host.fittingSize)
            host.layoutSubtreeIfNeeded()
            XCTAssertFalse(panel.isVisible)
            XCTAssertFalse(panel.canBecomeKey)
            XCTAssertLessThan(host.bounds.width, 645)
            XCTAssertLessThan(host.bounds.height, 100)
            try saveSnapshot(host, name: "queue-" + state)
        }
    }
}
