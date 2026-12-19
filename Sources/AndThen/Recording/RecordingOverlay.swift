import AppKit
import Combine
import SwiftUI

enum RecordingPlacement {
    static func outline(around bounds: CGRect, on screen: CGRect) -> CGRect {
        // Only move the edges that run out of display space. The capture
        // rectangle stays unchanged and the status-level panel stays excluded.
        bounds.insetBy(dx: -3, dy: -3).intersection(screen)
    }

    @MainActor static func visibleArea(on screen: CaptureScreen) -> CGRect {
        NSScreen.screens.first { $0.frame == screen.frame }?.visibleFrame ?? screen.frame
    }

    static func toolbar(_ size: CGSize, around box: CGRect, in area: CGRect) -> CGRect {
        let gap: CGFloat = 10
        let x = box.midX - size.width / 2
        let y = box.midY - size.height / 2
        let positions = [
            CGPoint(x: x, y: box.minY - gap - size.height),
            CGPoint(x: x, y: box.maxY + gap),
            CGPoint(x: box.maxX + gap, y: y),
            CGPoint(x: box.minX - gap - size.width, y: y)
        ]
        for origin in positions {
            let frame = Placement.fit(CGRect(origin: origin, size: size), in: area)
            if !frame.intersects(box.insetBy(dx: -5, dy: -5)) { return frame }
        }
        // Full display or nearly edge to edge. The stream excludes the panel.
        return Placement.fit(CGRect(x: x, y: area.minY + gap, width: size.width, height: size.height), in: area)
    }
}

@MainActor final class RecordingOverlay {
    private let outline = CapturePanel(frame: .zero, level: 1)
    let bar: ToolPanel
    private let screen: CaptureScreen
    private var bounds: CGRect
    private let size: CGSize

    init<V: View>(screen: CaptureScreen, bounds: CGRect, preparing: Bool, content: V) {
        self.screen = screen
        self.bounds = bounds
        bar = ToolPanel(key: preparing)
        let host = NSHostingView(rootView: content.fixedSize())
        size = host.fittingSize
        bar.contentView = host
        bar.isMovableByWindowBackground = !preparing
        bar.hidesOnDeactivate = false
        outline.ignoresMouseEvents = true
        outline.hasShadow = false
        let view = NSView()
        view.wantsLayer = true
        view.layer?.borderWidth = 2
        view.layer?.borderColor = (preparing ? NSColor.controlAccentColor : NSColor.systemRed).cgColor
        view.layer?.cornerRadius = 3
        outline.contentView = view
        place()
        outline.orderFrontRegardless()
        bar.presentFloatingControls()
        if preparing { bar.makeKey() }
    }

    func follow(_ rect: CGRect) {
        guard rect != bounds else { return }
        bounds = rect
        place()
    }

    private func place() {
        let area = RecordingPlacement.visibleArea(on: screen)
        let bounds = screen.alignedFrame(self.bounds)
        outline.setFrame(RecordingPlacement.outline(around: bounds, on: screen.frame), display: true)
        bar.setFrame(RecordingPlacement.toolbar(size, around: bounds, in: area), display: true)
    }

    func close() {
        bar.delegate = nil
        bar.orderOut(nil)
        bar.contentView = nil
        bar.close()
        outline.close()
    }
}

struct RecordingSetupBar: View {
    @Bindable var draft: RecordingDraft
    let screen: CaptureScreen
    let bounds: CGRect
    let ownerPID: pid_t?
    let onMessage: (String) -> Void
    let onCancel: () -> Void
    let onStart: (RecordingPlan, URL) -> Void

    private var plan: RecordingPlan? {
        var owners: [CGWindowID: pid_t] = [:]
        if let id = draft.window?.id, let ownerPID { owners[id] = ownerPID }
        return draft.plan(for: screen, bounds: bounds, owners: owners)
    }

    private var target: some View {
        HStack(spacing: 3) {
            ToolbarIconButton("返回截图", "chevron.backward", shortcut: "Esc", action: onCancel)
                .keyboardShortcut(.cancelAction)
            if let plan {
                let pixels = plan.outputPixels
                let size = Text(verbatim: "\(pixels.width) × \(pixels.height)").font(.callout.monospacedDigit())
                if plan.kind == .window {
                    VStack(spacing: 0) {
                        HStack(spacing: 7) {
                            Text(plan.includePins ? "固定范围" : "跟随窗口").font(.callout.weight(.semibold))
                            size
                        }
                        Text(plan.includePins ? "移动或缩放窗口会停止录制" : "移出本屏或关闭窗口会停止录制")
                            .font(.caption).foregroundStyle(.secondary)
                    }
                    .frame(width: 156)
                    .accessibilityElement(children: .combine)
                } else {
                    size.padding(.horizontal, 5).help("录制实时画面，截图标注和遮挡不会录入")
                }
            }
        }
    }

    private func begin() {
        if let plan { draft.begin(plan, onStart: onStart) }
    }

