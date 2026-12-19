import AppKit
import Combine

/// A preview owns only selection metadata. The frozen desktop belongs to the
/// chooser and need not stay alive while a snapshot is being written.
@MainActor struct RecordingSetup {
    let draft: RecordingDraft
    let owners: [CGWindowID: pid_t]
    private let screens: [CaptureScreen]
    private let initial: Int
    private let windows: [[CaptureWindow]]

    init(draft: RecordingDraft, desktop: FrozenDesktop, owners: [CGWindowID: pid_t], initial: Int) {
        self.draft = draft
        self.owners = owners
        self.screens = desktop.screens
        self.initial = initial
        windows = desktop.screens.map {
            RecordingPreview.windowChoices(on: $0.frame, windows: desktop.windows, owners: owners)
        }
    }

    var displayIndex: Int { screens.firstIndex { $0 == draft.screen } ?? initial }
    var screen: CaptureScreen { screens[displayIndex] }
    var choices: [CaptureWindow] { windows[displayIndex] }

    func plan(preview: CGRect? = nil) -> RecordingPlan? {
        let bounds = preview ?? draft.bounds(on: screen)
        if draft.kind == .window,
           !choices.contains(where: { $0.id == draft.window?.id && $0.frame == bounds }) { return nil }
        return draft.plan(for: screen, bounds: bounds, owners: owners)
    }
}

@MainActor @Observable final class RecordingProgress {
    var status = String(localized: "准备录制…")
    var saving = false
    var canSnapshot = false
}

/// The owner replaces this object when preview becomes recording. Both input
/// paths consult live state at dispatch, including before SwiftUI redraws.
@MainActor final class RecordingCommands: ObservableObject {
    enum Stage {
        case preview(RecordingSetup, start: (RecordingPlan, URL) -> Void, snapshot: (RecordingPlan) async -> Bool)
        case recording(RecordingProgress, stop: () -> Void, snapshot: () async -> Bool)
    }

    @Published var snapshot: Shortcut?
    @Published var toggle: Shortcut?
    @Published var choosing = false
    @Published private(set) var capturing = false
    @Published private(set) var saved = false
    @Published private var active = true
    private let stage: Stage
    private var feedback: Task<Void, Never>?

    init(_ stage: Stage) { self.stage = stage }

    func invalidate() {
        active = false
        feedback?.cancel()
        if case .preview(let setup, _, _) = stage { setup.draft.cancel() }
    }

    private var toggleAction: (() -> Void)? {
        guard active, !choosing else { return nil }
        switch stage {
        case .preview(let setup, let start, _):
            guard setup.draft.requesting == nil, setup.draft.checking == nil, let plan = setup.plan() else { return nil }
            return { setup.draft.begin(plan, onStart: start) }
        case .recording(let progress, let stop, _):
            return progress.saving ? nil : stop
        }
    }

    private var snapshotAction: (() async -> Bool)? {
        guard active, !choosing, !capturing else { return nil }
        switch stage {
        case .preview(let setup, _, let snapshot):
            guard setup.draft.checking == nil, let plan = setup.plan() else { return nil }
            return { await snapshot(plan) }
        case .recording(let progress, _, let snapshot):
            return progress.canSnapshot && !progress.saving ? snapshot : nil
        }
    }

    var canToggle: Bool { toggleAction != nil }
    var canSnapshot: Bool { snapshotAction != nil }

    func toggleRecording() {
        guard NSApp?.modalWindow == nil else { return }
        toggleAction?()
    }

    func takeSnapshot() {
        guard NSApp?.modalWindow == nil, let action = snapshotAction else { return }
        feedback?.cancel()
        saved = false
        capturing = true
        // Invalidation must not cancel a frame already acquired for the library.
        Task.immediate { [weak self] in
            let success = await action()
            guard let self, active else { return }
            capturing = false
            guard success else { return }
            saved = true
            feedback = Task { [weak self] in
                do { try await Task.sleep(for: .milliseconds(850)) } catch { return }
                self?.saved = false
            }
        }
    }
}
