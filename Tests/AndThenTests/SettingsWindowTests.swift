import AppKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor final class SettingsWindowTests: XCTestCase {
    private func workspace(_ run: (Workspace) async throws -> Void) async throws {
        _ = NSApplication.shared
        let suite = "AndThenWindow-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(suite)
        let board = NSPasteboard.withUniqueName()
        defer {
            board.releaseGlobally()
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: root)
        }
        let workspace = Workspace(store: try LibraryStore(root: root), prefs: Preferences(defaults),
                                  board: SystemPasteboard(board), trial: true, acquireShortcut: { _, _ in {} })
        workspace.keys.start()
        defer {
            workspace.settingsHost.close()
            workspace.shutdown()
        }
        try await run(workspace)
    }

    private func settle(_ window: NSWindow, _ tab: SettingsTab, _ name: String, jumped: Bool = false) async throws {
        let content = try XCTUnwrap(window.contentView)
        for _ in 0..<10 {
            content.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(12))
        }
        XCTAssertEqual(window.title, tab.rawValue)
        XCTAssertEqual(window.toolbar?.selectedItemIdentifier?.rawValue, tab.rawValue)
        XCTAssertFalse(window.isVisible)
        let bounds = try XCTUnwrap(window.screen).visibleFrame
        let chrome = window.frame.height - window.contentLayoutRect.height
        XCTAssertEqual(content.bounds.height, min(tab.height, bounds.height - chrome), accuracy: 1)
        var didScroll = false
        func inspect(_ v: NSView) {
            if let scroll = v as? NSScrollView, let doc = scroll.documentView {
                XCTAssertLessThanOrEqual(doc.frame.width, scroll.contentSize.width + 1)
                if scroll.documentVisibleRect.minY > 1 { didScroll = true }
            }
            v.subviews.forEach(inspect)
        }
        inspect(content)
        XCTAssertEqual(didScroll, jumped)
        try saveSnapshot(content, name: "settings-" + name)
    }

    func testLiveSettingsPanelsAndJumpToEditKeys() async throws {
        try await workspace { w in
            w.openSettings(present: false)
            let window = try XCTUnwrap(w.settingsHost.window)
            XCTAssertEqual(window.title, SettingsTab.general.rawValue)
            XCTAssertEqual(window.toolbar?.selectedItemIdentifier?.rawValue, SettingsTab.general.rawValue)
            try await settle(window, .general, "live-general")
            let toolbar = try XCTUnwrap(window.toolbar)
            let shortcuts = try XCTUnwrap(toolbar.items.first { $0.itemIdentifier.rawValue == "快捷键" })
            let action = try XCTUnwrap(shortcuts.action)
            XCTAssertTrue(NSApp.sendAction(action, to: try XCTUnwrap(shortcuts.target), from: shortcuts))
            XCTAssertEqual(w.settings.tab, .shortcuts)
            try await settle(window, .shortcuts, "live-shortcuts")
            w.openSettings(.capture, present: false)
            try await settle(window, .capture, "live-capture")
            w.settings.editKeys()
            try await settle(window, .shortcuts, "live-jump", jumped: true)
            XCTAssertFalse(w.settings.showEditKeys)
            w.settings.tab = .advanced
            try await settle(window, .advanced, "live-advanced")
            XCTAssertTrue(window.toolbar === toolbar)
        }
    }

    func testClosingAndReopeningRestoresTabBeforeFirstDisplay() async throws {
        try await workspace { w in
            w.openSettings(.shortcuts, present: false)
            let first = try XCTUnwrap(w.settingsHost.window)
            w.settingsHost.close()
            XCTAssertNil(w.settingsHost.window)
            w.openSettings(present: false)
            let second = try XCTUnwrap(w.settingsHost.window)
            XCTAssertFalse(first === second)
            XCTAssertEqual(second.title, SettingsTab.shortcuts.rawValue)
            XCTAssertEqual(second.toolbar?.selectedItemIdentifier?.rawValue, SettingsTab.shortcuts.rawValue)
            w.openSettings(.general, present: false)
            XCTAssertTrue(second === w.settingsHost.window)
            XCTAssertEqual(first.title, SettingsTab.shortcuts.rawValue)
            XCTAssertEqual(second.title, SettingsTab.general.rawValue)
            XCTAssertFalse(first.isVisible || second.isVisible)
        }
    }
}

