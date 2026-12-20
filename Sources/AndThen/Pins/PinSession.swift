import AppKit
import AVFoundation
import SwiftUI
import UniformTypeIdentifiers

@MainActor
final class PinSession: NSObject, ObservableObject, NSWindowDelegate, Identifiable {
    nonisolated let id: UUID
    weak var owner: PinController?
    let panel = PinPanel()
    let tools = PinPanel()
    let playback: VideoPlayback?
    private(set) var closeControl: PinPanel?
    private let editor = WindowHost()
    @Published var state: PinState { didSet { scheduleSave() } }
    @Published private(set) var document: CaptureDocument?
    @Published private(set) var display: CGImage?
    @Published private(set) var referenceThumbnail: CGImage?
    @Published private(set) var raster: PinRaster?
    @Published private(set) var automaticColors = [CaptureColor]()
    @Published private(set) var sampling = false
    private(set) var samplingGeneration = 0
    @Published private(set) var editing = false
    @Published var noteID: UUID?
    @Published var editingNote = false { didSet { syncMouseAccess() } }
    @Published var composingNote = false
    let noteInsertion = VerbatimTextArea.Insertion()
    @Published private(set) var optionsOpen = false
    @Published private(set) var previewPending = false
    @Published private var editInProgress = false
    @Published var choosingRegion = false
    @Published var dragBox: CGRect?
    @Published private(set) var sampleSelectionRevision = 0
    @Published var sourceName = String(localized: "按 sRGB 预览")
    @Published var moving = false
    let motionPreferences: PinMotionPreferences
    @Published var customMotionSpeed: Double?
    var motionSpeed: Double { customMotionSpeed ?? motionPreferences.speed }
    @Published private(set) var motionMode: PinMotionMode = .still
    @Published private(set) var interacting = false
    private var trajectory: PinTrajectory?

    private var dismissedOutside = false
    private var trackingContextMenu = false
    private var hovering = false
    private var hoveringTools = false
    private var hoveringClose = false
    private var shutdownStarted = false
    private var pendingWrite: Task<Void, Never>?
    private var previewTask: Task<Void, Never>?
    private var paletteTask: Task<Void, Never>?
    private var toolDismiss: Task<Void, Never>?
    private var watchedProfile: URL?
    private var profileWatch: DispatchSourceFileSystemObject?
    private weak var editCanvas: MarkupCanvas?
    private var scannedRevision = 0
    @Published private(set) var containsQR: Bool?
    private var qrProbe: Task<Void, Never>?
    var onScanInvalidated: (() -> Void)? {
        didSet { scannedRevision = editCanvas?.revision ?? 0 }
    }
    private var previewRevision: Int?
    private var savedDraftRevision: Int?
    private var updatingFrame = false
    private var draggingImage = false
    private var clickedIcon = false
    @Published private(set) var foldTransition: PinFoldTransition?
    private var foldCompletion: Task<Void, Never>?
    private var motionFrame = CGRect.zero
    private var motionScreens: [PinScreen] = []
    private(set) var layoutRevision: UInt = 0
    private var dragEnd: Task<Void, Never>?
    private var originalSize: CGSize = .zero
    private let adapter: any PinColorAdapter
    private let imageNumber: Int
    private let screens: @MainActor () -> [PinScreen]

    init(controller: PinController, state: PinState, document: CaptureDocument?,
         adapter: any PinColorAdapter = PinColorSync(), imageNumber: Int = 1,
         screens: @escaping @MainActor () -> [PinScreen] = { PinScreen.all }) {
        self.id = state.id
        self.state = state
        playback = state.video == nil ? nil : VideoPlayback()
        self.document = document
        self.owner = controller
        self.motionPreferences = controller.motionPreferences
        self.adapter = adapter
        self.imageNumber = imageNumber
        self.screens = screens
        super.init()
    }

    var title: String {
        if let video = state.video { return video.url.lastPathComponent }
        if let text = state.text { return String(text.prefix(48)) }
        return String(localized: "贴图 \(imageNumber)")
    }

    var colorSource: String {
        if state.sampling.original { return String(localized: "原图") }
        switch state.sampling.effect {
        case .proof: return String(localized: "ICC 预览")
        case .gray: return String(localized: "灰度预览")
        case .original: return String(localized: "当前预览")
        }
    }

    var canUseColors: Bool {
        guard sampling, !shutdownStarted, !previewPending, raster != nil else { return false }
        guard editing else { return true }
        guard let editCanvas else { return false }
        return !editInProgress && !editCanvas.hasUnfinishedEdit && previewRevision == editCanvas.revision
    }

    var palette: [CaptureColor] {
        guard canUseColors else { return [] }
        return state.sampling.automatic ? automaticColors : state.sampling.points.compactMap { raster?.color(at: $0) }
    }

