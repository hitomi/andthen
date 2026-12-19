import AppKit
import Carbon.HIToolbox
import SwiftUI
import XCTest

@testable import AndThen

@MainActor private final class InMemoryBoard: PasteboardAccess {
    private(set) var count = 0
    var denied = false
    var sourceMarker: String?
    private(set) var readCount = 0
    var payload = PasteContent(text: "原内容")
    var onRead: ((InMemoryBoard) throws -> Void)?
    func read() throws -> PasteContent {
        readCount += 1
        try onRead?(self)
        return payload
    }
    func write(_ content: PasteContent) throws {
        count += 1
        payload = content
    }
}

final class InputCoordinatorTests: XCTestCase {
    func testCycleReleasesLastBoundModifierExactlyOnce() {
        let key = Shortcut(kVK_ANSI_B, controlKey | optionKey)
        var cycle = PasteCycle(key)
        XCTAssertFalse(cycle.release(modifiers: [.control, .option], registered: key))
        XCTAssertFalse(cycle.release(modifiers: [.option], registered: key))
        XCTAssertFalse(cycle.finished)
        XCTAssertTrue(cycle.release(modifiers: [.shift], registered: key))
        XCTAssertTrue(cycle.finished)
        XCTAssertFalse(cycle.release(modifiers: [], registered: key))
        for changed in [nil, GlobalAction.defaultCycle] {
            var cancelled = PasteCycle(key)
            XCTAssertFalse(cancelled.release(modifiers: [], registered: changed))
            XCTAssertTrue(cancelled.finished)
            XCTAssertFalse(cancelled.release(modifiers: [], registered: key))
        }
    }

    func testInputMethodReturnAndKeyboardSelectionPolicy() {
        for key in [kVK_Return, kVK_ANSI_KeypadEnter] {
            XCTAssertFalse(
                InputKeyPolicy.acceptsReturn(key: key, modifiers: [], repeated: false, marked: true))
            XCTAssertFalse(
                InputKeyPolicy.acceptsReturn(key: key, modifiers: [], repeated: true, marked: false))
            XCTAssertFalse(
                InputKeyPolicy.acceptsReturn(key: key, modifiers: [.command], repeated: false, marked: false))
            XCTAssertTrue(
                InputKeyPolicy.acceptsReturn(key: key, modifiers: [], repeated: false, marked: false))
        }
        XCTAssertTrue(InputKeyPolicy.selectsText(kVK_ANSI_A, modifiers: .command))
        XCTAssertTrue(InputKeyPolicy.selectsText(kVK_LeftArrow, modifiers: [.shift, .option]))
        XCTAssertTrue(InputKeyPolicy.selectsText(kVK_End, modifiers: [.shift]))
        XCTAssertFalse(InputKeyPolicy.selectsText(kVK_ANSI_C, modifiers: .command))
        XCTAssertFalse(InputKeyPolicy.selectsText(kVK_ANSI_A, modifiers: [.option, .shift]))
        XCTAssertFalse(InputKeyPolicy.selectsText(kVK_ANSI_T, modifiers: .shift))
    }

    func testThreeDisplayCaretPriorityAndGapFallback() {
        let left = CGRect(x: -2160, y: -1680, width: 2160, height: 3840)
        let upper = CGRect(x: 0, y: 0, width: 3840, height: 2160)
        let lower = CGRect(x: 0, y: -1600, width: 2560, height: 1600)
        let frames = [left, upper, lower]
        let mouse = CGPoint(x: 870, y: 311)
        let window = CGRect(x: -1333, y: -1700, width: 1400, height: 1800)
        let caret = CGRect(x: -77, y: -1653, width: 0, height: 16)
        let anchor = Placement.anchor(
            caret: caret, window: window, mouse: mouse, frames: frames, visible: frames)
        XCTAssertEqual(anchor, caret)
        let menu = Placement.floating(CGSize(width: 320, height: 230), anchor: anchor, in: left)
        XCTAssertTrue(left.contains(menu))
        XCTAssertGreaterThan(menu.minY, anchor.maxY)
        let fallback = Placement.anchor(
            caret: nil, window: window, mouse: mouse, frames: frames, visible: frames)
        XCTAssertEqual(
            fallback.origin, CGPoint(x: window.intersection(left).midX, y: window.intersection(left).midY))
        XCTAssertEqual(
            Placement.anchor(caret: nil, window: nil, mouse: mouse, frames: frames, visible: frames).origin,
            mouse)
        XCTAssertEqual(Placement.nearest(to: CGPoint(x: 2578, y: -990), in: frames), 2)
        XCTAssertEqual(Placement.nearest(to: CGPoint(x: 7, y: -1660), in: frames), 0)
    }

    @MainActor private func isolated(_ test: (InputCoordinator, InMemoryBoard) throws -> Void) throws {
        _ = NSApplication.shared
        let name = "andthen.input.tests." + UUID().uuidString
        let path = FileManager.default.temporaryDirectory.appendingPathComponent(name)
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer {
            defaults.removePersistentDomain(forName: name)
            try? FileManager.default.removeItem(at: path)
        }
        let store = try LibraryStore(root: path)
        let board = InMemoryBoard()
        let engine = ClipboardEngine(store: store, board: board)
        let input = InputCoordinator(
            engine: engine, prefs: Preferences(defaults), keys: ShortcutRegistry(defaults: defaults),
            notice: MessageBar())
        input.mode = .history
        defer { input.close() }
        try test(input, board)
    }

