import AVFoundation
import AppKit
import ScreenCaptureKit
import SwiftUI

enum AccessKind: String, CaseIterable, Identifiable {
    case screen = "屏幕与系统音频录制"
    case accessibility = "辅助功能"
    case paste = "从其他应用粘贴"
    case microphone = "麦克风"
    var id: Self { self }
    var icon: String {
        switch self {
        case .screen: return "macwindow"
        case .accessibility: return "accessibility"
        case .paste: return "clipboard"
        case .microphone: return "mic"
        }
    }
    var usage: String {
        switch self {
        case .screen: return String(localized: "截图与录屏。系统声音默认关闭。")
        case .accessibility: return String(localized: "获取选文、专用复制和粘贴到原位置。")
        case .paste: return String(localized: "读取剪贴板。是否自动保存由你单独决定。")
        case .microphone: return String(localized: "仅在录屏时主动打开麦克风才申请。")
        }
    }
    var pane: String {
        switch self {
        case .screen: return "Privacy_ScreenCapture"
        case .accessibility: return "Privacy_Accessibility"
        case .paste: return "Privacy_Pasteboard"
        case .microphone: return "Privacy_Microphone"
        }
    }
    @MainActor func settings() -> Bool {
        guard let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?" + pane) else {
            return false
        }
        return NSWorkspace.shared.open(url)
    }
}
enum AccessStatus: String {
    case scoped = "按应用授权"
    case allowed = "已允许"
    case unavailable = "未授权"
    case denied = "已拒绝"
    case restricted = "受限"
    case optional = "按需申请"
    case ask = "每次询问"
    case system = "系统默认"
}

@MainActor protocol AccessChecking {
    var supportsTargets: Bool { get }
    func status(_ kind: AccessKind, target: String?) -> AccessStatus
    func request(_ kind: AccessKind, target: String?)
    func open(_ kind: AccessKind) -> Bool
}
@MainActor struct MacAccess: AccessChecking {
    var supportsTargets: Bool {
        if #available(macOS 27.3, *) { return true }
        return false
    }
    func status(_ kind: AccessKind, target: String?) -> AccessStatus {
        switch kind {
        case .screen: return CGPreflightScreenCaptureAccess() ? .allowed : .unavailable
        case .accessibility:
            if AppControl.allowed(target) { return .allowed }
            if target == nil && supportsTargets && AXIsProcessTrusted() { return .scoped }
            return .unavailable
        case .microphone:
            switch AVCaptureDevice.authorizationStatus(for: .audio) {
            case .authorized: return .allowed
            case .denied: return .denied
            case .restricted: return .restricted
            default: return .optional
            }
        case .paste:
            switch NSPasteboard.general.accessBehavior {
            case .alwaysAllow: return .allowed
            case .alwaysDeny: return .denied
            case .ask: return .ask
            default: return .system
            }
        }
    }
    func request(_ kind: AccessKind, target: String?) {
        switch kind {
        case .screen: _ = CGRequestScreenCaptureAccess()
        case .accessibility: AppControl.request(target)
        case .paste:
            // Only after an explicit button press. Never retain the probe.
            _ = NSPasteboard.general.string(forType: .string)
        case .microphone: break
        }
    }
    func open(_ kind: AccessKind) -> Bool { kind.settings() }
}

