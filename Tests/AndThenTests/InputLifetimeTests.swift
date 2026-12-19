import AppKit
import Carbon.HIToolbox
import XCTest

@testable import AndThen

@MainActor private final class LifetimeBoard: PasteboardAccess {
    let count = 0
    let denied = false
    var sourceMarker: String? { nil }
    func read() throws -> PasteContent { XCTFail("不应读取剪贴板"); throw InputFailure.clipboard }
    func write(_ value: PasteContent) throws { XCTFail("不应写入剪贴板") }
}

final class InputLifetimeTests: XCTestCase {
    @MainActor private func isolated(_ check: (InputCoordinator) throws -> Void) throws {
        _ = NSApplication.shared
        let name = "AndThen.InputLifetime." + UUID().uuidString
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(name)
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        defer {
            defaults.removePersistentDomain(forName: name)
            try? FileManager.default.removeItem(at: root)
        }
        let engine = ClipboardEngine(store: try LibraryStore(root: root), board: LifetimeBoard())
        let input = InputCoordinator(engine: engine, prefs: Preferences(defaults),
                                     keys: ShortcutRegistry(defaults: defaults), notice: MessageBar())
        input.prefs.bubble = true
        defer { input.close() }
        try check(input)
    }

    private func key(_ key: Int, _ flags: NSEvent.ModifierFlags = [], up: Bool = false,
                     repeated: Bool = false) throws -> NSEvent {
        try XCTUnwrap(NSEvent.keyEvent(with: up ? .keyUp : .keyDown, location: .zero,
            modifierFlags: flags, timestamp: 0, windowNumber: 0, context: nil, characters: "",
            charactersIgnoringModifiers: "", isARepeat: repeated, keyCode: UInt16(key)))
    }

    private func click(_ type: NSEvent.EventType) throws -> NSEvent {
        try XCTUnwrap(NSEvent.mouseEvent(with: type, location: .zero, modifierFlags: [],
            timestamp: 0, windowNumber: 0, context: nil, eventNumber: 1, clickCount: 1, pressure: 1))
    }