    @MainActor func testHistoryQueryRetainsSelectionAndNeverPastesWithoutTarget() throws {
        try isolated { input, board in
            let first = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "杭州东站"))
            _ = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "另一项"))
            input.reload()
            input.pick(first, modifiers: [])
            _ = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "最后一项"))
            input.reload()
            XCTAssertEqual(input.active?.id, first.id)
            input.updateQuery("  东站 ")
            XCTAssertEqual(input.active?.id, first.id)
            XCTAssertEqual(input.query, "  东站 ")
            XCTAssertFalse(input.canPaste)
            input.confirm([input.plan(first)])
            input.confirm(input.visible.map(input.plan))
            XCTAssertFalse(input.hasSequence)
            XCTAssertEqual(board.count, 0)
            XCTAssertEqual(board.readCount, 0)
            input.updateQuery("不匹配")
            XCTAssertNil(input.active)
        }
    }

    @MainActor func testFilteredClearCoversAllMatchingPagesAndCancelPreservesSelection() throws {
        try isolated { input, board in
            let rows = try (0..<65).map { index in
                try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "海边 \(index)", favorite: true))
            }
            let hidden = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "海边日落"))
            try input.store.updateDetails(id: hidden.id) { $0.pinned = Date() }
            let other = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "山顶", favorite: true))
            let note = try input.store.save(LibraryItem(kind: .note, text: "海边"))
            input.filter = .favorites
            input.updateQuery(" 海边 ")
            let selection = try XCTUnwrap(input.active?.id)
            XCTAssertLessThan(input.visible.count, rows.count)
            input.clearHistory(.all)
            XCTAssertEqual(input.remove.count, 67)
            XCTAssertEqual(input.clearing?.outside, 2)
            XCTAssertEqual(input.clearing?.favorites, 66)
            XCTAssertEqual(input.clearing?.pinned, 1)
            try render(HistoryView(input: input), size: CGSize(width: 780, height: 410), name: "history-clear-all")
            input.remove = []
            XCTAssertNil(input.clearing)
            XCTAssertEqual(input.active?.id, selection)
            XCTAssertEqual(input.filter, .favorites)
            XCTAssertEqual(input.query, " 海边 ")
            input.clearHistory(.matches)
            XCTAssertEqual(input.remove, Set(rows.map(\.id)))
            XCTAssertEqual(input.clearing?.favorites, 65)
            XCTAssertEqual(input.clearing?.pinned, 0)
            try render(HistoryView(input: input), size: CGSize(width: 490, height: 290), name: "history-clear-matches")
            _ = try input.store.save(LibraryItem(kind: .note, text: "未关联的编辑"))
            input.delete()
            XCTAssertNil(input.failure)
            XCTAssertEqual(Set(try input.store.ids(of: .clipboard)), [hidden.id, other.id])
            input.clearHistory(.all)
            input.delete()
            XCTAssertTrue(try input.store.ids(of: .clipboard).isEmpty)
            XCTAssertNotNil(try input.store.item(id: note.id))
            XCTAssertEqual(board.count, 0)
        }
    }

    @MainActor func testChangedClipboardCannotUseStaleClearConfirmation() throws {
        try isolated { input, _ in
            let row = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "海岸"))
            input.updateQuery("海")
            input.clearHistory(.matches)
            try input.store.updateDetails(id: row.id) { $0.favorite = true }
            input.delete()
            XCTAssertNotNil(input.failure)
            XCTAssertTrue(input.remove.isEmpty)
            XCTAssertNotNil(try input.store.item(id: row.id))
            input.clearHistory(.all)
            _ = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "山顶"))
            input.delete()
            XCTAssertNotNil(input.failure)
            XCTAssertEqual(try input.store.ids(of: .clipboard).count, 2)
            input.clearHistory(.all)
            var changed = try XCTUnwrap(input.store.item(id: row.id, withEvents: false))
            changed.version += 1
            try input.store.save(changed)
            input.delete()
            XCTAssertNotNil(input.failure)
            XCTAssertEqual(try input.store.ids(of: .clipboard).count, 2)
            input.updateQuery("   ")
            input.clearHistory(.matches)
            XCTAssertTrue(input.remove.isEmpty)
        }
    }

    @MainActor func testShortHistoryClearKeepsVolumeDetailsScrollable() throws {
        try isolated { input, _ in
            for index in 1...5 {
                let png = try QRArtwork(text: "海岸 \(index)", side: 256).png
                try input.store.saveWithImages(LibraryItem(kind: .clipboard), image: png)
                _ = try input.store.sealVolume()
            }
            _ = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "海岸"))
            input.pinCount = { _ in 3 }
            input.filter = .text
            input.clearHistory(.all)
            XCTAssertEqual(input.clearing?.outside, 5)
            XCTAssertFalse(try input.store.deletionSummary(ids: input.remove).isEmpty)
            try render(HistoryView(input: input), size: CGSize(width: 390, height: 224), name: "history-clear-volumes")
        }
    }

    @MainActor func testHistoryFilePathMenuAndVideoPinUseDifferentPayloads() throws {
        try isolated { input, board in
            for (name, video) in [("参考.pdf", false), ("日落.mov", true)] {
                let path = "/不存在的目录/" + name
                let item = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: path, filePaths: [path]))
                input.prepareHistory(item.id)
                let current = try XCTUnwrap(input.active)
                XCTAssertEqual(current.isVideo, video)
                try render(HistoryView(input: input), size: CGSize(width: 490, height: 320),
                           name: video ? "history-video" : "history-path")
                var received = false
                input.onAction = { action, source in
                    if video {
                        guard case .pin = action else { return XCTFail() }
                        XCTAssertEqual(source.value.files, [path])
                    } else {
                        guard case .chooseAI = action else { return XCTFail() }
                        XCTAssertEqual(source.value.text, path)
                        XCTAssertNil(source.value.image)
                    }
                    received = true
                }
                input.historyCommand(video ? .pin : .chooseAI, for: current)()
                XCTAssertTrue(received)
            }
            XCTAssertEqual(board.count, 0)
        }
    }

    @MainActor func testOfflineImageAIUsesChosenSourceWithoutReadingPixels() throws {
        try isolated { input, board in
            let earlier = UsageEvent(action: .copy, app: "预览", url: "https://example.org/earlier")
            let later = UsageEvent(action: .copy, app: "照片")
            let image = LibraryItem(
                kind: .clipboard, imageID: "unmounted", ocr: "可检索", events: [later, earlier])
            input.eventIDs[image.id] = earlier.id
            var received: ContentSource?
            input.onAction = { _, source in received = source }
            input.act(.chooseAI, image)
            XCTAssertEqual(received?.item?.id, image.id)
            XCTAssertEqual(received?.item?.ocr, "可检索")
            XCTAssertNil(received?.value.image)
            XCTAssertEqual(received?.app, earlier.app)
            XCTAssertEqual(received?.url, earlier.url)
            XCTAssertEqual(board.count, 0)
            XCTAssertEqual(board.readCount, 0)
        }
    }

    @MainActor func testQueueFreezesOrderAndRejectsDeletedThenRecopiedIdentity() throws {
        try isolated { input, board in
            let rows = try ["A", "B", "C"].map {
                try input.store.addClipboard(LibraryItem(kind: .clipboard, text: $0))
            }
            input.reload()
            input.plans = []
            for i in [2, 0, 1] { input.pick(rows[i], modifiers: []) }
            var sequence = PasteSequence(entries: try XCTUnwrap(input.plans))
            _ = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "D"))
            input.reload()
            XCTAssertEqual(try sequence.entries.map { try input.content($0).1.text }, ["C", "A", "B"])
            sequence.advance()
            let removed = try XCTUnwrap(sequence.current)
            try input.store.delete(id: removed.id)
            _ = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "A"))
            XCTAssertThrowsError(try input.content(removed))
            XCTAssertEqual(sequence.current?.id, removed.id)
            sequence.advance()
            XCTAssertEqual(sequence.current?.id, rows[1].id)
            XCTAssertEqual(board.count, 0)
        }
    }
}