@MainActor final class Permissions: ObservableObject {
    private let provider: any AccessChecking
    @Published private(set) var state = [AccessKind: AccessStatus]()
    @Published private(set) var requested = Set<AccessKind>()
    @Published var focus: AccessKind?
    @Published var message: String?
    @Published var pending: GlobalAction?
    @Published private(set) var screenDeclined = false
    @Published private(set) var targetID: String?
    @Published private(set) var targetName: String?
    var supportsTargets: Bool { provider.supportsTargets }
    func selectTarget(_ bundle: String?, name: String? = nil) {
        guard supportsTargets else { return }
        // Without an identifier the provider checks global control. Never
        // display that result as an authorization for an unidentifiable app.
        let id = bundle.flatMap { $0.isEmpty || $0.contains(where: \.isWhitespace) ? nil : $0 }
        let title = name?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        if targetID == id {
            if id != nil, !title.isEmpty, targetName != title { targetName = title }
            return
        }
        targetID = id
        targetName = id.map { title.isEmpty ? $0 : title }
        requested.remove(.accessibility)
        if focus == .accessibility { message = nil }
        _ = check(.accessibility)
    }
    var onChange: ((AccessKind, AccessStatus) -> Void)?
    init(_ provider: any AccessChecking) { self.provider = provider }
    func check(_ kind: AccessKind) -> AccessStatus {
        let latest = provider.status(kind, target: kind == .accessibility ? targetID : nil)
        if state[kind] != latest {
            let prior = state[kind]
            state[kind] = latest
            if kind == .screen {
                screenDeclined = false
                if latest == .allowed { requested.remove(.screen) }
            }
            if focus == kind { message = nil }
            if prior != nil || latest == .allowed || latest == .scoped { onChange?(kind, latest) }
        }
        return latest
    }
    func refresh() {
        for kind in AccessKind.allCases { _ = check(kind) }
    }
    // Preflight may still be positive if the user declined the actual capture.
    func needsScreenGuidance(after error: Error) -> Bool {
        let failure = error as NSError
        let denied =
            failure.domain == SCStreamErrorDomain && failure.code == SCStreamError.Code.userDeclined.rawValue
        let allowed = check(.screen) == .allowed
        screenDeclined = denied && allowed
        if denied { requested.insert(.screen) }
        return denied || !allowed
    }
    func willRetryScreenAccess() {
        screenDeclined = false
        requested.remove(.screen)
    }
    var needsRestartOption: Bool {
        requested.contains(.screen) && (state[.screen] != .allowed || screenDeclined)
    }
    var screenContinuation: GlobalAction? {
        guard let pending, [.capture, .previous, .record].contains(pending),
            state[.screen] == .allowed else { return nil }
        return pending
    }
    func confirmContinuation(_ action: GlobalAction) -> Bool {
        guard screenContinuation == action, check(.screen) == .allowed else { return false }
        pending = nil
        return true
    }
    var canEnableHistory: Bool {
        guard let value = state[.paste] else { return false }
        return [.allowed, .system, .ask].contains(value)
    }
    private enum Step: String {
        case manage = "管理控制权限…"
        case settings = "打开设置…"
        case testRead = "测试读取…"
        case request = "申请权限…"
    }
    private func step(_ kind: AccessKind) -> Step? {
        guard let value = state[kind] else { return nil }
        if kind == .accessibility && supportsTargets && targetID == nil && value != .allowed {
            return .manage
        }
        if kind == .screen && screenDeclined { return .settings }
        switch value {
        case .allowed, .restricted, .optional: return nil
        case .system: return .testRead
        case .ask, .denied, .scoped: return .settings
        case .unavailable: return requested.contains(kind) ? .settings : .request
        }
    }
    func label(_ kind: AccessKind) -> String? { step(kind).map { L10n.text($0.rawValue) } }

    // A shared guide can switch targets or receive a system change between
    // layout and an accessibility action. Only honor what the user saw.
    func command(for kind: AccessKind) -> () -> Void {
        let target = targetID
        let offered = step(kind)
        return { [weak self] in
            guard let self, let offered, kind != .accessibility || targetID == target else { return }
            _ = check(kind)
            guard step(kind) == offered, kind != .accessibility || targetID == target else { return }
            perform(offered, for: kind)
        }
    }

