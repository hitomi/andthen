import AppKit
import Carbon.HIToolbox
import SwiftUI

struct Shortcut: Codable, Hashable, CustomStringConvertible {
    var code: UInt32
    var modifiers: UInt32

    init(_ code: Int, _ modifiers: Int) {
        self.code = UInt32(code)
        self.modifiers = UInt32(modifiers)
    }
    init(event: NSEvent) {
        code = UInt32(event.keyCode)
        modifiers = Self.mask(event.modifierFlags)
    }
    static func mask(_ flags: NSEvent.ModifierFlags) -> UInt32 {
        UInt32(
            (flags.contains(.command) ? cmdKey : 0) | (flags.contains(.shift) ? shiftKey : 0)
                | (flags.contains(.option) ? optionKey : 0) | (flags.contains(.control) ? controlKey : 0))
    }
    var name: String {
        let names: [UInt32: String] = [
            0: "A", 1: "S", 2: "D", 3: "F", 4: "H", 5: "G", 6: "Z", 7: "X", 8: "C", 9: "V", 11: "B", 12: "Q",
            13: "W", 14: "E", 15: "R", 16: "Y", 17: "T", 18: "1", 19: "2", 20: "3", 21: "4", 22: "6", 23: "5",
            24: "=", 25: "9", 26: "7", 27: "-", 28: "8", 29: "0", 30: "]", 31: "O", 32: "U", 33: "[", 34: "I",
            35: "P", 37: "L", 38: "J", 39: "'", 40: "K", 41: ";", 42: "\\", 43: ",", 44: "/", 45: "N",
            46: "M",
            47: ".", 49: String(localized: "空格"), 50: "`", 122: "F1", 120: "F2", 99: "F3", 118: "F4", 96: "F5", 97: "F6",
            98: "F7", 100: "F8", 101: "F9", 109: "F10", 103: "F11", 111: "F12",
        ]
        return names[code] ?? ""
    }
    var description: String {
        [(controlKey, "⌃"), (optionKey, "⌥"), (shiftKey, "⇧"), (cmdKey, "⌘")].compactMap {
            modifiers & UInt32($0.0) != 0 ? $0.1 : nil
        }.joined() + name
    }
    var valid: Bool {
        !name.isEmpty && modifiers & UInt32(controlKey | cmdKey | optionKey) != 0
            && modifiers & ~Self.modifierBits == 0
            && !(code == kVK_Space && modifiers == cmdKey)
            && ![
                "⌘C", "⌘V", "⇧⌘V", "⌥⇧⌘V", "⌘A", "⌘F", "⌘Z", "⇧⌘Z", "⌘X", "⌘B", "⌘I", "⌘U",
                "⌘Q", "⌘W", "⌘,", "⌘H", "⌘M", "⌘S", "⌃Z", "⌃⇧Z",
            ].contains(description)
    }
    static let modifierBits = UInt32(controlKey | cmdKey | optionKey | shiftKey)

    func matches(_ flags: UInt32?) -> Bool {
        // Carbon's hotkey ID is authoritative when the optional flag field is absent.
        guard let flags else { return true }
        return (flags & Self.modifierBits) == modifiers
    }
}

// Raw values are the stable v1 preference keys, including for pending relaunches.
enum GlobalAction: String, CaseIterable {
    var label: String { L10n.text(rawValue) }
    case capture = "截图"
    case special = "专用复制"
    case peek = "剪贴板快览"
    case paste = "快速粘贴"
    case cycle = "循环选择"
    case previous = "截取上次区域"
    case pin = "贴出当前剪贴板"
    case visibility = "显示或隐藏全部贴窗"
    case record = "录屏"
    case toggleRecording = "开始或停止录制"
    case recordingSnapshot = "录屏快速截图"
    static let recordingControls = [toggleRecording, recordingSnapshot].map(\.rawValue)
    static let defaults: [String: Shortcut] = [
        capture.rawValue: Shortcut(kVK_ANSI_A, optionKey | shiftKey),
        special.rawValue: Shortcut(kVK_ANSI_C, optionKey | cmdKey),
        peek.rawValue: Shortcut(kVK_ANSI_V, optionKey | shiftKey),
        paste.rawValue: Shortcut(kVK_ANSI_V, optionKey | cmdKey),
    ]
    static let defaultCycle = Shortcut(kVK_ANSI_V, optionKey)
    static func template(_ id: UUID) -> String { "template." + id.uuidString }
    static func script(_ id: UUID) -> String { "script." + id.uuidString }
    static func recognizes(_ id: String) -> Bool {
        if Self(rawValue: id) != nil { return true }
        guard let suffix = id.split(separator: ".").last, let uuid = UUID(uuidString: String(suffix)) else { return false }
        return template(uuid) == id || script(uuid) == id
    }
}