extension InputCoordinatorTests {
    @MainActor func testAccessGuideOnlyOpensAfterExplicitAction() throws {
        try isolated { input, board in
            var requests = 0
            input.onNeedsAccessibility = { app in
                XCTAssertNil(app)
                requests += 1
            }
            let first = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "权限"))
            input.reload()
            input.confirm([input.plan(first)])
            XCTAssertEqual(requests, 0)
            XCTAssertEqual(board.count, 0)
            input.requestAccessibility()
            XCTAssertEqual(requests, 1)
            XCTAssertEqual(input.mode, .none)
            XCTAssertEqual(board.count, 0)
            XCTAssertEqual(board.readCount, 0)
        }
    }

    @MainActor func testQueuedFormattingKeepsSelectedHistoricalCopy() throws {
        try isolated { input, board in
            let earlier = PasteContent(text: "同一正文", formats: ["public.html": Data("<i>同一正文</i>".utf8)])
            let old = UsageEvent(
                action: .copy, app: "旧窗口", format: earlier.format, payload: earlier.serialized)
            let first = try input.store.addClipboard(
                LibraryItem(kind: .clipboard, text: earlier.text), event: old)
            let original = input.plan(first)
            _ = try input.store.addClipboard(
                LibraryItem(kind: .clipboard, text: earlier.text),
                event: UsageEvent(action: .copy, app: "新窗口"))
            let latest = try XCTUnwrap(input.store.item(id: first.id))
            XCTAssertEqual(try input.content(original).1.formats, earlier.formats)
            XCTAssertTrue(try input.content(input.plan(latest)).1.formats.isEmpty)
            input.eventIDs[first.id] = old.id
            input.plainIDs.insert(first.id)
            XCTAssertTrue(try input.content(input.plan(latest)).1.formats.isEmpty)
            XCTAssertEqual(input.event(latest)?.app, "旧窗口")
            XCTAssertEqual(board.count, 0)
        }
    }
}

@MainActor private final class SimulatedCopySource: PasteDestination {
    var name: String? = "模拟编辑器"
    var bundle: String? = "org.example.editor"
    var documentURL: String? = nil
    var selectedText: String?
    var onFocusRead: (() -> Void)?
    private var current = true
    var isCurrent: Bool {
        get {
            onFocusRead?()
            return current
        }
        set { current = newValue }
    }
    private(set) var sent = [Int]()
    var onCopy: () throws -> Void = {}
    func validate() throws {
        if !isCurrent { throw InputFailure.noTarget }
    }
    func send(_ key: Int) throws {
        try validate()
        sent.append(key)
        try onCopy()
    }
}

extension InputCoordinatorTests {
    @MainActor private func withBoard(_ body: (ClipboardEngine, InMemoryBoard) async throws -> Void)
        async throws
    {
        let folder = FileManager.default.temporaryDirectory.appendingPathComponent(
            "andthen.access." + UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: folder) }
        let board = InMemoryBoard()
        let engine = ClipboardEngine(store: try LibraryStore(root: folder), board: board)
        defer { engine.stop() }
        try await body(engine, board)
    }

    @MainActor func testDeniedClipboardAtTrialStartupPausesWithoutOpeningTheGuide() async throws {
        _ = NSApplication.shared
        try await withBoard { engine, board in
            let name = "startup-" + UUID().uuidString
            let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
            defer { defaults.removePersistentDomain(forName: name) }
            let prefs = Preferences(defaults)
            prefs.record = true
            board.denied = true
            let w = Workspace(store: engine.store, prefs: prefs, board: board, trial: true,
                              acquireShortcut: { _, _ in {} })
            defer { w.shutdown() }
            w.start()
            XCTAssertFalse(prefs.record)
            XCTAssertNil(w.accessHost.window)
            XCTAssertEqual(board.readCount, 0)
        }
    }

    @MainActor func testDeniedReadDoesNotSendCopyOrPromptTwice() async throws {
        try await withBoard { engine, board in
            board.denied = true
            let target = SimulatedCopySource()
            var guides = 0
            engine.onDenied = { guides += 1 }
            engine.onMessage = { XCTFail($0) }
            XCTAssertThrowsError(try engine.current()) { XCTAssertTrue($0 is CancellationError) }
            XCTAssertEqual(guides, 1)
            do {
                _ = try await engine.special(from: target)
                XCTFail("已拒绝读取时不可发起专用复制")
            } catch is CancellationError {}
            XCTAssertEqual(guides, 2)
            XCTAssertTrue(target.sent.isEmpty)
            XCTAssertEqual(board.readCount, 0)
            XCTAssertEqual(board.count, 0)
            XCTAssertTrue(try engine.store.items().isEmpty)
        }
    }

    @MainActor func testPermissionRevokedDuringReadSuppressesPayloadAndSecondaryError() async throws {
        try await withBoard { engine, board in
            engine.allowed = { _ in true }
            var guides = 0
            engine.onDenied = { guides += 1 }
            engine.onMessage = { XCTFail($0) }
            board.onRead = { $0.denied = true }
            XCTAssertThrowsError(try engine.current()) { XCTAssertTrue($0 is CancellationError) }
            XCTAssertEqual(guides, 1)
            board.denied = false
            let target = SimulatedCopySource()
            target.onCopy = { try board.write(PasteContent(text: "拒绝读取")) }
            do {
                _ = try await engine.special(from: target)
                XCTFail("权限变更后不应把数据交给工具栏")
            } catch is CancellationError {}
            XCTAssertEqual(guides, 2)
            XCTAssertEqual(target.sent, [kVK_ANSI_C])
            board.denied = false
            try board.write(PasteContent(text: "读取抛错"))
            board.onRead = { board in
                board.denied = true
                throw InputFailure.unsupported
            }
            engine.poll { ("org.example.editor", "模拟编辑器", false, { _ in (false, nil) }) }
            engine.poll { ("org.example.editor", "模拟编辑器", false, { _ in (false, nil) }) }
            engine.stop()
            XCTAssertEqual(guides, 3)
            XCTAssertTrue(try engine.store.items().isEmpty)
        }
    }

    @MainActor func testResumeSkipsPausedCopiesAndAcceptsOnlyNewChanges() async throws {
        try await withBoard { engine, board in
            try board.write(PasteContent(text: "暂停时的内容"))
            engine.allowed = { _ in true }
            engine.resumeRecording()
            engine.poll { ("org.example.editor", "模拟编辑器", false, { _ in (false, nil) }) }
            XCTAssertEqual(board.readCount, 0)
            try board.write(PasteContent(text: "恢复后的内容"))
            engine.poll { ("org.example.editor", "模拟编辑器", false, { _ in (false, nil) }) }
            engine.stop()
            XCTAssertEqual(board.readCount, 1)
            XCTAssertEqual(try engine.store.items().map(\.text), ["恢复后的内容"])
        }
    }

    @MainActor func testSpecialCopyDuringPauseOrExclusionNeverCreatesHistory() async throws {
        try await withBoard { engine, board in
            let target = SimulatedCopySource()
            var enabled = false
            engine.allowed = { _ in enabled }
            defer { target.onCopy = {} }
            target.onCopy = {
                try board.write(PasteContent(text: "临时处理"))
                enabled = true
            }
            let temporary = try await engine.special(from: target)
            XCTAssertEqual(temporary.value.text, "临时处理")
            target.onCopy = {
                try board.write(PasteContent(text: "跨过暂停与恢复"))
                engine.resumeRecording()
            }
            let crossing = try await engine.special(from: target)
            XCTAssertEqual(crossing.value.text, "跨过暂停与恢复")
            engine.allowed = { $0 != "org.example.editor" }
            target.onCopy = { try board.write(PasteContent(text: "排除的应用")) }
            let excluded = try await engine.special(from: target)
            XCTAssertEqual(excluded.value.text, "排除的应用")
            engine.poll { ("org.example.other", "另一个应用", false, { _ in (false, nil) }) }
            engine.stop()
            XCTAssertTrue(try engine.store.items().isEmpty)
            XCTAssertEqual(target.sent.count, 3)
        }
    }
}