    func present() {
        render()
        panel.delegate = self
        panel.onContextClick = { [weak self] event in self?.showContextMenu(event) ?? false }
        panel.onClick = { [weak self] event in
            guard let self else { return false }
            if foldTransition?.collapsing == true { return true }
            // A double-click on the icon must not immediately fold the
            // restored image under the pointer.
            if clickedIcon && event.clickCount == 2 { return true }
            clickedIcon = state.folded
            if clickedIcon {
                // Let the icon's drag gesture receive the first click even
                // when the original drag surface never made the panel key.
                if !panel.isKeyWindow { panel.makeKey() }
                return false
            }
            if dismissedOutside { hover(true) }
            if let playback {
                let point = event.locationInWindow
                if point.x > panel.frame.width - 24 && point.y < 24 { return false }
                if playback.issue == nil || point.y > panel.frame.height - 24 {
                    handleDragAreaClick(event)
                    return true
                }
            }
            if state.text != nil {
                let point = event.locationInWindow
                let bounds = CGRect(origin: .zero, size: panel.frame.size)
                let resize = point.x > bounds.maxX - 22 && point.y < 22
                if !resize && !bounds.insetBy(dx: 16, dy: 16).contains(point) {
                    handleDragAreaClick(event)
                    return true
                }
            }
            let switched = owner?.followIfSampling(self) ?? false
            if switched { panel.orderFrontRegardless() }
            return switched
        }
        panel.onKey = { [weak self] event in
            guard let self else { return false }
            if dismissedOutside { dismissedOutside = false; hover(hovering) }
            return sampleKey(event)
        }
        panel.isMovableByWindowBackground = false
        panel.acceptsMouseMovedEvents = true
        let content = NSHostingController(rootView: PinSurface(session: self))
        content.sizingOptions = []
        panel.contentViewController = content
        tools.level = NSWindow.Level(rawValue: NSWindow.Level.floating.rawValue + 1)
        tools.delegate = self
        tools.onKey = { [weak self] event in self?.sampleKey(event) ?? false }
        let toolbar = NSHostingView(rootView: PinTools(session: self))
        toolbar.sizingOptions = [.intrinsicContentSize]
        tools.contentView = toolbar
        tools.hasShadow = false
        reposition(on: screens())
        applyWindowSettings()
    }

    private func showContextMenu(_ event: NSEvent) -> Bool {
        guard !shutdownStarted, !moving, !composingNote, let view = panel.contentView else { return false }
        // Keep the system's spelling, selection and edit commands in text views.
        if !state.folded, state.text != nil,
           let editor = view.hitTest(event.locationInWindow) as? NSTextView,
           editor.isEditable || editor.selectedRange().length > 0 { return false }

        if foldTransition != nil { reposition(on: screens()) }
        trackingContextMenu = true
        setOptionsOpen(false)
        syncMouseAccess()
        defer {
            trackingContextMenu = false
            syncMouseAccess()
        }
        NSMenu.popUpContextMenu(contextMenu(), with: event, for: view)
        return true
    }

    func reposition(on screens: [PinScreen]) {
        guard !screens.isEmpty else { return }
        cancelFoldTransition()
        trajectory = nil
        updatingFrame = true
        layoutRevision &+= 1
        let target = state.displayFrame(on: screens)
        let destination = PinScreen.best(for: target, screens: screens)
        panel.setFrame(destination?.pixelAligned(target) ?? target, display: true)
        // If a display disappears while the button is held down, only motion
        // *after* AppKit's temporary fallback should replace the saved anchor.
        if moving {
            motionFrame = panel.frame
            motionScreens = screens
        }
        updatingFrame = false
        if tools.isVisible { positionTools() }
    }

    private func applyWindowSettings() {
        guard !shutdownStarted else { return }
        if let playback, let video = state.video {
            if state.hidden || state.folded {
                playback.player.pause()
                rememberVideo()
            } else if playback.issue == nil {
                playback.restore(video)
            }
        }
        if state.hidden || state.folded || state.pass || editing {
            if optionsOpen { optionsOpen = false }
            owner?.hideAlignment()
        }
        syncOpacity()
        syncMouseAccess()
        if let owner { owner.motionClock.refresh(owner) }
        if state.hidden {
            panel.orderOut(nil)
            hideControls()
        } else {
            panel.orderFrontRegardless()
            if panel.ignoresMouseEvents || state.folded { hideControls() }
        }
        owner?.syncSamplingVisibility(self) { owner?.showSampling(self, makeKey: false) }
    }

    var needsMotionClock: Bool {
        !shutdownStarted && !state.hidden && !state.folded && (motionMode != .still || state.pass)
    }

    private var usingControls: Bool {
        moving || editing || editingNote || composingNote || sampling || optionsOpen || trackingContextMenu
    }

    var automaticallyMoving: Bool {
        motionMode != .still && !interacting && !usingControls && !state.hidden && !state.folded && !shutdownStarted
    }

    func setMotionMode(_ mode: PinMotionMode) {
        guard !shutdownStarted, mode != motionMode else { return }
        trajectory = nil
        motionMode = mode
        if mode == .still && !moving { reposition(on: screens()) }
        if let owner { owner.motionClock.refresh(owner) }
        syncMouseAccess()
        if tools.isVisible { positionTools() }
    }

