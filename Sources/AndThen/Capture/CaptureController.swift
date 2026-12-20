import AppKit
import SwiftUI

@MainActor final class CaptureController: ObservableObject {
    var onSave: ((CaptureDocument, CaptureAction) async throws -> Void)?
    var onRecord: ((FrozenDesktop, CGRect, CaptureWindow?, @escaping (RecordingSetupOutcome) -> Void) throws -> Void)?
    var onCopyText: ((String) throws -> Void)?
    var onQR: ((CaptureController, [CaptureQR]?) -> Void)?
    var onOCR: ((CaptureController, OCRResult) -> Void)?
    weak var recognitionTip: TextTipPanel? {
        didSet {
            if oldValue != nil, recognitionTip == nil { stopReading() }
        }
    }
    private(set) var recognitionAnchor = CGRect.zero
    @Published private(set) var detectedCodes: [CaptureQR] = []
    private var detection: Task<Void, Never>?
    var onMessage: ((String) -> Void)?
    var onFreezeFailure: ((Error, Bool) -> Void)?
    var pinWindowIDs: () -> [CGWindowID] = { [] }
    var currentWindows: (() -> [CaptureWindow])?

    private let reader: any CaptureImageReading
    private struct Acquisition {
        let freezer: any DesktopFreezing
        let windows: any WindowCapturing
    }
    private let acquisition: Acquisition?
    private let defaults: UserDefaults
    let preferences: CapturePreferences
    let beautyPreferences: CapturePreferences
    private let lastKey = "capture.lastRegion"
    private var session: UUID?
    var isActive: Bool { session != nil }
    private(set) var editors: [CaptureController] = []
    private weak var parent: CaptureController?
    private var detachedRegion: CaptureRegion?
    var sourceApplication: String?
    private var desktop: FrozenDesktop?
    private(set) var selection: CGRect?
    private(set) var previewTiles: [CGDirectDisplayID: FrozenDesktop.PreviewTile] = [:]
    private(set) var selectedWindow: CaptureWindow?
    private(set) var preview: CGRect?
    private(set) var hovered: CGRect?
    private(set) var historical = false
    private(set) var activeScreen: CaptureScreen?
    private var scale: CGFloat = 1
    let pinTransition = CapturePinTransition()
    let thumbnail = WindowThumbnail()
    private(set) var editorWindow: CaptureEditorWindow?
    @Published private(set) var editorCrop: CaptureEditorCrop?
    private var panels: [CapturePanel] = []
    private var palette: CapturePanel?
    private var loupe: CapturePanel?
    private var shortcutMonitor: Any?
    private var screenObserver: NSObjectProtocol?
    private var work: Task<Void, Never>?
    private var suspended = false
    private var suppressOption = false
    private var spaceHeld = false
    private var deactivateObserver: NSObjectProtocol?
    private var liveWindows: [CaptureWindow] = []
    private var tracking: Task<Void, Never>?
    @Published private(set) var liveWindowMode = false
    @Published private(set) var capturingWindow = false
    private var previousApp: NSRunningApplication?
    private(set) var editing: CaptureEditSession?
    private var recognition: Task<Void, Never>?
    private var recognitionID: UUID?
    private var rendering = false
    private enum Drag {
        case new(CGPoint, CaptureWindow?, live: Bool)
        case move(CGPoint, CGRect)
        case resize(CaptureHandle, CGRect, CGPoint)
        case annotation
    }
    private var gesture: Drag?
    @Published private(set) var canvas: MarkupCanvas?
    @Published private(set) var includePins = true
    private let sampleRenderer = BeautyPreviewRenderer()
    private var sampleTask: Task<Void, Never>?
    private var sampleImage: CGImage?
    private var pendingPixel: CGPoint?
    @Published private(set) var picking = false {
        didSet {
            if !picking {
                sampleTask?.cancel()
                sampleTask = nil
                pendingPixel = nil
                sampleImage = nil
                loupe?.contentView = nil
            }
        }
    }
    @Published private(set) var busy = false
    var hasCopiedResult: Bool { editing?.hasCopiedResult == true }
    var confirmTitle: String { hasCopiedResult ? String(localized: "仅保存截图") : String(localized: "复制并保存") }
    let feedback = CaptureFeedback()
    private var selectionStatus = ""
    var status: String { editing?.status ?? selectionStatus }
    var canExportOnly: Bool { editing?.canExportOnly == true }
    var retryAvailable: Bool { editing?.retryAvailable == true }

    init(
        reader: any CaptureImageReading = VisionImageReader(), freezer: (any DesktopFreezing)? = nil,
        defaults: UserDefaults = .standard, store: LibraryStore? = nil,
        windowCapture: (any WindowCapturing)? = nil
    ) {
        self.reader = reader
        acquisition = Acquisition(freezer: freezer ?? ScreenKitFreezer(), windows: windowCapture ?? ScreenKitWindowCapture())
        self.defaults = defaults
        self.preferences =
            defaults === UserDefaults.standard ? .shared : CapturePreferences(defaults: defaults)
        beautyPreferences = store.map { CapturePreferences(defaults: defaults, store: $0) } ?? preferences
    }

    // A window hosts an edit without desktop acquisition or global monitors.
    private init(editorOf owner: CaptureController) {
        parent = owner
        reader = owner.reader
        acquisition = nil
        defaults = owner.defaults
        preferences = owner.preferences
        beautyPreferences = owner.beautyPreferences
        onSave = owner.onSave
        onCopyText = owner.onCopyText
        onQR = owner.onQR
        onOCR = owner.onOCR
        onMessage = owner.onMessage
        session = UUID()
        historical = true
    }

    func start(repeatLast: Bool = false, messageAfterFreeze: String? = nil) {
        guard let acquisition, beginSession() else { return }
        let token = session
        suppressOption = NSEvent.modifierFlags.contains(.option)
        includePins = preferences.includePins
        work = Task { [weak self] in
            guard let self else { return }
            do {
                let visiblePins = pinWindowIDs()
                let scene = try await acquisition.freezer.freeze(pinWindowIDs: visiblePins, includingPins: includePins)
                guard session == token else { return }
                guard Set(visiblePins) == Set(pinWindowIDs()) else { throw CaptureError.pinsUnavailable }
                let pointer = NSEvent.mouseLocation
                try prepareSelection(
                    scene, repeatLast: repeatLast, pointer: pointer,
                    includingPins: includePins, optionHeld: NSEvent.modifierFlags.contains(.option))
                // A valid repeat is a direct copy. Install overlays only if
                // manual selection or a retry is actually needed.
                if !busy {
                    present(scene)
                    updateMode(NSEvent.modifierFlags)
                    updateHover(pointer, animated: false)
                }
                if let messageAfterFreeze { message(messageAfterFreeze) }
            } catch {
                if session == token {
                    cancel()
                    if let onFreezeFailure {
                        onFreezeFailure(error, repeatLast)
                    } else {
                        onMessage?(error.localizedDescription)
                    }
                }
            }
        }
    }