    private func perform(_ offered: Step, for kind: AccessKind) {
        focus = kind
        message = nil
        switch offered {
        case .settings, .manage:
            openSettings(kind)
        case .request, .testRead:
            requested.insert(kind)
            let target = kind == .accessibility ? targetID : nil
            provider.request(kind, target: target)
            let latest = check(kind)
            guard focus == kind, kind != .accessibility || targetID == target else { return }
            if offered == .testRead, latest == .system || latest == .ask {
                message = String(localized: "已测试读取，测试内容未写入历史。当前仍为「\(L10n.text(latest.rawValue))」。")
            } else if kind == .accessibility && latest == .unavailable {
                message = String(localized: "正在自动复查。若没有看到系统提示，请打开设置，允许 AndThen 控制所需应用。")
            }
        }
    }
    func openSettings(_ kind: AccessKind) {
        focus = kind
        requested.insert(kind)
        if provider.open(kind) {
            if kind == .accessibility && supportsTargets {
                message =
                    String(localized: "在 System & App Protection Override 中点 AndThen 旁的 ⓘ，或用 ＋ 添加它。用 Choose Apps 多选常用应用，或在了解风险后选择全局控制。")
            } else {
                message = String(localized: "在「\(L10n.text(kind.rawValue))」中允许 AndThen。这里会自动复查。")
            }
        } else {
            message = String(localized: "未能打开系统设置，请稍后重试。")
        }
    }
    func monitor() async {
        while !Task.isCancelled {
            refresh()
            do { try await Task.sleep(for: .milliseconds(1100)) } catch { return }
        }
    }
}

struct AccessRows: View {
    @ObservedObject var permissions: Permissions
    var offerRestart: (() -> Void)?
    var body: some View {
        ForEach(AccessKind.allCases) { kind in
            let isControl = kind == .accessibility && permissions.supportsTargets
            let focused = permissions.focus == kind
            let title = isControl ? permissions.targetName.map { String(localized: "控制「\($0)」") } ?? String(localized: "控制 Mac 与应用") : L10n.text(kind.rawValue)
            VStack(alignment: .leading, spacing: 8) {
                HStack(spacing: 10) {
                    Image(systemName: kind.icon).font(.title3).frame(width: 22)
                        .foregroundStyle(focused ? Color.accentColor : .secondary)
                        .accessibilityHidden(true)
                    VStack(alignment: .leading, spacing: 3) {
                        Text(title).fontWeight(focused ? .semibold : .medium)
                            .foregroundStyle(focused ? Color.accentColor : .primary)
                            .lineLimit(2).truncationMode(.middle).help(title)
                        Text(isControl ? String(localized: "用于划词、专用复制和直接粘贴。普通复制记录无需此权限。") : kind.usage)
                            .font(.callout).foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }.frame(maxWidth: .infinity, alignment: .leading)
                    if let status = permissions.state[kind] {
                        indicator(status, for: kind).fixedSize()
                    }
                    if let label = permissions.label(kind) {
                        Button(label, action: permissions.command(for: kind)).fixedSize().controlSize(.small)
                            .accessibilityLabel(title + "，" + label)
                    }
                }
                if isControl && permissions.state[kind] != .allowed {
                    VStack(alignment: .leading, spacing: 4) {
                        Text("可一次选择多个常用应用，也可允许控制整台 Mac。全局控制可能访问所有应用和敏感数据，系统会要求逐项确认五类风险，最终只开启一项权限。")
                            .foregroundStyle(.secondary)
                        Link("了解 Apple 的权限说明", destination: URL(string: "https://support.apple.com/en-us/149699")!)
                            .foregroundStyle(Color.accentColor)
                    }.font(.callout).fixedSize(horizontal: false, vertical: true).padding(.leading, 32)
                }
                if focused, let message = permissions.message {
                    Text(message).font(.callout).fixedSize(horizontal: false, vertical: true)
                        .padding(.leading, 32)
                    if kind == .paste, permissions.state[.paste] == .system {
                        Button("打开粘贴设置…") { permissions.openSettings(.paste) }
                            .buttonStyle(.link).controlSize(.small).padding(.leading, 32)
                    }
                } else if focused && kind == .accessibility && permissions.state[kind] == .allowed {
                    Text("请回到原应用，重新选择文字或定位光标，再使用快捷键。")
                        .font(.callout).foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true).padding(.leading, 32)
                }
                if kind == .screen, permissions.needsRestartOption, let offerRestart {
                    HStack {
                        Text("已打开屏幕录制开关，仍未生效？").font(.callout).foregroundStyle(.secondary)
                        Spacer()
                        Button("重启 AndThen…", action: offerRestart).controlSize(.small)
                    }.padding(.leading, 32)
                }
            }.padding(.vertical, 2).id(kind)
        }
    }

    @ViewBuilder private func indicator(_ status: AccessStatus, for kind: AccessKind) -> some View {
        if kind == .screen && permissions.screenDeclined {
            Text("本次访问被拒绝").foregroundStyle(.orange)
        } else if status == .allowed {
            HStack(spacing: 5) {
                Image(systemName: "checkmark.circle.fill").foregroundStyle(.green).accessibilityHidden(true)
                Text(kind == .accessibility && permissions.supportsTargets && permissions.targetID == nil
                    ? "全部应用" : "已允许")
            }
        } else {
            Text(L10n.text(status.rawValue)).foregroundStyle(.secondary)
        }
    }
}

