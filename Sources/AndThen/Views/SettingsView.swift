import AVFoundation
import AppKit
import SwiftUI
import UserNotifications

enum SettingsTab: String, CaseIterable {
    case general = "通用"
    case shortcuts = "快捷键"
    case capture = "截取"
    case ai = "AI 服务"
    case privacy = "隐私"
    case advanced = "高级"

    var icon: String {
        switch self {
        case .general: "gearshape"
        case .shortcuts: "keyboard"
        case .capture: "viewfinder"
        case .ai: "bubble.left.and.bubble.right"
        case .privacy: "hand.raised"
        case .advanced: "slider.horizontal.3"
        }
    }

    var height: CGFloat {
        switch self {
        case .general: 576
        case .shortcuts: 566
        case .capture: 504
        case .ai: 478
        case .privacy: 624
        case .advanced: 500
        }
    }
}

@MainActor final class SettingsRoute: NSObject, ObservableObject, NSToolbarDelegate {
    private weak var window: NSWindow?
    private let defaults: UserDefaults
    private static let storedTab = "AndThen.settingsTab"
    @Published var tab: SettingsTab {
        didSet {
            guard tab != oldValue else { return }
            defaults.set(tab.rawValue, forKey: Self.storedTab)
            if tab != .shortcuts { showEditKeys = false }
            updateWindow(animated: true)
        }
    }
    @Published var showEditKeys = false
    init(defaults: UserDefaults = .standard) {
        self.defaults = defaults
        tab = defaults.string(forKey: Self.storedTab).flatMap(SettingsTab.init(rawValue:)) ?? .general
    }

    func editKeys() {
        tab = .shortcuts
        showEditKeys = true
    }

    // Install the fixed preference toolbar before the window is first ordered
    // front. Keep a single toolbar while SwiftUI replaces the individual forms.
    func attach(to window: NSWindow) {
        self.window = window
        let bar = NSToolbar(identifier: "AndThenSettings")
        bar.delegate = self
        bar.allowsUserCustomization = false
        bar.displayMode = .iconAndLabel
        bar.allowsDisplayModeCustomization = false
        window.styleMask.remove([.miniaturizable, .resizable, .fullSizeContentView])
        window.toolbarStyle = .preference
        window.toolbar = bar
        window.standardWindowButton(.miniaturizeButton)?.isEnabled = false
        window.standardWindowButton(.zoomButton)?.isEnabled = false
        updateWindow(animated: false)
    }

    private func updateWindow(animated: Bool) {
        guard let window else { return }
        window.title = L10n.text(tab.rawValue)
        window.toolbar?.selectedItemIdentifier = .init(tab.rawValue)
        let bounds = window.screen?.visibleFrame ?? window.frame
        let h = window.frameRect(forContentRect: CGRect(x: 0, y: 0, width: 630, height: tab.height))
            .height
        let size = CGSize(width: min(630, bounds.width), height: min(h, bounds.height))
        let top = min(bounds.maxY, max(window.frame.maxY, bounds.minY + size.height))
        let x = min(bounds.maxX - size.width, max(window.frame.minX, bounds.minX))
        window.setFrame(
            CGRect(origin: CGPoint(x: x, y: top - size.height), size: size), display: true,
            animate: window.isVisible && animated && !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
    }

    func toolbarAllowedItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        SettingsTab.allCases.map { .init($0.rawValue) }
    }
    func toolbarDefaultItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        toolbarAllowedItemIdentifiers(toolbar)
    }
    func toolbarSelectableItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        toolbarAllowedItemIdentifiers(toolbar)
    }
    func toolbar(
        _ toolbar: NSToolbar, itemForItemIdentifier id: NSToolbarItem.Identifier,
        willBeInsertedIntoToolbar flag: Bool
    ) -> NSToolbarItem? {
        guard let tab = SettingsTab(rawValue: id.rawValue) else { return nil }
        let item = NSToolbarItem(itemIdentifier: id)
        item.label = L10n.text(tab.rawValue)
        item.image = NSImage(systemSymbolName: tab.icon, accessibilityDescription: L10n.text(tab.rawValue))
        item.target = self
        item.action = #selector(openTab(_:))
        return item
    }
    @objc private func openTab(_ sender: NSToolbarItem) {
        guard let tab = SettingsTab(rawValue: sender.itemIdentifier.rawValue) else { return }
        window?.makeFirstResponder(nil)
        self.tab = tab
    }
}