private let appSignature: FourCharCode = 0x416e_5468
private let shortcutHandler: EventHandlerUPP = { _, event, context in
    guard let context, let event else { return OSStatus(eventNotHandledErr) }
    var key = EventHotKeyID()
    let result = GetEventParameter(
        event, EventParamName(kEventParamDirectObject), EventParamType(typeEventHotKeyID), nil,
        MemoryLayout<EventHotKeyID>.size, nil, &key)
    guard result == noErr, key.signature == appSignature else { return OSStatus(eventNotHandledErr) }
    let keys = Unmanaged<ShortcutRegistry>.fromOpaque(context).takeUnretainedValue()
    var flags: UInt32 = 0
    let hasFlags =
        GetEventParameter(
            event, EventParamName(kEventParamKeyModifiers), EventParamType(typeUInt32), nil,
            MemoryLayout<UInt32>.size, nil, &flags) == noErr
    MainActor.assumeIsolated {
        keys.receive(
            key.id, down: GetEventKind(event) == UInt32(kEventHotKeyPressed),
            modifiers: hasFlags ? flags : nil)
    }
    return noErr
}

@MainActor final class ShortcutRegistry: ObservableObject {
    @Published private(set) var bindings: [String: Shortcut] = [:]
    @Published private(set) var issues: [String: String] = [:]
    @Published private(set) var cyclePreference: Shortcut?
    var trigger: ((String, Shortcut) -> Void)?
    var cycleCancelled: (() -> Void)?
    /// Acquiring one combination returns its matching release operation.
    typealias Acquire = (Shortcut, UInt32) -> (() -> Void)?
    private struct Registration {
        let index: UInt32
        let cancel: () -> Void
    }
    private let customAcquire: Acquire?
    private var refs: [String: Registration] = [:]
    private var identifiers: [UInt32: String] = [:]
    private var handler: EventHandlerRef?
    private var counter: UInt32 = 0
    private var pressed: Set<UInt32> = []
    private var configured: [String: Shortcut] = [:]
    private var knownActions: Set<String>?
    private var running = false
    private var recordingMode = false
    private let defaults: UserDefaults
    private let key = "AndThen.shortcuts.v1"
    init(defaults: UserDefaults = .standard, acquire: Acquire? = nil) {
        self.defaults = defaults
        self.customAcquire = acquire
    }

    // Decode each row independently. A damaged entry must not undo a user's
    // deliberate decision to leave another shortcut unbound.
    private struct SavedBinding: Decodable {
        let shortcut: Shortcut?
        init(from decoder: Decoder) { shortcut = try? Shortcut(from: decoder) }
    }

    private func loadBindings() -> [String: Shortcut] {
        guard let saved = defaults.object(forKey: key) else { return GlobalAction.defaults }
        guard let data = saved as? Data,
              let rows = try? JSONDecoder().decode([String: SavedBinding].self, from: data) else {
            issues["全局"] = String(localized: "无法读取已存的快捷键。请重新录入或恢复默认。")
            return [:]
        }
        var result = [String: Shortcut]()
        for (id, row) in rows where GlobalAction.recognizes(id) {
            if let shortcut = row.shortcut {
                result[id] = shortcut
            } else {
                issues[id] = String(localized: "无法读取这个快捷键，请重新录入或清除。")
            }
        }
        return result
    }