extension InputCoordinatorTests {
    @MainActor func testBackgroundCopyNeverBorrowsForegroundPageOrPreviousCopy() async throws {
        try await withBoard { engine, board in
            engine.allowed = { _ in true }
            let sample = "AndThen · Native capture test"
            let url = "https://example.org/one"
            try board.write(PasteContent(text: sample))
            engine.poll { ("org.browser", "浏览器", false, { ($0 == sample, url) }) }
            try board.write(PasteContent(text: sample))
            engine.poll { ("org.browser", "浏览器", false, { _ in (false, "https://example.org/other") }) }
            engine.stop()
            let item = try XCTUnwrap(engine.store.items().first)
            XCTAssertEqual(item.events.count, 2)
            XCTAssertEqual(item.events.last?.app, "浏览器")
            XCTAssertEqual(item.events.last?.url, url)
            XCTAssertNil(item.recentCopy?.url)
            XCTAssertNil(item.recentCopy?.app)
            XCTAssertNil(engine.promptClipboard().app)
            XCTAssertEqual(engine.promptClipboard().text, sample)
        }
    }

    @MainActor func testSourceMarkerExclusionAndUnknownOriginNeverInspectForeground() async throws {
        try await withBoard { engine, board in
            engine.allowed = { $0 != "org.excluded" }
            for marker in ["org.excluded", "", "org.unknown"] {
                try board.write(PasteContent(text: "标记 " + marker))
                board.sourceMarker = marker
                engine.poll {
                    (
                        "org.browser", "浏览器", false,
                        { _ in
                            XCTFail("不应从前台窗口获取选文或地址")
                            return (false, nil)
                        }
                    )
                }
                if marker == "org.excluded" { XCTAssertEqual(board.readCount, 0) }
            }
            engine.stop()
            let records = try engine.store.items()
            XCTAssertEqual(records.count, 2)
            XCTAssertTrue(records.allSatisfy { $0.source == nil && $0.url == nil })
            XCTAssertFalse(records.contains { $0.text.contains("excluded") })
        }
    }

    @MainActor func testSourceProbeCannotAttachToNewClipboardGeneration() async throws {
        try await withBoard { engine, board in
            engine.allowed = { _ in true }
            try board.write(PasteContent(text: "第一条"))
            engine.poll {
                (
                    "org.browser", "浏览器", false,
                    { _ in
                        try? board.write(PasteContent(text: "第二条"))
                        return (true, "https://example.org/wrong")
                    }
                )
            }
            engine.poll { ("org.editor", "编辑器", false, { _ in (true, nil) }) }
            engine.stop()
            let records = try engine.store.items()
            XCTAssertEqual(records.map(\.text), ["第二条"])
            XCTAssertEqual(records.first?.source, "编辑器")
            XCTAssertNil(records.first?.url)
        }
    }

    @MainActor func testSwitchFromExcludedAppSkipsPendingCopyBeforeFirstPoll() async throws {
        try await withBoard { engine, board in
            engine.allowed = { $0 != "org.example.excluded" }
            try board.write(PasteContent(text: "不记录"))
            engine.leavingApplication("org.example.excluded")
            engine.poll { ("org.example.editor", "编辑器", false, { _ in (false, nil) }) }
            XCTAssertEqual(board.readCount, 0)
            XCTAssertEqual(engine.promptClipboard().app, "org.example.excluded")
            let app = SimulatedCopySource()
            app.documentURL = "https://example.org/after"
            let source = ContentSource(
                value: PasteContent(text: "选文"), app: app.name, url: "https://example.org/before", origin: "划词")
            try engine.copySelection(source, from: app)
            engine.stop()
            let rows = try engine.store.items()
            XCTAssertEqual(rows.map(\.text), ["选文"])
            XCTAssertEqual(rows.first?.recentCopy?.url, source.url)
        }
    }