    private func beginSession() -> Bool {
        guard !isActive else {
            onMessage?(String(localized: "请先完成或取消当前截图。"))
            return false
        }
        pinTransition.finish()
        thumbnail.dismiss()
        session = UUID()
        previousApp = NSWorkspace.shared.frontmostApplication
        return true
    }

    func prepareSelection(
        _ scene: FrozenDesktop, repeatLast: Bool, pointer: CGPoint,
        includingPins: Bool, optionHeld: Bool = false
    ) throws {
        guard scene.displays.count > 0 else { throw CaptureError.screenUnavailable }
        desktop = scene
        includePins = includingPins
        suppressOption = suppressOption && optionHeld
        activeScreen = scene.screens.first { $0.frame.contains(pointer) } ?? scene.screens.first
        if repeatLast, selectLastRegion() {
            commit(.copy)
            return
        }
        updateHover(pointer, option: optionHeld, animated: false)
    }

    // Only recover geometry. The local shortcut stops here so the selection
    // can be adjusted, while the global repeat action explicitly commits.
    @discardableResult func selectLastRegion() -> Bool {
        guard let desktop, !historical, selection == nil, gesture == nil,
              !busy, !suspended, !picking, !liveWindowMode else { return false }
        guard let data = defaults.data(forKey: lastKey),
              let last = try? JSONDecoder().decode(CaptureRegion.self, from: data),
              let rect = last.resolved(in: desktop.screens)
        else {
            message(String(localized: "没有可复用的区域，或屏幕布局已改变，请重新框选。"))
            return false
        }
        do {
            try accept(rect)
            return true
        } catch {
            message(String(localized: "无法截取上次区域，请重新框选。"))
            return false
        }
    }

    func edit(_ document: CaptureDocument, on display: CaptureScreen? = nil, present: Bool = true) {
        do {
            try openWindow(MarkupCanvas(document: document), on: display, transferring: false, present: present)
        } catch {
            onMessage?(error.localizedDescription)
        }
    }

    func detachSelection(present: Bool = true) {
        guard editorWindow == nil, let canvas, let activeScreen, selection != nil,
              !busy, !suspended, !picking, gesture == nil,
              canvas.finishText(), !canvas.hasUnfinishedEdit else { return }
        do {
            try openWindow(canvas, on: activeScreen, transferring: true, present: present)
        } catch {
            message(error.localizedDescription)
        }
    }

    private func openWindow(_ editor: MarkupCanvas, on display: CaptureScreen?, transferring: Bool, present: Bool) throws {
        let screens = CaptureScreen.current
        guard let screen = screens.first(where: { $0.identity == display?.identity })
                ?? screens.first(where: { $0.frame.contains(NSEvent.mouseLocation) }) ?? screens.first,
              let target = NSScreen.screens.first(where: { $0.frame == screen.frame })
        else { throw CaptureError.screenUnavailable }
        let child = CaptureController(editorOf: self)
        if transferring {
            cancelPendingRecognition()
            child.editing = editing
            if !historical, let selection, let desktop {
                child.detachedRegion = CaptureRegion(rect: selection, screens: desktop.screens)
            }
            if case .frontmost = editor.captureSource, editor.editOrigin == nil {
                editor.captureSource = .application(sourceApplication)
            }
            previousApp = nil
            finish(pinnedRegion: nil)
        }
        child.activeScreen = screen
        child.attach(editor)
        let window = CaptureEditorWindow(owner: child, image: editor.base.captureSize, screen: target)
        child.editorWindow = window
        if let prior = editors.last(where: { $0.activeScreen == screen })?.editorWindow {
            let candidate = CGPoint(x: prior.frame.minX + 24, y: prior.frame.minY - 24)
            if target.visibleFrame.contains(CGRect(origin: candidate, size: window.frame.size)) {
                window.setFrameOrigin(candidate)
            }
        }
        editors.append(child)
        child.observeKeys()
        if present {
            NSApp.activate(ignoringOtherApps: true)
            window.makeKeyAndOrderFront(nil)
        }
        child.presentFeedback()
    }

    func updateEditorFrame(_ frame: CGRect, on display: NSScreen?) {
        guard historical, let canvas, !frame.isEmpty else { return }
        selection = frame
        scale = canvas.base.captureSize.width / frame.width
        if let display, display.frame != activeScreen?.frame {
            activeScreen = CaptureScreen.current.first { $0.frame == display.frame } ?? activeScreen
        }
        hideEditorLoupe()
    }

    func hideEditorLoupe() { loupe?.orderOut(nil) }

    func beginCrop() {
        guard let editorWindow, let canvas, editorCrop == nil, !busy, !suspended, !picking,
              gesture == nil, canvas.finishText(), !canvas.hasUnfinishedEdit else { return }
        cancelPendingRecognition()
        clearMessage()
        canvas.cancelTool()
        editorWindow.makeFirstResponder(nil)
        do {
            editorCrop = try CaptureEditorCrop(canvas: canvas)
            editorWindow.redraw()
        } catch { message(error.localizedDescription) }
    }

    func cancelCrop() {
        editorCrop = nil
        editorWindow?.redraw()
    }

    func applyCrop() {
        guard let editorCrop, let canvas else { return }
        do {
            try canvas.applyCrop(editorCrop.rect)
            cancelCrop()
        } catch { message(error.localizedDescription) }
    }

    private func recoverOnCurrentScreen(_ editor: MarkupCanvas) throws {
        guard
            let screen = CaptureScreen.current.first(where: { $0.frame.contains(NSEvent.mouseLocation) })
                ?? CaptureScreen.current.first
        else { throw CaptureError.screenUnavailable }
        prepareEditor(editor, on: screen)
        if let desktop { present(desktop) }
    }

    func prepareEditor(_ editor: MarkupCanvas, on screen: CaptureScreen) {
        // When a display disappears, freeze the accepted pixels, never a
        // transient drag or an in-flight sample from the old desktop.
        invalidateRecognition()
        gesture = nil
        if editor.isDraggingMark { editor.cancelTool() }
        preview = nil
        picking = false
        historical = true
        selectedWindow = nil
        activeScreen = screen
        let size = editor.base.captureSize
        scale = max(
            size.width / (screen.frame.width * 0.9), size.height / (screen.frame.height * 0.75),
            min(screen.scale, 1))
        selection = CGRect(
            x: screen.frame.midX - size.width / scale / 2, y: screen.frame.midY - size.height / scale / 2,
            width: size.width / scale, height: size.height / scale)
        desktop = FrozenDesktop(displays: [FrozenDisplay(screen: screen, image: editor.base)], windows: [])
        attach(editor)
    }