    // A newer build may own additional actions. Do not register them or
    // drop their opaque payload when changing an unrelated shortcut.
    private func saveBindings() {
        do {
            let encoded = try JSONEncoder().encode(configured)
            if let saved = defaults.data(forKey: key),
               let rows = try? JSONSerialization.jsonObject(with: saved) as? [String: Any],
               var current = try JSONSerialization.jsonObject(with: encoded) as? [String: Any] {
                for (id, value) in rows where !GlobalAction.recognizes(id) { current[id] = value }
                defaults.set(try JSONSerialization.data(withJSONObject: current), forKey: key)
            } else {
                defaults.set(encoded, forKey: key)
            }
        } catch {
            issues["全局"] = String(localized: "无法保存快捷键。")
        }
    }

    func start() {
        guard !running else { return }
        issues.removeAll()
        if customAcquire == nil {
            var events = [
                EventTypeSpec(
                    eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyPressed)),
                EventTypeSpec(
                    eventClass: OSType(kEventClassKeyboard), eventKind: UInt32(kEventHotKeyReleased)),
            ]
            let status = InstallEventHandler(
                GetApplicationEventTarget(), shortcutHandler, events.count, &events,
                Unmanaged.passUnretained(self).toOpaque(), &handler)
            guard status == noErr else {
                issues["全局"] = String(localized: "不能安装快捷键处理器（\(status)）")
                return
            }
        }
        running = true
        // Keep preferences separate from live registrations. One temporarily
        // unavailable key must not be erased by an unrelated settings change.
        configured = loadBindings()
        cyclePreference =
            configured[GlobalAction.cycle.rawValue]
            ?? defaults.data(forKey: key + ".cycle").flatMap {
                try? JSONDecoder().decode(Shortcut.self, from: $0)
            }
        let standard = GlobalAction.allCases.map(\.rawValue)
        for id in standard + configured.keys.filter({ !standard.contains($0) }).sorted() {
            if !recordingMode, GlobalAction.recordingControls.contains(id) { continue }
            if let spec = configured[id] { register(id, spec) }
        }
    }

    // Keep held-key state across the transition from setup to the timer.
    func setRecordingMode(_ enabled: Bool) -> String? {
        guard recordingMode != enabled else { return nil }
        recordingMode = enabled
        var failures: [String] = []
        for id in GlobalAction.recordingControls {
            if enabled, running, let spec = configured[id] {
                if !register(id, spec), let issue = issues[id] { failures.append((GlobalAction(rawValue: id)?.label ?? id) + "：" + issue) }
            } else {
                release(id)
            }
        }
        return failures.isEmpty ? nil : failures.joined(separator: "\n")
    }

    func stop() {
        running = false
        for id in Array(refs.keys) { release(id) }
        pressed.removeAll()
        if let handler {
            RemoveEventHandler(handler)
            self.handler = nil
        }
    }
    // Carbon may send another press while the same physical key is held.
    // Advance the selected item only once per down/up pair.
    static func firstPress(_ index: UInt32, down: Bool, pressed: inout Set<UInt32>) -> Bool {
        guard down else {
            pressed.remove(index)
            return false
        }
        return pressed.insert(index).inserted
    }
    func receive(_ index: UInt32, down: Bool, modifiers: UInt32? = nil) {
        guard let id = identifiers[index], let shortcut = bindings[id],
            Self.firstPress(index, down: down, pressed: &pressed),
            shortcut.matches(modifiers)
        else { return }
        // Changing modifiers while holding V cannot turn quick paste into a
        // second activation of a different shortcut on that same physical key.
        guard
            !pressed.contains(where: { other in
                guard other != index, let action = identifiers[other] else { return false }
                return bindings[action]?.code == shortcut.code
            })
        else { return }
        if customAcquire == nil, let recorder = NSApp.keyWindow?.firstResponder as? ShortcutPicker.Recorder,
            recorder.recording
        {
            recorder.finish(shortcut)
            return
        }
        trigger?(id, shortcut)
    }
    private func release(_ id: String) {
        guard let old = refs.removeValue(forKey: id) else { return }
        pressed.remove(old.index)
        identifiers[old.index] = nil
        old.cancel()
        bindings.removeValue(forKey: id)
        if id == GlobalAction.cycle.rawValue { cycleCancelled?() }
    }
    private func acquire(_ spec: Shortcut) -> Registration? {
        counter += 1
        if let customAcquire {
            guard let cancel = customAcquire(spec, counter) else { return nil }
            return Registration(index: counter, cancel: cancel)
        }
        var ref: EventHotKeyRef?
        // Carbon otherwise allows two processes to react to the same keystroke.
        // An exclusive request fails if another app already registered it.
        let status = RegisterEventHotKey(
            spec.code, spec.modifiers, EventHotKeyID(signature: appSignature, id: counter),
            GetApplicationEventTarget(), OptionBits(kEventHotKeyExclusive), &ref)
        guard status == noErr, let ref else { return nil }
        return Registration(index: counter) { UnregisterEventHotKey(ref) }
    }
    @discardableResult private func register(_ id: String, _ spec: Shortcut) -> Bool {
        guard spec.valid else {
            issues[id] = String(localized: "请包含 ⌘、⌥ 或 ⌃，并避开常用编辑键。")
            return false
        }
        if bindings[id] == spec {
            issues[id] = nil
            return true
        }
        guard !bindings.values.contains(spec) else {
            issues[id] = String(localized: "\(spec.description) 已绑定其他操作。")
            return false
        }
        guard let ref = acquire(spec) else {
            issues[id] = String(localized: "无法注册 \(spec.description)，请检查系统和其他应用的快捷键。")
            return false
        }
        if !recordingMode, GlobalAction.recordingControls.contains(id) {
            // Check for conflicts at assignment time without keeping the key.
            ref.cancel()
            issues[id] = nil
            return true
        }
        release(id)
        refs[id] = ref
        identifiers[ref.index] = id
        bindings[id] = spec
        issues[id] = nil
        return true
    }
    func buttonTitle(_ id: String) -> String {
        if let shortcut = bindings[id] { return shortcut.description }
        guard let saved = configured[id], saved.valid else { return String(localized: "未设置") }
        if !recordingMode, GlobalAction.recordingControls.contains(id) { return saved.description }
        return String(localized: "\(saved.description) 未启用")
    }

    func assign(_ id: String, _ value: Shortcut?, rememberCycle: Bool = false) {
        guard running, GlobalAction.recognizes(id) else { return }
        if let value {
            // A failed startup registration still owns its saved combination.
            // Otherwise it can reclaim a new binding when the app restarts.
            if bindings[id] != value,
               let owner = configured.first(where: { $0.key != id && $0.value == value }) {
                let name = GlobalAction(rawValue: owner.key)?.label ?? String(localized: "后续操作")
                issues[id] = String(localized: "\(value.description) 已分配给「\(name)」，请先清除原绑定。")
                return
            }
            guard register(id, value) else { return }
        } else {
            release(id)
            issues[id] = nil
        }
        if id == GlobalAction.cycle.rawValue {
            if !rememberCycle { cyclePreference = value }
            defaults.set(cyclePreference.flatMap { try? JSONEncoder().encode($0) }, forKey: key + ".cycle")
        }
        configured[id] = value
        issues["全局"] = nil
        saveBindings()
    }
    /// The first publication may be a fallback after a library load error.
    /// Only remove IDs observed disappearing from a successful settings edit.
    func pruneFollowUpBindings(keeping current: Set<String>) {
        defer { knownActions = current }
        guard let previous = knownActions, running else { return }
        var changed = false
        for action in previous.subtracting(current) {
            release(action)
            issues[action] = nil
            if configured.removeValue(forKey: action) != nil { changed = true }
        }
        if changed { saveBindings() }
    }
    func reset() {
        guard running else { return }
        // Stage missing defaults while every previous key remains live.
        // A key already owned by another action can be reassigned without
        // unregistering and racing another app for it.
        var replacements = [String: Registration]()
        var acquired = [Registration]()
        for (action, spec) in GlobalAction.defaults {
            if let old = bindings.first(where: { $0.value == spec }), let ref = refs[old.key] {
                replacements[action] = ref
            } else if let ref = acquire(spec) {
                replacements[action] = ref
                acquired.append(ref)
            } else {
                acquired.forEach { $0.cancel() }
                issues[action] = String(localized: "无法恢复 \(spec.description)，已保留现有快捷键。")
                return
            }
        }
        let hadCycle = bindings[GlobalAction.cycle.rawValue] != nil
        identifiers = Dictionary(uniqueKeysWithValues: replacements.map { ($0.value.index, $0.key) })
        pressed.formIntersection(identifiers.keys)
        for ref in refs.values where identifiers[ref.index] == nil { ref.cancel() }
        refs = replacements
        configured = GlobalAction.defaults
        bindings = configured
        issues.removeAll()
        if hadCycle { cycleCancelled?() }
        cyclePreference = nil
        defaults.removeObject(forKey: key + ".cycle")
        defaults.removeObject(forKey: key)
    }
}