    // Temporary access never changes the user's saved click-through choice.
    func updateInteraction(held: Bool) {
        guard held != interacting else { return }
        if !held && NSEvent.pressedMouseButtons != 0 { return }
        interacting = held
        syncMouseAccess()
        if held && panel.frame.contains(NSEvent.mouseLocation) { hover(true) }
    }

    private func syncMouseAccess() {
        guard !shutdownStarted else { return }
        if !needsMotionClock && interacting { interacting = false }
        let ignore = automaticallyMoving || (state.allowsPass && !interacting && !usingControls)
        if ignore != panel.ignoresMouseEvents { panel.ignoresMouseEvents = ignore }
        if ignore && (tools.isVisible || closeControl?.isVisible == true) {
            hovering = false
            hideControls()
        }
    }

    func advanceMotion(seconds: Double, pointer: CGPoint, screens: [PinScreen]) {
        guard foldTransition == nil, automaticallyMoving, trajectory?.resting(mode: motionMode, pointer: pointer) != true,
              panel.isVisible, !screens.isEmpty else { return }
        if trajectory == nil, let screen = PinScreen.best(for: panel.frame, screens: screens) {
            trajectory = PinTrajectory(frame: panel.frame, screen: screen, size: state.placement.frame.size)
        }
        guard let target = trajectory?.advance(mode: motionMode, seconds: seconds, pointer: pointer,
                                               screens: screens, speed: motionSpeed),
              let frame = trajectory?.screen.pixelAligned(target) else { return }
        guard frame != panel.frame else { return }
        if frame.size == panel.frame.size { panel.setFrameOrigin(frame.origin) }
        else { panel.setFrame(frame, display: true) }
    }

    func setOptionsOpen(_ open: Bool) {
        guard !shutdownStarted, open != optionsOpen else { return }
        optionsOpen = open
        syncMouseAccess()
        hover(hovering)
    }

    func ownsControl(_ window: NSWindow) -> Bool {
        window === panel || window === tools || window === closeControl || window === editor.window
    }

    func dismissControls() {
        // Ordering out a key toolbar can hand focus straight back to the
        // content. Ignore that callback until the user returns to this pin.
        dismissedOutside = true
        hovering = false
        if optionsOpen { optionsOpen = false; syncMouseAccess() }
        hideControls()
    }

    enum HoverRegion { case content, toolbar, close }

    func hover(_ active: Bool, region: HoverRegion = .content) {
        if active && region == .content { dismissedOutside = false }
        guard !dismissedOutside else { return }
        switch region {
        case .content: hovering = active
        case .toolbar: hoveringTools = active
        case .close: hoveringClose = active
        }
        guard !shutdownStarted, foldTransition == nil, !state.hidden, !state.folded, !panel.ignoresMouseEvents,
              !moving, !editing || sampling else { return }
        toolDismiss?.cancel()
        if hovering || hoveringTools || hoveringClose || optionsOpen || sampling || panel.isKeyWindow || tools.isKeyWindow {
            positionTools()
            tools.presentFloatingControls()
            probeForCodes()
        } else {
            toolDismiss = Task { [weak self] in
                try? await Task.sleep(for: .milliseconds(340))
                guard !Task.isCancelled, let self, !hovering, !hoveringTools, !hoveringClose, !sampling,
                      !optionsOpen, !panel.isKeyWindow, !tools.isKeyWindow else { return }
                hideControls()
            }
        }
    }

    private func probeForCodes() {
        guard containsQR == nil, qrProbe == nil, !editing, let document, let reader = owner?.reader else { return }
        qrProbe = Task(priority: .utility) { [weak self] in
            do {
                try await Task.sleep(for: .milliseconds(350))
                let codes = try await reader.detectQR(document)
                try Task.checkCancellation()
                self?.containsQR = codes.contains { !$0.payload.isEmpty }
            } catch { /* Leave failed probes available for manual retry. */ }
            if !Task.isCancelled { self?.qrProbe = nil }
        }
    }

    private func hideControls() {
        qrProbe?.cancel()
        qrProbe = nil
        toolDismiss?.cancel()
        hoveringTools = false
        hoveringClose = false
        closeControl?.orderOut(nil)
        tools.orderOut(nil)
    }

    private func positionTools() {
        let view = tools.contentView
        let size = view?.fittingSize ?? CGSize(width: 290, height: 40)
        guard let screen = PinScreen.best(for: panel.frame, screens: screens()) else { return }
        let target = screen.toolbar(size: size, anchor: panel.frame)
        if tools.frame != target { tools.setFrame(target, display: true) }
        // A separate accessory keeps the close target independent of pin
        // opacity, text dragging, color sampling and captured content.
        guard !editing, !state.folded, !state.hidden, !panel.ignoresMouseEvents, !moving else {
            closeControl?.orderOut(nil)
            return
        }
        let control = closeControl ?? PinPanel()
        if closeControl == nil {
            control.level = tools.level
            control.becomesKeyOnlyIfNeeded = true
            control.hasShadow = false
            control.contentView = NSHostingView(rootView: PinCloseButton(session: self))
            closeControl = control
        }
        guard let size = control.contentView?.fittingSize,
              let frame = screen.closeButton(size: size, anchor: panel.frame, toolbar: tools.frame, sampling: sampling)
        else {
            control.orderOut(nil)
            return
        }
        if control.frame != frame { control.setFrame(frame, display: true) }
        control.presentFloatingControls()
    }

