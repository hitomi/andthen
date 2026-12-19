import SwiftUI

@MainActor @Observable final class RecordingDirectorySettings {
    private let defaults: UserDefaults
    private let defaultFolder: URL?
    private(set) var path: String
    private(set) var error: String?
    private(set) var checking: Task<Void, Never>?

    init(defaults: UserDefaults, defaultFolder: URL?) {
        self.defaults = defaults
        self.defaultFolder = defaultFolder
        path = defaults.object(forKey: RecordingLocation.key) as? String ?? ""
        if (try? RecordingLocation(defaults: defaults, defaultFolder: defaultFolder)) == nil {
            error = String(localized: "原保存位置无效，请重新选择或恢复默认。")
        }
    }

    var label: String {
        if !path.isEmpty { return (path as NSString).abbreviatingWithTildeInPath }
        return defaultFolder == nil ? String(localized: "影片 / AndThen") : String(localized: "临时资料库")
    }
    var fullPath: String {
        path.isEmpty ? (defaultFolder ?? RecordingLocation.defaultFolder).path : path
    }

    func cancel() {
        checking?.cancel()
        checking = nil
    }

    func reset() {
        cancel()
        defaults.removeObject(forKey: RecordingLocation.key)
        path = ""
        error = nil
    }

    func choose(_ url: URL, deadline: Duration = .seconds(8)) {
        cancel()
        error = nil
        let expires = ContinuousClock.now.advanced(by: deadline)
        checking = Task { [weak self] in
            let valid = await RecordingDeadline.run(until: expires) {
                (try? RecordingLocation.validate(url)) != nil
            }
            guard !Task.isCancelled, let self else { return }
            checking = nil
            switch valid {
            case true:
                defaults.set(url.path, forKey: RecordingLocation.key)
                path = url.path
                error = nil
            case false: error = String(localized: "目录不可写，原保存位置未改变。请接回磁盘或选择其他位置。")
            case nil: error = String(localized: "检查目录超时，原保存位置未改变。请重试或选择其他位置。")
            }
        }
    }
}

struct RecordingSettingsView: View {
    @State private var settings: RecordingDirectorySettings

    let onIssue: (String?) -> Void

    init(defaults: UserDefaults = .standard, defaultFolder: URL? = nil, onIssue: @escaping (String?) -> Void) {
        self.onIssue = onIssue
        _settings = State(initialValue: RecordingDirectorySettings(defaults: defaults, defaultFolder: defaultFolder))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 8) {
                Label("录屏保存位置", systemImage: "video").fixedSize()
                Spacer(minLength: 0)
                Text(verbatim: settings.label)
                    .lineLimit(1).truncationMode(.middle).foregroundStyle(.secondary)
                    .help(settings.fullPath).accessibilityValue(settings.fullPath)
                if settings.checking != nil {
                    ProgressView().controlSize(.small).accessibilityLabel("正在检查保存位置")
                }
                Button("选择…") {
                    let dialog = NSOpenPanel()
                    dialog.canChooseDirectories = true
                    dialog.canChooseFiles = false
                    dialog.canCreateDirectories = true
                    dialog.allowsMultipleSelection = false
                    dialog.prompt = String(localized: "选取录屏目录")
                    if dialog.runModal() == .OK, let url = dialog.url { settings.choose(url) }
                }.fixedSize()
                Button("恢复默认") { settings.reset() }.fixedSize()
                    .disabled(settings.path.isEmpty && settings.error == nil && settings.checking == nil)
            }
        }
        .onChange(of: settings.error, initial: true) { _, issue in onIssue(issue) }
        .onDisappear { settings.cancel() }
    }
}

extension RecordingDraft {
    func chooseFolder() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        panel.prompt = String(localized: "选作本次录屏目录")
        if panel.runModal() == .OK, let url = panel.url {
            destination = url
        }
    }
}

/// Interpolate only the mask and its outline. Hover never changes the clicked
/// target or the encoded bounds, and the frozen image stays stationary.
struct RecordingHighlight: View, Animatable {
    var rect: CGRect

    var animatableData: AnimatablePair<CGPoint.AnimatableData, CGSize.AnimatableData> {
        get { AnimatablePair(rect.origin.animatableData, rect.size.animatableData) }
        set {
            rect.origin.animatableData = newValue.first
            rect.size.animatableData = newValue.second
        }
    }

