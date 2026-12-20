import AppKit
import SwiftUI

/// A stop during asynchronous startup must be sent exactly once, after the stream
/// starts. Finalization may also arrive before the stream's start callback.
enum RecordingPhase {
    case preparing, recording, stopPending, stopping, checking

    var stopRequested: Bool { self == .stopPending || self == .stopping }

    mutating func requestStop() -> Bool {
        switch self {
        case .preparing: self = .stopPending
        case .recording:
            self = .stopping
            return true
        default: break
        }
        return false
    }

    mutating func captureStarted() -> Bool {
        switch self {
        case .stopPending:
            self = .stopping
            return true
        case .checking: return true
        case .preparing: self = .recording
        default: break
        }
        return false
    }
}

enum RecordingSetupOutcome {
    case backToCapture, closed, started
}

enum RecordingResult {
    case saved(URL)
    case warning(RecordingWarning)
}

struct RecordingWarning {
    let title: String
    let detail: String
    let file: URL

    var fullMessage: String {
        detail.hasSuffix(file.path) ? detail : detail + "\n" + file.path
    }
}

@MainActor final class RecordingController: NSObject, ObservableObject, NSWindowDelegate {
    struct Timing {
        var startup: Duration = .seconds(30)
        var finish: Duration = .seconds(8)
        var poll: Duration = .milliseconds(400)
    }

    private let makeStream: RecordingStreamFactory
    private let timing: Timing
    private let defaults: UserDefaults
    private let defaultFolder: URL?
    var onStatus: ((String?) -> Void)?
    var onSnapshot: ((CaptureDocument) async throws -> Void)?
    var onCommandsChanged: ((RecordingCommands?) -> Void)?
    private(set) var commands: RecordingCommands? {
        didSet {
            guard commands !== oldValue else { return }
            oldValue?.invalidate()
            onCommandsChanged?(commands)
        }
    }

    private(set) var pendingSnapshots = 0
    var onFinish: ((RecordingDestination, Data?, TimeInterval) async throws -> Void)?
    var onMessage: ((String) -> Void)?
    var onResult: ((RecordingResult) -> Void)?
    var onSetupFailure: ((Error) -> Void)?
    var pinWindowIDs: () -> [CGWindowID] = { [] }
    private let freezer: any DesktopFreezing
    private var chooser: NSWindow?
    private var overlay: RecordingOverlay?
    private var progress: RecordingProgress?
    private var captureDraft: RecordingDraft?

    private func status(_ message: String) {
        progress?.saving = isSaving
        progress?.status = message
        onStatus?(message)
    }

    private var captureCompletion: ((RecordingSetupOutcome) -> Void)?
    private var previous: NSRunningApplication?
    private var setup: Task<Void, Never>?
    // A start callback can outlive finalization. Keep the system stop signal
    // with that particular stream until startCapture returns.
    private final class Session {
        var streamEnded = false
    }
    private var session: Session?
    @Published private var plan: RecordingPlan?
    private var stream: (any RecordingStream)?
    private var pinUpdate: Task<Void, Never>?
    private var output: RecordingDestination?
    private var monitor: Task<Void, Never>?
    private var timeout: Task<Void, Never>?
    private let review = RecordingReview()
    @Published private var phase = RecordingPhase.preparing
    private var stopping: Bool { phase.stopRequested }
    private var ended: Bool { phase == .checking }
    private var reason: String?
    private var controlID: CGWindowID?
    @Published private(set) var warning: RecordingWarning?
    func dismissWarning() { warning = nil }

    // A menu can remain open after the originating session finishes.
    // Its queued action must never stop a subsequent recording or preview.
    var stopAction: () -> Void {
        let target = session
        return { [weak self] in
            guard let self, let target, self.session === target, self.isRecording else { return }
            self.stop()
        }
    }

    var isRecording: Bool { plan != nil }
    var isSaving: Bool { stopping || ended }
    var isActive: Bool { session != nil }