@MainActor enum SettingsNotifications {
    static let enabled = "AndThen.notifyCompletion"
    private static let acknowledged = "AndThen.recordAcknowledged"

    static func requestRecording(
        _ prefs: Preferences,
        trial: Bool = false,
        confirm: (@MainActor () -> Bool)? = nil
    ) {
        let defaults = prefs.defaults
        if !defaults.bool(forKey: acknowledged) {
            let accepted = confirm?() ?? (recordingPrompt(trial: trial).runModal() == .alertFirstButtonReturn)
            guard accepted else { return }
            defaults.set(true, forKey: acknowledged)
        }
        prefs.record = true
    }

    static func firstLaunch(defaults: UserDefaults) -> Bool {
        let alert = recordingPrompt()
        alert.informativeText += String(localized: "\n\n也可以用独立的临时资料库试用一次。自动记录默认关闭，录屏默认保存在临时目录。退出后不自动接回，系统可能清理临时文件。")
        alert.addButton(withTitle: String(localized: "本次使用临时资料库"))
        NSApp.activate(ignoringOtherApps: true)
        let result = alert.runModal()
        if result == .alertThirdButtonReturn { return true }
        if result == .alertFirstButtonReturn {
            defaults.set(true, forKey: acknowledged)
            defaults.set(true, forKey: "record")
        }
        defaults.set(true, forKey: "askedAboutHistory")
        return false
    }
    private static func recordingPrompt(trial: Bool = false) -> NSAlert {
        let alert = NSAlert()
        alert.messageText = String(localized: "自动记录剪贴板内容？")
        alert.informativeText = trial
            ? String(localized: "普通复制会保存到临时资料库，可能包括文本、图片、富文本样式、文件名和完整路径。AndThen 会跳过可识别的敏感内容。\n\n可随时暂停，或在「隐私」中排除应用。退出试用后不会自动接回资料库，系统可能清理临时文件。")
            : String(localized: "普通复制也会保存到本机，直到你主动删除。文本、图片、富文本样式、文件名和完整路径可能保留在资料库及备份中。AndThen 会跳过可识别的敏感内容。\n\n可随时暂停，或在「隐私」中排除应用。暂停不会清除已有历史。")
        alert.addButton(withTitle: String(localized: "开启自动记录"))
        alert.addButton(withTitle: String(localized: "暂不开启"))
        return alert
    }

    static func post(_ text: String, defaults: UserDefaults) {
        guard defaults.bool(forKey: enabled), !NSApp.isActive,
            Bundle.main.bundleIdentifier != nil
        else { return }
        let content = UNMutableNotificationContent()
        content.title = "AndThen"
        content.body = text
        UNUserNotificationCenter.current().add(
            .init(identifier: UUID().uuidString, content: content, trigger: nil))
    }
}