    func windowDidBecomeKey(_ notification: Notification) { hover(hovering) }
    func windowDidResignKey(_ notification: Notification) { hover(hovering) }

    func windowDidMove(_ notification: Notification) {
        guard notification.object as? NSWindow === panel, !updatingFrame, moving else { return }
        if draggingImage { owner?.align(self) }
    }

    func windowDidChangeScreen(_ notification: Notification) {
        guard notification.object as? NSWindow === panel, !shutdownStarted else { return }
        // The converted proof is display-independent. AppKit color-matches
        // its embedded profile to the new display without rerunning ColorSync.
        panel.contentView?.needsDisplay = true
        if sampling { owner?.hideLoupe() }
        if tools.isVisible { positionTools() }
    }

    // Only the existing drag surfaces opt in. Text selection, Markdown
    // controls, video retry and resize handles keep their native clicks.
    func handleDragAreaClick(_ event: NSEvent) {
        guard !shutdownStarted, !state.folded else { return }
        dragEnd?.cancel()
        if event.clickCount == 2, !sampling, !editing, !editingNote, !composingNote,
           owner?.foldOnDoubleClick == true {
            // A fast second press can arrive before the first drag's release poll.
            if moving { endMotion() }
            fold()
            return
        }
        draggingImage = document != nil
        beginMotion()
        panel.performDrag(with: event)
        // WindowServer returns immediately and may consume mouseUp. Only track
        // the button during a native drag so hints never survive the release.
        dragEnd = Task { [weak self] in
            while !Task.isCancelled, NSEvent.pressedMouseButtons & 1 != 0 {
                try? await Task.sleep(for: .milliseconds(24))
            }
            if !Task.isCancelled { self?.endMotion() }
        }
    }

    private func sameMotionLayout(_ current: [PinScreen]) -> Bool {
        current.count == motionScreens.count && motionScreens.allSatisfy(current.contains)
    }

    func beginMotion() {
        if foldTransition != nil { reposition(on: screens()) }
        motionScreens = screens()
        motionFrame = panel.frame
        moving = true
        optionsOpen = false
        hideControls()
        if sampling { owner?.hideLoupe() }
    }

    func endMotion() {
        draggingImage = false
        owner?.hideAlignment()
        let screens = screens()
        if motionFrame != panel.frame, !screens.isEmpty {
            // WindowServer may relocate a panel before the delayed screen notification.
            if sameMotionLayout(screens) { state.rememberMove(panel.frame, screens: screens) }
            reposition(on: screens)
        }
        motionScreens = []
        moving = false
        syncMouseAccess()
        hover(hovering)
        owner?.layoutInspector(for: self)
    }

    func resize(to width: CGFloat, height: CGFloat) {
        if playback != nil {
            let ratio = state.placement.frame.width / max(1, state.placement.frame.height)
            let next = max(154, 96 * ratio, width)
            applySize(CGSize(width: next, height: next / ratio))
            return
        }
        let ratio = originalSize.width / max(1, originalSize.height)
        let w = max(document == nil ? 154 : 60, width)
        let h = document == nil ? max(68, height) : w / max(0.0001, ratio)
        applySize(CGSize(width: w, height: h))
    }

    private func applySize(_ size: CGSize) {
        let screens = screens()
        guard let screen = PinScreen.best(for: panel.frame, screens: screens) else { return }
        if moving && !sameMotionLayout(screens) {
            reposition(on: screens)
            return
        }
        var frame = panel.frame
        frame.origin.y = frame.maxY - size.height
        frame.size = size
        let fitted = screen.pixelAligned(screen.fit(frame))
        guard fitted != panel.frame else { return }
        panel.setFrame(fitted, display: true)
        if moving { motionFrame = panel.frame }
        trajectory = nil
        // Resizing a travelling pin changes its preferred size, not its home display.
        if motionMode != .still, let home = PinScreen.best(for: state.placement.resolved(on: screens), screens: screens) {
            let anchor = state.placement.resolved(on: screens)
            let resized = CGRect(x: anchor.minX, y: anchor.maxY - panel.frame.height,
                                 width: panel.frame.width, height: panel.frame.height)
            state.placement = PinPlacement(preview: home.fit(resized), preferredSize: resized.size, screen: home)
        } else {
            state.placement = PinPlacement(panel.frame, screens: [screen])
        }
    }

    func originalScale() {
        guard originalSize.width > 0 else { return }
        let scale = panel.backingScaleFactor
        applySize(CGSize(width: originalSize.width / scale, height: originalSize.height / scale))
        if tools.isVisible { positionTools() }
        owner?.layoutInspector(for: self)
    }