    override convenience init() { self.init(freezer: ScreenKitFreezer()) }

    init(freezer: any DesktopFreezing, defaults: UserDefaults = .standard, defaultFolder: URL? = nil,
         timing: Timing = Timing(),
         makeStream: @escaping RecordingStreamFactory = ScreenRecordingStream.init) {
        self.defaults = defaults
        self.defaultFolder = defaultFolder
        self.freezer = freezer
        self.timing = timing
        self.makeStream = makeStream
        super.init()
    }

    func makeDraft(for screen: CaptureScreen) throws -> RecordingDraft {
        let location = try RecordingLocation(defaults: defaults, defaultFolder: defaultFolder)
        return RecordingDraft(location: location, screen: screen)
    }

    func start() {
        start(previous: NSWorkspace.shared.frontmostApplication, previewTimeout: .seconds(30))
    }

    func start(previous: NSRunningApplication?, previewTimeout: Duration) {
        if let chooser {
            chooser.makeKeyAndOrderFront(nil)
            return
        }
        guard session == nil else {
            if isSaving {
                onMessage?(String(localized: "正在保存上一段录屏，请稍候。"))
            } else if isRecording {
                onMessage?(String(localized: "录制正在进行，请在录屏工具条或菜单栏停止。"))
            } else {
                onMessage?(String(localized: "正在准备录屏预览，请稍候。"))
            }
            return
        }
        let token = Session()
        session = token
        self.previous = previous
        timeout = Task { [weak self] in
            try? await Task.sleep(for: previewTimeout)
            guard !Task.isCancelled, let self, session === token, chooser == nil, plan == nil else { return }
            reset()
            onMessage?(String(localized: "录屏预览超时，请重新选择录屏。"))
        }
        setup = Task { [weak self] in
            guard !Task.isCancelled, let self, session === token else { return }
            do {
                let scene = try await freezer.freeze(pinWindowIDs: pinWindowIDs(), includingPins: true)
                guard session === token else { return }
                guard !scene.displays.isEmpty else { throw CaptureError.screenUnavailable }
                try Task.checkCancellation()
                timeout?.cancel()
                timeout = nil
                try present(scene)
            } catch {
                if session === token {
                    reset()
                    if let onSetupFailure {
                        onSetupFailure(error)
                    } else {
                        onMessage?(String(localized: "无法预览录屏范围。") + error.localizedDescription)
                    }
                }
            }
        }
    }

    func chooseFromCapture(_ desktop: FrozenDesktop, region: CGRect, window: CaptureWindow?,
                           completion: @escaping (RecordingSetupOutcome) -> Void) throws {
        guard !isActive else { throw RecordingIssue.busy }
        guard let screen = desktop.screens.first(where: { $0.frame.contains(region) }) else {
            throw RecordingIssue.area
        }
        let draft = try makeDraft(for: screen)
        session = Session()
        do {
            try present(desktop, capture: (draft, region, window), completion: completion)
        } catch {
            reset()
            throw error
        }
    }