    @MainActor func testDelayedFieldCommitCannotReviveCancelledSearchOrChangeAnotherPanel() async throws {
        try isolated { input in
            _ = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "上海"))
            let row = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "杭州"))
            try input.prepareMenu(cycle: nil)
            input.focusSearch()
            let first = input.searchBinding(for: .quick)
            first.wrappedValue = " 上海 "
            XCTAssertFalse(try input.handle(key(kVK_Return), marked: true))
            XCTAssertEqual(input.query, " 上海 ")
            XCTAssertTrue(try input.handle(key(kVK_Escape), marked: false))
            first.wrappedValue = "滞后"
            XCTAssertEqual(input.query, "")
            input.focusSearch()
            let second = input.searchBinding(for: .quick)
            second.wrappedValue = " 杭州 "
            first.wrappedValue = "上海"
            XCTAssertEqual(input.selected, row.id)
            input.prepareHistory(input.selected)
            second.wrappedValue = ""
            XCTAssertEqual(input.query, " 杭州 ")
            let oldHistory = input.searchBinding(for: .history)
            input.close()
            input.prepareHistory(row.id)
            oldHistory.wrappedValue = "上海"
            XCTAssertEqual(input.query, "")
            XCTAssertEqual(input.selected, row.id)
        }
    }

    @MainActor func testDelayedPanelKeyCannotCloseReplacementBubbleOrStartAnInvisibleSearch() async throws {
        try isolated { input in
            try input.prepareMenu(cycle: nil)
            input.close()
            XCTAssertFalse(try input.handle(key(kVK_ANSI_F, .command), marked: false))
            XCTAssertFalse(input.searching)
            input.mode = .selection
            let source = ContentSource(value: PasteContent(text: "新选文"), origin: "划词", anchor: .zero)
            input.current = source
            XCTAssertFalse(try input.handle(key(kVK_Escape), marked: false))
            XCTAssertEqual(input.current?.id, source.id)
        }
    }

    @MainActor func testHeldMenuCommandsDoNotReopenSearchDismissTwoLevelsOrForwardPaste() async throws {
        try isolated { input in
            try input.prepareMenu(cycle: nil)
            XCTAssertTrue(try input.handle(key(kVK_ANSI_F, .command), marked: false))
            let focus = input.searchFocus
            XCTAssertTrue(try input.handle(key(kVK_ANSI_F, .command, repeated: true), marked: false))
            XCTAssertEqual(input.searchFocus, focus)
            XCTAssertFalse(try input.handle(key(kVK_Escape), marked: true))
            XCTAssertTrue(input.searching)
            XCTAssertTrue(try input.handle(key(kVK_Escape), marked: false))
            XCTAssertFalse(input.searching)
            XCTAssertTrue(try input.handle(key(kVK_Escape, repeated: true), marked: false))
            XCTAssertEqual(input.mode, .quick)
            XCTAssertTrue(try input.handle(key(kVK_ANSI_V, .command, repeated: true), marked: false))
            XCTAssertEqual(input.mode, .quick)
            XCTAssertTrue(try input.handle(key(kVK_Escape), marked: false))
            XCTAssertEqual(input.mode, .none)
        }
    }

    @MainActor func testMouseUpAfterCancelOrOutsideMenuClickCannotTriggerSelection() async throws {
        try isolated { input in
            var calls = 0
            @MainActor func send(_ e: NSEvent) { input.observe(e) { calls += 1 } }
            try input.prepareMenu(cycle: nil)
            send(try click(.leftMouseDown))
            XCTAssertEqual(input.mode, .none)
            send(try click(.leftMouseUp))
            send(try click(.leftMouseDown))
            send(try key(kVK_Escape))
            send(try click(.leftMouseUp))
            XCTAssertEqual(calls, 0)
            send(try click(.leftMouseDown))
            send(try click(.leftMouseUp))
            send(try click(.leftMouseUp))
            XCTAssertEqual(calls, 1)
        }
    }

    @MainActor func testRearrangingDisplaysCancelsPendingGestureButKeepsHistorySearch() async throws {
        try isolated { input in
            input.observe(try click(.leftMouseDown)) { XCTFail() }
            input.screenLayoutChanged()
            input.observe(try click(.leftMouseUp)) { XCTFail("旧桌面的按下位置不能定位新桌面的选文") }
            let row = try input.store.addClipboard(LibraryItem(kind: .clipboard, text: "临时参考"))
            input.prepareHistory(row.id)
            input.updateQuery("参考")
            input.screenLayoutChanged()
            XCTAssertEqual(input.mode, .history)
            XCTAssertEqual(input.query, "参考")
            XCTAssertEqual(input.selected, row.id)
        }
    }

    @MainActor func testRepositionedBubbleIgnoresItsOldButtonsAndClosesIfTargetIsGone() async throws {
        try isolated { input in
            for mode in [InputCoordinator.Mode.selection, .special] {
                let old = ContentSource(value: PasteContent(text: "海岸"), origin: "划词", anchor: .zero)
                var moved = old
                moved.anchor = CGRect(x: -124, y: -216, width: 48, height: 16)
                input.current = moved
                input.mode = mode
                input.dispatch(.chooseAI, old)
                input.dismissBubble(old, exclude: true)
                XCTAssertEqual(input.mode, mode)
                XCTAssertEqual(input.current?.anchor, moved.anchor)
                input.screenLayoutChanged()
                XCTAssertEqual(input.mode, .none)
                XCTAssertNil(input.current)
            }
        }
    }

    @MainActor func testKeyboardAutoRepeatWaitsForOneReleaseAndCannotResumeAfterCancellation() async throws {
        try isolated { input in
            var calls = 0
            @MainActor func send(_ e: NSEvent) { input.observe(e) { calls += 1 } }
            send(try key(kVK_RightArrow, .shift))
            send(try key(kVK_RightArrow, .shift, repeated: true))
            XCTAssertEqual(calls, 0)
            send(try key(kVK_RightArrow, up: true))
            send(try key(kVK_RightArrow, up: true))
            XCTAssertEqual(calls, 1)
            send(try key(kVK_LeftArrow, .shift))
            input.close()
            send(try key(kVK_LeftArrow, .shift, repeated: true))
            send(try key(kVK_LeftArrow, up: true))
            XCTAssertEqual(calls, 1)
        }
    }
}
