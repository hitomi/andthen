import AppKit
import Carbon.HIToolbox
import SwiftUI
import XCTest

@testable import AndThen

final class SettingsTests: XCTestCase {
    @MainActor
    private func isolated(_ test: (UserDefaults) throws -> Void) throws {
        let suite = "andthen.settings.tests." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        try test(defaults)
    }

    @MainActor
    func testSixPanelsRememberUserChoiceAndPrioritizeDeepLinks() throws {
        try isolated { defaults in
            let route = SettingsRoute(defaults: defaults)
            XCTAssertEqual(route.tab, .general)
            XCTAssertEqual(SettingsTab.allCases.map(\.rawValue), ["通用", "快捷键", "截取", "AI 服务", "隐私", "高级"])
            for tab in SettingsTab.allCases {
                route.tab = tab
                XCTAssertEqual(SettingsRoute(defaults: defaults).tab, tab)
            }
            route.editKeys()
            XCTAssertEqual(route.tab, .shortcuts)
            XCTAssertTrue(route.showEditKeys)
            route.tab = .ai
            XCTAssertFalse(route.showEditKeys)
            XCTAssertEqual(SettingsRoute(defaults: defaults).tab, .ai)
        }
    }

    @MainActor
    func testFirstConsentDeclineAcceptPauseAndResume() throws {
        try isolated { defaults in
            let prefs = Preferences(defaults)
            XCTAssertFalse(prefs.record)
            SettingsNotifications.requestRecording(prefs) { false }
            XCTAssertFalse(Preferences(defaults).record)
            SettingsNotifications.requestRecording(prefs) { true }
            XCTAssertTrue(Preferences(defaults).record)
            prefs.record = false
            let resumed = Preferences(defaults)
            XCTAssertFalse(resumed.record)
            SettingsNotifications.requestRecording(resumed) {
                XCTFail("恢复记录不应再次请求首次确认")
                return false
            }
            XCTAssertTrue(resumed.record)
        }
    }

    @MainActor
    func testIndependentExclusionListsPersistAndRespectPause() throws {
        try isolated { defaults in
            let prefs = Preferences(defaults)
            prefs.ignoredCopies.insert("org.example.chat")
            prefs.ignoredSelections.insert("org.example.editor")
            prefs.bubble = true
            prefs.record = true
            let resumed = Preferences(defaults)
            XCTAssertTrue(resumed.bubble)
            XCTAssertFalse(resumed.allowed("org.example.chat"))
            XCTAssertTrue(resumed.allowed("org.example.editor"))
            XCTAssertEqual(resumed.ignoredSelections, ["org.example.editor"])
            resumed.record = false
            XCTAssertFalse(resumed.allowed("org.example.editor"))
            XCTAssertTrue(resumed.bubble)
        }
    }

    @MainActor func testSelectionListsMigrateIndependentlyAndRememberTheActiveMode() throws {
        try isolated { defaults in
            let editor = "org.example.editor", browser = "org.example.browser"
            defaults.set([editor], forKey: "ignoredSelections")
            let prefs = Preferences(defaults)
            prefs.bubble = true
            prefs.record = true
            XCTAssertEqual(prefs.selectionAppMode, .blocklist)
            XCTAssertFalse(prefs.allowsSelection(in: editor))
            XCTAssertTrue(prefs.allowsSelection(in: browser))
            prefs.selectionAppMode = .allowlist
            XCTAssertFalse(prefs.allowsSelection(in: browser))
            XCTAssertFalse(prefs.allowsSelection(in: nil))
            XCTAssertFalse(prefs.allowsSelection(in: ""))
            prefs.allowedSelections = [editor, browser]
            XCTAssertTrue(prefs.allowsSelection(in: editor))
            prefs.disableSelection(in: browser)
            XCTAssertFalse(prefs.allowsSelection(in: browser))
            XCTAssertTrue(prefs.allowed(browser))

            let resumed = Preferences(defaults)
            XCTAssertEqual(resumed.selectionAppMode, .allowlist)
            XCTAssertEqual(resumed.allowedSelections, [editor])
            XCTAssertEqual(resumed.ignoredSelections, [editor])
            resumed.bubble = false
            XCTAssertFalse(resumed.allowsSelection(in: editor))
            resumed.bubble = true
            resumed.selectionAppMode = .blocklist
            XCTAssertTrue(resumed.allowsSelection(in: browser))
            resumed.disableSelection(in: browser)
            XCTAssertEqual(resumed.ignoredSelections, [editor, browser])
            XCTAssertEqual(resumed.allowedSelections, [editor])
        }
    }