    private func present(_ desktop: FrozenDesktop,
                         capture: (draft: RecordingDraft, rect: CGRect, window: CaptureWindow?)? = nil,
                         completion: ((RecordingSetupOutcome) -> Void)? = nil) throws {
        let rows =
            CGWindowListCopyWindowInfo(
                [.optionOnScreenOnly, .excludeDesktopElements],
                kCGNullWindowID) as? [[String: Any]] ?? []
        var owners = [CGWindowID: pid_t]()
        var names = [CGWindowID: String]()
        for row in rows {
            if let id = row[kCGWindowNumber as String] as? NSNumber,
                let pid = row[kCGWindowOwnerPID as String] as? NSNumber
            {
                owners[id.uint32Value] = pid.int32Value
                names[id.uint32Value] = row[kCGWindowOwnerName as String] as? String
            }
        }
        guard let token = session else { return }
        let cancel = { [weak self] in
            guard self?.session === token else { return }
            self?.cancelChooser()
        }
        let start = { [weak self] (target: RecordingPlan, url: URL) in
            guard self?.session === token else { return }
            self?.begin(target, url: url)
        }
        let snapshot = { [weak self] (target: RecordingPlan) async -> Bool in
            guard let self, session === token, let chooser, chooser.windowNumber > 0 else { return false }
            let control = CGWindowID(chooser.windowNumber)
            return await saveSnapshot {
                try await ScreenRecordingStream.previewSnapshot(target, control: control) {
                    guard self.session === token else { throw CancellationError() }
                    return self.pinWindowIDs()
                }
            }
        }
        let initial = RecordingPreview.initialDisplay(at: NSEvent.mouseLocation, in: desktop.screens)
        let draft = try capture?.draft ?? makeDraft(for: desktop.displays[initial].screen)
        if let capture {
            try draft.useCapture(capture.rect, window: capture.window, in: desktop, owners: owners)
        }
        let setup = RecordingSetup(draft: draft, desktop: desktop, owners: owners, initial: initial)
        let controls = RecordingCommands(.preview(setup, start: start, snapshot: snapshot))
        if let capture, let screen = draft.screen {
            draft.checkMic()
            captureCompletion = completion
            captureDraft = draft
            let view = RecordingSetupBar(
                setup: setup, commands: controls, onMessage: { [weak self] in self?.onMessage?($0) },
                onBack: cancel, onClose: { [weak self] in
                    guard self?.session === token else { return }
                    self?.cancelChooser(.closed)
                })
            let tools = RecordingOverlay(screen: screen, bounds: capture.rect, preparing: true, content: view)
            overlay = tools
            chooser = tools.bar
            commands = controls
            tools.bar.delegate = self
            tools.bar.onKey = { event in
                if event.keyCode == 53 { cancel(); return true }
                return false
            }
            return
        }
        let view = RecordingChooser(desktop: desktop, setup: setup, windowNames: names, commands: controls, onCancel: cancel)
        let panel = NSPanel(
            contentRect: CGRect(x: 0, y: 0, width: 680, height: 505),
            styleMask: [.titled, .closable, .resizable], backing: .buffered, defer: false)
        panel.title = String(localized: "录屏")
        panel.isReleasedWhenClosed = false
        panel.hidesOnDeactivate = false
        panel.level = .floating
        panel.collectionBehavior = [.moveToActiveSpace, .fullScreenAuxiliary]
        panel.contentView = NSHostingView(rootView: view)
        panel.contentMinSize = NSSize(width: 560, height: 410)
        chooser = panel
        commands = controls
        panel.delegate = self
        NSApp.activate(ignoringOtherApps: true)
        panel.center()
        panel.makeKeyAndOrderFront(nil)
    }

    func windowDidBecomeKey(_ notification: Notification) {
        // The floating setup panel can regain focus without activating AndThen.
        if let window = notification.object as? NSWindow, window === chooser {
            captureDraft?.checkMic()
        }
    }

    func windowWillClose(_ notification: Notification) {
        if let window = notification.object as? NSWindow, window === chooser {
            chooser = nil
            cancelChooser()
        }
    }

    private func closeChooser() {
        captureDraft = nil
        if let overlay {
            overlay.close()
            self.overlay = nil
        } else {
            chooser?.delegate = nil
            chooser?.orderOut(nil)
            chooser?.close()
        }
        chooser = nil
        if let previous, NSApp.isActive,
            previous.processIdentifier != ProcessInfo.processInfo.processIdentifier
        {
            previous.activate(options: [])
        }
        previous = nil
    }

    private func cancelChooser(_ outcome: RecordingSetupOutcome = .backToCapture) {
        guard !isRecording else { return }
        let completion = captureCompletion
        captureCompletion = nil
        closeChooser()
        reset()
        completion?(outcome)
    }

