import AppKit
import Darwin

@main @MainActor struct AndThen {
    static func main() {
        if ScriptWorker.runIfRequested() { exit(0) }
        let args = CommandLine.arguments
        if args.count == 3, args[1] == "--relaunch", let pid = Int32(args[2]), pid > 1 {
            for _ in 0..<150 where kill(pid, 0) == 0 { usleep(100000) }
            if kill(pid, 0) == 0 { exit(1) }
        }
        // Set the fallback before AppKit chooses a scroller style. Explicit
        // system preferences (including always-visible scroll bars) still win.
        UserDefaults.standard.register(defaults: ["AppleShowScrollBars": "WhenScrolling"])
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        let delegate = Launcher()
        app.delegate = delegate
        withExtendedLifetime(delegate) { app.run() }
    }
}

@MainActor final class Launcher: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private var temporary = false
    private var workspace: Workspace?
    private var status: NSStatusItem?
    private var recording: String?
    func applicationDidFinishLaunching(_ notification: Notification) {
        let defaults = UserDefaults.standard
        let foreground = !CommandLine.arguments.contains("--background")
        let rechecking = CommandLine.arguments.contains("--relaunch") && defaults.bool(forKey: "recheckAccess")
        let pending =
            rechecking ? defaults.string(forKey: "pendingScreenAction").flatMap(GlobalAction.init(rawValue:)) : nil
        let resume = CommandLine.arguments.contains("--relaunch") ? defaults.url(forKey: "trialResume") : nil
        defaults.removeObject(forKey: "trialResume")
        defaults.removeObject(forKey: "recheckAccess")
        defaults.removeObject(forKey: "pendingScreenAction")
        temporary = resume != nil
        if !temporary && foreground && !defaults.bool(forKey: "askedAboutHistory") && !defaults.bool(forKey: "record") {
            temporary = SettingsNotifications.firstLaunch(defaults: defaults)
        }
        guard let store = temporary ? trialStore(resume) : openStore() else {
            NSApp.terminate(nil)
            return
        }
        let prefs: Preferences
        if temporary {
            guard let isolated = TrialSettings.open(root: store.root) else {
                NSApp.terminate(nil)
                return
            }
            prefs = Preferences(isolated)
        } else {
            prefs = Preferences(defaults)
        }
        let w = Workspace(store: store, prefs: prefs, board: SystemPasteboard(), trial: temporary)
        workspace = w
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        status = item
        let menu = NSMenu()
        menu.delegate = self
        item.menu = menu
        w.status = { [weak self] in self?.update($0) }
        w.libraryOpenChanged = { open in
            let policy: NSApplication.ActivationPolicy = open ? .regular : .accessory
            if NSApp.activationPolicy() != policy { NSApp.setActivationPolicy(policy) }
        }
        update(nil)
        installMainMenu()
        w.start()
        if foreground { w.openLibrary() }
        if rechecking {
            let resumeScreen = pending.flatMap { [.capture, .previous, .record].contains($0) ? $0 : nil }
            w.openPermissions(.screen, pending: resumeScreen)
        }
    }
    private func trialStore(_ resume: URL?) -> LibraryStore? {
        do {
            return try TrialSettings.library(resuming: resume)
        } catch {
            NSAlert(error: error).runModal()
            return nil
        }
    }
    private func openStore() -> LibraryStore? {
        let defaults = UserDefaults.standard
        let fm = FileManager.default
        let initial = fm.urls(for: .applicationSupportDirectory, in: .userDomainMask)[0].appendingPathComponent(
            "AndThen")
        let previous = defaults.url(forKey: "libraryRoot")
        let selected = defaults.url(forKey: "pendingLibraryRoot") ?? previous
        var dir = selected ?? initial
        var existing = selected != nil
        while true {
            do {
                let size = Int64(defaults.integer(forKey: "volumeBytes"))
                let store = try LibraryStore(
                    root: dir, volumeTargetBytes: size > 0 ? size : 4_294_967_296,
                    mergeMasks: { try ImageProtection.merge($0, $1) }, requireExisting: existing)
                defaults.set(dir, forKey: "libraryRoot")
                defaults.removeObject(forKey: "pendingLibraryRoot")
                return store
            } catch {
                let alert = NSAlert()
                alert.messageText = String(localized: "无法打开资料库")
                alert.informativeText =
                    dir.path + "\n" + error.localizedDescription + String(localized: "\n原有文件将保留。可重试、选择已有资料库或选择空文件夹新建。")
                alert.addButton(withTitle: String(localized: "重试"))
                alert.addButton(withTitle: String(localized: "选择文件夹…"))
                alert.addButton(withTitle: String(localized: "退出"))
                if previous != nil && previous != dir { alert.addButton(withTitle: String(localized: "返回上次可用资料库")) }
                NSApp.activate(ignoringOtherApps: true)
                let choice = alert.runModal()
                switch choice {
                case .alertFirstButtonReturn: continue
                case .alertSecondButtonReturn:
                    let panel = NSOpenPanel()
                    panel.canChooseFiles = false
                    panel.canChooseDirectories = true
                    panel.canCreateDirectories = true
                    guard panel.runModal() == .OK, let url = panel.url else { continue }
                    dir = url
                    existing =
                        (try? fm.contentsOfDirectory(atPath: dir.path).filter { !$0.hasPrefix(".") }.isEmpty)
                        != true
                default:
                    if let previous, previous != dir,
                        choice.rawValue == NSApplication.ModalResponse.alertFirstButtonReturn.rawValue + 3
                    {
                        dir = previous
                        existing = true
                        continue
                    }
                    return nil
                }
            }
        }
    }
    private func update(_ text: String?) {
        recording = text
        guard let button = status?.button else { return }
        if text != nil {
            button.image = NSImage(systemSymbolName: "stop.circle.fill", accessibilityDescription: "AndThen")
        } else {
            button.image = NSImage(named: "MenuBar")
                ?? NSImage(systemSymbolName: "square.on.square.dashed", accessibilityDescription: "AndThen")
            button.image?.accessibilityDescription = "AndThen"
        }
        button.title = text.map { "  " + $0 } ?? ""
        button.imagePosition = .imageLeading
    }
    enum RecordingMenuState {
        case idle, recording(stop: () -> Void), saving
    }

    func menuNeedsUpdate(_ menu: NSMenu) {
        guard let w = workspace else { return }
        let state: RecordingMenuState
        if w.recorder.isSaving { state = .saving }
        else if recording != nil || w.recorder.isRecording { state = .recording(stop: w.recorder.stopAction) }
        else { state = .idle }
        populateStatusMenu(menu, workspace: w, recording: state, warning: w.recorder.warning != nil)
    }

    func populateStatusMenu(_ menu: NSMenu, workspace w: Workspace, recording: RecordingMenuState, warning: Bool) {
        menu.removeAllItems()
        func add(_ name: String, _ symbol: String? = nil, to parent: NSMenu = menu, _ action: @escaping () -> Void) {
            let item = parent.addItem(withTitle: name, action: #selector(runItem(_:)), keyEquivalent: "")
            if let symbol { item.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil) }
            item.target = self
            item.representedObject = action
        }
        func key(_ action: GlobalAction, _ symbol: String, to parent: NSMenu = menu) {
            let id = action.rawValue
            let hint = w.keys.bindings[id].map { "      " + $0.description } ?? ""
            add(action.label + hint, symbol, to: parent) { w.fire(id) }
        }
        func submenu(_ title: String, _ symbol: String) -> NSMenu {
            let item = menu.addItem(withTitle: title, action: nil, keyEquivalent: "")
            item.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil)
            let child = NSMenu(title: title)
            item.submenu = child
            return child
        }

        switch recording {
        case .recording(let stop): add(String(localized: "停止录制"), "stop.circle.fill", stop)
        case .saving:
            menu.addItem(withTitle: String(localized: "正在保存录屏…"), action: nil, keyEquivalent: "").isEnabled = false
        case .idle: break
        }
        if warning {
            add(String(localized: "查看录屏提示"), "exclamationmark.triangle") { w.openLibrary(.recordings) }
        }
        if !menu.items.isEmpty { menu.addItem(.separator()) }
        add(w.trial ? String(localized: "临时资料库") : String(localized: "资料库"), "books.vertical") { w.openLibrary() }
        menu.addItem(.separator())
        key(.capture, "viewfinder")
        if case .idle = recording { key(.record, "record.circle") }
        add(String(localized: "剪贴板历史"), "clock") { w.input.history() }

        let pins = submenu(String(localized: "贴窗"), "pin")
        key(.pin, "pin", to: pins)
        add(String(localized: "贴视频…"), "video", to: pins) { w.pins.chooseVideo() }
        pins.addItem(.separator())
        key(.visibility, "eye", to: pins)
        add(String(localized: "管理贴窗"), "square.stack", to: pins) { w.pins.manage() }

        let more = submenu(String(localized: "更多工具"), "ellipsis.circle")
        key(.previous, "rectangle.dashed", to: more)
        key(.special, "doc.on.doc", to: more)
        key(.peek, "clipboard.fill", to: more)
        key(.paste, "clipboard", to: more)
        add(String(localized: "生成二维码…"), "qrcode", to: more) { w.generate() }
        more.addItem(.separator())
        add(String(localized: "后续操作"), LibrarySection.followUps.icon, to: more) { w.openLibrary(.followUps) }
        add(String(localized: "AI 调用历史"), "bubble.left.and.bubble.right", to: more) { w.openLibrary(.conversations) }
        more.addItem(.separator())
        add(String(localized: "权限与访问…"), "hand.raised", to: more) { w.openPermissions() }
        if w.trial {
            add(String(localized: "在访达中查看临时资料库"), "folder", to: more) { NSWorkspace.shared.open(w.store.root) }
        }

        menu.addItem(.separator())
        if w.prefs.record {
            add(String(localized: "暂停剪贴板记录"), "pause.circle") { w.prefs.record = false }
        } else {
            add(String(localized: "开启剪贴板记录"), "play.circle") { if !w.prefs.record { w.enableHistory() } }
        }
        add(String(localized: "设置…"), "gearshape") { w.openSettings() }
        add(String(localized: "退出 AndThen")) { NSApp.terminate(nil) }
    }

    @objc private func runItem(_ sender: NSMenuItem) {
        // Keep the action tied to the item even if a later menu has a different layout.
        guard let action = sender.representedObject as? () -> Void else { return }
        DispatchQueue.main.async { action() }
    }
    @objc private func settings() { workspace?.openSettings() }
    @objc private func showLibrary() { workspace?.openLibrary() }
    @objc private func showPins() { workspace?.pins.manage() }
    @objc private func pinVideo() { workspace?.pins.chooseVideo() }
    @objc private func takeScreenshot() { workspace?.fire(GlobalAction.capture.rawValue) }
    @objc private func recordScreen() { workspace?.fire(GlobalAction.record.rawValue) }
    @objc private func generateCode() { workspace?.generate() }
    private func installMainMenu() {
        let main = NSMenu()
        func group(_ title: String) -> NSMenu {
            let m = NSMenu(title: title)
            main.addItem(withTitle: title, action: nil, keyEquivalent: "").submenu = m
            return m
        }
        let app = group("AndThen")
        app.addItem(withTitle: String(localized: "关于 AndThen"), action: #selector(NSApplication.orderFrontStandardAboutPanel(_:)), keyEquivalent: "")
        app.addItem(.separator())
        app.addItem(withTitle: String(localized: "设置…"), action: #selector(settings), keyEquivalent: ",").target = self
        app.addItem(.separator())
        let services = NSMenu(title: String(localized: "服务"))
        app.addItem(withTitle: services.title, action: nil, keyEquivalent: "").submenu = services
        NSApp.servicesMenu = services
        app.addItem(.separator())
        app.addItem(withTitle: String(localized: "隐藏 AndThen"), action: #selector(NSApplication.hide(_:)), keyEquivalent: "h")
        app.addItem(withTitle: String(localized: "隐藏其他"), action: #selector(NSApplication.hideOtherApplications(_:)), keyEquivalent: "h")
            .keyEquivalentModifierMask = [.command, .option]
        app.addItem(withTitle: String(localized: "全部显示"), action: #selector(NSApplication.unhideAllApplications(_:)), keyEquivalent: "")
        app.addItem(.separator())
        app.addItem(withTitle: String(localized: "退出 AndThen"), action: #selector(NSApplication.terminate(_:)), keyEquivalent: "q")
        let file = group(String(localized: "文件"))
        file.addItem(withTitle: String(localized: "截图…"), action: #selector(takeScreenshot), keyEquivalent: "").target = self
        file.addItem(withTitle: String(localized: "录屏…"), action: #selector(recordScreen), keyEquivalent: "").target = self
        file.addItem(withTitle: String(localized: "贴视频…"), action: #selector(pinVideo), keyEquivalent: "").target = self
        file.addItem(withTitle: String(localized: "生成二维码…"), action: #selector(generateCode), keyEquivalent: "").target = self
        file.addItem(.separator())
        file.addItem(withTitle: String(localized: "关闭窗口"), action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
        let edit = group(String(localized: "编辑"))
        for (title, name, key) in [
            (String(localized: "撤销"), "undo:", "z"), (String(localized: "重做"), "redo:", "Z"), (String(localized: "剪切"), "cut:", "x"), (String(localized: "复制"), "copy:", "c"),
            (String(localized: "粘贴"), "paste:", "v"), (String(localized: "全选"), "selectAll:", "a"),
        ] {
            edit.addItem(withTitle: title, action: Selector(name), keyEquivalent: key)
        }
        let window = group(String(localized: "窗口"))
        window.addItem(withTitle: String(localized: "最小化"), action: #selector(NSWindow.performMiniaturize(_:)), keyEquivalent: "m")
        window.addItem(withTitle: String(localized: "缩放"), action: #selector(NSWindow.performZoom(_:)), keyEquivalent: "")
        window.addItem(.separator())
        window.addItem(withTitle: String(localized: "资料库"), action: #selector(showLibrary), keyEquivalent: "").target = self
        window.addItem(withTitle: String(localized: "管理贴窗"), action: #selector(showPins), keyEquivalent: "").target = self
        window.addItem(.separator())
        window.addItem(withTitle: String(localized: "前置全部窗口"), action: #selector(NSApplication.arrangeInFront(_:)), keyEquivalent: "")
        NSApp.windowsMenu = window
        NSApp.mainMenu = main
    }
    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        workspace?.openLibrary()
        return true
    }
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if workspace?.canTerminate() == false { return .terminateCancel }
        return .terminateNow
    }
    func applicationWillTerminate(_ notification: Notification) {
        workspace?.shutdown()
        if temporary, let workspace {
            TrialSettings.finish(root: workspace.store.root, resuming: UserDefaults.standard.url(forKey: "trialResume"))
        }
    }
}

extension Workspace {
    func restart(root: URL? = nil, recheck: Bool = false) {
        requestRestart { [self] in
            let process = Process()
            process.executableURL = Bundle.main.executableURL
            process.arguments = ["--relaunch", String(getpid())]
            try process.run()
            if let root {
                UserDefaults.standard.set(root, forKey: "pendingLibraryRoot")
            } else if trial {
                UserDefaults.standard.set(store.root, forKey: "trialResume")
            }
            UserDefaults.standard.set(recheck, forKey: "recheckAccess")
            if recheck { UserDefaults.standard.set(permissions.pending?.rawValue, forKey: "pendingScreenAction") }
        } terminate: {
            NSApp.terminate(nil)
        }
    }
}
