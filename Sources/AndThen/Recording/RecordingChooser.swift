import AVFoundation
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
            error = "原保存位置无效，请重新选择或恢复默认。"
        }
    }

    var label: String {
        if !path.isEmpty { return (path as NSString).abbreviatingWithTildeInPath }
        return defaultFolder == nil ? "影片 / AndThen" : "临时资料库"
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
            case false: error = "目录不可写，原保存位置未改变。请接回磁盘或选择其他位置。"
            case nil: error = "检查目录超时，原保存位置未改变。请重试或选择其他位置。"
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
                    dialog.prompt = "选取录屏目录"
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

/// The frozen image has already been rotated by the display server. Convert only
/// between the flipped preview and AppKit points, leaving the backing scale to the encoder.
struct RecordingPreview {
    let frame: CGRect
    private let screenLength: CGFloat
    private let previewLength: CGFloat
    var size: CGSize { CGSize(width: project(frame.width), height: project(frame.height)) }

    init(frame: CGRect, available: CGSize) {
        self.frame = frame
        let fitWidth = available.width * frame.height <= available.height * frame.width
        screenLength = fitWidth ? frame.width : frame.height
        previewLength = max(0, fitWidth ? available.width : available.height)
    }

    // Retain the ratio until after multiplication. On a 3840 pt portrait
    // display, 248 / 3840 * 960 overshoots the exact click boundary at 62.
    private func project(_ distance: CGFloat) -> CGFloat {
        screenLength > 0 ? distance * previewLength / screenLength : 0
    }
    private func x(_ edge: CGFloat) -> CGFloat { project(edge - frame.minX) }
    private func y(_ edge: CGFloat) -> CGFloat { project(frame.maxY - edge) }

    func local(_ box: CGRect) -> CGRect {
        let left = x(box.minX), top = y(box.maxY)
        return CGRect(x: left, y: top, width: x(box.maxX) - left, height: y(box.minY) - top)
    }

    static func initialDisplay(at cursor: CGPoint, in screens: [CaptureScreen]) -> Int {
        if let index = screens.firstIndex(where: { $0.frame.contains(cursor) }) { return index }
        // The menu bar at the outer top edge can report exactly maxY,
        // which is outside CGRect's half-open containment test.
        return screens.firstIndex {
            ($0.frame.minX...$0.frame.maxX).contains(cursor.x)
                && ($0.frame.minY...$0.frame.maxY).contains(cursor.y)
        } ?? 0
    }

    func region(from a: CGPoint, to b: CGPoint) -> CGRect? {
        guard previewLength > 0, screenLength > 0 else { return nil }
        func unproject(_ distance: CGFloat) -> CGFloat { distance * screenLength / previewLength }
        // Stabilize round-off before integral expansion. Never clamp a
        // real out-of-preview drag to the display: it must be rejected at confirmation.
        func integralEdge(_ value: CGFloat) -> CGFloat {
            abs(value - value.rounded()) < 1e-8 ? value.rounded() : value
        }
        let left = floor(integralEdge(frame.minX + unproject(min(a.x, b.x))))
        let right = ceil(integralEdge(frame.minX + unproject(max(a.x, b.x))))
        let bottom = floor(integralEdge(frame.maxY - unproject(max(a.y, b.y))))
        let top = ceil(integralEdge(frame.maxY - unproject(min(a.y, b.y))))
        return CGRect(x: left, y: bottom, width: right - left, height: top - bottom)
    }

    func target(at point: CGPoint, windows: [CaptureWindow], owners: [CGWindowID: pid_t])
        -> CaptureWindow?
    {
        guard CGRect(origin: .zero, size: size).contains(point) else { return nil }
        // A window spanning displays can have a negative preview origin.
        // Compare shared edges directly, without reconstructing maxX/Y from the width and height.
        return windows.first { window in
            let box = window.frame
            return !window.isPin && owners[window.id] != nil
                && point.x >= x(box.minX) && point.x < x(box.maxX)
                && point.y >= y(box.maxY) && point.y < y(box.minY)
        }
    }

    // Use the same front-to-back hit order as a click. Even an ineligible
    // foreground window obscures the windows behind it. Reference pins are
    // transparent to target selection, independently of the inclusion switch.
    static func windowChoices(on frame: CGRect, windows: [CaptureWindow], owners: [CGWindowID: pid_t])
        -> [CaptureWindow]
    {
        var free = [frame]
        var result: [CaptureWindow] = []
        for window in windows where !window.isPin && owners[window.id] != nil {
            if free.isEmpty { break }
            let box = window.frame
            guard free.contains(where: { !$0.intersection(box).isEmpty }) else { continue }
            if frame.contains(box), box.width >= 16, box.height >= 16 { result.append(window) }
            var remainder: [CGRect] = []
            for rect in free {
                let overlap = rect.intersection(box)
                guard !overlap.isEmpty else { remainder.append(rect); continue }
                let rows = rect.divided(atDistance: overlap.minY - rect.minY, from: .minYEdge)
                let band = rows.remainder.divided(atDistance: overlap.height, from: .minYEdge)
                let sides = band.slice.divided(atDistance: overlap.minX - rect.minX, from: .minXEdge)
                let right = sides.remainder.divided(atDistance: overlap.width, from: .minXEdge).remainder
                for piece in [rows.slice, band.remainder, sides.slice, right] where !piece.isEmpty {
                    remainder.append(piece)
                }
            }
            free = remainder
        }
        return result
    }
}

@MainActor @Observable final class RecordingDraft {
    let recordingShortcuts = RecordingShortcuts()
    var onSnapshot: ((RecordingPlan) async -> Bool)?
    private(set) var screen: CaptureScreen?
    var kind: RecordingKind = .display { didSet { if kind != oldValue { cancelCheck() } } }
    var window: CaptureWindow? {
        didSet {
            if window?.id != oldValue?.id || window?.frame != oldValue?.frame || window?.isPin != oldValue?.isPin {
                cancelCheck()
            }
        }
    }
    var region: CGRect? { didSet { if region != oldValue { cancelCheck() } } }
    var include = true { didSet { if include != oldValue { cancelCheck() } } }
    var showsCursor = true { didSet { if showsCursor != oldValue { cancelCheck() } } }
    var system = false { didSet { if system != oldValue { cancelCheck() } } }
    private(set) var mic = false
    private(set) var denied = false
    private(set) var requesting: Task<Void, Never>?
    private(set) var checking: Task<Void, Never>?
    private(set) var folderError: String?
    var destination: URL {
        didSet {
            if destination != oldValue { cancelCheck() }
            folderError = nil
        }
    }

    private let location: RecordingLocation

    convenience init(folder: URL, screen: CaptureScreen? = nil) {
        self.init(location: RecordingLocation(existing: folder), screen: screen)
    }

    init(location: RecordingLocation, screen: CaptureScreen? = nil) {
        self.location = location
        destination = location.folder
        self.screen = screen
    }

    func selectDisplay(_ next: CaptureScreen) {
        guard screen != next else { return }
        cancelCheck()
        screen = next
        window = nil
        region = nil
    }

    func useCapture(_ rect: CGRect, window target: CaptureWindow?, in desktop: FrozenDesktop,
                    owners: [CGWindowID: pid_t]) throws {
        guard let screen, screen.frame.contains(rect), rect.width >= 16, rect.height >= 16 else {
            throw RecordingIssue.area
        }
        if let target {
            guard !target.isPin else { throw RecordingIssue.reference }
            guard target.frame == rect, let pid = target.ownerPID, owners[target.id] == pid,
                  RecordingPreview.windowChoices(on: screen.frame, windows: desktop.windows, owners: owners)
                    .contains(where: { $0.id == target.id && $0.ownerPID == pid && $0.frame == rect })
            else { throw RecordingIssue.target }
            kind = .window
            window = target
        } else {
            kind = .region
            region = rect
        }
    }

    func bounds(on screen: CaptureScreen) -> CGRect? {
        switch kind {
        case .display: return screen.frame
        case .window: return window?.frame
        case .region: return region
        }
    }

    func plan(for screen: CaptureScreen, bounds: CGRect?, owners: [CGWindowID: pid_t]) -> RecordingPlan? {
        guard let bounds, self.screen == nil || self.screen == screen else { return nil }
        let target = kind == .window ? window : nil
        let owner = target.flatMap { owners[$0.id] }
        if kind == .window {
            guard let target, !target.isPin, owner != nil, target.frame == bounds else { return nil }
        }
        let plan = RecordingPlan(
            screen: screen, kind: kind, bounds: bounds, windowID: target?.id,
            audio: RecordingAudio(system: system, mic: mic), includePins: include,
            showsCursor: showsCursor, windowOwner: owner)
        guard (try? plan.validate(screens: [screen])) != nil else { return nil }
        return plan
    }

    func chooseFolder() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.canCreateDirectories = true
        panel.allowsMultipleSelection = false
        panel.prompt = "选作本次录屏目录"
        if panel.runModal() == .OK, let url = panel.url {
            destination = url
        }
    }

    func checkMic(status: AVAuthorizationStatus = AVCaptureDevice.authorizationStatus(for: .audio)) {
        // Returning from System Settings must never opt a silent take into audio.
        guard requesting == nil else { return }
        denied = status == .denied || status == .restricted
        if mic && status != .authorized {
            mic = false
            cancelCheck()
        }
    }

    func toggleInlineMic(openSettings: @MainActor () -> Bool = { AccessKind.microphone.settings() },
                         onMessage: (String) -> Void) {
        guard checking == nil, requesting == nil else { return }
        if denied {
            if !openSettings() { onMessage("未能打开麦克风设置，请稍后重试。") }
        } else {
            setMic(!mic)
        }
    }

    func begin(_ plan: RecordingPlan, onStart: @escaping (RecordingPlan, URL) -> Void) {
        let requested = mic
        checkMic()
        guard requested == mic else { return }
        prepare(plan, onStart: onStart)
    }

    func setMic(
        _ enabled: Bool,
        request: @escaping () async -> Bool = {
            await AVCaptureDevice.requestAccess(for: .audio)
        }
    ) {
        guard checking == nil else { return }
        requesting?.cancel()
        requesting = nil
        denied = false
        mic = false
        guard enabled else { return }
        requesting = Task { [weak self] in
            guard !Task.isCancelled else { return }
            let allowed = await request()
            guard !Task.isCancelled, let self else { return }
            self.requesting = nil
            self.denied = !allowed
            self.mic = allowed
        }
    }

    func cancel() {
        requesting?.cancel()
        requesting = nil
        cancelCheck()
    }

    // Changing a choice and restoring it while disk I/O is pending still
    // requires a fresh confirmation, even if the final values compare equal.
    private func cancelCheck() {
        guard let checking else { return }
        checking.cancel()
        self.checking = nil
    }

    private func matches(_ plan: RecordingPlan) -> Bool {
        guard kind == plan.kind, screen == nil || screen == plan.screen,
            include == plan.includePins, system == plan.audio.system, mic == plan.audio.mic,
            showsCursor == plan.showsCursor, bounds(on: plan.screen) == plan.bounds
        else { return false }
        return kind != .window || (window?.id == plan.windowID && window?.isPin == false)
    }

    func prepare(
        _ plan: RecordingPlan,
        deadline: Duration = .seconds(8),
        resolve: (@Sendable (URL) async throws -> URL)? = nil,
        onStart: @escaping (RecordingPlan, URL) -> Void
    ) {
        guard checking == nil, requesting == nil, matches(plan) else { return }
        folderError = nil
        let expires = ContinuousClock.now.advanced(by: deadline)
        checking = Task { [weak self, destination, location] in
            guard !Task.isCancelled else { return }
            let result = await RecordingDeadline.run(until: expires) { () -> Result<(URL, StorageSelection?), Error> in
                do {
                    if let resolve { return .success((try await resolve(destination), nil)) }
                    let file = try location.prepareFile(in: destination)
                    let checked = try StorageSelection(destination, directory: true)
                    return .success((file, checked))
                } catch { return .failure(error) }
            }
            guard !Task.isCancelled, let self else { return }
            self.checking = nil
            // An old disk check may complete after the selected destination
            // or the visible recording/privacy options have changed.
            guard destination == self.destination, self.matches(plan) else { return }
            switch result {
            case .success(let (url, checked)):
                var confirmed = plan
                if let checked { confirmed.checkedDirectory = checked }
                onStart(confirmed, url)
            case .failure: self.folderError = "目录不可写，请接回磁盘或更改本次位置。"
            case nil: self.folderError = "目录检查超时，请重试或更改本次位置。"
            }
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
    let windowOwners: [CGWindowID: pid_t]
    let windowNames: [CGWindowID: String]
    private let windowOptions: [[CaptureWindow]]
    let onCancel: () -> Void
    let onStart: (RecordingPlan, URL) -> Void
    @State private var draft: RecordingDraft
    private let initialDisplay: Int
    @State private var hover: CaptureWindow?
    @GestureState private var choosing = false
    @GestureState private var dragRegion: CGRect?
    private var kind: RecordingKind { draft.kind }
    private var loading: Bool { draft.checking != nil }

    init(
        desktop: FrozenDesktop, windowOwners: [CGWindowID: pid_t], windowNames: [CGWindowID: String],
        cursor: CGPoint = NSEvent.mouseLocation, folder: URL? = nil,
        draft: RecordingDraft? = nil,
        onCancel: @escaping () -> Void, onStart: @escaping (RecordingPlan, URL) -> Void
    ) {
        self.desktop = desktop
        self.windowOwners = windowOwners
        self.windowNames = windowNames
        windowOptions = desktop.screens.map {
            RecordingPreview.windowChoices(on: $0.frame, windows: desktop.windows, owners: windowOwners)
        }
        let initial = RecordingPreview.initialDisplay(at: cursor, in: desktop.screens)
        initialDisplay = initial
        _draft = State(
            initialValue: draft ?? RecordingDraft(
                folder: folder ?? RecordingLocation.defaultFolder, screen: desktop.displays[initial].screen))
        self.onCancel = onCancel
        self.onStart = onStart
    }

    private var displayIndex: Int {
        desktop.displays.firstIndex { $0.screen == draft.screen } ?? initialDisplay
    }
    private var display: FrozenDisplay { desktop.displays[displayIndex] }
    private var choices: [CaptureWindow] { windowOptions[displayIndex] }
    private var selected: CGRect? {
        if kind == .region, let dragRegion { return dragRegion }
        return draft.bounds(on: display.screen)
    }
    private var plan: RecordingPlan? {
        if kind == .window,
            !choices.contains(where: { $0.id == draft.window?.id && $0.frame == selected }) { return nil }
        return draft.plan(for: display.screen, bounds: selected, owners: windowOwners)
    }
    private var rangeLabel: String {
        switch kind {
        case .display: return "录制整块显示器"
        case .region: return selected == nil ? "在预览中拖动框选区域" : "重新拖动可更改区域"
        case .window:
            guard let target = draft.window ?? hover else {
                return choices.isEmpty ? "此显示器没有可录制的窗口" : "单击预览或选择窗口"
            }
            guard choices.contains(where: { $0.id == target.id && $0.frame == target.frame }) else {
                if !display.screen.frame.contains(target.frame) { return "窗口须完整位于同一屏内" }
                if target.frame.width < 16 || target.frame.height < 16 { return "窗口至少需要 16 × 16 点" }
                return "窗口不可用，请重新选择"
            }
            let name = windowNames[target.id] ?? "窗口"
            return draft.window == nil ? "单击选择 · " + name : "已选择 · " + name
        }
    }

    @ViewBuilder private var rangeControl: some View {
        if kind == .window && !choices.isEmpty {
            let source = display.screen
            ToolbarMenu(rangeLabel + "。按窗口大小和左上角位置区分同名窗口。") {
                ForEach(choices, id: \.id) { window in
                    let x = Int(window.frame.minX - source.frame.minX)
                    let y = Int(source.frame.maxY - window.frame.maxY)
                    let dimensions = "\(Int(window.frame.width)) × \(Int(window.frame.height)) 点"
                    let title = "\(windowNames[window.id] ?? "窗口") · \(dimensions) · (\(x), \(y))"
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

    private func begin() {
        guard !choosing, !loading, let plan else { return }
        draft.begin(plan, onStart: onStart)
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
            .help("更改本次录屏的保存位置 · " + path)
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
        .toolbarTooltip((value.wrappedValue ? "关闭" : "开启") + title, accessibilityTitle: title)
    }

    private var options: some View {
        HStack(spacing: 1) {
            option("系统声音", on: "speaker.wave.2.fill", off: "speaker.slash", value: $draft.system)
            option("麦克风", on: "mic.fill", off: "mic.slash",
                   value: Binding(get: { draft.mic }, set: { draft.setMic($0) }))
                .disabled(draft.requesting != nil)
            Divider().frame(height: 15).padding(.horizontal, 3)
            option("录制光标", on: "cursorarrow", off: "cursorarrow.slash", value: $draft.showsCursor)
            option("包含贴窗", on: "pin.fill", off: "pin.slash", value: $draft.include)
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
            RecordingSnapshotButton(draft: draft, plan: plan)
                .disabled(choosing || loading)
            Button("开始录制", systemImage: "record.circle", action: begin)
                .keyboardShortcut(.defaultAction)
                .buttonStyle(.borderedProminent).tint(.red).fixedSize()
                .modifier(RecordingToggleShortcut(shortcuts: draft.recordingShortcuts, title: "开始录制", action: begin))
                .disabled(plan == nil || choosing || loading || draft.requesting != nil)
        }.controlSize(.large)
    }

    var body: some View {
        VStack(spacing: 12) {
            HStack {
                Picker("录制范围", selection: $draft.kind) {
                    ForEach(RecordingKind.allCases) { item in
                        Label(item.rawValue, systemImage: item.symbol).tag(item)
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
                        Text(verbatim: "显示器 \(index+1) · \(Int(size.width)) × \(Int(size.height))").tag(index)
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
                        FloatingFeedback(text: RecordingIssue.mic.localizedDescription, action: "打开麦克风设置…",
                                         perform: { _ = AccessKind.microphone.settings() }).padding(10)
                    }
                }
                .floatingFeedback(!desktop.pinsAvailable && !draft.include && !draft.denied
                                  ? "预览无法单独移除贴窗。录制时会排除当前及新开的贴窗。" : nil, alignment: .bottom)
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
            .onDisappear { draft.cancel() }
    }
}