    @MainActor func testSpecialCopyFreezesDocumentBeforeSendingAndRejectsCompetingWriter() async throws {
        try await withBoard { engine, board in
            engine.allowed = { _ in true }
            let app = SimulatedCopySource()
            let first = "https://example.org/first"
            app.documentURL = first
            app.onCopy = {
                try board.write(PasteContent(text: "选中的文字"))
                app.documentURL = "https://example.org/next"
            }
            let source = try await engine.special(from: app)
            XCTAssertEqual(source.url, first)
            XCTAssertEqual(source.app, app.name)
            app.onCopy = {
                board.sourceMarker = "org.other"
                try board.write(PasteContent(text: "来自后台"))
            }
            do {
                _ = try await engine.special(from: app)
                XCTFail("不应把其他进程的内容放到专用复制工具栏")
            } catch InputFailure.noCopy {}
            engine.stop()
            let records = try engine.store.items()
            XCTAssertEqual(records.map(\.text), ["选中的文字"])
            XCTAssertEqual(records.first?.recentCopy?.url, first)
        }
    }

    @MainActor func testAppKitSourceMarkerPreservesExplicitUnknown() throws {
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let access = SystemPasteboard(board)
        XCTAssertNil(access.sourceMarker)
        for value in ["com.apple.TextEdit", "", "invalid\nmarker"] {
            board.clearContents()
            let item = NSPasteboardItem()
            XCTAssertTrue(item.setString("测试", forType: .string))
            XCTAssertTrue(item.setString(value, forType: .init("org.nspasteboard.source")))
            XCTAssertTrue(board.writeObjects([item]))
            XCTAssertEqual(access.sourceMarker, value.contains("\n") ? "" : value)
        }
    }
}

extension InputCoordinatorTests {
    @MainActor func testQueuePreviewKeepsChosenVersionWhenSameTextIsRecopied() throws {
        try isolated { input,board in
            let rich=PasteContent(text:"原文",formats:["public.html":Data("<b>原文</b>".utf8)])
            let event=UsageEvent(action:.copy,app:"甲",payload:rich.serialized)
            let row=try input.store.addClipboard(LibraryItem(kind:.clipboard,text:rich.text),event:event)
            input.reload()
            input.plans=[]
            input.pick(row,modifiers:[])
            let saved=try XCTUnwrap(input.plans?.first)
            _=try input.store.addClipboard(LibraryItem(kind:.clipboard,text:rich.text),event:UsageEvent(action:.copy,app:"乙"))
            input.reload()
            let visible=try XCTUnwrap(input.active)
            XCTAssertEqual(input.event(visible)?.id,saved.eventID)
            XCTAssertEqual(input.plan(visible),saved)
            input.plainIDs.insert(saved.id)
            input.updatePlan(visible)
            XCTAssertEqual(input.plans?.first?.eventID,event.id)
            XCTAssertEqual(board.count,0)
        }
    }

    @MainActor func testPasteboardReplacedDuringFinalFocusCheckDoesNotPasteOtherContent() async throws {
        try await withBoard {engine,board in
            engine.allowed={ _ in true }
            let row=try engine.store.addClipboard(LibraryItem(kind:.clipboard,text:"原文"))
            let destination=SimulatedCopySource()
            destination.onFocusRead={
                if board.count==1 {try? board.write(PasteContent(text:"其他内容"))}
            }
            XCTAssertThrowsError(try engine.send(PasteContent(text:row.text),from:row,to:destination))
            XCTAssertEqual(board.payload.text,"其他内容")
            XCTAssertTrue(destination.sent.isEmpty)
            XCTAssertEqual(try engine.store.item(id:row.id)?.events.map(\.action),[.copy,.copy])
        }
    }

    @MainActor func testSpecialCopyRechecksGenerationAfterFocusProbe() async throws {
        try await withBoard {engine,board in
            engine.allowed={_ in true}
            let destination=SimulatedCopySource()
            destination.onCopy={try board.write(PasteContent(text:"选文"))}
            destination.onFocusRead={
                if board.readCount>0 && board.count==1 {try? board.write(PasteContent(text:"后到的其他内容"))}
            }
            do {
                _=try await engine.special(from:destination)
                XCTFail("剪贴板已被改写，不能返回已复制状态")
            } catch InputFailure.noCopy {}
            engine.stop()
            XCTAssertTrue(try engine.store.items().isEmpty)
        }
    }

    func testShortVisibleFrameAvoidsCoveringInputLine() {
        let frame=CGRect(x:-800,y:-300,width:800,height:390)
        let caret=CGRect(x:-700,y:-115,width:0,height:20)
        let menu=Placement.floating(CGSize(width:320,height:230),anchor:caret,in:frame)
        XCTAssertTrue(frame.contains(menu))
        XCTAssertTrue(menu.maxY<=caret.minY-8 || menu.minY>=caret.maxY+8)
    }
}

extension InputCoordinatorTests {
    @MainActor private func render<V: View>(
        _ content: V, size: CGSize? = nil, name: String, dark: Bool = false
    ) throws {
        let window = ToolPanel()
        defer {
            window.contentView = nil
            window.close()
        }
        window.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        let view = NSHostingView(rootView: content)
        window.contentView = view
        let requested = size ?? view.fittingSize
        window.setContentSize(requested)
        view.layoutSubtreeIfNeeded()
        XCTAssertFalse(window.isVisible)
        XCTAssertLessThanOrEqual(view.bounds.width, requested.width + 1)
        XCTAssertLessThanOrEqual(view.bounds.height, requested.height + 1)
        XCTAssertGreaterThan(view.bounds.width, 100)
        XCTAssertGreaterThan(view.bounds.height, 32)
        try saveSnapshot(view, name: name)
    }