    func editNote(_ text: String) {
        guard !shutdownStarted, let id = noteID, let base = state.text, let notes = owner?.notes else { return }
        notes.edit(id, text: text, base: base)
    }

    func toggleNoteEditor() {
        guard !composingNote, let id = noteID, let notes = owner?.notes else { return }
        if editingNote {
            notes.flush(id)
            if let error = notes.noteErrors[id] { owner?.message(error); return }
        }
        editingNote.toggle()
        if editingNote { panel.makeKey() }
        hover(hovering)
    }

    func fold() {
        guard !shutdownStarted, !composingNote else { return }
        let screens = screens()
        if foldTransition != nil { reposition(on: screens) }
        let source = panel.frame
        if state.folded {
            state.icon = nil
        } else {
            // Never turn an animated presentation frame into a saved icon anchor.
            let anchor = motionMode == .still ? panel.frame : state.placement.resolved(on: screens)
            let frame = PinState.iconFrame(for: anchor)
            state.icon = PinPlacement(frame, screens: screens)
        }
        let target = state.displayFrame(on: screens)
        let expanded = state.folded ? source : target
        let icon = state.folded ? target : source
        // A travelling pin may have its saved anchor on another display.
        // Never animate through a different window or across screen gaps.
        guard panel.isVisible, !state.hidden, !moving, !editing,
              !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion,
              expanded.insetBy(dx: -1, dy: -1).contains(icon), expanded.size != icon.size else {
            reposition(on: screens)
            applyWindowSettings()
            return
        }

        // Commit the logical state immediately. The panel changes size only
        // once, before opening or after closing, never during a frame.
        if !state.folded { reposition(on: screens) }
        let transition = PinFoldTransition(collapsing: state.folded, expanded: panel.frame, icon: icon)
        foldTransition = transition
        hideControls()
        applyWindowSettings()
        foldCompletion = Task { [weak self] in
            try? await Task.sleep(for: .seconds(transition.duration))
            guard !Task.isCancelled, let self else { return }
            if transition.collapsing {
                reposition(on: self.screens())
            } else {
                cancelFoldTransition()
                hover(hovering)
            }
        }
    }

    private func cancelFoldTransition() {
        guard foldTransition != nil else { return }
        foldCompletion?.cancel()
        foldCompletion = nil
        foldTransition = nil
        syncOpacity()
    }

    func hide(_ hide: Bool) {
        if hide, foldTransition != nil { reposition(on: screens()) }
        state.hidden = hide
        applyWindowSettings()
    }

    func setPass(_ pass: Bool) {
        guard !composingNote else { return }
        state.pass = pass
        if pass { owner?.stopSampling(self) }
        applyWindowSettings()
    }

    func setOpacity(_ value: Double) {
        state.opacity = value
        syncOpacity()
    }

    private func syncOpacity() {
        // During the crossfade only the expanded layer inherits the user's
        // opacity. The small icon remains fully visible in both directions.
        panel.alphaValue = state.folded || foldTransition != nil ? 1 : state.opacity
    }

    func edit() {
        guard !shutdownStarted, let document else { return }
        if editing { editor.front(); return }
        owner?.stopSampling(self)
        if state.folded { fold() }
        editing = true
        hide(false)
        hideControls()
        editor.show(CaptureEditorView(document: document, onCancel: { [weak self] in self?.editor.close() },
            onDone: { [weak self] edited in
                guard let self else { return }
                commitEdit(edited)
                editor.close()
            }, onPickColor: { [weak self] in
                guard let self else { return }
                owner?.showSampling(self)
            }, onCanvasReady: { [weak self] canvas in
                self?.attachEditor(canvas)
            }), title: String(localized: "标注贴图"), size: CGSize(width: 760, height: 530), min: CGSize(width: 390, height: 280)) {
                [weak self] in
                guard let self else { return }
                endEditing()
            }
    }

    func attachEditor(_ canvas: MarkupCanvas) {
        if let owner { canvas.preferences = owner.markupPreferences }
        editCanvas = canvas
        previewRevision = canvas.revision
        editing = true
        canvas.onChange = { [weak self, weak canvas] in
            guard let self, let canvas, !shutdownStarted else { return }
            if canvas.hasUnfinishedEdit || canvas.revision != scannedRevision { onScanInvalidated?() }
            if editInProgress != canvas.hasUnfinishedEdit {
                editInProgress = canvas.hasUnfinishedEdit
                if sampling, editInProgress { interruptSamplingGesture() }
            }
            guard !editInProgress, previewRevision != canvas.revision else { return }
            render(contentChanged: true)
        }
    }

    func endEditing() {
        if scannedRevision != 0 { onScanInvalidated?() }
        editCanvas?.onChange = nil
        editCanvas = nil
        editInProgress = false
        owner?.stopSampling(self)
        previewRevision = nil
        editing = false
        if savedDraftRevision != nil, !shutdownStarted {
            // A backup may have checkpointed the edit before the user cancelled it.
            persist(document: document)
        }
        savedDraftRevision = nil
        guard !shutdownStarted else { return }
        render(contentChanged: true)
        applyWindowSettings()
    }

