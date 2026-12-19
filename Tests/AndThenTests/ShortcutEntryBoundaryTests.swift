import AppKit
import Carbon.HIToolbox
import XCTest
@testable import AndThen

@MainActor
final class ShortcutEntryBoundaryTests: XCTestCase {
    private let key = "AndThen.shortcuts.v1"

    private final class Stub {
        var active = Set<Shortcut>()
        var unavailable = Set<Shortcut>()
        func register(_ shortcut: Shortcut, _: UInt32) -> (() -> Void)? {
            guard !unavailable.contains(shortcut), active.insert(shortcut).inserted else { return nil }
            return { [self] in XCTAssertNotNil(active.remove(shortcut)) }
        }
    }

    private func isolated(_ body: (UserDefaults, ShortcutRegistry, Stub) throws -> Void) throws {
        let suite = "ShortcutEntry-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let system = Stub()
        let registry = ShortcutRegistry(defaults: defaults, acquire: system.register)
        defer { registry.stop(); XCTAssertTrue(system.active.isEmpty) }
        try body(defaults, registry, system)
    }

    func testUnavailableSavedCombinationCannotBeBorrowedThenSilentlyReclaimedAtRestart() throws {
        try isolated { _, registry, system in
            let capture = GlobalAction.capture.rawValue
            let cycle = GlobalAction.cycle.rawValue
            let blocked = Shortcut(kVK_ANSI_R, optionKey | controlKey)
            registry.start()
            registry.assign(capture, blocked)
            registry.assign(cycle, GlobalAction.defaultCycle)
            registry.stop()
            system.unavailable.insert(blocked)
            registry.start()
            XCTAssertNotNil(registry.issues[capture])
            XCTAssertTrue(registry.buttonTitle(capture).contains(blocked.description))
            XCTAssertTrue(registry.buttonTitle(capture).contains("未启用"))
            system.unavailable.remove(blocked)
            registry.assign(cycle, blocked)
            XCTAssertNotNil(registry.issues[cycle])
            XCTAssertEqual(registry.bindings[cycle], GlobalAction.defaultCycle)
            XCTAssertEqual(registry.cyclePreference, GlobalAction.defaultCycle)
            registry.stop()
            registry.start()
            XCTAssertEqual(registry.bindings[capture], blocked)
            XCTAssertEqual(registry.bindings[cycle], GlobalAction.defaultCycle)
            registry.assign(capture, nil)
            XCTAssertEqual(registry.buttonTitle(capture), "未设置")
            registry.assign(cycle, blocked)
            XCTAssertEqual(registry.bindings[cycle], blocked)
            XCTAssertNil(registry.issues[cycle])
        }
    }

    func testMalformedKeyIsIsolatedWithoutReEnablingClearedDefaultsOrUnknownActions() throws {
        try isolated { defaults, registry, system in
            let record = GlobalAction.record.rawValue
            let cycle = GlobalAction.cycle.rawValue
            let valid = Shortcut(kVK_ANSI_R, optionKey | controlKey)
            let invalid = Shortcut(kVK_ANSI_K, optionKey)
            let config: [String: Any] = [
                record: ["code": valid.code, "modifiers": valid.modifiers],
                cycle: ["code": "bad", "modifiers": optionKey],
                "过期操作": ["code": invalid.code, "modifiers": invalid.modifiers]
            ]
            defaults.set(try JSONSerialization.data(withJSONObject: config), forKey: key)
            registry.start()
            XCTAssertEqual(system.active, [valid])
            XCTAssertEqual(registry.bindings, [record: valid])
            XCTAssertNotNil(registry.issues[cycle])
            registry.assign(cycle, nil)
            let data = try XCTUnwrap(defaults.data(forKey: key))
            let rows = try JSONDecoder().decode([String: Shortcut].self, from: data)
            XCTAssertEqual(rows["过期操作"], invalid, "Editing a known shortcut must preserve unknown keys.")
            registry.stop()
            registry.start()
            XCTAssertEqual(registry.bindings, [record: valid])
            XCTAssertNil(registry.issues[cycle])
        }
    }