    @MainActor func testOffscreenInputPanels() throws {
        try isolated { input, board in
            let samples = [
                "海边散步", "https://example.org/travel", "#328B89", "let point = CGPoint(x: 12, y: 28)",
                "沿海步道 • 观景台", "杭州东站东广场，早上九点集合。",
            ]
            for text in samples {
                _ = try input.store.addClipboard(
                    LibraryItem(kind: .clipboard, text: text),
                    event: UsageEvent(action: .copy, app: "备忘录", format: "纯文本"))
            }
            input.reload()
            let history = CGSize(width: 920, height: 600)
            try render(HistoryView(input: input), size: history, name: "history")
            input.plans = input.visible.prefix(3).map(input.plan)
            try render(
                HistoryView(input: input), size: CGSize(width: 690, height: 440), name: "narrow", dark: true)
            input.plans = nil
            let rich = PasteContent(
                text: try XCTUnwrap(samples.last), formats: ["public.html": Data("<b>杭州</b>".utf8)])
            let copy = UsageEvent(action: .copy, app: "Safari", format: rich.format, payload: rich.serialized)
            let record = try input.store.addClipboard(
                LibraryItem(kind: .clipboard, text: rich.text), event: copy)
            input.reload()
            input.eventIDs[record.id] = copy.id
            try render(HistoryView(input: input), size: CGSize(width: 640, height: 400), name: "rich")
            input.mode = .quick
            let menu = QuickMenu.size(count: input.visible.count)
            try render(QuickMenu(input: input, cycle: nil), size: menu, name: "quick")
            input.searching = true
            try render(QuickMenu(input: input, cycle: nil), size: menu, name: "quickSearch", dark: true)
            input.searching = false
            input.mode = .cycle
            try render(QuickMenu(input: input, cycle: GlobalAction.defaultCycle), size: menu, name: "cycle")
            input.mode = .selection
            let choices = ["翻译", "提炼要点"].map {
                FollowUpAction.ai(AITemplate(name: $0, body: "{{text}}"))
            }
            let text = ContentSource(value: PasteContent(text: "海边散步"), origin: "划词")
            try render(SelectionBar(input: input, source: text, choices: choices), name: "bubble")
            input.mode = .special
            let color = ContentSource(value: PasteContent(text: "#328B89"), origin: "专用复制")
            try render(
                SelectionBar(input: input, source: color, choices: choices), name: "special", dark: true)
            XCTAssertEqual(board.count, 0)
            XCTAssertEqual(board.readCount, 0)
        }
    }
}

extension InputCoordinatorTests {
    func testColorRecommendationUsesOnlySixHexDigits() {
        XCTAssertEqual(ContentSuggestion.detect("#328B89"), .rgb("rgb(50, 139, 137)"))
        XCTAssertNil(ContentSuggestion.hexColor("#+12345"))
        XCTAssertNil(ContentSuggestion.hexColor("#-00000"))
    }

    func testDestinationTracksKnownDocumentAndCaretUntilFirstPaste() {
        let destination = InputPosition(
            document: "https://example.org/1", range: NSRange(location: 4, length: 2))
        var moved = destination
        moved.range = NSRange(location: 6, length: 0)
        XCTAssertFalse(destination.matches(moved))
        XCTAssertTrue(destination.afterPaste.matches(moved))
        moved.document = "https://example.org/2"
        XCTAssertFalse(destination.afterPaste.matches(moved))
        let unknown = InputPosition(document: nil, range: nil)
        XCTAssertFalse(destination.matches(unknown))
        XCTAssertFalse(destination.afterPaste.matches(unknown))
        XCTAssertTrue(unknown.matches(destination))
    }

    @MainActor func testUnmarkedSpecialCopyUsesFreshClipboardText() async throws {
        try await withBoard { engine, board in
            engine.allowed = { _ in true }
            let source = SimulatedCopySource()
            source.selectedText = "原选文"
            source.onCopy = { try board.write(PasteContent(text: "复制时替换的文字")) }
            let result = try await engine.special(from: source)
            XCTAssertEqual(result.value.text, "复制时替换的文字")
            engine.stop()
            XCTAssertEqual(try engine.store.items().map(\.text), ["复制时替换的文字"])
        }
    }

    @MainActor func testHistoryLoadsRichDataForOnlySelectedCopy() throws {
        try isolated { input, board in
            let plain = "同一份文字"
            let a = PasteContent(text: plain, formats: ["public.html": Data("<b>同一份文字</b>".utf8)])
            let b = PasteContent(text: plain, formats: ["public.html": Data("<i>同一份文字</i>".utf8)])
            let other = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "无关内容"))
            let item = LibraryItem(kind: .clipboard, text: plain)
            let older = UsageEvent(action: .copy, app: "甲", payload: a.serialized)
            let first = try input.store.addClipboard(item, event: older)
            let newer = UsageEvent(action: .copy, app: "乙", payload: b.serialized)
            _ = try input.store.addClipboard(item, event: newer)
            let paste = UsageEvent(action: .paste, app: "乙")
            try input.store.appendUsage(id: first.id, event: paste)
            XCTAssertNil(try input.store.copyEvent(id: first.id, eventID: paste.id))
            XCTAssertNil(try input.store.copyEvent(id: other.id, eventID: older.id))
            input.reload()
            XCTAssertTrue(
                input.visible.allSatisfy { $0.events.count == 1 && $0.events.first?.payload == nil })
            let preview = try XCTUnwrap(input.active)
            XCTAssertEqual(preview.events.count, 3)
            XCTAssertEqual(preview.events.compactMap(\.payload), [newer.payload])
            input.eventIDs[first.id] = older.id
            let chosen = try XCTUnwrap(input.active)
            XCTAssertEqual(chosen.events.compactMap(\.payload), [older.payload])
            XCTAssertEqual(try input.content(input.plan(chosen)).1.formats, a.formats)
            XCTAssertEqual(board.count, 0)
        }
    }

    @MainActor private func key(_ code: Int, _ modifiers: NSEvent.ModifierFlags = [], repeatKey: Bool = false)
        throws -> NSEvent
    {
        try XCTUnwrap(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: modifiers, timestamp: 0, windowNumber: 0,
                context: nil, characters: "", charactersIgnoringModifiers: "", isARepeat: repeatKey,
                keyCode: UInt16(code)))
    }

    @MainActor func testMenuIMEPreservesQuerySelectionAndCancelOrder() throws {
        try isolated { input, board in
            input.close()
            let first = try input.store.addClipboard(
                LibraryItem(kind: .clipboard, text: "苏州站", pinned: Date()))
            let second = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "杭州站"))
            try input.prepareMenu(cycle: nil)
            XCTAssertEqual(input.active?.id, second.id)
            XCTAssertTrue(try input.handle(key(kVK_ANSI_F, .command), marked: false))
            XCTAssertTrue(input.searching)
            input.updateQuery("  州站 ")
            XCTAssertTrue(try input.handle(key(kVK_DownArrow), marked: false))
            XCTAssertEqual(input.active?.id, first.id)
            _ = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "湖州站"))
            input.refresh()
            XCTAssertEqual(input.visible.map(\.id), [second.id, first.id])
            for code in [kVK_Escape, kVK_UpArrow, kVK_DownArrow, kVK_Return, kVK_ANSI_KeypadEnter] {
                XCTAssertFalse(try input.handle(key(code), marked: true))
                XCTAssertEqual(input.active?.id, first.id)
                XCTAssertEqual(input.query, "  州站 ")
            }
            XCTAssertFalse(try input.handle(key(kVK_ANSI_V, .command), marked: false))
            XCTAssertTrue(try input.handle(key(kVK_Escape), marked: false))
            XCTAssertEqual(input.mode, .quick)
            XCTAssertFalse(input.searching)
            XCTAssertTrue(input.query.isEmpty)
            XCTAssertTrue(try input.handle(key(kVK_Escape), marked: false))
            XCTAssertEqual(input.mode, .none)
            XCTAssertEqual(board.count, 0)
            XCTAssertEqual(board.readCount, 0)
        }
    }

    @MainActor func testCycleFreezesFiveWrapsAndIgnoresRepeat() throws {
        try isolated { input, board in
            input.close()
            for value in 1...7 {
                _ = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "第\(value)项"))
            }
            let binding = GlobalAction.defaultCycle
            try input.prepareMenu(cycle: binding)
            XCTAssertEqual(input.visible.count, 5)
            XCTAssertEqual(input.active?.text, "第7项")
            var pressed = Set<UInt32>()
            XCTAssertTrue(ShortcutRegistry.firstPress(1, down: true, pressed: &pressed))
            XCTAssertFalse(ShortcutRegistry.firstPress(1, down: true, pressed: &pressed))
            XCTAssertFalse(ShortcutRegistry.firstPress(1, down: false, pressed: &pressed))
            XCTAssertTrue(ShortcutRegistry.firstPress(1, down: true, pressed: &pressed))
            XCTAssertTrue(try input.handle(key(kVK_ANSI_V, .option, repeatKey: true), marked: false))
            XCTAssertEqual(input.active?.text, "第7项")
            _ = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "新复制"))
            for expected in [6, 5, 4, 3, 7] {
                input.quick(cycle: binding)
                XCTAssertEqual(input.active?.text, "第\(expected)项")
            }
            XCTAssertTrue(try input.handle(key(kVK_Escape), marked: false))
            XCTAssertEqual(input.mode, .none)
            XCTAssertEqual(board.count, 0)
            XCTAssertEqual(board.readCount, 0)
        }
    }

    @MainActor func testPerAppSelectionOptOutAndStaleCallbacks() throws {
        try isolated { input, board in
            input.prefs.bubble = true
            input.prefs.ignoredSelections = ["org.example.one"]
            XCTAssertFalse(input.allowsSelection(in: "org.example.one"))
            XCTAssertTrue(input.allowsSelection(in: "org.example.two"))
            input.prefs.bubble = false
            XCTAssertFalse(input.allowsSelection(in: "org.example.two"))
            input.close()
            input.onAction = { _, _ in XCTFail("已收起气泡的回调必须失效") }
            let source = ContentSource(value: PasteContent(text: "旧选文"), origin: "划词", anchor: .zero)
            input.dispatch(.chooseAI, source)
            XCTAssertEqual(board.count, 0)
            XCTAssertEqual(board.readCount, 0)
        }
    }
}