    // Resolve at the instant of each action, not when a toolbar or popover was
    // created. A previously committed copy may predate the user's redactions.
    func currentImage() throws -> CaptureDocument {
        guard !shutdownStarted, let document else { throw CaptureError.invalidImage }
        guard editing else { return document }
        guard let editCanvas, !editCanvas.hasUnfinishedEdit else {
            throw LibraryError.conflict(String(localized: "请先完成当前标注，再使用贴图。"))
        }
        return try editCanvas.snapshot()
    }

    func useCurrentImage(_ action: (CaptureDocument) -> Void) {
        do { action(try currentImage()) }
        catch { owner?.message(error.localizedDescription) }
    }

    func commitEdit(_ edited: CaptureDocument) {
        guard !shutdownStarted, document != nil else { return }
        onScanInvalidated?()
        savedDraftRevision = nil
        qrProbe?.cancel()
        qrProbe = nil
        containsQR = nil
        document = edited
        persist(document: edited)
    }

    func render(contentChanged: Bool = false) {
        guard !shutdownStarted else { return }
        guard let document else { return }
        if editing, editCanvas?.hasUnfinishedEdit != false {
            // A filter/profile change during a stroke must wait for its final pixels.
            previewRevision = nil
            return
        }
        let previous = previewTask
        previous?.cancel()
        // Retain the join handle even when the next preview is immediate.
        // A cancelled ColorSync call may still own a full image buffer.
        paletteTask?.cancel()
        if sampling { interruptSamplingGesture() }
        let image: CGImage
        let editSource: (base: CGImage, masks: [CGRect])?
        do {
            if let editCanvas {
                // Share the canvas backing image. Encoding a full-size PNG on each
                // stroke blocks the editor and is unnecessary until delivery.
                image = try editCanvas.rendered()
                editSource = sampling ? (editCanvas.base, editCanvas.visibleMasks) : nil
                previewRevision = editCanvas.revision
            } else {
                image = try CaptureBitmap.image(document.composite)
                editSource = nil
            }
        } catch {
            previewRevision = nil
            clearPreview()
            owner?.message(error.localizedDescription)
            return
        }
        originalSize = image.captureSize
        let settings = state.sampling
        watchProfile(settings.effect == .proof ? settings.profile : nil)
        let prepare: @Sendable () throws -> PinPreview = { [sampling, adapter] in
            try PinPreview(image: image, document: document, settings: settings, sampling: sampling,
                           adapter: adapter, editSource: editSource)
        }

        // Plain display uses the native image directly. Bound inline sampler
        // work to a small buffer. Filters and ICC file I/O always run off-main.
        if settings.effect == .original, !sampling || image.width <= 65_536 / image.height {
            finishPreview(Result(catching: prepare))
            return
        }
        previewPending = true
        raster = nil
        referenceThumbnail = nil
        automaticColors = []
        if display == nil || contentChanged || settings.effect == .original { display = image }
        previewTask = Task { [weak self] in
            // Don't stack multiple full-resolution conversion buffers on rapid
            // effect changes. ColorSync may finish a conversion after cancellation.
            await previous?.value
            guard !Task.isCancelled else { return }
            let worker = Task.detached(priority: .userInitiated, operation: prepare)
            let result = await withTaskCancellationHandler { await worker.result } onCancel: { worker.cancel() }
            guard !Task.isCancelled, let self, !shutdownStarted else { return }
            previewTask = nil
            finishPreview(result)
        }
    }

    func waitForPreview() async {
        while previewPending, let task = previewTask { await task.value }
    }

    private func finishPreview(_ result: Result<PinPreview, Error>) {
        previewPending = false
        switch result {
        case .success(let preview):
            if let warning = preview.fallback {
                state.sampling.effect = .original
                state.sampling.profile = nil
                watchProfile(nil)
                owner?.message(warning)
            }
            display = preview.display
            guard sampling else { return }
            sourceName = preview.sourceSpace.flatMap { NSColorSpace(cgColorSpace: $0)?.localizedName } ?? String(localized: "按 sRGB 预览")
            raster = preview.raster
            referenceThumbnail = preview.thumbnail
            refreshPalette()
        case .failure(let error):
            clearPreview()
            if !(error is CancellationError) { owner?.message(error.localizedDescription) }
        }
    }

    private func clearPreview() {
        previewTask?.cancel()
        if shutdownStarted { previewTask = nil }
        previewPending = false
        paletteTask?.cancel()
        if sampling { owner?.hideLoupe() }
        display = nil
        referenceThumbnail = nil
        raster = nil
        automaticColors = []
    }

