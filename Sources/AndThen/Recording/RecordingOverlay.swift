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
    let setup: RecordingSetup
    @ObservedObject var commands: RecordingCommands
    let onMessage: (String) -> Void
    let onBack: () -> Void
    let onClose: () -> Void
    private var availableWidth: CGFloat { RecordingPlacement.visibleArea(on: screen).width }
    private var screen: CaptureScreen { setup.screen }
    private var draft: RecordingDraft { setup.draft }
    private var plan: RecordingPlan? { setup.plan() }

    private var target: some View {
        HStack(spacing: 3) {
            ToolbarIconButton(String(localized: "关闭录屏和截图"), "xmark", action: onClose)
            ToolbarIconButton(String(localized: "返回截图"), "chevron.backward", shortcut: "Esc", action: onBack)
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
                        Text(plan.includePins ? "移动或缩放会停止录制" : "移出本屏或关闭会停止录制")
                            .font(.caption).foregroundStyle(.secondary)
                    }
                    .lineLimit(1)
                    .minimumScaleFactor(0.9)
                    .frame(width: 186)
                    .accessibilityElement(children: .combine)
                    .help(plan.includePins ? "移动或缩放窗口会停止录制" : "移出本屏或关闭窗口会停止录制")
                } else {
                    size.padding(.horizontal, 5).help("录制实时画面，截图标注和遮挡不会录入")
                }
            }
        }
    }

    private var controls: some View {
        HStack(spacing: 3) {
            Group {
                ToolbarIconButton(String(localized: "系统声音"), draft.system ? "speaker.wave.2.fill" : "speaker.slash", selected: draft.system) {
                    draft.system.toggle()
                }
                ToolbarIconButton(draft.denied ? String(localized: "打开麦克风设置…") : String(localized: "麦克风"),
                                  draft.denied ? "mic.badge.xmark" : draft.mic ? "mic.fill" : "mic.slash",
                                  selected: draft.mic) {
                    draft.toggleInlineMic(onMessage: onMessage)
                }.disabled(draft.requesting != nil)
                ToolbarIconButton(String(localized: "录制光标"), draft.showsCursor ? "cursorarrow" : "cursorarrow.slash",
                                  selected: draft.showsCursor) {
                    draft.showsCursor.toggle()
                }
                ToolbarIconButton(String(localized: "包含贴窗"), draft.include ? "pin.fill" : "pin.slash", selected: draft.include) {
                    draft.include.toggle()
                }
                ToolbarIconButton(draft.folderError ?? draft.destination.path, draft.folderError == nil ? "folder" : "folder.badge.questionmark") {
                    draft.chooseFolder()
                }
                .accessibilityLabel("更改本次录屏的保存位置")
            }.disabled(draft.checking != nil)
            RecordingSnapshotButton(commands: commands)
            Button(action: commands.toggleRecording) {
                HStack(spacing: 5) {
                    Group {
                        if draft.checking != nil { ProgressView().controlSize(.small) }
                        else { Image(systemName: "record.circle") }
                    }.frame(width: 16, height: 16)
                    Text(availableWidth < 525 ? "录制" : "开始录制")
                }.fixedSize()
            }
            .keyboardShortcut(.defaultAction).buttonStyle(.borderedProminent).tint(.red)
            .toolbarTooltip(String(localized: "开始录制"), shortcut: commands.toggle?.description ?? "")
            .disabled(!commands.canToggle)
            .padding(.leading, 3)
        }
    }

    var body: some View {
        // The overlay measures once. Keep both window modes the same width
        // and move the controls to a second row on narrow displays.
        Group {
            if availableWidth < (draft.kind == .window ? 610 : 490) {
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
            if denied { onMessage(RecordingIssue.mic.localizedDescription + String(localized: "再点麦克风可打开系统设置。")) }
        }
        .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in
            draft.checkMic()
        }
    }
}

struct RecordingSnapshotButton: View {
    @ObservedObject var commands: RecordingCommands

    var body: some View {
        ToolbarIconButton(String(localized: "截取当前范围并保存到资料库"), commands.saved ? "checkmark" : "camera",
                          selected: commands.saved, shortcut: commands.snapshot?.description ?? "",
                          action: commands.takeSnapshot)
            .disabled(!commands.canSnapshot)
    }
}

struct RecordingStopBar: View {
    let progress: RecordingProgress
    @ObservedObject var commands: RecordingCommands

    var body: some View {
        HStack(spacing: 8) {
            Group {
                if progress.saving { ProgressView().controlSize(.small) }
                else { Circle().fill(.red).frame(width: 8, height: 8) }
            }.frame(width: 16, height: 16)
            Text(verbatim: progress.status).font(.callout.weight(.medium).monospacedDigit())
                .lineLimit(1).frame(width: 119, alignment: .leading)
            RecordingSnapshotButton(commands: commands)
            Button(action: commands.toggleRecording) {
                Label("停止", systemImage: "stop.fill")
                    .font(.callout.weight(.semibold)).foregroundStyle(.white)
                    .padding(.horizontal, 12).frame(height: 30)
                    .background(progress.saving ? Color.secondary : .red, in: Capsule())
                    .contentShape(Capsule())
            }
            .buttonStyle(.plain)
            .toolbarTooltip(String(localized: "停止录制"), shortcut: commands.toggle?.description ?? "")
            .disabled(!commands.canToggle)
        }
        .padding(.leading, 13).padding(.trailing, 5).frame(height: 40)
        .floatingToolbar(radius: 20)
    }
}