    var body: some View {
        GeometryReader { proxy in
            Path { path in
                path.addRect(CGRect(origin: .zero, size: proxy.size))
                path.addRect(rect)
            }.fill(.black.opacity(0.38), style: FillStyle(eoFill: true))
            Rectangle().strokeBorder(.white, lineWidth: 1.25)
                .frame(width: rect.width, height: rect.height)
                .offset(x: rect.minX, y: rect.minY)
        }
    }
}

struct RecordingChooser: View {
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    let desktop: FrozenDesktop
    let setup: RecordingSetup
    let windowNames: [CGWindowID: String]
    @ObservedObject var commands: RecordingCommands
    let onCancel: () -> Void
    private var draft: RecordingDraft { setup.draft }
    private var windowOwners: [CGWindowID: pid_t] { setup.owners }
    @State private var hover: CaptureWindow?
    @GestureState private var choosing = false
    @GestureState private var dragRegion: CGRect?
    private var kind: RecordingKind { draft.kind }
    private var loading: Bool { draft.checking != nil }

    private var displayIndex: Int { setup.displayIndex }
    private var display: FrozenDisplay { desktop.displays[displayIndex] }
    private var choices: [CaptureWindow] { setup.choices }
    private var selected: CGRect? {
        if kind == .region, let dragRegion { return dragRegion }
        return draft.bounds(on: display.screen)
    }
    private var plan: RecordingPlan? { setup.plan(preview: kind == .region ? dragRegion : nil) }
    private var rangeLabel: String {
        switch kind {
        case .display: return String(localized: "录制整块显示器")
        case .region: return selected == nil ? String(localized: "在预览中拖动框选区域") : String(localized: "重新拖动可更改区域")
        case .window:
            guard let target = draft.window ?? hover else {
                return choices.isEmpty ? String(localized: "此显示器没有可录制的窗口") : String(localized: "单击预览或选择窗口")
            }
            guard choices.contains(where: { $0.id == target.id && $0.frame == target.frame }) else {
                if !display.screen.frame.contains(target.frame) { return String(localized: "窗口须完整位于同一屏内") }
                if target.frame.width < 16 || target.frame.height < 16 { return String(localized: "窗口至少需要 16 × 16 点") }
                return String(localized: "窗口不可用，请重新选择")
            }
            let name = windowNames[target.id] ?? String(localized: "窗口")
            return draft.window == nil ? String(localized: "单击选择 · ") + name : String(localized: "已选择 · ") + name
        }
    }

    @ViewBuilder private var rangeControl: some View {
        if kind == .window && !choices.isEmpty {
            let source = display.screen
            ToolbarMenu(rangeLabel + String(localized: "。按窗口大小和左上角位置区分同名窗口。")) {
                ForEach(choices, id: \.id) { window in
                    let x = Int(window.frame.minX - source.frame.minX)
                    let y = Int(source.frame.maxY - window.frame.maxY)
                    let dimensions = String(localized: "\(Int(window.frame.width)) × \(Int(window.frame.height)) 点")
                    let title = "\(windowNames[window.id] ?? String(localized: "窗口")) · \(dimensions) · (\(x), \(y))"
                    Button {
                        guard kind == .window, !loading, !choosing, display.screen == source else { return }
                        hover = nil
                        draft.window = window
                    } label: {
                        if draft.window?.id == window.id { Label(title, systemImage: "checkmark") }
                        else { Text(verbatim: title) }
                    }
                }
            } label: {
                Text(verbatim: rangeLabel).lineLimit(1).truncationMode(.middle).frame(maxWidth: 156, alignment: .leading)
            }
            .frame(maxWidth: 185, alignment: .leading)
            .disabled(loading || choosing)
            .accessibilityLabel("选择录制窗口")
            .accessibilityValue(rangeLabel)
        } else {
            Text(verbatim: rangeLabel).lineLimit(1).truncationMode(.middle).help(rangeLabel)
        }
    }