    private func watchProfile(_ file: URL?) {
        guard watchedProfile != file else { return }
        profileWatch?.cancel()
        profileWatch = nil
        watchedProfile = nil
        guard let file else { return }
        let descriptor = open(file.path, O_EVTONLY | O_CLOEXEC)
        guard descriptor >= 0 else { return }
        let watch = DispatchSource.makeFileSystemObjectSource(
            fileDescriptor: descriptor, eventMask: [.delete, .rename, .write, .revoke], queue: .main)
        watch.setCancelHandler { close(descriptor) }
        watch.setEventHandler { [weak self] in
            guard let self, self.watchedProfile == file, !self.shutdownStarted else { return }
            self.watchProfile(nil)
            self.render()
        }
        profileWatch = watch
        watchedProfile = file
        watch.activate()
    }

    func apply(effect: PinEffect, profile: URL? = nil) {
        state.sampling.effect = effect
        state.sampling.profile = profile
        render()
    }

    // The pin's own effects menu remains usable outside sampling. An inspector
    // menu, however, belongs to exactly one visit to this pin.
    func acceptsInspectorAction(_ generation: Int?) -> Bool {
        guard !shutdownStarted else { return false }
        guard let generation else { return true }
        return sampling && generation == samplingGeneration
    }

    func chooseProfile(generation: Int? = nil) {
        guard acceptsInspectorAction(generation) else { return }
        let dialog = NSOpenPanel()
        dialog.title = String(localized: "选择 ICC 软打样配置")
        dialog.allowedContentTypes = ["icc", "icm"].compactMap { UTType(filenameExtension: $0) }
        dialog.allowsMultipleSelection = false
        if dialog.runModal() == .OK, acceptsInspectorAction(generation), let path = dialog.url {
            apply(effect: .proof, profile: path)
        }
    }

    var canStartSampling: Bool {
        !shutdownStarted && document != nil && (!editing || editCanvas?.hasUnfinishedEdit == false)
    }

    func startSampling() {
        guard canStartSampling else { return }
        if sampling, previewPending || canUseColors { return }
        if !sampling { samplingGeneration &+= 1 }
        dismissedOutside = false
        sampling = true
        syncMouseAccess()
        render(contentChanged: editing)
        hover(hovering)
    }

    // A drag belongs to one raster. Preserve the last committed region when
    // edits or filter changes invalidate the pixels under the pointer.
    private func interruptSamplingGesture() {
        if choosingRegion { choosingRegion = false }
        if dragBox != nil { dragBox = nil }
        owner?.hideLoupe()
    }

    func stopSampling() {
        sampling = false
        syncMouseAccess()
        choosingRegion = false
        dragBox = nil
        raster = nil
        referenceThumbnail = nil
        paletteTask?.cancel()
        automaticColors = []
        if editing { hideControls() }
        hover(hovering)
    }

    func screenPoint(_ p: PinSample) -> CGPoint {
        raster?.point(p, in: panel.frame) ?? panel.frame.origin
    }

    func select(_ index: Int, holding: Bool = false) {
        guard canUseColors, state.sampling.points.indices.contains(index) else { return }
        // Reveal a scrolled-away row without dirtying its recovery record.
        // A new selection also ends any older drag, even if its index matches.
        sampleSelectionRevision &+= 1
        if state.sampling.selected != index { state.sampling.selected = index }
        owner?.showLoupe(self, at: state.sampling.points[index], briefly: !holding)
    }

    func add(_ p: PinSample) {
        guard canUseColors else { return }
        guard raster?.color(at: p) != nil else {
            owner?.message(String(localized: "不能从遮挡或透明区域取色。"))
            return
        }
        state.sampling.points.append(p)
        state.sampling.visible = true
        state.sampling.selected = state.sampling.points.count - 1
    }

    func moveSample(_ point: PinSample, dragging: Bool = false) {
        let index = state.sampling.selected
        // Allow an existing marker to traverse gaps one pixel at a time.
        // The raster alone determines if its new position yields a colour.
        guard canUseColors, let raster, state.sampling.points.indices.contains(index),
              state.sampling.points[index] != point, (0..<raster.width).contains(point.x),
              (0..<raster.height).contains(point.y) else { return }
        if !dragging { sampleSelectionRevision &+= 1 }
        state.sampling.points[index] = point
        owner?.showLoupe(self, at: point, briefly: !dragging)
    }

    func deleteSample() {
        let index = state.sampling.selected
        guard canUseColors, state.sampling.points.indices.contains(index) else { return }
        state.sampling.points.remove(at: index)
        state.sampling.selected = min(index, max(0, state.sampling.points.count - 1))
        owner?.hideLoupe()
    }

    func sampleKey(_ event: NSEvent) -> Bool {
        guard event.modifierFlags.intersection([.command, .option, .control, .shift]).isEmpty else { return false }
        if optionsOpen, event.keyCode == 53 {
            setOptionsOpen(false)
            return true
        }
        guard sampling, !event.isARepeat || [123, 124, 125, 126].contains(event.keyCode) else { return false }
        if event.keyCode == 53 {
            if choosingRegion { choosingRegion = false; dragBox = nil } else { owner?.stopSampling(self) }
            return true
        }
        guard canUseColors, state.sampling.points.indices.contains(state.sampling.selected) else { return false }
        var p = state.sampling.points[state.sampling.selected]
        switch event.keyCode {
        case 51, 117: deleteSample(); return true
        case 123: p.x -= 1
        case 124: p.x += 1
        case 125: p.y += 1
        case 126: p.y -= 1
        default: return false
        }
        moveSample(p)
        return true
    }