    private var controls: some View {
        HStack(spacing: 3) {
            Group {
                ToolbarIconButton("系统声音", draft.system ? "speaker.wave.2.fill" : "speaker.slash", selected: draft.system) {
                    draft.system.toggle()
                }
                ToolbarIconButton(draft.denied ? "打开麦克风设置…" : "麦克风",
                                  draft.denied ? "mic.badge.xmark" : draft.mic ? "mic.fill" : "mic.slash",
                                  selected: draft.mic) {
                    draft.toggleInlineMic(onMessage: onMessage)
                }.disabled(draft.requesting != nil)
                ToolbarIconButton("录制光标", draft.showsCursor ? "cursorarrow" : "cursorarrow.slash",
                                  selected: draft.showsCursor) {
                    draft.showsCursor.toggle()
                }
                ToolbarIconButton("包含贴窗", draft.include ? "pin.fill" : "pin.slash", selected: draft.include) {
                    draft.include.toggle()
                }
                ToolbarIconButton(draft.folderError ?? draft.destination.path, draft.folderError == nil ? "folder" : "folder.badge.questionmark") {
                    draft.chooseFolder()
                }
                .accessibilityLabel("更改本次录屏的保存位置")
            }.disabled(draft.checking != nil)
            RecordingSnapshotButton(draft: draft, plan: plan)
                .disabled(draft.checking != nil)
            Button(action: begin) {
                HStack(spacing: 5) {
                    Group {
                        if draft.checking != nil { ProgressView().controlSize(.small) }
                        else { Image(systemName: "record.circle") }
                    }.frame(width: 16, height: 16)
                    Text("开始录制")
                }
            }
            .keyboardShortcut(.defaultAction).buttonStyle(.borderedProminent).tint(.red)
            .modifier(RecordingToggleShortcut(shortcuts: draft.recordingShortcuts, title: "开始录制", action: begin))
            .disabled(plan == nil || draft.requesting != nil || draft.checking != nil)
            .padding(.leading, 3)
        }
    }

    var body: some View {
        // The overlay measures once. Keep both window modes the same width
        // and move the controls to a second row on narrow displays.
        Group {
            if RecordingPlacement.visibleArea(on: screen).width < (draft.kind == .window ? 515 : 445) {
                VStack(spacing: 4) { target; controls }
            } else {
                HStack(spacing: 3) {
                    target
                    Divider().frame(height: 17)
                    controls
                }
            }
        }
        .padding(5).floatingToolbar(radius: 20)
        .onChange(of: draft.folderError) { _, message in
            if let message { onMessage(message) }
        }
        .onChange(of: draft.denied) { _, denied in
            if denied { onMessage(RecordingIssue.mic.localizedDescription + "再点麦克风可打开系统设置。") }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            draft.checkMic()
        }
    }
}

/// Each bar gets its own channel, so a closing chooser cannot respond to
/// shortcuts intended for the recording that replaces it.
@MainActor final class RecordingShortcuts: ObservableObject {
    @Published var snapshot: Shortcut?
    @Published var toggle: Shortcut?
    let snapshotPresses = PassthroughSubject<Void, Never>()
    let togglePresses = PassthroughSubject<Void, Never>()
}

struct RecordingToggleShortcut: ViewModifier {
    @Environment(\.isEnabled) private var enabled
    @ObservedObject var shortcuts: RecordingShortcuts
    let title: String
    let action: () -> Void

    func body(content: Content) -> some View {
        content
            .toolbarTooltip(title, shortcut: shortcuts.toggle?.description ?? "")
            .onReceive(shortcuts.togglePresses) { if enabled { action() } }
    }
}

struct RecordingSnapshotButton: View {
    private enum Phase { case ready, capturing, saved }
    @State private var state = Phase.ready
    @Environment(\.isEnabled) private var enabled
    @ObservedObject private var shortcut: RecordingShortcuts
    private let action: (() async -> Bool)?

    init(shortcut: RecordingShortcuts, action: @escaping () async -> Bool) {
        self.shortcut = shortcut
        self.action = action
    }

    init(draft: RecordingDraft, plan: RecordingPlan?) {
        shortcut = draft.recordingShortcuts
        if let plan, let snapshot = draft.onSnapshot {
            action = { await snapshot(plan) }
        } else {
            action = nil
        }
    }

    private func takeSnapshot() {
        guard enabled, let action, state != .capturing else { return }
        state = .capturing
        Task.immediate { state = await action() ? .saved : .ready }
    }

    var body: some View {
        ToolbarIconButton("截取当前范围并保存到资料库", state == .saved ? "checkmark" : "camera",
                          selected: state == .saved, shortcut: shortcut.snapshot?.description ?? "",
                          action: takeSnapshot)
        .disabled(action == nil || state == .capturing)
        .onReceive(shortcut.snapshotPresses) { takeSnapshot() }
        .task(id: state) {
            guard state == .saved else { return }
            try? await Task.sleep(for: .milliseconds(850))
            if !Task.isCancelled, state == .saved { state = .ready }
        }
    }
}

@MainActor @Observable final class RecordingProgress {
    let recordingShortcuts = RecordingShortcuts()
    var status = "准备录制…"
    var saving = false
    var canSnapshot = false
}

struct RecordingStopBar: View {
    let progress: RecordingProgress
    let snapshot: () async -> Bool
    let stop: () -> Void

    var body: some View {
        HStack(spacing: 8) {
            Group {
                if progress.saving { ProgressView().controlSize(.small) }
                else { Circle().fill(.red).frame(width: 8, height: 8) }
            }.frame(width: 16, height: 16)
            Text(verbatim: progress.status).font(.callout.weight(.medium).monospacedDigit())
                .lineLimit(1).frame(width: 119, alignment: .leading)
            RecordingSnapshotButton(shortcut: progress.recordingShortcuts, action: snapshot)
                .disabled(progress.saving || !progress.canSnapshot)
            Button(action: stop) {
                Label("停止", systemImage: "stop.fill")
                    .font(.callout.weight(.semibold)).foregroundStyle(.white)
                    .padding(.horizontal, 12).frame(height: 30)
                    .background(progress.saving ? Color.secondary : .red, in: Capsule())
                    .contentShape(Capsule())
            }
            .buttonStyle(.plain)
            .modifier(RecordingToggleShortcut(shortcuts: progress.recordingShortcuts, title: "停止录制", action: stop))
            .disabled(progress.saving)
        }
        .padding(.leading, 13).padding(.trailing, 5).frame(height: 40)
        .floatingToolbar(radius: 20)
    }
}