    private func preview(_ size: CGSize) -> some View {
        let frame = display.screen.frame
        let map = RecordingPreview(frame: frame, available: size)
        let w = map.size.width
        let h = map.size.height
        func target(at point: CGPoint) -> CaptureWindow? {
            map.target(at: point, windows: desktop.windows, owners: windowOwners)
        }
        // Return always confirms the clicked window, never a transient hover target.
        let highlight = selected ?? (kind == .window ? hover?.frame : nil)
        return ZStack(alignment: .topLeading) {
            Image(decorative: display.frame(draft.include), scale: 1).resizable()
            if let highlight, !highlight.intersection(frame).isEmpty {
                let rect = map.local(highlight.intersection(frame))
                RecordingHighlight(rect: rect)
                    .animation(
                        reduceMotion || kind != .window ? nil
                            : .timingCurve(0.22, 0.74, 0.22, 1, duration: 0.135),
                        value: draft.window?.id ?? hover?.id)
            }
            if kind == .window, let window = draft.window, let hover, hover.id != window.id,
                !hover.frame.intersection(frame).isEmpty
            {
                let rect = map.local(hover.frame.intersection(frame))
                Rectangle().strokeBorder(
                    .white.opacity(0.8), style: StrokeStyle(lineWidth: 1, dash: [4, 3])
                )
                .frame(width: rect.width, height: rect.height).offset(x: rect.minX, y: rect.minY)
            }
        }.frame(width: w, height: h).clipped().contentShape(Rectangle())
            .onContinuousHover { phase in
                guard kind == .window else { return }
                if case .active(let point) = phase {
                    let candidate = target(at: point)
                    if candidate?.id != hover?.id { hover = candidate }
                } else {
                    hover = nil
                }
            }
            .gesture(
                DragGesture(minimumDistance: 0)
                    .updating($choosing) { _, active, _ in active = kind != .display }
                    .updating($dragRegion) { value, rect, _ in
                        if kind == .region {
                            rect = map.region(from: value.startLocation, to: value.location)
                        }
                    }
                    .onEnded { value in
                        if kind == .region {
                            draft.region = map.region(from: value.startLocation, to: value.location)
                        } else if kind == .window {
                            draft.window = target(at: value.location)
                        }
                    }
            )
            .frame(width: size.width, height: size.height)
    }
    private var destinationPicker: some View {
        let path = (draft.destination.path as NSString).abbreviatingWithTildeInPath
        return HStack(spacing: 8) {
            Button(action: draft.chooseFolder) {
                HStack(spacing: 5) {
                    Image(systemName: "folder").foregroundStyle(Color.accentColor)
                    Text(draft.destination.lastPathComponent.isEmpty ? path : draft.destination.lastPathComponent)
                        .lineLimit(1).truncationMode(.middle)
                    Image(systemName: "chevron.down").font(.caption2.weight(.semibold))
                }
            }
            .buttonStyle(.plain).disabled(loading)
            .accessibilityLabel("更改本次录屏的保存位置").accessibilityValue(path)
            .help(String(localized: "更改本次录屏的保存位置 · ") + path)
            if loading {
                ProgressView().controlSize(.small)
                Text("正在检查保存位置…")
            }
        }
    }

    private func option(_ title: String, on: String, off: String, value: Binding<Bool>) -> some View {
        Toggle(isOn: value) {
            Label {
                Text(title)
            } icon: {
                Image(systemName: value.wrappedValue ? on : off)
                    .frame(width: 17).contentTransition(.symbolEffect(.replace))
            }
            .font(.callout.weight(.medium))
            .padding(.horizontal, 5).frame(height: 30)
            .foregroundStyle(value.wrappedValue ? Color.accentColor : Color.primary)
            .background(value.wrappedValue ? Color.accentColor.opacity(0.12) : .clear, in: Capsule())
            .contentShape(Capsule())
        }
        .toggleStyle(.button).buttonStyle(.plain).fixedSize()
        .toolbarTooltip((value.wrappedValue ? String(localized: "关闭") : String(localized: "开启")) + title, accessibilityTitle: title)
    }

    private var options: some View {
        @Bindable var draft = draft
        return HStack(spacing: 1) {
            option(String(localized: "系统声音"), on: "speaker.wave.2.fill", off: "speaker.slash", value: $draft.system)
            option(String(localized: "麦克风"), on: "mic.fill", off: "mic.slash",
                   value: Binding(get: { draft.mic }, set: { draft.setMic($0) }))
                .disabled(draft.requesting != nil)
            Divider().frame(height: 15).padding(.horizontal, 3)
            option(String(localized: "录制光标"), on: "cursorarrow", off: "cursorarrow.slash", value: $draft.showsCursor)
            option(String(localized: "包含贴窗"), on: "pin.fill", off: "pin.slash", value: $draft.include)
                .help("本次录制期间新开的贴窗也遵循此设置")
        }.disabled(loading).padding(4).floatingToolbar().fixedSize()
    }