    @MainActor
    func testOCRChangesTakeEffectAfterRestartOnly() throws {
        try isolated { defaults in
            let prefs = Preferences(defaults)
            let initial = prefs.activeFastOCR
            prefs.pendingFastOCR = !initial
            XCTAssertEqual(prefs.activeFastOCR, initial)
            let resumed = Preferences(defaults)
            XCTAssertEqual(resumed.pendingFastOCR, !initial)
            XCTAssertEqual(
                resumed.activeFastOCR, SettingsRoute.ocrAvailable(fast: !initial) ? !initial : initial)
            resumed.pendingFastOCR = initial
            XCTAssertEqual(Preferences(defaults).pendingFastOCR, initial)
        }
    }

    func testGlobalShortcutDefaultsAndReservedEditingKeys() {
        XCTAssertEqual(
            GlobalAction.defaults.mapValues(\.description), ["截图": "⌥⇧A", "专用复制": "⌥⌘C", "快速粘贴": "⌥⌘V"])
        XCTAssertTrue(GlobalAction.defaults.values.allSatisfy(\.valid))
        XCTAssertNil(GlobalAction.defaults[GlobalAction.cycle.rawValue])
        XCTAssertTrue(GlobalAction.defaultCycle.valid)
        for code in [kVK_ANSI_C, kVK_ANSI_V, kVK_ANSI_X, kVK_ANSI_A, kVK_ANSI_Z] {
            XCTAssertFalse(Shortcut(code, cmdKey).valid)
        }
        XCTAssertNotEqual(GlobalAction.template(UUID()), GlobalAction.template(UUID()))
    }
}

extension SettingsTests {
    @MainActor func testCapturePreferencesEditAndPresetPersistence() throws {
        try isolated { defaults in
            let capture = CapturePreferences(defaults: defaults)
            XCTAssertTrue(capture.includePins)
            capture.includePins = false
            capture.tools = [.mask, .text, .select]
            XCTAssertNil(capture.bind("取色", to: "P"))
            capture.presets["海岸"] = CaptureBeauty(gradient: true, padding: 24, ratio: 1)
            let reopened = CapturePreferences(defaults: defaults)
            XCTAssertEqual(reopened.tools, [.mask, .text, .select])
            XCTAssertFalse(reopened.includePins)
            XCTAssertEqual(reopened.action(key: "P"), "取色")
            XCTAssertEqual(reopened.presets["海岸"]?.padding, 24)
            reopened.presets.removeValue(forKey: "海岸")
            XCTAssertNil(CapturePreferences(defaults: defaults).presets["海岸"])
        }
    }
}