struct SettingsView: View {
    let workspace: Workspace
    @ObservedObject var route: SettingsRoute
    @ObservedObject var prefs: Preferences
    @ObservedObject var keys: ShortcutRegistry
    @ObservedObject var ai: AIController
    @State private var recordingIssue: String?
    var body: some View {
        Group {
            switch route.tab {
            case .general:
                GeneralSettings(
                    prefs: prefs, trial: workspace.trial, enableHistory: workspace.enableHistory,
                    checkAccess: {
                        if workspace.permissions.check(.accessibility) == .unavailable {
                            workspace.openPermissions(.accessibility)
                        }
                    }, manageFollowUps: { workspace.openLibrary(.followUps) })
            case .shortcuts:
                ShortcutSettings(route: route, keys: keys, catalog: workspace.followUps, capture: workspace.capture.preferences,
                                 motion: workspace.pins.motionPreferences)
            case .capture:
                Form {
                    Section("截图") {
                        CaptureSettingsView(prefs: workspace.capture.preferences, onShortcuts: route.editKeys)
                    }
                    Section("录屏") {
                        RecordingSettingsView(
                            defaults: prefs.defaults, defaultFolder: workspace.trial ? workspace.store.root : nil,
                            onIssue: { recordingIssue = $0 })
                    }
                }.formStyle(.grouped)
                    .floatingFeedback(recordingIssue, persistent: true) { recordingIssue = nil }
            case .ai: AISettingsView(controller: ai)
            case .privacy:
                PrivacySettings(
                    prefs: prefs, permissions: workspace.permissions,
                    openGuide: { workspace.openPermissions() },
                    resumeRecording: { workspace.clipboard.resumeRecording() })
            case .advanced:
                AdapterSettings(recognition: prefs.recognition, busy: { workspace.busy },
                                later: { workspace.settingsHost.close() }, restart: { workspace.restart() })
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .defaultAppStorage(prefs.defaults)
    }
}

struct GeneralSettings: View {
    @ObservedObject var prefs: Preferences
    var trial = false
    let enableHistory: () -> Void
    let checkAccess: () -> Void
    let manageFollowUps: () -> Void
    @AppStorage(SettingsNotifications.enabled) private var notify = false
    @AppStorage(PinController.doubleClickFoldKey) private var foldOnDoubleClick = true
    @State private var language: InterfaceLanguage?
    @State private var feedback = ""
    @State private var requesting = false
    var body: some View {
        Form {
            Section {
                if trial {
                    LabeledContent {
                        Text(verbatim: Bundle.main.preferredLocalizations.first == "en" ? "English" : "简体中文")
                    } label: {
                        Text("界面语言")
                        Text("试用期间沿用当前语言。使用正式资料库时可在这里更改。")
                    }
                } else {
                    Picker(selection: Binding(
                        get: { language ?? InterfaceLanguage.current(in: prefs.defaults) },
                        set: { language = $0; $0.save(in: prefs.defaults) }
                    )) {
                        Text("跟随系统").tag(InterfaceLanguage.system)
                        Text(verbatim: "简体中文").tag(InterfaceLanguage.simplifiedChinese)
                        Text(verbatim: "English").tag(InterfaceLanguage.english)
                    } label: {
                        Text("界面语言")
                        Text("下次启动时生效，不影响文字识别或翻译目标语言。")
                    }
                }
            }
            Section {
                Toggle(isOn: Binding(get: { prefs.record }, set: {
                    if $0 { enableHistory() } else { prefs.record = false }
                })) {
                    Text("自动记录剪贴板")
                    if trial {
                        Text("复制内容仅存入临时资料库。请在退出试用前另存重要内容。")
                    } else {
                        Text("普通复制也会长期保存在本机。可在「隐私」中排除应用。")
                    }
                }
                Toggle(isOn: $prefs.copyHint) {
                    Text("复制后显示快览气泡")
                    Text("点按右下角的图标或图片缩略图打开快览。")
                }
                .padding(.leading, 20)
                .disabled(!prefs.record)
                Toggle("选中文字时自动显示气泡", isOn: $prefs.bubble)
                    .onChange(of: prefs.bubble) { _, enabled in
                        if enabled { checkAccess() }
                    }
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        Text("划词气泡的应用范围")
                        Spacer()
                        Picker("应用范围", selection: $prefs.selectionAppMode) {
                            Text("黑名单").tag(SelectionAppMode.blocklist)
                            Text("白名单").tag(SelectionAppMode.allowlist)
                        }.pickerStyle(.segmented).labelsHidden().fixedSize()
                    }
                    if prefs.selectionAppMode == .allowlist {
                        ApplicationList(
                            title: String(localized: "仅在以下应用中自动显示气泡"),
                            emptyMessage: String(localized: "白名单为空，不会自动显示气泡"),
                            ids: $prefs.allowedSelections, feedback: $feedback)
                    } else {
                        ApplicationList(
                            title: String(localized: "在以下应用中关闭气泡"),
                            emptyMessage: String(localized: "未排除任何应用"),
                            ids: $prefs.ignoredSelections, feedback: $feedback)
                    }
                }
            }
            Section("贴窗") {
                Toggle(isOn: $foldOnDoubleClick) {
                    Text("双击贴窗折叠为图标")
                    Text("双击图片、视频画面或贴文和笔记的边缘即可折叠。单击图标恢复。")
                }
            }
            Section {
                LabeledContent("后续操作") {
                    Button("在资料库中管理…", action: manageFollowUps)
                }
                Toggle("后台录屏或 AI 回答完成时通知我", isOn: Binding(get: { notify }, set: setNotifications))
                    .disabled(requesting)
            }
        }.formStyle(.grouped)
            .floatingFeedback(feedback, persistent: true) { feedback = "" }
    }