    func begin(_ target: RecordingPlan, url: URL) {
        guard plan == nil, session == nil || chooser != nil else { return }
        let token = session ?? Session()
        session = token
        warning = nil
        plan = target
        let showControls = chooser != nil
        closeChooser()
        captureCompletion?(.started)
        captureCompletion = nil
        if showControls {
            let progress = RecordingProgress()
            self.progress = progress
            let controls = RecordingCommands(.recording(progress, stop: stopAction, snapshot: { [weak self] in
                guard let self, session === token, phase == .recording, let stream else { return false }
                return await saveSnapshot { try await stream.snapshot() }
            }))
            commands = controls
            let bar = RecordingStopBar(progress: progress, commands: controls)
            let tools = RecordingOverlay(screen: target.screen, bounds: target.bounds, preparing: false, content: bar)
            overlay = tools
            controlID = CGWindowID(tools.bar.windowNumber)
        }
        NotificationCenter.default.addObserver(
            self, selector: #selector(screenLayoutChanged),
            name: NSApplication.didChangeScreenParametersNotification, object: nil)
        status(String(localized: "准备录制…"))
        guard session === token else { return }
        timeout = Task { [weak self, timing] in
            try? await Task.sleep(for: timing.startup)
            guard !Task.isCancelled, let self, session === token else { return }
            if phase == .preparing {
                stop(reason: String(localized: "启动录制超时。"))
            } else if phase == .recording, output?.hasStarted != true {
                stop(reason: String(localized: "等待视频写入超时。"))
            }
        }
        setup = Task { [weak self] in
            guard !Task.isCancelled, let self, session === token else { return }
            do {
                // Bind the folder before asynchronous discovery, and retain
                // that same binding until the checked movie reaches the library.
                let destination = try await Task.detached(priority: .userInitiated) {
                    try RecordingDestination(url, checkedDirectory: target.checkedDirectory)
                }.value
                try Task.checkCancellation()
                guard session === token, !stopping else { return }
                let recorder = try await makeStream(target, destination, controlID, pinWindowIDs) { [weak self] event in
                    self?.receive(event, token: token)
                }
                try Task.checkCancellation()
                guard session === token, !stopping else { return }
                stream = recorder
                output = destination
                try await recorder.start()
                // stopCapture() before startCapture() resolves can fail without stopping
                // the stream. Honour an intervening stop, even if the session timed out.
                guard session === token else {
                    if !token.streamEnded { try? await recorder.stop() }
                    return
                }
                if phase.captureStarted() {
                    if !token.streamEnded { requestStop(recorder, token: token) }
                    return
                }
                watch(target, token: token)
            } catch {
                if session === token, !ended {
                    if output?.hasStarted == true {
                        complete(error: String(localized: "未能开始录制。") + error.localizedDescription, setupError: error)
                    } else {
                        reset()
                        if let onSetupFailure {
                            onSetupFailure(error)
                        } else {
                            onMessage?(String(localized: "未能开始录制。") + error.localizedDescription)
                        }
                    }
                }
            }
        }
    }

    private func saveSnapshot(_ capture: @escaping @MainActor () async throws -> CGImage) async -> Bool {
        guard let onSnapshot else { return false }
        // Once acquired, the still must finish saving even if the user
        // starts or stops recording while the PNG is being encoded.
        pendingSnapshots += 1
        defer { pendingSnapshots -= 1 }
        do {
            let result = await RecordingDeadline.run(until: .now + .seconds(5)) { @MainActor in
                do { return Result<CGImage, Error>.success(try await capture()) }
                catch { return .failure(error) }
            }
            guard let result else { throw RecordingIssue.snapshotTimeout }
            let image = try result.get()
            let png = try await Task.detached(priority: .userInitiated) {
                try CaptureBitmap.png(image)
            }.value
            try await onSnapshot(CaptureDocument(original: png, composite: png))
            return true
        } catch is CancellationError {
            return false
        } catch {
            onMessage?(String(localized: "录屏截图未保存。") + error.localizedDescription)
            return false
        }
    }