extension SettingsTests {
    @MainActor func testOffscreenNativeToolbarFollowsSixTabs() async throws {
        _ = NSApplication.shared
        let suite = "andthen.settings.tests." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let route = SettingsRoute(defaults: defaults)
        let host = WindowHost()
        host.show(
            Color.clear, title: "设置", size: CGSize(width: 630, height: 540),
            min: CGSize(width: 550, height: 400), present: false)
        let window = try XCTUnwrap(host.window)
        defer {
            window.contentViewController = nil
            window.close()
        }
        route.attach(to: window)
        let view = try XCTUnwrap(window.contentView)
        for tab in SettingsTab.allCases {
            route.tab = tab
            for _ in 0..<50 where window.title != tab.rawValue {
                view.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(10))
            }
            let toolbar = try XCTUnwrap(window.toolbar)
            XCTAssertFalse(window.isVisible)
            XCTAssertEqual(toolbar.items.map(\.label), SettingsTab.allCases.map(\.rawValue))
            XCTAssertEqual(toolbar.selectedItemIdentifier?.rawValue, tab.rawValue)
            XCTAssertEqual(window.title, tab.rawValue)
            XCTAssertTrue(window.styleMask.contains(.closable))
            XCTAssertFalse(window.styleMask.contains(.resizable))
            XCTAssertFalse(window.styleMask.contains(.miniaturizable))
            XCTAssertFalse(toolbar.allowsUserCustomization)
            XCTAssertEqual(toolbar.displayMode, .iconAndLabel)
        }
    }
}

@MainActor
func checkSettingsLayout<V: View>(
    _ view: V, _ name: String, width: CGFloat, height: CGFloat, dark: Bool = false,
    guide: Bool = false, verifyScroll: Bool = false
) async throws {
    _ = NSApplication.shared
    let size = CGSize(width: width, height: height)
    let host = WindowHost()
    host.show(
        view.background(Color(nsColor: .windowBackgroundColor)), title: "设置", size: size, present: false)
    let window = try XCTUnwrap(host.window)
    defer {
        window.contentViewController = nil
        window.close()
    }
    window.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
    if !guide {
        // SettingsToolbar gives preference pages a content rect below its title bar.
        window.styleMask.remove(.fullSizeContentView)
        window.setContentSize(size)
    }
    let content = try XCTUnwrap(window.contentView)
    content.layoutSubtreeIfNeeded()
    try await Task.sleep(for: .milliseconds(60))
    content.layoutSubtreeIfNeeded()
    XCTAssertFalse(window.isVisible)
    XCTAssertEqual(content.bounds.width, width, accuracy: 1)
    XCTAssertEqual(content.bounds.height, height, accuracy: 1)
    var didScroll = false
    func checkScrollWidth(_ node: NSView) {
        if let scroll = node as? NSScrollView, let document = scroll.documentView {
            XCTAssertLessThanOrEqual(document.frame.width, scroll.contentSize.width + 1, name)
            if scroll.documentVisibleRect.minY > 1 { didScroll = true }
        }
        node.subviews.forEach(checkScrollWidth)
    }
    checkScrollWidth(content)
    if verifyScroll { XCTAssertTrue(didScroll, name) }
    if let directory = ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"] {
        let rep = try XCTUnwrap(content.bitmapImageRepForCachingDisplay(in: content.bounds))
        content.cacheDisplay(in: content.bounds, to: rep)
        let image = try XCTUnwrap(rep.representation(using: .png, properties: [:]))
        try image.write(to: URL(fileURLWithPath: directory).appendingPathComponent("settings-" + name + ".png"))
    }
}

extension SettingsTests {
    @MainActor func testGeneralPageAtStandardAndShortHeights() async throws {
        let suite = "andthen.settings.tests." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let prefs = Preferences(defaults)
        let view = GeneralSettings(
            prefs: prefs, enableHistory: { XCTFail() }, checkAccess: { XCTFail() },
            manageTemplates: { XCTFail() }, manageScripts: { XCTFail() }
        ).defaultAppStorage(defaults)
        try await checkSettingsLayout(view, "general", width: 630, height: SettingsTab.general.height)
        prefs.record = true
        prefs.bubble = true
        prefs.selectionAppMode = .allowlist
        try await checkSettingsLayout(view, "general-allowlist", width: 630, height: SettingsTab.general.height)
        prefs.allowedSelections = ["com.apple.Safari", "com.apple.TextEdit"]
        try await checkSettingsLayout(view, "general-dark", width: 550, height: 400, dark: true)
    }
}