    private func setNotifications(_ enabled: Bool) {
        feedback = ""
        guard enabled else {
            notify = false
            return
        }
        guard Bundle.main.bundleIdentifier != nil else {
            feedback = String(localized: "请从应用程序中启动 AndThen 后再开启通知。")
            return
        }
        requesting = true
        Task { @MainActor in
            defer { requesting = false }
            do {
                notify = try await UNUserNotificationCenter.current().requestAuthorization(options: [.alert])
                if !notify { feedback = String(localized: "请在「系统设置」的「通知」中允许 AndThen 发送通知。") }
            } catch { feedback = error.localizedDescription }
        }
    }
}

private struct ApplicationList: View {
    let title: String
    let emptyMessage: String
    @Binding var ids: Set<String>
    @Binding var feedback: String
    @State private var selection = Set<String>()
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text(ids.isEmpty ? emptyMessage : title).font(.callout).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer()
                if !ids.isEmpty {
                    Button("移除", action: remove)
                        .disabled(selection.isEmpty).help("移除所选应用").accessibilityLabel("移除所选应用")
                }
                Button("添加应用…", action: add)
            }.controlSize(.small)
            if !ids.isEmpty {
                List(selection: $selection) {
                    ForEach(ids.sorted(), id: \.self) { id in
                        HStack(spacing: 6) {
                            if let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: id) {
                                Image(nsImage: NSWorkspace.shared.icon(forFile: url.path)).resizable().frame(
                                    width: 18, height: 18)
                                Text(FileManager.default.displayName(atPath: url.path))
                            } else {
                                Text(id)
                            }
                        }
                        .lineLimit(1).truncationMode(.middle)
                        .tag(id).help(id)
                            .contextMenu {
                                Button("移除") {
                                    ids.remove(id)
                                    selection.remove(id)
                                }
                            }
                    }
                }
                .listStyle(.plain)
                .frame(height: 8 + CGFloat(min(ids.count, 3)) * 26)
                .accessibilityLabel(title)
                .onDeleteCommand(perform: remove)
                .clipShape(RoundedRectangle(cornerRadius: 7))
                .overlay { RoundedRectangle(cornerRadius: 7).stroke(.separator).allowsHitTesting(false) }
            }
        }
        .onChange(of: ids) { selection.formIntersection(ids) }
    }

    private func remove() {
        ids.subtract(selection)
        selection = []
    }
    private func add() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.applicationBundle]
        panel.directoryURL = URL(fileURLWithPath: "/Applications")
        panel.allowsMultipleSelection = true
        panel.prompt = String(localized: "添加")
        guard panel.runModal() == .OK else { return }
        let added = panel.urls.compactMap { Bundle(url: $0)?.bundleIdentifier }
        feedback = added.count == panel.urls.count ? "" : String(localized: "部分应用没有可识别的标识符，未能添加。")
        ids.formUnion(added)
        selection = Set(added)
    }
}