    func testBrokenRootDoesNotReclaimDefaultKeysWithoutExplicitReset() throws {
        try isolated { defaults, registry, system in
            let malformed = Data("{".utf8)
            defaults.set(malformed, forKey: key)
            registry.start()
            XCTAssertTrue(system.active.isEmpty)
            XCTAssertNotNil(registry.issues["全局"])
            XCTAssertEqual(defaults.data(forKey: key), malformed)
            registry.reset()
            XCTAssertEqual(registry.bindings, GlobalAction.defaults)
            XCTAssertTrue(registry.issues.isEmpty)
        }
    }

    private func recorder() -> (NSPanel, ShortcutPicker.Recorder) {
        _ = NSApplication.shared
        let panel = NSPanel(contentRect: CGRect(x: 0, y: 0, width: 200, height: 60),
                            styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: true)
        let button = ShortcutPicker.Recorder()
        panel.contentView = button
        return (panel, button)
    }

    func testRecorderRejectsHeldDeleteAndCancelsOnFocusLoss() throws {
        let (panel, button) = recorder()
        defer { panel.contentView = nil; XCTAssertFalse(panel.isVisible) }
        var changes: [Shortcut?] = []
        button.handle = { changes.append($0) }
        button.display = "⌥V"
        button.begin()
        XCTAssertTrue(button.recording)
        let repeated = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero, modifierFlags: [],
            timestamp: 1, windowNumber: 0, context: nil, characters: "\u{7f}", charactersIgnoringModifiers: "\u{7f}",
            isARepeat: true, keyCode: UInt16(kVK_Delete)))
        button.keyDown(with: repeated)
        XCTAssertTrue(changes.isEmpty)
        XCTAssertTrue(button.recording)
        NotificationCenter.default.post(name: NSWindow.didResignKeyNotification, object: panel)
        XCTAssertFalse(button.recording)
        button.finish(Shortcut(kVK_ANSI_K, optionKey))
        XCTAssertTrue(changes.isEmpty)
        XCTAssertEqual(button.title, "⌥V")
        button.begin()
        panel.contentView = nil
        XCTAssertFalse(button.recording)
    }

    func testRecorderCancelsKeyboardNavigationAndOnlyClearsOnExplicitDelete() throws {
        let (panel, button) = recorder()
        defer { panel.contentView = nil; XCTAssertFalse(panel.isVisible) }
        let cycle = GlobalAction.cycle.rawValue
        try isolated { _, registry, _ in
            registry.start()
            registry.assign(cycle, GlobalAction.defaultCycle)
            button.handle = { registry.assign(cycle, $0) }
            @MainActor func enter(_ code: Int, _ flags: NSEvent.ModifierFlags = []) throws {
                button.begin()
                let event = try XCTUnwrap(NSEvent.keyEvent(with: .keyDown, location: .zero,
                    modifierFlags: flags, timestamp: 1, windowNumber: 0, context: nil, characters: "",
                    charactersIgnoringModifiers: "", isARepeat: false, keyCode: UInt16(code)))
                XCTAssertTrue(button.performKeyEquivalent(with: event))
                XCTAssertFalse(button.recording)
            }
            try enter(kVK_Tab)
            try enter(kVK_Tab, .shift)
            try enter(kVK_Escape)
            XCTAssertNil(registry.issues[cycle])
            XCTAssertEqual(registry.bindings[cycle], GlobalAction.defaultCycle)
            try enter(kVK_ANSI_V, .command)
            XCTAssertNotNil(registry.issues[cycle])
            XCTAssertEqual(registry.bindings[cycle], GlobalAction.defaultCycle)
            try enter(kVK_ANSI_V, [.command, .option])
            XCTAssertNotNil(registry.issues[cycle])
            XCTAssertEqual(registry.bindings[cycle], GlobalAction.defaultCycle)
            try enter(kVK_ANSI_P, [.control, .option])
            XCTAssertNil(registry.issues[cycle])
            XCTAssertEqual(registry.bindings[cycle], Shortcut(kVK_ANSI_P, controlKey | optionKey))
            try enter(kVK_Delete)
            registry.stop()
            registry.start()
            XCTAssertEqual(registry.bindings, GlobalAction.defaults)
            XCTAssertNil(registry.cyclePreference)
        }
    }
}