struct ShortcutPicker: NSViewRepresentable {
    @ObservedObject var registry: ShortcutRegistry
    let id: String
    let label: String
    final class Recorder: NSButton {
        var handle: ((Shortcut?) -> Void)?
        var display = String(localized: "未设置")
        private(set) var recording = false
        override var acceptsFirstResponder: Bool { true }
        @objc func begin() {
            guard !recording, let window, window.makeFirstResponder(self) else { return }
            recording = true
            title = String(localized: "键入组合键")
            // AppKit can retain the first responder while settings is behind
            // another window. Never accept the next keystroke after returning.
            NotificationCenter.default.addObserver(self, selector: #selector(windowResigned),
                                                    name: NSWindow.didResignKeyNotification, object: window)
        }
        @objc private func windowResigned(_ notification: Notification) { endRecording() }
        private func endRecording() {
            guard recording else { return }
            NotificationCenter.default.removeObserver(self, name: NSWindow.didResignKeyNotification, object: window)
            recording = false
            title = display
        }
        override func viewWillMove(toWindow newWindow: NSWindow?) {
            if newWindow !== window { endRecording() }
            super.viewWillMove(toWindow: newWindow)
        }
        override func resignFirstResponder() -> Bool {
            endRecording()
            return super.resignFirstResponder()
        }
        override func performKeyEquivalent(with event: NSEvent) -> Bool {
            if recording && event.type == .keyDown {
                keyDown(with: event)
                return true
            }
            return super.performKeyEquivalent(with: event)
        }
        override func keyDown(with event: NSEvent) {
            guard recording else {
                super.keyDown(with: event)
                return
            }
            guard !event.isARepeat else { return }
            if event.keyCode == kVK_Escape {
                endRecording()
                window?.makeFirstResponder(nil)
                return
            }
            let shortcut = Shortcut(event: event)
            if event.keyCode == kVK_Tab, shortcut.modifiers & ~UInt32(shiftKey) == 0 {
                endRecording()
                if event.modifierFlags.contains(.shift) { window?.selectPreviousKeyView(self) }
                else { window?.selectNextKeyView(self) }
                return
            }
            let clear =
                shortcut.modifiers == 0 && [kVK_Delete, kVK_ForwardDelete].contains(Int(event.keyCode))
            finish(clear ? nil : shortcut)
        }
        func finish(_ shortcut: Shortcut?) {
            guard recording else { return }
            endRecording()
            handle?(shortcut)
            if window?.firstResponder === self { window?.makeFirstResponder(nil) }
        }
    }
    func makeNSView(context: Context) -> Recorder {
        let button = Recorder()
        button.target = button
        button.action = #selector(Recorder.begin)
        button.bezelStyle = .rounded
        return button
    }
    func updateNSView(_ nsView: Recorder, context: Context) {
        nsView.display = registry.buttonTitle(id)
        if !nsView.recording { nsView.title = nsView.display }
        nsView.handle = { registry.assign(id, $0) }
        nsView.setAccessibilityLabel(label)
    }
}