extension InputCoordinatorTests {
    @MainActor func testQuickSearchToHistoryKeepsCopyVersionAndRawQuery() throws {
        try isolated { input, board in
            input.close()
            let row = LibraryItem(kind: .clipboard, text: "杭州站")
            let original = UsageEvent(action: .copy, app: "原窗口")
            let record = try input.store.addClipboard(row, event: original)
            try input.prepareMenu(cycle: nil)
            input.focusSearch()
            input.updateQuery("  州站 ")
            _ = try input.store.addClipboard(row, event: UsageEvent(action: .copy, app: "新窗口"))
            _ = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "苏州站", pinned: Date()))
            input.prepareHistory(input.active?.id)
            let displayed = try XCTUnwrap(input.active)
            XCTAssertEqual(input.query, "  州站 ")
            XCTAssertEqual(displayed.id, record.id)
            XCTAssertEqual(input.event(displayed)?.app, original.app)
            XCTAssertEqual(input.plan(displayed).eventID, original.id)
            XCTAssertEqual(board.count, 0)
        }
    }

    @MainActor func testHistoryOpensOldItemWithoutLoadingEveryRow() throws {
        try isolated { input, board in
            let item = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "最早"))
            for i in 1...98 {
                _ = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "记录\(i)"))
            }
            input.prepareHistory(item.id)
            XCTAssertEqual(input.active?.id, item.id)
            XCTAssertTrue(input.hasPrevious)
            XCTAssertLessThanOrEqual(input.visible.count, 60)
            let head = try XCTUnwrap(input.visible.first)
            input.pick(head, modifiers: [])
            input.step(-1)
            XCTAssertEqual(input.active?.text, "记录31")
            while input.hasPrevious { input.previousPage() }
            XCTAssertEqual(input.visible.map(\.id), try input.store.clipboardIDs(history: true))
            XCTAssertEqual(board.count, 0)
        }
    }
}