extension SettingsWindowTests {
    func testToolPreviewMatchesToolbarAfterOverflowReorderAndRelaunch() async throws {
        try await workspace { w in
            let prefs = w.capture.preferences
            let defaults = w.prefs.defaults
            let original = CapturePreferences.defaultTools
            XCTAssertEqual(prefs.toolbarTools(compact: false), original)
            prefs.setIncluded(.mask, true)
            prefs.setIncluded(.mask, true)
            XCTAssertEqual(prefs.toolbarTools(compact: false), [.select, .rectangle, .oval, .arrow, .pen, .mask])
            XCTAssertEqual(prefs.tools.last, .text)
            prefs.move(.text, to: 0)
            prefs.move(.select, to: -1)
            prefs.move(.select, to: prefs.tools.count)
            XCTAssertEqual(prefs.toolbarTools(compact: true), [.text])
            XCTAssertEqual(prefs.toolbarTools(compact: false, useCaptureLayout: false), original)
            prefs.setIncluded(.select, false)
            let reopened = CapturePreferences(defaults: defaults)
            XCTAssertEqual(reopened.toolbarTools(compact: false), [.text, .rectangle, .oval, .arrow, .pen, .mask])
            for tool in CaptureTool.allCases { reopened.setIncluded(tool, false) }
            XCTAssertTrue(CapturePreferences(defaults: defaults).toolbarTools(compact: false).isEmpty)
            XCTAssertEqual(reopened.action(key: "T"), .tool(.text))
            defaults.set(["选择", "未知", "选择", "矩形", "矩形"], forKey: "capture.tools")
            XCTAssertEqual(CapturePreferences(defaults: defaults).tools, [.select, .rectangle])
        }
    }

    func testDragPreviewCrossesVisibleBoundaryAndCommitsOneChange() async throws {
        try await workspace { w in
            let prefs = w.capture.preferences
            prefs.tools = CaptureTool.allCases
            let before = prefs.tools
            let original = w.prefs.defaults.stringArray(forKey: "capture.tools")
            var changes = 0
            let watch = prefs.$tools.dropFirst().sink { _ in changes += 1 }
            defer { watch.cancel() }
            for dx in -500...500 {
                let drag = try XCTUnwrap(CaptureToolDrag(tool: .text, tools: before, translation: CGFloat(dx)))
                XCTAssertTrue(before.indices.contains(drag.target))
                let shifted = before.indices.map { CGFloat($0) + drag.offset(at: $0) / CaptureToolDrag.slot }
                XCTAssertEqual(Set(shifted).count, before.count)
            }
            XCTAssertEqual(changes, 0)
            XCTAssertEqual(w.prefs.defaults.stringArray(forKey: "capture.tools"), original)
            XCTAssertNil(CaptureToolDrag(tool: .oval, tools: [], translation: 10))
            XCTAssertNil(CaptureToolDrag(tool: .oval, tools: before, translation: .nan))
            let left = try XCTUnwrap(CaptureToolDrag(tool: .text, tools: before, translation: -999))
            XCTAssertEqual(left.target, 0)
            XCTAssertEqual(left.offset(at: 5), CaptureToolDrag.slot)
            XCTAssertEqual(left.offset(at: 7), 0)
            prefs.move(.text, to: left.target)
            XCTAssertEqual(changes, 1)
            XCTAssertEqual(prefs.toolbarTools(compact: true), [.text])
            XCTAssertEqual(CapturePreferences(defaults: w.prefs.defaults).tools, [.text] + before.filter { $0 != .text })
            let right = try XCTUnwrap(CaptureToolDrag(tool: .text, tools: prefs.tools, translation: 999))
            XCTAssertEqual(right.target, before.count - 1)
            XCTAssertEqual(right.offset(at: 5), -CaptureToolDrag.slot)
        }
    }

    func testAllAndNoToolsAtNarrowWidth() async throws {
        try await workspace { w in
            let prefs = w.capture.preferences
            for enabled in [true, false] {
                prefs.tools = enabled ? CaptureTool.allCases : []
                let form = Form {
                    Section("截图") { CaptureSettingsView(prefs: prefs, onShortcuts: {}) }
                }.formStyle(.grouped)
                try await checkSettingsLayout(form, enabled ? "capture-all" : "capture-empty",
                                              width: 550, height: 400, dark: enabled)
                XCTAssertEqual(prefs.tools, enabled ? CaptureTool.allCases : [])
            }
        }
    }
}