    func stop() {
        guard isRecording else {
            cancelChooser()
            return
        }
        stop(reason: nil)
    }

    @objc private func screenLayoutChanged(_ notification: Notification) {
        // React even while an asynchronous window refresh is pending.
        guard let stream, !stopping, !ended else { return }
        do { try stream.validateTarget() } catch { stop(reason: error.localizedDescription) }
    }

    private func stop(reason: String?) {
        guard !stopping, !ended, let token = session else { return }
        self.reason = reason
        timeout?.cancel()
        let ready = phase.requestStop()
        cancelMonitoring()
        status(String(localized: "正在保存…"))
        guard let stream else {
            reset()
            if let reason { onMessage?(reason + String(localized: " 未开始录制。")) }
            return
        }
        if ready && !token.streamEnded { requestStop(stream, token: token) }
        // A disconnected display can stop delivering SCRecordingOutput callbacks.
        timeout = Task { [weak self, timing] in
            try? await Task.sleep(for: timing.finish)
            guard !Task.isCancelled, let self, session === token else { return }
            complete(error: self.reason ?? RecordingIssue.stream.localizedDescription)
        }
    }

    private func requestStop(_ stream: any RecordingStream, token: Session) {
        Task { [weak self] in
            guard !token.streamEnded else { return }
            do { try await stream.stop() } catch {
                guard let self, self.session === token else { return }
                self.reason = self.reason ?? error.localizedDescription
            }
        }
    }

    private func cancelMonitoring() {
        commands = nil
        monitor?.cancel()
        monitor = nil
        pinUpdate?.cancel()
        pinUpdate = nil
    }

    private func watch(_ target: RecordingPlan, token: Session) {
        monitor = Task { [weak self] in
            var lastSecond: Int?
            while !Task.isCancelled, let self, session === token, phase == .recording, let stream {
                do {
                    try stream.validateTarget()
                    if let frame = stream.currentBounds { overlay?.follow(frame) }
                    // Filter refresh can wait on the window server. Keep checking
                    // the target and advancing the timer independently of that wait.
                    if pinUpdate == nil, stream.needsPinUpdate {
                        pinUpdate = Task { [weak self] in
                            guard !Task.isCancelled else { return }
                            do {
                                try await stream.updatePins()
                                guard self?.session === token else { return }
                                self?.pinUpdate = nil
                            } catch {
                                guard !Task.isCancelled, self?.session === token else { return }
                                self?.stop(reason: error.localizedDescription)
                            }
                        }
                    }
                    // A live stream is not proof of a live MP4 writer. Keep
                    // checking the target while waiting for the file to start.
                    if let output, output.hasStarted {
                        guard !output.outputChanged else {
                            stop(reason: String(localized: "录屏保存位置已变化，已停止录制。"))
                            return
                        }
                        if lastSecond == nil {
                            timeout?.cancel()
                            timeout = nil
                            progress?.canSnapshot = onSnapshot != nil
                        }
                        let elapsed = stream.elapsed
                        let valid = elapsed.isFinite && elapsed >= 0 && elapsed <= Double(Int32.max)
                        let second = valid ? Int(elapsed) : (lastSecond ?? 0)
                        if second != lastSecond {
                            status(String(format: "%02d:%02d", second / 60, second % 60) + " · " + target.audio.label)
                            lastSecond = second
                        }
                    }
                    try await Task.sleep(for: timing.poll)
                } catch {
                    if !Task.isCancelled, session === token { stop(reason: error.localizedDescription) }
                    return
                }
            }
        }
    }