extension InputCoordinatorTests {
    @MainActor func testQuickMenuKeepsOrderPastDeletedPagesAndConcurrentCopies() throws {
        try isolated { input, board in
            input.close()
            var records: [UUID] = []
            for index in 0..<50 {
                let item = LibraryItem(kind: .clipboard, text: "原记录 \(index)")
                records.append(try input.store.addClipboard(item).id)
            }
            let frozen = try input.store.clipboardIDs()
            try input.prepareMenu(cycle: nil)
            XCTAssertEqual(input.visible.map(\.id), Array(frozen.prefix(12)))
            XCTAssertTrue(input.more)
            try input.store.delete(ids: Array(frozen[12..<36]))
            try input.store.appendUsage(id: records[0], event: UsageEvent(action: .paste))
            _ = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "新复制"))
            input.selected = input.visible.last?.id
            input.step(1)
            XCTAssertEqual(input.active?.id, frozen[36])
            input.updateQuery("原记录")
            XCTAssertEqual(input.active?.id, frozen[36])
            XCTAssertTrue(input.hasPrevious)
            while input.hasPrevious { input.previousPage() }
            while input.more { input.nextPage() }
            XCTAssertEqual(input.visible.map(\.id), Array(frozen.prefix(12)) + Array(frozen.suffix(14)))
            XCTAssertEqual(board.count, 0)
        }
    }

    @MainActor func testMenuOrderSnapshotReleasesWALAndKeepsOriginalOrdering() async throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let store = try LibraryStore(root: root)
        for i in 0..<42 {
            let date = Date(timeIntervalSince1970: TimeInterval(50 + i / 3))
            let entry = LibraryItem(kind: .clipboard, text: "示例 \(i)", pinned: i % 4 == 0 ? date : nil)
            try store.appendClipboard(entry, event: UsageEvent(action: .copy, date: date))
        }
        let initial = try store.clipboardIDs()
        let menu = try ClipboardMenuOrder(store: store, pageSize: 12)
        XCTAssertEqual(menu.first, Array(initial.prefix(13)))
        try store.appendUsage(id: try XCTUnwrap(initial.last), event: UsageEvent(action: .paste))
        XCTAssertNotEqual(try store.clipboardIDs(), initial)
        // Leave the menu untouched. Its background task should release the
        // read snapshot even while the menu itself is still retained.
        try await Task.sleep(for: .milliseconds(550))
        let result = try store.locked {
            try store.db.rows("PRAGMA wal_checkpoint(PASSIVE)") { ($0.integer(1), $0.integer(2)) }
        }
        let info = try XCTUnwrap(result.first)
        XCTAssertGreaterThan(info.0, 0)
        XCTAssertEqual(info.0, info.1)
        XCTAssertEqual(try menu.all(), initial)
    }

    @MainActor func testMenuColdOpenLargeHistory() throws {
        try isolated { input, board in
            input.close()
            let store = input.store
            // Fill the same catalog tables in a single transaction so the
            // reading measurement does not include search indexing or fsync.
            try store.locked {
                try store.db.transaction {
                    let encoder = JSONEncoder()
                    for i in 0..<12_000 {
                        let item = LibraryItem(kind: .clipboard, text: "离屏测试 \(i)")
                        try store.db.run("INSERT INTO records(id,kind,created,body) VALUES(?, 'clipboard', ?, ?)",
                            [.text(item.id.uuidString), .real(Double(i)), .blob(try encoder.encode(item))])
                        try store.db.run("INSERT INTO ranking(item,used,pinned) VALUES(?,?,?)",
                            [.text(item.id.uuidString), .real(Double(i)), i % 722 == 0 ? .real(Double(i)) : .null])
                    }
                }
            }
            let start = ContinuousClock.now
            try input.prepareMenu(cycle: nil)
            print("paste-menu 12000 first page", start.duration(to: .now))
            XCTAssertEqual(input.active?.text, "离屏测试 11999")
            XCTAssertEqual(input.snapshot.count, 12)
            XCTAssertTrue(input.more)
            input.nextPage()
            XCTAssertEqual(input.snapshot.last?.text, "离屏测试 11976")
            XCTAssertEqual(board.count, 0)
        }
    }
}

extension InputCoordinatorTests {
    @MainActor func testDedicatedCopyHistoryWaitsForExactEventWithoutSelectingPinnedRow() throws {
        try isolated { input, board in
            let entry = LibraryItem(kind: .clipboard, text: "同一段话")
            let older = try input.store.addClipboard(entry)
            let pin = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "常用", pinned: Date()))
            let requested = UsageEvent(action: .copy, app: "目标应用", url: "https://example.org/active")
            input.prepareHistory(nil, copyEventID: requested.id)
            XCTAssertTrue(input.waitingForCopy)
            XCTAssertNil(input.active)
            XCTAssertTrue(try input.handle(key(kVK_Return), marked: false))
            XCTAssertEqual(input.visible.first?.id, pin.id)
            try input.store.appendClipboard(entry, event: requested)
            try input.store.appendClipboard(entry, event: UsageEvent(action: .copy, app: "随后复制"))
            input.reload()
            let item = try XCTUnwrap(input.active)
            XCTAssertFalse(input.waitingForCopy)
            XCTAssertEqual(item.id, older.id)
            XCTAssertEqual(input.plan(item).eventID, requested.id)
            XCTAssertEqual(input.event(item)?.app, "目标应用")
            XCTAssertEqual(input.event(item)?.url, requested.url)
            XCTAssertTrue(try input.store.isCurrentClipboardItem(id: older.id, version: older.version))
            XCTAssertFalse(try input.store.isCurrentClipboardItem(id: older.id, version: older.version + 1))
            let paste = UsageEvent(action: .paste)
            try input.store.appendUsage(id: older.id, event: paste)
            XCTAssertNil(try input.store.clipboardItemID(copyEventID: paste.id))
            try input.store.delete(id: older.id)
            XCTAssertNil(try input.store.clipboardItemID(copyEventID: requested.id))
            XCTAssertEqual(board.count, 0)
        }
    }

    @MainActor func testDelayedDedicatedCopyCannotOverrideExplicitChoice() throws {
        try isolated { input, _ in
            let pin = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "常用", pinned: Date()))
            let requested = UsageEvent(action: .copy, app: "编辑器")
            input.prepareHistory(nil, copyEventID: requested.id)
            input.step(1)
            XCTAssertEqual(input.selected, pin.id)
            try input.store.appendClipboard(LibraryItem(kind: .clipboard, text: "稍后到达"), event: requested)
            input.reload()
            XCTAssertEqual(input.selected, pin.id)
            XCTAssertFalse(input.waitingForCopy)
        }
    }
}

extension InputCoordinatorTests {
    @MainActor func testWorkspaceUnbindsDeletedAITemplateWithoutReleasingLiveDefaults() throws {
        _ = NSApplication.shared
        let name = "andthen.shortcuts." + UUID().uuidString
        let path = FileManager.default.temporaryDirectory.appendingPathComponent(name)
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer {
            defaults.removePersistentDomain(forName: name)
            try? FileManager.default.removeItem(at: path)
        }
        var released = [Shortcut]()
        let workspace = Workspace(
            store: try LibraryStore(root: path), prefs: Preferences(defaults), board: InMemoryBoard(),
            acquireShortcut: { shortcut, _ in { released.append(shortcut) } })
        let keys = workspace.keys
        defer { workspace.shutdown() }
        keys.start()
        let template = try XCTUnwrap(workspace.ai.templates.first)
        let action = GlobalAction.template(template.id)
        let binding = Shortcut(kVK_ANSI_L, optionKey | controlKey)
        let before = keys.bindings
        keys.assign(action, binding)
        XCTAssertEqual(keys.bindings[action], binding)
        var settings = workspace.ai.settings
        settings.templates.removeAll { $0.id == template.id }
        try workspace.ai.saveSettings(settings)
        XCTAssertEqual(keys.bindings, before)
        XCTAssertEqual(released, [binding])
        keys.stop()
        keys.start()
        XCTAssertEqual(keys.bindings, before)
    }
}