private struct ShortcutSettings: View {
    @ObservedObject var route: SettingsRoute
    @ObservedObject var keys: ShortcutRegistry
    @ObservedObject var catalog: FollowUpCatalog
    let capture: CapturePreferences
    let motion: PinMotionPreferences
    @State private var showReset = false
    @State private var shortcutIssue: String?
    private let cycle = GlobalAction.cycle.rawValue
    var body: some View {
        ScrollViewReader { proxy in
            Form {
                Section {
                    ForEach(GlobalAction.allCases.filter { $0 != .cycle }, id: \.self) { action in
                        row(action.label, id: action.rawValue, detail: shortcutDetail(action))
                    }
                    HStack {
                        Text("点按后录入组合键，按 Delete 清除，Esc 取消。")
                            .font(.caption).foregroundStyle(.secondary)
                        Spacer()
                        Button("恢复默认…") { showReset = true }
                    }
                } header: {
                    Text("全局快捷键")
                }
                Section {
                    HStack {
                        Toggle(
                            "循环选择并粘贴",
                            isOn: Binding(
                                get: { keys.bindings[cycle] != nil },
                                set: { on in
                                    keys.assign(
                                        cycle, on ? keys.cyclePreference ?? GlobalAction.defaultCycle : nil,
                                        rememberCycle: !on)
                                }))
                        Spacer()
                        if keys.bindings[cycle] == nil, let previous = keys.cyclePreference {
                            Text("上次使用 \(previous.description)").font(.caption).foregroundStyle(.secondary)
                        }
                        picker(cycle, title: String(localized: "循环选择并粘贴"))
                    }
                    Text("设置快捷键即开启。按住修饰键，重复按主键切换，松开修饰键粘贴。")
                        .font(.caption).foregroundStyle(.secondary)
                }
                Section("贴窗") {
                    PinMotionSettings(preferences: motion)
                    Text("按住暂停键时，所有贴窗暂停移动并临时解除鼠标穿透。单独调过速度的贴窗保留自己的速度。")
                        .font(.caption).foregroundStyle(.secondary)
                }
                Section("截图与贴图标注") {
                    CaptureEditKeysView(prefs: capture).id("editKeys")
                }
                if !catalog.list.all.isEmpty {
                    Section("后续操作") {
                        ForEach(catalog.list.all.filter(\.enabled)) { action in
                            row(action.displayName, id: action.id, symbol: action.symbol)
                        }
                    }
                }
            }.formStyle(.grouped)
                .floatingFeedback(shortcutIssue ?? keys.issues["全局"], persistent: shortcutIssue == nil) {
                    shortcutIssue = nil
                }
                .onChange(of: keys.issues) { old, updated in
                    shortcutIssue = updated.first { $0.key != "全局" && old[$0.key] != $0.value }?.value
                }
                .onChange(of: route.showEditKeys, initial: true) { _, requested in
                    guard requested else { return }
                    DispatchQueue.main.async {
                        guard route.showEditKeys, route.tab == .shortcuts else { return }
                        proxy.scrollTo("editKeys", anchor: .center)
                        route.showEditKeys = false
                    }
                }
                .alert("恢复默认全局快捷键？", isPresented: $showReset) {
                    Button("取消", role: .cancel) {}
                    Button("恢复默认") { keys.reset() }
                } message: {
                    Text("恢复截图、专用复制、剪贴板快览和快速粘贴的默认组合，清除额外操作和后续操作的绑定并关闭循环选择。贴窗偏好和标注快捷键不变。")
                }
        }
    }
    private func shortcutDetail(_ action: GlobalAction) -> String? {
        switch action {
        case .toggleRecording: String(localized: "选好录屏范围后，按一次开始录制，再按一次停止并保存。")
        case .recordingSnapshot: String(localized: "仅在准备录屏和录制期间生效，截图直接保存到资料库。")
        default: nil
        }
    }

    private func row(_ title: String, id: String, symbol: String? = nil, detail: String? = nil) -> some View {
        HStack {
            if let symbol { Image(systemName: symbol).foregroundStyle(.secondary) }
            VStack(alignment: .leading, spacing: 2) {
                Text(title).lineLimit(1).help(title)
                if let detail { Text(detail).font(.caption).foregroundStyle(.secondary) }
            }
            Spacer()
            picker(id, title: title)
        }
    }

    private func picker(_ id: String, title: String) -> some View {
        HStack(spacing: 4) {
            Color.clear.frame(width: 18, height: 18).overlay {
                if let issue = keys.issues[id] {
                    Button { shortcutIssue = issue } label: {
                        Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
                    }
                    .buttonStyle(.plain).toolbarTooltip(issue)
                }
            }
            ShortcutPicker(registry: keys, id: id, label: String(localized: "\(title)快捷键")).frame(width: 120)
        }
    }
}

struct PrivacySettings: View {
    @ObservedObject var prefs: Preferences
    @ObservedObject var permissions: Permissions
    let openGuide: () -> Void
    let resumeRecording: () -> Void
    @State private var feedback = ""
    var body: some View {
        Form {
            Section {
                AccessRows(permissions: permissions)
            } header: {
                HStack {
                    Text("系统权限")
                    Spacer()
                    Button("打开权限引导…", action: openGuide).controlSize(.small)
                }
            }
            Section("剪贴板记录") {
                ApplicationList(
                    title: String(localized: "不记录以下应用的复制内容"),
                    emptyMessage: String(localized: "未排除任何应用"),
                    ids: $prefs.ignoredCopies, feedback: $feedback)
                .onChange(of: prefs.ignoredCopies) { resumeRecording() }
                Text("专用复制仍可临时处理本次输入。主动发送的 AI 请求仍会保留历史。划词气泡请在「通用」中单独设置。")
                    .font(.callout).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }.formStyle(.grouped)
            .floatingFeedback(feedback, persistent: true) { feedback = "" }
            .task { await permissions.monitor() }
    }
}

struct AdapterSettings: View {
    @ObservedObject var recognition: RecognitionSettings
    let busy: () -> Bool
    let later: () -> Void
    let restart: () -> Void
    @State private var showRestart = false