    private func present(_ scene: FrozenDesktop) {
        NSApp.activate(ignoringOtherApps: true)
        panels = scene.displays.map { display in
            let panel = CapturePanel(frame: display.screen.frame, level: 2)
            panel.contentView = CaptureBackdrop(display: display, controller: self)
            panel.orderFrontRegardless()
            if display.screen.id == activeScreen?.id { panel.makeKey() }
            return panel
        }
        observeKeys()
        deactivateObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didResignActiveNotification, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.releaseSpace(NSEvent.modifierFlags) }
        }
        screenObserver = NotificationCenter.default.addObserver(
            forName: NSApplication.didChangeScreenParametersNotification, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.layoutChanged() }
        }
        refreshBar()
        presentFeedback()
    }

    private func observeKeys() {
        shortcutMonitor = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp, .flagsChanged]) {
            [weak self] event in
            MainActor.assumeIsolated { self?.key(event) == true } ? nil : event
        }
    }

    private func layoutChanged() {
        guard !busy, !suspended, isActive, layoutIsStale else { return }
        invalidateRecognition()
        if let canvas {
            canvas.finishText()
            dismissPanels()
            do {
                try recoverOnCurrentScreen(canvas)
                message(String(localized: "屏幕布局已变化，已固定原选区和标注。"))
            } catch {
                cancel()
                onMessage?(error.localizedDescription)
            }
        } else {
            cancel()
            start(messageAfterFreeze: String(localized: "屏幕布局已变化，已重新冻结，请重新选择范围。"))
        }
    }

    private func dismissPanels(pinnedRegion: CGRect? = nil) {
        feedback.hide()
        canvas?.dismissSizeHint()
        canvas?.finishText(commit: false)
        editorWindow?.delegate = nil
        editorWindow?.close()
        editorWindow = nil
        editorCrop = nil
        if liveWindowMode, !panels.isEmpty { NSCursor.arrow.set() }
        tracking?.cancel()
        tracking = nil
        liveWindows = []
        clearSnap()
        if let shortcutMonitor {
            NSEvent.removeMonitor(shortcutMonitor)
            self.shortcutMonitor = nil
        }
        spaceHeld = false
        if let deactivateObserver {
            NotificationCenter.default.removeObserver(deactivateObserver)
            self.deactivateObserver = nil
        }
        if let screenObserver {
            NotificationCenter.default.removeObserver(screenObserver)
            self.screenObserver = nil
        }
        if let pinnedRegion, !panels.isEmpty {
            pinTransition.start(
                panels, selection: pinnedRegion,
                reduceMotion: NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
            panels = []
        }
        for panel in panels + [palette, loupe].compactMap({ $0 }) {
            panel.orderOut(nil)
            panel.contentView = nil
            panel.close()
        }
        panels = []
        palette = nil
        loupe = nil
    }

    private func suspend() {
        suspended = true
        editorWindow?.orderOut(nil)
        for panel in panels { panel.orderOut(nil) }
        palette?.orderOut(nil)
        loupe?.orderOut(nil)
    }

    private var layoutIsStale: Bool {
        guard isActive, editorWindow == nil, let activeScreen else { return false }
        let current = CaptureScreen.current
        guard !current.isEmpty else { return false }
        return !current.contains(activeScreen)
            || (!historical && !CaptureScreen.sameLayout(desktop?.screens ?? [], current))
    }

    func resume() {
        guard !busy else { return }
        suspended = false
        guard isActive else { return }
        if layoutIsStale {
            layoutChanged()
            return
        }
        for panel in panels { panel.orderFrontRegardless() }
        focusActiveScreen()
        refreshBar()
    }

    private func focusActiveScreen() {
        if let editorWindow { editorWindow.makeKeyAndOrderFront(nil); return }
        let index = desktop?.screens.firstIndex { $0.id == activeScreen?.id }
        if let index, panels.indices.contains(index) {
            panels[index].makeKey()
        } else {
            panels.first?.makeKey()
        }
    }

    func cancel() {
        if capturingWindow {
            work?.cancel()
            capturingWindow = false
            busy = false
        }
        finish(pinnedRegion: nil)
    }

    private func finish(pinnedRegion: CGRect?) {
        guard !busy else { return }
        session = nil
        work?.cancel()
        work = nil
        invalidateRecognition()
        stopDetection()
        dismissPanels(pinnedRegion: pinnedRegion)
        desktop = nil
        canvas = nil
        editing = nil
        selection = nil
        previewTiles = [:]
        selectedWindow = nil
        preview = nil
        gesture = nil
        activeScreen = nil
        selectionStatus = ""
        picking = false
        historical = false
        liveWindowMode = false
        suspended = false
        restorePreviousApp()
        parent?.editors.removeAll { $0 === self }
        parent = nil
    }

    private func restorePreviousApp() {
        if let previousApp, NSApp.isActive,
            previousApp.processIdentifier != ProcessInfo.processInfo.processIdentifier
        {
            previousApp.activate(options: [])
        }
        previousApp = nil
    }

    func outputSize(_ rect: CGRect) -> CGSize {
        if historical, let canvas { return canvas.base.captureSize }
        return desktop?.outputSize(rect) ?? .zero
    }
    private func redraw() { for panel in panels { panel.contentView?.needsDisplay = true } }
    private func attach(_ editor: MarkupCanvas) {
        editor.preferences = preferences
        if editing?.image !== editor.session { editing = CaptureEditSession(image: editor.session) }
        canvas = editor
        detectCodes(in: editor)
        var last = editor.revision
        var editingMark = editor.hasUnfinishedEdit
        var masked = editor.hasMasks
        editor.onChange = { [weak self, weak editor] in
            guard let self, let editor, self.canvas === editor else { return }
            if editor.hasUnfinishedEdit { cancelPendingRecognition() }
            if editingMark != editor.hasUnfinishedEdit || editor.revision != last {
                editingMark = editor.hasUnfinishedEdit
                detectCodes(in: editor)
            }
            if editor.revision != last {
                last = editor.revision
                invalidateRecognition()
                editing?.edited()
                let previouslyMasked = masked
                masked = editor.hasMasks
                if masked && !previouslyMasked { message(Self.maskNotice) }
                else if !masked || status != Self.maskNotice { clearMessage() }
            }
            if let selection {
                editorWindow?.redraw()
                for panel in panels {
                    if let view = panel.contentView as? CaptureBackdrop,
                        let piece = view.markupRedrawRect(for: selection)
                    {
                        view.setNeedsDisplay(piece)
                    }
                }
            }
        }
        editor.onPickColor = { [weak self] in self?.togglePicker() }
        editor.onError = { [weak self] error in self?.message(error) }
    }

    private func accept(_ rect: CGRect, toolbarScreen: CaptureScreen? = nil, window: CaptureWindow? = nil) throws {
        guard let desktop, !rect.isEmpty else { throw CaptureError.invalidSelection }
        let image = try desktop.crop(rect, includingPins: includePins)
        let nextScale = desktop.scale(rect)
        if let selection, let canvas {
            let offset = desktop.markupOffset(from: selection, to: rect, outputScale: nextScale)
            canvas.reframe(image: image, scale: nextScale / scale, offset: offset,
                           remapMask: desktop.maskReframer(from: selection, to: rect))
        } else {
            attach(MarkupCanvas(image: image))
        }
        scale = nextScale
        selectedWindow = window
        canvas?.captureSource = window?.source ?? .frontmost
        selection = rect
        previewTiles = desktop.previewTiles(rect)
        // At a shared edge the release screen can own the pointer but none
        // of the pixels. Only infer placement when no screen was specified.
        if let toolbarScreen {
            activeScreen = toolbarScreen
        } else if activeScreen?.frame.intersection(rect).isEmpty != false {
            activeScreen = desktop.screens.max { a, b in
                let left = a.frame.intersection(rect)
                let right = b.frame.intersection(rect)
                return left.width * left.height < right.width * right.height
            }
        }
        hovered = nil
        preview = nil
        if status != Self.maskNotice || canvas?.hasMasks != true { clearMessage() }
        refreshBar()
        redraw()
    }

    private func point(_ event: NSEvent) -> CGPoint {
        event.window?.convertPoint(toScreen: event.locationInWindow) ?? NSEvent.mouseLocation
    }
    private func canvasFrame(at point: CGPoint, fallback: CGRect) -> CGRect {
        guard !historical, let canvas, let tile = previewTiles.values.first(where: { $0.screen.contains(point) })
        else { return fallback }
        return tile.canvasFrame(size: canvas.base.captureSize)
    }

    private func local(_ p: CGPoint) -> CGPoint {
        guard let selection, !selection.isEmpty, let size = canvas?.base.captureSize else { return .zero }
        let rect = canvasFrame(at: p, fallback: selection)
        // Invert MarkupCanvas.drawImage's two independent axes, including
        // any rounding of the crop's last row or column.
        return CGPoint(
            x: (p.x - rect.minX) * (size.width / rect.width),
            y: (p.y - rect.minY) * (size.height / rect.height))
    }
    private func clearSnap() {
        hovered = nil
        showSnap(nil, animated: false)
    }
    private func updateMode(_ flags: NSEvent.ModifierFlags) {
        if !flags.contains(.option) { suppressOption = false }
        guard gesture == nil, !busy else { return }
        setLiveMode(spaceHeld
                    && (!flags.contains(.option) || suppressOption) && selection == nil && !picking)
    }

    private func setLiveMode(_ live: Bool) {
        guard live != liveWindowMode else { return }
        tracking?.cancel()
        tracking = nil
        liveWindows = []
        clearSnap()
        liveWindowMode = live
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for panel in panels { (panel.contentView as? CaptureBackdrop)?.changeMode(live: live) }
        CATransaction.commit()
        if live {
            liveWindows = currentWindows?() ?? desktop?.windows ?? []
            if !panels.isEmpty {
                tracking = Task { [weak self] in
                    while !Task.isCancelled {
                        do { try await Task.sleep(for: .milliseconds(120)) } catch { return }
                        guard let self, liveWindowMode else { return }
                        guard !busy, gesture == nil, let currentWindows else { continue }
                        liveWindows = currentWindows()
                        updateHover(NSEvent.mouseLocation)
                    }
                }
            }
        }
        refreshBar()
    }

    private func target(at p: CGPoint) -> CaptureWindow? {
        if !liveWindowMode { return desktop?.windowTarget(at: p, includingPins: includePins) }
        guard activeScreen?.frame.contains(p) == true else { return nil }
        return liveWindows.first { (includePins || !$0.isPin) && $0.frame.contains(p) }
    }

    private func updateHover(_ p: CGPoint, option: Bool? = nil, animated: Bool = true) {
        guard selection == nil, gesture == nil else { return }
        if activeScreen?.frame.contains(p) != true,
           let screen = desktop?.displays.first(where: { $0.screen.frame.contains(p) })?.screen {
            activeScreen = screen
            refreshBar()
        }
        let skip = (option ?? NSEvent.modifierFlags.contains(.option)) && !suppressOption
        let value = skip || picking ? nil : target(at: p)?.frame
        guard !animated || hovered != value else { return }
        hovered = value
        showSnap(value, animated: animated && !picking && !skip)
    }
    private func showSnap(_ value: CGRect?, animated: Bool) {
        guard !panels.isEmpty else { return }
        if liveWindowMode {
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            for panel in panels { (panel.contentView as? CaptureBackdrop)?.highlight(value) }
            CATransaction.commit()
            return
        }
        let time = CACurrentMediaTime()
        let motion = animated && !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        let pixels = value.map(outputSize) ?? .zero
        let controls = palette?.isVisible == true ? palette?.frame : nil
        // Submit every display together, including nonanimated drag updates.
        CATransaction.begin()
        defer { CATransaction.commit() }
        for panel in panels {
            (panel.contentView as? CaptureBackdrop)?.snap.show(
                value, pixels: pixels, at: time, animated: motion,
                avoiding: controls, dimensionsOnly: selection != nil)
        }
    }
    func adjustSize(_ event: NSEvent, host: NSView) -> Bool {
        guard !busy, !suspended, !picking, editorCrop == nil, gesture == nil,
              let selection, let canvas else { return false }
        let position = point(event)
        guard selection.contains(position) else { return false }
        return canvas.adjustSize(event, at: local(position), pixelsPerPoint: scale, host: host)
    }

    func hover(_ event: NSEvent) {
        guard !busy else { return }
        updateMode(event.modifierFlags)
        let position = point(event)
        if picking { showLoupe(at: position) }
        else { updateHover(position, option: event.modifierFlags.contains(.option)) }
    }
    func begin(_ event: NSEvent, host: NSView? = nil) {
        begin(at: point(event), clicks: event.clickCount, option: event.modifierFlags.contains(.option),
              host: host ?? event.window?.contentView)
    }
    func begin(at p: CGPoint, clicks: Int = 1, option: Bool = false,
               host: NSView? = nil) {
        guard !busy, !suspended, gesture == nil else { return }
        if picking {
            sample(at: p)
            return
        }
        if let canvas, canvas.editingText {
            canvas.finishText()
            return
        }
        // Invalidate late OCR/QR results before starting a text or pointer edit.
        cancelPendingRecognition()
        if let rect = selection {
            // Narrow windows have overlapping hit targets. A side handle must
            // still resize just one axis when a corner is also within reach.
            func distance(_ point: CGPoint) -> CGFloat { hypot(point.x - p.x, point.y - p.y) }
            // Keep the larger grab area outside the crop. The inside must
            // still accept a mask stroke or double-click on a tiny selection.
            let drawing = canvas?.tool != .select || clicks >= 2
            let insideRadius = drawing ? CaptureHandle.radius(in: rect) : CaptureHandle.radius(in: rect, limit: 7)
            if !historical, let hit = CaptureHandle.points(rect).min(by: { distance($0.1) < distance($1.1) }),
                distance(hit.1) <= (rect.contains(p) ? insideRadius : 7) {
                gesture = .resize(hit.0, rect, p)
                return
            }
            if rect.contains(p), let canvas {
                let surface = host.flatMap { view in
                    view.window.map { (view, view.convert($0.convertFromScreen(canvasFrame(at: p, fallback: rect)), from: nil)) }
                }
                if canvas.begin(at: local(p), clicks: clicks, pixelsPerPoint: scale, surface: surface) {
                    gesture = canvas.isDraggingMark ? .annotation : nil
                    return
                }
                if clicks == 2 {
                    confirm()
                    return
                }
                if !historical { gesture = .move(p, rect) }
                return
            }
        }
        guard !historical else { return }
        let live = selection == nil && spaceHeld && !(option && !suppressOption)
        setLiveMode(live)
        // Lock the highlighted ID. A window that just disappeared must not
        // silently redirect this click to a different application underneath.
        updateHover(p, option: option, animated: false)
        let window = hovered.flatMap { _ in target(at: p) }
        gesture = .new(p, window, live: live)
    }

    func drag(_ event: NSEvent) {
        drag(to: point(event), shift: event.modifierFlags.contains(.shift))
    }
    private func refreshCropPreview() {
        // Before the first crop there are no annotations to repaint. Move
        // only the cutout, outline and pixel count on the frozen backdrops.
        if selection == nil {
            hovered = nil
            showSnap(preview, animated: false)
        } else {
            showSnap(preview ?? selection, animated: false)
            if let palette { updateBarBackdrop(in: palette) }
            redraw()
        }
    }
    private static func canSelect(_ rect: CGRect) -> Bool {
        rect.width >= 2 && rect.height >= 2
    }

    func drag(to p: CGPoint, shift: Bool = false) {
        guard !busy, let gesture else { return }
        let previous = preview
        // AppKit points can land on a half-point Retina pixel. Keep the exact
        // geometry for the pin and fade; FrozenDesktop quantizes the image
        // boundaries once, in pixels, after resolving the participating screens.
        switch gesture {
        case .annotation:
            canvas?.move(to: local(p), shift: shift)
            return
        case .new(let start, _, _):
            let box = CGRect(x: start.x, y: start.y, width: p.x - start.x, height: p.y - start.y).standardized
            // A valid 2 × 2 pt crop fits inside the click tolerance. Never
            // expand it to the whole window, even on a coalesced mouseUp.
            if !Self.canSelect(box) && hypot(box.width, box.height) < 3 {
                if preview != nil {
                    preview = nil
                    refreshCropPreview()
                }
                return
            }
            if preview == nil {
                setLiveMode(false)
                self.gesture = .new(start, nil, live: false)
            }
            preview = box
        case .move(let start, let rect):
            let moved = rect.offsetBy(dx: p.x - start.x, dy: p.y - start.y)
            preview = moved == rect ? nil : moved
        case .resize(let handle, let rect, let start):
            preview = p == start ? nil : handle.resizing(rect, to: p)
        }
        guard preview != previous else { return }
        if previous == nil { palette?.orderOut(nil) }
        refreshCropPreview()
    }
    func end(_ event: NSEvent) {
        end(at: point(event), shift: event.modifierFlags.contains(.shift))
    }
    func end(at p: CGPoint, shift: Bool = false) {
        guard let current = gesture else { return }
        defer {
            gesture = nil
            if selection == nil, !panels.isEmpty, !busy {
                updateMode(NSEvent.modifierFlags)
                updateHover(p)
            }
        }
        if case .annotation = current {
            canvas?.end(at: local(p), shift: shift)
            return
        }
        // AppKit can coalesce the last drag. The release point is authoritative.
        drag(to: p, shift: shift)
        var box = preview
        var window: CaptureWindow?
        if box == nil, case .new(_, let snap, let live) = current {
            if live {
                guard let snap, let screen = activeScreen else { message(String(localized: "请按住空格键单击可吸附的窗口。")); return }
                captureWindow(snap, on: screen)
                return
            }
            box = snap?.frame
            window = snap
        }
        preview = nil
        guard let box, Self.canSelect(box) else {
            refreshCropPreview()
            refreshBar()
            return
        }
        let releasedOn = desktop?.screens.first { $0.frame.contains(p) }
        do { try accept(box, toolbarScreen: releasedOn, window: window) } catch {
            message(error.localizedDescription)
            refreshCropPreview()
        }
    }

    private func captureWindow(_ target: CaptureWindow, on screen: CaptureScreen) {
        guard let onSave else { message(String(localized: "未连接资料库。")); return }
        guard let windowCapture = acquisition?.windows else { return }
        capturingWindow = true
        busy = true
        clearMessage()
        palette?.orderOut(nil)
        work = Task { [weak self, windowCapture] in
            let progress = Task { [weak self] in
                do { try await Task.sleep(for: .milliseconds(350)) } catch { return }
                if self?.capturingWindow == true { self?.message(String(localized: "正在截取实时窗口… 按 Esc 取消"), progress: true) }
            }
            defer { progress.cancel() }
            do {
                let image = try await windowCapture.capture(target)
                guard let self, !Task.isCancelled, capturingWindow else { return }
                let png = try await Task.detached(priority: .userInitiated) {
                    try CaptureBitmap.png(image)
                }.value
                guard !Task.isCancelled, capturingWindow else { return }
                capturingWindow = false
                var doc = CaptureDocument(original: png, composite: png, source: target.source, receipt: CaptureSaveReceipt())
                var requested = false
                let visible = !panels.isEmpty
                dismissPanels()
                liveWindowMode = false
                desktop = nil
                restorePreviousApp()
                if visible {
                    thumbnail.show(image, from: target.frame, on: screen) { [weak self] in
                        // A click during a slow disk write waits for the exact
                        // committed revision before entering the history editor.
                        if doc.receipt != nil { requested = true } else { self?.edit(doc, on: screen) }
                    }
                }
                do { try await onSave(doc, .windowCopy) }
                catch { onMessage?(error.localizedDescription) }
                doc.editOrigin = doc.receipt?.saved
                doc.receipt = nil
                busy = false
                finish(pinnedRegion: nil)
                if requested { edit(doc, on: screen) }
            } catch {
                guard let self, !Task.isCancelled, capturingWindow else { return }
                capturingWindow = false
                busy = false
                if layoutIsStale { layoutChanged(); return }
                updateMode(NSEvent.modifierFlags)
                if !panels.isEmpty { updateHover(NSEvent.mouseLocation) }
                message((error as? CaptureError)?.localizedDescription ?? String(localized: "实时截窗失败，请重试或松开空格键使用冻结画面。"))
            }
        }
    }

    // Space has no modifier flag. Track its edges locally, including releases
    // during a click or a pending capture, without intercepting text entry.
    func handleSpace(_ event: NSEvent) -> Bool {
        guard event.keyCode == 49 else { return false }
        if event.type == .keyUp {
            guard spaceHeld else { return false }
            releaseSpace(event.modifierFlags)
            return true
        }
        guard event.type == .keyDown, !historical, selection == nil, desktop != nil,
              !picking, !busy, gesture == nil, event.modifierFlags.intersection([.command, .control]).isEmpty
        else { return false }
        if event.isARepeat || spaceHeld { return spaceHeld }
        spaceHeld = true
        updateMode(event.modifierFlags)
        updateHover(NSEvent.mouseLocation, option: event.modifierFlags.contains(.option))
        return true
    }

    private func releaseSpace(_ flags: NSEvent.ModifierFlags) {
        guard spaceHeld else { return }
        spaceHeld = false
        updateMode(flags)
        if !busy { updateHover(NSEvent.mouseLocation, option: flags.contains(.option)) }
    }

    private func key(_ event: NSEvent) -> Bool {
        if event.type == .keyUp { return handleSpace(event) }
        guard isActive, (!busy || capturingWindow), !suspended, canvas?.hasInputFocus != true,
            let window = event.window ?? NSApp.keyWindow,
            panels.contains(where: { $0 === window }) || window === palette || window === editorWindow,
            !(window.firstResponder is NSTextView)
        else { return false }
        if window === editorWindow, event.type == .keyDown, event.charactersIgnoringModifiers?.lowercased() == "w",
           event.modifierFlags.intersection([.command, .option, .control, .shift]) == .command {
            window.performClose(nil)
            return true
        }
        if event.type == .flagsChanged {
            updateMode(event.modifierFlags)
            if busy { return false }
            updateHover(NSEvent.mouseLocation, option: event.modifierFlags.contains(.option))
            return false
        }
        if handleSpace(event) { return true }
        if event.keyCode == 53 {
            escape()
            return true
        }
        if editorCrop != nil {
            guard [36, 76].contains(event.keyCode),
                  event.modifierFlags.intersection([.command, .control, .option, .shift]).isEmpty else { return false }
            if !event.isARepeat { applyCrop() }
            return true
        }
        if busy || picking || gesture != nil { return false }
        if canvas?.handleKey(event) == true { return true }
        guard event.modifierFlags.intersection([.command, .option, .control, .shift]).isEmpty,
            !event.isARepeat
        else { return false }
        if [36, 76].contains(event.keyCode), canvas != nil {
            confirm()
            return true
        }
        switch preferences.action(key: event.charactersIgnoringModifiers?.uppercased() ?? "") {
        case .picker:
            togglePicker()
            return true
        case .previous where selection == nil && !liveWindowMode:
            selectLastRegion()
            return true
        default:
            return false
        }
    }

    func escape(cancel all: Bool = false) {
        if capturingWindow { cancel(); return }
        guard !busy else { return }
        if !all {
            if let recognitionTip { recognitionTip.close(); return }
            if editorCrop != nil { cancelCrop(); return }
            if canvas?.editingText == true { canvas?.finishText(commit: false); return }
            if picking {
                togglePicker()
                return
            }
            if gesture != nil {
                gesture = nil
                preview = nil
                canvas?.cancelTool()
                refreshBar()
                refreshCropPreview()
                if !panels.isEmpty {
                    updateMode(NSEvent.modifierFlags)
                    updateHover(NSEvent.mouseLocation)
                }
                return
            }
            if retryAvailable && !status.isEmpty {
                clearMessage()
                return
            }
            if let canvas, canvas.tool != .select || canvas.selected != nil {
                canvas.cancelTool()
                return
            }
        }
        cancel()
    }

    func togglePins() {
        guard !busy, !suspended, gesture == nil, canvas?.finishText() != false else { return }
        guard !historical, let desktop, desktop.pinsAvailable else {
            message(String(localized: "无法取得同一时刻的贴窗，请重新截图。"))
            return
        }
        includePins.toggle()
        // Keep the current copy receipt, recognition and edit history when
        // only the desktop outside the selected pixels changed.
        if let selection, desktop.pinsAffectCrop(selection) {
            do { try accept(selection, toolbarScreen: activeScreen, window: selectedWindow) } catch {
                includePins.toggle()
                message(error.localizedDescription)
            }
        }
        if !panels.isEmpty {
            if picking { showLoupe(at: NSEvent.mouseLocation) } else { updateHover(NSEvent.mouseLocation) }
        }
        redraw()
    }

    func togglePicker() {
        guard desktop != nil || editorWindow != nil, !busy, !suspended, editorCrop == nil,
            gesture == nil, canvas?.finishText() != false
        else { return }
        cancelPendingRecognition()
        canvas?.dismissSizeHint()
        picking.toggle()
        editorWindow?.refreshCursor()
        updateMode(NSEvent.modifierFlags)
        if picking {
            clearSnap()
            if editorWindow != nil, let canvas {
                do { try prepareSample(canvas) }
                catch {
                    picking = false
                    editorWindow?.refreshCursor()
                    message(error.localizedDescription)
                    return
                }
            }
            // Avoid the smaller picker controls, not the previous drawing bar.
            refreshBar()
            if !panels.isEmpty || editorWindow != nil { showLoupe(at: NSEvent.mouseLocation) }
        } else {
            loupe?.orderOut(nil)
            if !panels.isEmpty { updateHover(NSEvent.mouseLocation) }
            refreshBar()
        }
    }

    // Core Graphics dithers gradients differently for a small tile. Render the
    // same pixels as export once per session, then release them on exit.
    private func prepareSample(_ canvas: MarkupCanvas) throws {
        let image = try canvas.rendered()
        guard let style = canvas.frameStyle else { sampleImage = image; return }
        let edge = max(canvas.outputSize.width, canvas.outputSize.height)
        sampleTask = Task { [weak self, sampleRenderer] in
            do {
                let result = try await sampleRenderer.render(image, options: style, maxEdge: edge)
                guard !Task.isCancelled, let self, picking else { return }
                sampleTask = nil
                sampleImage = result
                if let pendingPixel { copySample(result, at: pendingPixel) }
                else { showLoupe(at: NSEvent.mouseLocation) }
            } catch {
                guard !Task.isCancelled, let self, picking else { return }
                togglePicker()
                message(error.localizedDescription)
            }
        }
    }

    private func pixel(_ p: CGPoint) -> (CGImage, CGPoint)? {
        if let editorWindow {
            guard let sampleImage, let pixel = editorWindow.outputPixel(at: p) else { return nil }
            return (sampleImage, pixel)
        }
        if historical {
            guard let rect = selection, rect.contains(p), let canvas else { return nil }
            // Map the fitted image like the frozen desktop. Checking the point
            // before clamping keeps genuine outside clicks out of the last pixel.
            let pt = local(p)
            let size = canvas.base.captureSize
            let x = min(size.width - 1, floor(pt.x))
            let y = min(size.height - 1, floor(pt.y))
            return (canvas.base, CGPoint(x: x, y: size.height - 1 - y))
        }
        guard let display = desktop?.displays.first(where: { $0.screen.frame.contains(p) }) else {
            return nil
        }
        return (display.frame(includePins), display.pixel(p))
    }

    private func showLoupe(at p: CGPoint) {
        guard let (image, position) = pixel(p),
            let screen = desktop?.displays.first(where: { $0.screen.frame.contains(p) })?.screen.frame
                ?? NSScreen.screens.first(where: { $0.frame.contains(p) })?.frame,
            let frame = CaptureLoupeView.placement(
                at: p, on: screen, avoiding: palette?.isVisible == true ? palette?.frame : nil)
        else {
            loupe?.orderOut(nil)
            return
        }
        let panel = loupe ?? CapturePanel(frame: frame, level: 4)
        let view =
            panel.contentView as? CaptureLoupeView
            ?? CaptureLoupeView(frame: CGRect(origin: .zero, size: panel.frame.size))
        view.update(image, at: position)
        if panel.contentView !== view { panel.contentView = view }
        panel.ignoresMouseEvents = true
        if panel.frame != frame { panel.setFrame(frame, display: false) }
        if !panel.isVisible { panel.orderFrontRegardless() }
        loupe = panel
    }

    private func sample(at p: CGPoint) {
        if sampleTask != nil, let position = editorWindow?.outputPixel(at: p) {
            pendingPixel = position
            return
        }
        guard let (image, point) = pixel(p) else {
            message(String(localized: "该位置没有可采样的像素。"))
            return
        }
        copySample(image, at: point)
    }

    private func copySample(_ image: CGImage, at point: CGPoint) {
        guard let color = CaptureBitmap.pixel(image, x: Int(point.x), yFromTop: Int(point.y)) else {
            message(String(localized: "该位置没有可采样的像素。"))
            return
        }
        do {
            try copyResultText(color.hex)
            if selection == nil {
                cancel()
                onMessage?(String(localized: "已复制 ") + color.hex)
            } else {
                togglePicker()
                message(String(localized: "已复制 ") + color.hex)
            }
        } catch { message(String(localized: "未能写入剪贴板。颜色为 ") + color.hex) }
    }

    static let maskNotice = String(localized: "本地可编辑原图仍保留遮挡前的内容。")

    private func message(_ value: String, progress: Bool = false) {
        if let editing { editing.status = value } else { selectionStatus = value }
        presentFeedback(progress: progress)
    }

    private func presentFeedback(progress: Bool = false) {
        guard !status.isEmpty else { return }
        let host = editorWindow?.contentView ?? panels.compactMap { $0.contentView as? CaptureBackdrop }
            .first { $0.display.screen.id == activeScreen?.id }
        guard let host, let window = host.window else { return }
        var content = FloatingFeedback(text: status, progress: progress)
        if !progress && !picking && (retryAvailable || canExportOnly) {
            content.dismiss = { [weak self] in self?.clearMessage() }
            if retryAvailable {
                content.action = String(localized: "重试复制")
                content.perform = { [weak self] in self?.commit(.retryCopy) }
            } else {
                content.action = String(localized: "仅导出 PNG")
                content.perform = { [weak self] in self?.exportOnly() }
            }
        }
        let toolbar = palette.flatMap { $0.isVisible ? host.convert(window.convertFromScreen($0.frame), from: nil) : nil }
        feedback.show(content, in: host, avoiding: toolbar) { [weak self] in
            self?.editing?.status = ""
            self?.selectionStatus = ""
        }
    }

    func clearMessage() {
        feedback.hide()
        selectionStatus = ""
        editing?.dismissFeedback()
    }

    private func refreshBar() {
        guard !panels.isEmpty, !suspended, !rendering, let display = activeScreen, session != nil else {
            return
        }
        if liveWindowMode {
            palette?.orderOut(nil)
            return
        }
        rendering = true
        defer { rendering = false }
        let bounds =
            NSScreen.screens.first(where: { $0.frame == display.frame })?.visibleFrame ?? display.frame
        let panel = palette ?? CapturePanel(frame: .zero, level: 3)
        panel.hasShadow = true
        let bar = CaptureFloatingBar(owner: self, compact: bounds.width < 650)
        let view: NSHostingView<CaptureFloatingBar>
        if let hosted = panel.contentView as? NSHostingView<CaptureFloatingBar> {
            view = hosted
            hosted.rootView = bar
        } else {
            view = NSHostingView(rootView: bar)
            panel.contentView = view
        }
        let frame = CaptureBarPlacement.fit(view, in: bounds, avoiding: selection)
        panel.setFrame(frame, display: true)
        updateBarBackdrop(in: panel)
        panel.presentFloatingControls()
        palette = panel
        if let selection { showSnap(preview ?? selection, animated: false) }
    }

    // Dragging a crop can bring bright pixels under the stationary toolbar.
    // Update only when crossing its bounds, without measuring the bar again.
    private func updateBarBackdrop(in panel: CapturePanel) {
        guard let host = panel.contentView as? NSHostingView<CaptureFloatingBar> else { return }
        let dimmed = !historical && (preview ?? selection)?.intersects(panel.frame) == false
        if host.rootView.overDimmedDesktop != dimmed { host.rootView.overDimmedDesktop = dimmed }
    }

    private func stopDetection() {
        detection?.cancel()
        detection = nil
        if !detectedCodes.isEmpty { detectedCodes = [] }
    }

    private func detectCodes(in editor: MarkupCanvas) {
        stopDetection()
        guard onQR != nil, !editor.hasUnfinishedEdit else { return }
        let revision = editor.revision
        detection = Task(priority: .utility) { [weak self, weak editor, reader] in
            do {
                try await Task.sleep(for: .milliseconds(350))
                guard let editor, self?.canvas === editor, editor.revision == revision else { return }
                let input = try await editor.session.recognitionInput()
                let codes = try await reader.visibleCodes(in: input)
                guard let self, !Task.isCancelled, canvas === editor, editor.revision == revision,
                      !editor.hasUnfinishedEdit, !codes.isEmpty else { return }
                detectedCodes = codes
                if status.isEmpty, !busy, !suspended, !picking, gesture == nil, editorCrop == nil,
                   recognitionID == nil, recognitionTip == nil {
                    message(String(localized: "检测到二维码，可从工具栏查看内容。"))
                }
            } catch { /* Background detection is advisory. The manual command reports errors. */ }
        }
    }

    private func stopReading() {
        recognitionID = nil
        recognition?.cancel()
        recognition = nil
    }
    private func invalidateRecognition() {
        stopReading()
        recognitionTip?.close()
    }
    private func cancelPendingRecognition() {
        guard recognitionID != nil || recognitionTip != nil else { return }
        invalidateRecognition()
        clearMessage()
    }
    func recognize(qr: Bool) {
        guard let canvas, !busy, !suspended, !picking, editorCrop == nil, gesture == nil,
            canvas.finishText(), !canvas.hasUnfinishedEdit
        else { return }
        invalidateRecognition()
        recognitionAnchor = RecognitionHost.pointer
        if let palette, palette.isVisible {
            recognitionAnchor.origin.y = palette.frame.minY
            recognitionAnchor.size.height = palette.frame.height
        }
        clearMessage()
        if qr {
            guard let onQR else { message(String(localized: "暂时无法显示二维码结果。")); return }
            detection?.cancel()
            onQR(self, detectedCodes.isEmpty ? nil : detectedCodes)
            return
        }
        let token = UUID()
        recognitionID = token
        let revision = canvas.revision
        let result = OCRResult()
        if let onOCR {
            onOCR(self, result)
        } else {
            message(String(localized: "正在识别文字…"), progress: true)
        }
        recognition = Task { [weak self] in
            guard let self else { return }
            defer {
                if recognitionID == token {
                    recognitionID = nil
                    recognition = nil
                }
            }
            do {
                try Task.checkCancellation()
                let input = try await canvas.session.recognitionInput()
                let text = try await reader.recognizeText(input)
                guard recognitionID == token, canvas.revision == revision, !Task.isCancelled,
                      onOCR == nil || recognitionTip != nil else { return }
                guard !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
                    let reason = String(localized: "未识别到文字，可调整选区后重试。")
                    result.state = .error(reason)
                    if onOCR == nil { message(reason) }
                    return
                }
                do {
                    try copyResultText(text)
                    result.state = .text(text, copied: true)
                    if onOCR == nil { message(String(localized: "已复制识别文字，点 ✓ 仅保存截图。")) }
                } catch {
                    result.state = .text(text, copied: false)
                    message(error.localizedDescription)
                }
            } catch {
                guard recognitionID == token else { return }
                let reason = String(localized: "识别或复制失败，选区已保留。") + error.localizedDescription
                if onOCR == nil { message(reason) } else { result.state = .error(reason) }
            }
        }
    }

    func chooseRecording() {
        guard !busy, !suspended, !picking, !historical, gesture == nil,
              let desktop, let onRecord else { return }
        guard let selection, let canvas else { message(String(localized: "请先框选区域或单击选中窗口。")); return }
        guard canvas.finishText(), !canvas.hasUnfinishedEdit else { message(String(localized: "请先完成当前标注。")); return }
        if layoutIsStale { layoutChanged(); return }
        cancelPendingRecognition()
        // Back restores the original canvas and its undo history. Only
        // unannotated desktop pixels reach the recording chooser.
        let token = session
        suspend()
        do {
            try onRecord(desktop, selection, selectedWindow) { [weak self] outcome in
                guard let self, session == token, suspended else { return }
                switch outcome {
                case .backToCapture: resume()
                case .closed, .started: finish(pinnedRegion: nil)
                }
            }
        } catch {
            resume()
            message(error.localizedDescription)
        }
    }

    func copyResultText(_ text: String) throws {
        guard let onCopyText else { throw InputFailure.clipboard }
        guard let editing else { try onCopyText(text); return }
        try editing.copyResult(text, using: onCopyText)
        objectWillChange.send()
    }

    func confirm() {
        if let editing { commit(editing.confirmation) }
    }

    func commit(_ action: CaptureAction) {
        guard let editing, let canvas, !busy, !suspended, !picking, editorCrop == nil, gesture == nil,
            canvas.finishText(), !canvas.hasUnfinishedEdit,
            action != .retryCopy || retryAvailable
        else { return }
        guard let onSave else {
            message(String(localized: "未连接资料库，选区已保留。"))
            return
        }
        cancelPendingRecognition()
        busy = true
        let revision = canvas.revision
        let screenRect = historical ? nil : selection
        work = Task { [weak self] in
            guard let self else { return }
            var submission: CaptureEditSession.Submission?
            do {
                let output = try await editing.prepare(action, revision: revision, screenRect: screenRect)
                guard !canvas.hasUnfinishedEdit, self.editing === editing else { throw CancellationError() }
                submission = output
                if action == .ai || action == .export { suspend() }
                try await onSave(output.document, output.action)
                rememberSelection()
                busy = false
                if action == .ai || action == .pin { previousApp = nil }
                finish(pinnedRegion: action == .pin ? output.document.screenRect : nil)
            } catch {
                busy = false
                // The catalog write succeeded even if copying failed. Record
                // the original layout before any unplug recovery refits it.
                if submission != nil, error as? CaptureError == .copyFailed { rememberSelection() }
                if isActive, panels.isEmpty, let desktop, !layoutIsStale { present(desktop) }
                if suspended { resume() } else if layoutIsStale { layoutChanged() }
                if error is CancellationError { return }
                message(editing.failure(error, submission: submission))
            }
        }
    }
    private func rememberSelection() {
        let region: CaptureRegion
        if let detachedRegion {
            region = detachedRegion
        } else {
            guard !historical, let selection, let desktop else { return }
            region = CaptureRegion(rect: selection, screens: desktop.screens)
        }
        let encoder = JSONEncoder()
        encoder.outputFormatting = .sortedKeys
        if let data = try? encoder.encode(region), data != defaults.data(forKey: lastKey) {
            defaults.set(data, forKey: lastKey)
        }
    }
    func exportOnly() {
        guard let canvas, !busy, !picking, !suspended, gesture == nil,
            canvas.finishText(), !canvas.hasUnfinishedEdit else { return }
        cancelPendingRecognition()
        suspend()
        busy = true
        guard let url = try? ImageExport.destination(name: String(localized: "截图")) else {
            busy = false
            resume()
            return
        }
        work = Task {
            defer { busy = false; resume() }
            do {
                let doc = try await canvas.encodedSnapshot()
                try await ImageExport.writePNG(doc.composite, to: url)
                message(String(localized: "仅导出 PNG，未保存可编辑记录。"))
            } catch { message(String(localized: "导出失败。") + error.localizedDescription) }
        }
    }
}