    private var controls: some View {
        HStack(spacing: 8) {
            Button("取消") {
                draft.cancel()
                onCancel()
            }.keyboardShortcut(.cancelAction).buttonStyle(.bordered).fixedSize()
            Spacer(minLength: 0)
            ViewThatFits(in: .horizontal) {
                options.labelStyle(.titleAndIcon)
                options.labelStyle(.iconOnly)
            }
            Spacer(minLength: 0)
            RecordingSnapshotButton(commands: commands)
            Button("开始录制", systemImage: "record.circle", action: commands.toggleRecording)
                .keyboardShortcut(.defaultAction)
                .buttonStyle(.borderedProminent).tint(.red).fixedSize()
                .toolbarTooltip(String(localized: "开始录制"), shortcut: commands.toggle?.description ?? "")
                .disabled(!commands.canToggle || choosing)
        }.controlSize(.large)
    }

    var body: some View {
        @Bindable var draft = draft
        return VStack(spacing: 12) {
            HStack {
                Picker("录制范围", selection: $draft.kind) {
                    ForEach(RecordingKind.allCases) { item in
                        Label(L10n.text(item.rawValue), systemImage: item.symbol).tag(item)
                    }
                }.labelsHidden().pickerStyle(.segmented).fixedSize().onChange(of: kind) { hover = nil }
                Spacer()
                Picker("选择屏幕", selection: Binding(
                    get: { displayIndex },
                    set: { index in
                        guard index != displayIndex, desktop.displays.indices.contains(index) else { return }
                        hover = nil
                        draft.selectDisplay(desktop.displays[index].screen)
                    })
                ) {
                    ForEach(desktop.displays.indices, id: \.self) { index in
                        let size = desktop.displays[index].image.captureSize
                        Text(verbatim: String(localized: "显示器 \(index+1) · \(Int(size.width)) × \(Int(size.height))")).tag(index)
                    }
                }.labelsHidden().fixedSize()
            }
            .disabled(loading || choosing)
            GeometryReader { geo in preview(geo.size) }
                .allowsHitTesting(!loading)
                .background(.black.opacity(0.08), in: RoundedRectangle(cornerRadius: 10)).clipShape(
                    RoundedRectangle(cornerRadius: 10))
                .floatingFeedback(draft.folderError, persistent: true)
                .overlay(alignment: .bottom) {
                    if draft.denied {
                        FloatingFeedback(text: RecordingIssue.mic.localizedDescription, action: String(localized: "打开麦克风设置…"),
                                         perform: { _ = AccessKind.microphone.settings() }).padding(10)
                    }
                }
                .floatingFeedback(!desktop.pinsAvailable && !draft.include && !draft.denied
                                  ? String(localized: "预览无法单独移除贴窗。录制时会排除当前及新开的贴窗。") : nil, alignment: .bottom)
            HStack(alignment: .firstTextBaseline, spacing: 10) {
                rangeControl
                if let plan {
                    let size = plan.outputPixels
                    Text(verbatim: "\(size.width) × \(size.height) px")
                        .monospacedDigit().fixedSize().foregroundStyle(.secondary)
                } else if let selected, kind != .window {
                    Text(display.screen.frame.contains(selected) ? "至少 16 × 16 点" : "请选择同一屏内的范围")
                        .foregroundStyle(.orange).fixedSize()
                }
                Spacer(minLength: 0)
                destinationPicker.frame(maxWidth: 171, alignment: .trailing)
            }.font(.callout)
            if kind == .window {
                Text(choices.isEmpty
                     ? "请切换显示器，或将目标窗口完整移入一块屏幕后重新打开录屏。"
                     : draft.include
                         ? "固定录制窗口和范围内的贴窗。移动或调整窗口大小将停止录制并检查已录部分。"
                         : "只录制所选窗口。可在本屏内移动，移出屏幕或关闭窗口将停止录制。")
                .font(.caption).foregroundStyle(.secondary)
            }
            controls
        }.padding(19).frame(minWidth: 560, minHeight: 410)
            .onReceive(
                NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)
            ) { _ in
                draft.checkMic()
            }
            .onChange(of: choosing) { _, active in commands.choosing = active }
    }
}