    private func receive(_ event: RecordingEvent, token: Session) {
        // Even a retired session can still be awaiting startCapture. Its
        // delayed completion must not stop an already-ended stream again.
        if case .streamStopped = event { token.streamEnded = true }
        guard session === token else { return }
        switch event {
        case .streamStopped(let message):
            guard !ended else { return }
            reason = reason ?? message
            stop(reason: message)
        case .writerFailed(let message):
            reason = reason ?? message
            complete(error: message)
        case .writerFinished:
            complete(error: nil)
        }
    }

    private func complete(error: String?, setupError: Error? = nil) {
        guard !ended, let token = session, let output else { return }
        output.endCreationWatch()
        let url = output.file
        // The writer can start and finish before startCapture returns.
        // A stream alone does not prove that it created this movie.
        if !output.hasStarted {
            if phase == .recording, let stream { requestStop(stream, token: token) }
            let failure = reason ?? error ?? String(localized: "未收到写入开始通知。")
            reset()
            let issue = RecordingWarning(title: String(localized: "未能确认视频已写入"), detail: failure + String(localized: " 请检查录屏位置。"), file: url)
            warning = issue
            onResult?(.warning(issue))
            return
        }
        let requestedStop = stopping
        let needsStop = phase == .recording
        phase = .checking
        cancelMonitoring()
        timeout?.cancel()
        status(String(localized: "正在检查视频…"))
        if needsStop, let stream { requestStop(stream, token: token) }
        let expectedAudio = plan?.audio ?? RecordingAudio()
        review.start(url, validateFile: { try output.validateOutput($0) }) { [weak self] result in
            guard let self, session === token else { return }
            let failure = reason ?? error ?? (requestedStop ? nil : String(localized: "录制意外中断。"))
            switch result {
            case .playable(let artifact):
                var messages = [failure.map { $0 + String(localized: " 已保留可播放的录制部分。") },
                                artifact.audioWarning(expectedAudio)].compactMap { $0 }
                var title = failure == nil ? String(localized: "录屏已保存，请检查声音") : String(localized: "已保留可播放的录制部分")
                status(String(localized: "正在加入资料库…"))
                do {
                    try await onFinish?(output, artifact.thumbnail, artifact.duration)
                } catch LibraryMediaError.recordingChanged {
                    reset()
                    let issue = RecordingWarning(title: String(localized: "视频位置或内容已变化"), detail: String(localized: "未能加入资料库，请核对原文件。"), file: url)
                    warning = issue
                    onResult?(.warning(issue))
                    return
                } catch {
                    title = String(localized: "视频已保存，未能加入资料库")
                    messages.append(String(localized: "未能加入资料库。") + error.localizedDescription)
                }
                reset()
                if !messages.isEmpty {
                    let issue = RecordingWarning(title: title, detail: messages.joined(separator: " "), file: url)
                    warning = issue
                    onResult?(.warning(issue))
                } else {
                    onResult?(.saved(url))
                }
            case .missing where setupError != nil && onSetupFailure != nil:
                reset()
                if let setupError { onSetupFailure?(setupError) }
            default:
                reset()
                let explanation: String?
                if case .unreadable = result, output.outputChanged {
                    explanation = String(localized: "无法确认当前文件是本次录制的视频。请检查原目录和文件。")
                } else {
                    explanation = result.message(at: url)
                }
                let messages = [failure, explanation].compactMap { $0 }
                let issue = RecordingWarning(title: String(localized: "录屏未能通过检查"), detail: messages.joined(separator: " "), file: url)
                warning = issue
                onResult?(.warning(issue))
            }
        }
    }

    private func reset() {
        review.cancel()
        NotificationCenter.default.removeObserver(
            self, name: NSApplication.didChangeScreenParametersNotification,
            object: nil)
        session = nil
        plan = nil
        phase = .preparing
        reason = nil
        setup?.cancel()
        setup = nil
        cancelMonitoring()
        timeout?.cancel()
        timeout = nil
        stream = nil
        output = nil
        overlay?.close()
        overlay = nil
        progress = nil
        controlID = nil
        previous = nil
        onStatus?(nil)
    }
}