    func refreshPalette() {
        paletteTask?.cancel()
        automaticColors = []
        guard state.sampling.automatic, let raster else { return }
        let region = state.sampling.region
        paletteTask = Task { [weak self] in
            let task = Task.detached(priority: .userInitiated) { raster.palette(in: region) }
            let result = await withTaskCancellationHandler { await task.value } onCancel: { task.cancel() }
            if !Task.isCancelled { self?.automaticColors = result }
        }
    }

    func exportPNG(palette: Bool = false,
                   choose: @MainActor (String) throws -> URL = { try ImageExport.destination(name: $0) }) {
        guard !shutdownStarted, let document else { return }
        // The save panel runs a nested event loop. Remember the document and
        // editor revisions, but defer pixel rendering until a URL is chosen.
        let canvas = editCanvas
        let revision = canvas?.revision
        guard !editing || canvas?.hasUnfinishedEdit == false else {
            owner?.message(String(localized: "请先完成当前标注，再使用贴图。"))
            return
        }
        weak let sampler = raster
        let settings = state.sampling
        let colors = palette ? self.palette : []
        if palette && (choosingRegion || colors.isEmpty) { return }
        do {
            let destination = try choose(palette ? String(localized: "AndThen 色板") : String(localized: "AndThen 贴图"))
            guard !shutdownStarted else { return }
            guard canvas === editCanvas, revision == canvas?.revision, canvas?.hasUnfinishedEdit != true,
                  self.document?.composite == document.composite, self.document?.markup == document.markup else {
                owner?.message(String(localized: "贴图已更改，请重新导出。"))
                return
            }
            let data: Data
            if palette {
                let current = state.sampling
                guard canUseColors, !choosingRegion, sampler === raster, current.automatic == settings.automatic,
                      current.labelPalette == settings.labelPalette, current.region == settings.region,
                      current.points == settings.points, colors == self.palette else {
                    owner?.message(String(localized: "色板已更改，请重新导出。"))
                    return
                }
                data = try palettePNG()
            } else {
                data = try CaptureBitmap.png(CaptureBitmap.image(currentImage().composite))
            }
            try data.write(to: destination, options: .atomic)
        } catch is CancellationError {
            return
        } catch { owner?.message(error.localizedDescription) }
    }

    func palettePNG() throws -> Data {
        guard !choosingRegion else { throw CaptureError.invalidSelection }
        return try PinPaletteImage.render(palette, includeHex: state.sampling.labelPalette)
    }

    func copyPalette() {
        do {
            let png = try palettePNG()
            owner?.copy(document: CaptureDocument(original: png, composite: png))
        } catch { owner?.message(error.localizedDescription) }
    }

    private func scheduleSave() {
        guard !shutdownStarted else { return }
        pendingWrite?.cancel()
        pendingWrite = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(400))
            if !Task.isCancelled { self?.persist() }
        }
    }

    private func persist(document: CaptureDocument? = nil) {
        guard !shutdownStarted, pendingWrite != nil || document != nil else { return }
        pendingWrite?.cancel()
        pendingWrite = nil
        owner?.persist(state, document: document)
    }

    private func rememberVideo() {
        guard let playback, playback.duration > 0, var video = state.video else { return }
        let time = playback.player.currentTime().seconds
        let position = time.isFinite ? max(0, time) : playback.seconds
        guard video.seconds != position || video.muted != playback.muted || video.looping != playback.looping else { return }
        video.seconds = position
        video.muted = playback.muted
        video.looping = playback.looping
        state.video = video
    }

    func checkpoint() throws {
        guard !shutdownStarted else { return }
        rememberVideo()
        if composingNote { throw LibraryError.conflict(String(localized: "请先完成笔记输入。")) }
        if editing, let editCanvas {
            guard !editCanvas.hasUnfinishedEdit else {
                throw LibraryError.conflict(String(localized: "请先完成正在输入或拖动的标注。"))
            }
            if editCanvas.revision > 0, savedDraftRevision != editCanvas.revision {
                let snapshot = try currentImage()
                persist(document: snapshot)
                savedDraftRevision = editCanvas.revision
                return
            }
        }
        persist()
    }

    func shutdown() {
        guard !shutdownStarted else { return }
        shutdownStarted = true
        cancelFoldTransition()
        qrProbe?.cancel()
        if let owner { owner.motionClock.refresh(owner) }
        playback?.close()
        owner?.stopSampling(self)
        onScanInvalidated?()
        clearPreview()
        watchProfile(nil)
        dragEnd?.cancel()
        pendingWrite?.cancel()
        paletteTask?.cancel()
        toolDismiss?.cancel()
        editor.close()
        closeControl?.close()
        closeControl?.contentView = nil
        closeControl = nil
        tools.close()
        panel.close()
        panel.contentViewController = nil
        tools.contentView = nil
        owner = nil
    }
}