    var body: some View {
        Form {
            Section("适配器") {
                Grid(alignment: .leading, horizontalSpacing: 20, verticalSpacing: 13) {
                    GridRow {
                        Text("能力").frame(maxWidth: .infinity, alignment: .leading)
                        Text("当前使用").frame(width: 153, alignment: .leading)
                        Text("下次启动").frame(width: 150, alignment: .leading)
                    }.font(.caption).foregroundStyle(.secondary)
                    Divider().gridCellUnsizedAxes(.horizontal)
                    GridRow {
                        Text("本地 OCR")
                        Text(recognition.current?.name ?? String(localized: "不可用"))
                            .foregroundStyle(recognition.current == nil ? Color.orange : .primary)
                        Picker("下次启动的 OCR", selection: Binding(get: { recognition.next.fast }, set: recognition.choose)) {
                            Text("Vision 精确").tag(false)
                            Text("Vision 快速").tag(true)
                        }.labelsHidden().frame(width: 150)
                    }
                    fixed(String(localized: "主库"), "SQLite")
                    fixed(String(localized: "图片卷"), String(localized: "SQLite 分卷"))
                    fixed(String(localized: "全文检索"), String(localized: "相邻字符索引"))
                    fixed(String(localized: "截图与录屏"), "ScreenCaptureKit")
                    fixed(String(localized: "二维码识别"), "Vision")
                    fixed(String(localized: "二维码生成"), "Core Image")
                    fixed(String(localized: "AI 通信"), String(localized: "OpenAI 兼容"))
                }.padding(.vertical, 4)
                if let rejected = recognition.rejected {
                    warning(String(localized: "未保存「\(rejected.name)」。") + (rejected.issue ?? "")) {
                        Button("重新选择") { recognition.choose(rejected.fast) }
                    }
                }
                if let issue = recognition.next.issue {
                    warning(String(localized: "「\(recognition.next.name)」不可用。") + issue) {
                        Button("重新检查") { recognition.recheck() }
                    }
                }
                if recognition.current == nil {
                    if let previous = recognition.previous, let issue = previous.issue {
                        Text(String(localized: "本次启动时「\(previous.name)」也未通过检查。") + issue)
                            .font(.caption).foregroundStyle(.secondary)
                    }
                    Text("本次启动未启用 OCR。仍可保存图片、查找已有文字和识别二维码。")
                        .font(.callout)
                }
                if recognition.warnAboutChinese {
                    Text("这台 Mac 的快速识别不支持简体中文。需要识别中文时，请选「Vision 精确」。")
                        .font(.caption).foregroundStyle(.secondary)
                }
            }
            Section {
                if recognition.needsRestart {
                    TimelineView(.periodic(from: .now, by: 1)) { _ in
                        let active = busy()
                        HStack {
                            if recognition.canUndo {
                                Button(recognition.current != nil && !recognition.next.available && !recognition.startup.available
                                       ? "恢复上次可用配置" : "撤销更改") { recognition.undo() }
                            }
                            Spacer()
                            Button("稍后重启", action: later)
                            Button("立即重启…") { showRestart = true }
                                .disabled(!recognition.canRestart(busy: active))
                        }
                        if active {
                            Text("请先完成或停止截图、录屏、导入、保存、资料库维护或 AI 回答。")
                                .font(.caption).foregroundStyle(.secondary)
                        }
                    }
                }
            } footer: {
                Text("选项自动保存。通过检查后，下次启动 AndThen 时生效。已有识别文字继续保留。")
                    .font(.caption).foregroundStyle(.secondary)
            }
        }.formStyle(.grouped)
            .alert("现在重启 AndThen？", isPresented: $showRestart) {
                Button("稍后重启", role: .cancel) {}
                Button("立即重启") { recognition.restartIfReady(busy: busy(), restart: restart) }
            } message: {
                Text("重启后将使用「\(recognition.next.name)」识别新图片，未关闭的贴窗会恢复。")
            }
    }

    private func warning<Control: View>(_ message: String, @ViewBuilder control: () -> Control) -> some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle").foregroundStyle(.orange)
            Text(message).font(.callout).fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 4)
            control().controlSize(.small)
        }
    }

    private func fixed(_ capability: String, _ implementation: String) -> some View {
        GridRow {
            Text(capability)
            Text(implementation)
            Text("不变").foregroundStyle(.secondary)
        }
    }
}