struct AccessWindow: View {
    let workspace: Workspace
    @ObservedObject var permissions: Permissions
    @ObservedObject var prefs: Preferences
    var body: some View {
        AccessGuide(
            permissions: permissions, historyEnabled: prefs.record,
            enableHistory: workspace.enableHistory, close: workspace.accessHost.close,
            resume: { action in
                Task {
                    try? await Task.sleep(for: .milliseconds(250))
                    workspace.fire(action.rawValue)
                }
            }, restart: { workspace.restart(recheck: true) })
    }
}

struct AccessGuide: View {
    @ObservedObject var permissions: Permissions
    let historyEnabled: Bool
    let enableHistory: () -> Void
    let close: () -> Void
    let resume: (GlobalAction) -> Void
    let restart: () -> Void
    @State private var confirmRestart = false
    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 6) {
                Text("选择要启用的功能").font(.title2.bold())
                Text("仅需允许用到的权限。从系统设置返回后，AndThen 会自动复查。")
                    .foregroundStyle(.secondary)
            }.padding(.horizontal, 22).padding(.top, 6).padding(.bottom, 8)
            ScrollViewReader { proxy in
                Form {
                    Section {
                        AccessRows(permissions: permissions, offerRestart: { confirmRestart = true })
                    }
                    if permissions.canEnableHistory && !historyEnabled {
                        Section {
                            LabeledContent("自动记录已关闭") {
                                Button("开启剪贴板记录…", action: enableHistory)
                            }
                        }
                    }
                }.formStyle(.grouped)
                    .onChange(of: permissions.focus, initial: true) { _, kind in
                        if let kind { proxy.scrollTo(kind) }
                    }
                    .onChange(of: permissions.targetID) {
                        if permissions.focus == .accessibility { proxy.scrollTo(AccessKind.accessibility) }
                    }
                    .onChange(of: permissions.message) { _, message in
                        if message != nil, let kind = permissions.focus { proxy.scrollTo(kind) }
                    }
            }
            Divider()
            HStack {
                Button("重新检查", systemImage: "arrow.clockwise") { permissions.refresh() }
                Spacer()
                if let action = permissions.screenContinuation {
                    Button((permissions.screenDeclined ? String(localized: "重试") : String(localized: "继续")) + action.label) {
                        guard permissions.confirmContinuation(action) else { return }
                        close()
                        resume(action)
                    }.buttonStyle(.borderedProminent)
                }
                Button("完成", action: close).keyboardShortcut(.cancelAction)
            }.padding(16)
        }
        .task { await permissions.monitor() }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            permissions.refresh()
        }
        .alert("保存并重启 AndThen？", isPresented: $confirmRestart) {
            Button("取消", role: .cancel) {}
            Button("重启", action: restart)
        } message: {
            Text("笔记和贴窗会先保存。请先保留未发送的输入，重启后会重新检查权限。")
        }
    }
}
