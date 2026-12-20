import AppKit
import AVFoundation
import SwiftUI
import UniformTypeIdentifiers

@MainActor
final class PinController: NSObject, ObservableObject, NSWindowDelegate {
    @Published private(set) var sessions = [PinSession]()
    private let recovery: PinRecovery
    weak var notes: LibraryModel?
    var markupPreferences: CapturePreferences = .shared
    private let writes = DispatchQueue(label: "AndThen.PinRecovery", qos: .utility)
    private let manager = WindowHost()
    private var inspector: PinPanel?
    private var loupe: PinPanel?
    private var lensScreens: [PinScreen]?
    private var lastLensPoint: PinSample?
    private var dismissLens: Task<Void, Never>?
    private weak var selected: PinSession?
    private weak var suspendedSampling: PinSession?
    private var restored = false
    private var imageCount = 0
    let motionClock = PinMotionClock()
    let motionPreferences: PinMotionPreferences
    static let doubleClickFoldKey = "pins.foldOnDoubleClick"
    private let defaults: UserDefaults
    var foldOnDoubleClick: Bool { defaults.object(forKey: Self.doubleClickFoldKey) as? Bool ?? true }
    private var screenUpdate: Task<Void, Never>?
    private var guides = [PinPanel]()
    var allowsAlignment: () -> Bool = { true }

    var onCopyText: ((String) throws -> Void)?
    var onCopyImage: ((CaptureDocument) throws -> Void)?
    var onSave: ((CaptureDocument) async throws -> Void)?
    var onAI: ((CaptureDocument) -> Void)?
    var onRecognize: ((CaptureDocument, PinSession) -> Void)?
    var onRecognizeText: ((CaptureDocument, PinSession) -> Void)?
    var onTextAI: ((String) -> Void)?
    var onQR: ((String) -> Void)?
    var onMessage: ((String) -> Void)?

    let reader: any CaptureImageReading

    init(store: LibraryStore, defaults: UserDefaults = .standard,
         reader: any CaptureImageReading = VisionImageReader()) {
        self.reader = reader
        self.defaults = defaults
        motionPreferences = PinMotionPreferences(defaults: defaults)
        recovery = PinRecovery(store: store)
        super.init()
        NotificationCenter.default.addObserver(self, selector: #selector(screensChanged),
                                               name: NSApplication.didChangeScreenParametersNotification, object: nil)
    }

    // These panels are controls, not reference content. Keep their IDs
    // separate from the windows that obey the "Include pins" switch.
    var accessoryWindowIDs: Set<CGWindowID> {
        let panels = sessions.map(\.tools) + sessions.compactMap(\.closeControl)
            + guides + [inspector, loupe].compactMap { $0 }
        return Set(panels.compactMap { panel in
            guard panel.isVisible, panel.windowNumber > 0 else { return nil }
            return CGWindowID(panel.windowNumber)
        })
    }

    var windowIDs: [CGWindowID] {
        return sessions.compactMap { session in
            let window = session.panel
            guard window.isVisible, !window.isMiniaturized, window.isOnActiveSpace,
                  window.windowNumber > 0 else { return nil }
            return CGWindowID(window.windowNumber)
        }
    }

    func hideAlignment() {
        for guide in guides where guide.isVisible { guide.orderOut(nil) }
    }

    func align(_ moving: PinSession) {
        let blocked = !allowsAlignment() || selected != nil
        func eligible(_ session: PinSession) -> Bool {
            session.panel.isVisible && !session.automaticallyMoving && PinAlignment.eligible(session.state, sampling: session.sampling,
                                                             editing: session.editing, captureActive: blocked)
        }
        guard eligible(moving), let screen = moving.panel.screen else { hideAlignment(); return }
        let neighbors = sessions.filter { $0 !== moving && $0.panel.screen === screen && eligible($0) }
        let rects = PinAlignment.guides(for: moving.panel.frame, near: neighbors.map { $0.panel.frame },
                                        within: screen.visibleFrame)
        while guides.count < rects.count { guides.append(PinAlignment.panel()) }
        for (i, panel) in guides.enumerated() {
            guard i < rects.count else { panel.orderOut(nil); continue }
            panel.setFrame(rects[i], display: true)
            if !panel.isVisible { panel.orderFrontRegardless() }
        }
    }

    func count(for ids: Set<UUID>) -> Int {
        sessions.filter { $0.state.sourceID.map(ids.contains) == true }.count
    }

    func pin(text: String, sourceID: UUID? = nil, near selection: CGRect? = nil) {
        guard !text.isEmpty || sourceID != nil else { return }
        create(text: text, document: nil, sourceID: sourceID, size: Self.textSize(text), selection: selection)
    }

    static func textSize(_ text: String) -> CGSize {
        // Long notes scroll from the start. Don't ask TextKit to measure the
        // entire clipboard just to cap its initial viewport at 420 points.
        guard text.utf8.dropFirst(4096).isEmpty else { return CGSize(width: 350, height: 420) }
        let box = (text as NSString).boundingRect(with: CGSize(width: 308, height: 400),
                                                  options: [.usesLineFragmentOrigin, .usesFontLeading],
                                                  attributes: [.font: NSFont.systemFont(ofSize: 15)])
        return CGSize(width: max(200, min(350, ceil(box.width) + 42)),
                      height: max(84, min(420, ceil(box.height) + 42)))
    }

    func pin(document: CaptureDocument, sourceID: UUID? = nil, hidden: Bool = false) {
        _ = createImagePin(document, sourceID: sourceID, hidden: hidden)
    }

    func chooseVideo() {
        let panel = NSOpenPanel()
        panel.title = String(localized: "贴视频")
        panel.prompt = String(localized: "贴屏")
        panel.allowedContentTypes = [.movie]
        NSApp.activate(ignoringOtherApps: true)
        panel.begin { [weak self] response in
            guard response == .OK, let url = panel.url else { return }
            self?.requestVideo(url)
        }
    }

    nonisolated static func singleVideo(in paths: [String]) -> URL? {
        guard paths.count == 1, let path = paths.first, path.hasPrefix("/"), !path.utf8.contains(0) else { return nil }
        let file = URL(fileURLWithPath: path, isDirectory: false)
        guard UTType(filenameExtension: file.pathExtension)?.conforms(to: .movie) == true else { return nil }
        return file
    }

    func requestVideo(_ url: URL, sourceID: UUID? = nil) {
        Task {
            do { try await pinVideo(at: url, sourceID: sourceID) }
            catch is CancellationError { return }
            catch { message(error.localizedDescription) }
        }
    }

    func pinVideo(at url: URL, sourceID: UUID? = nil) async throws {
        let movie = try await LibraryMedia.recording(url)
        let size = try await Self.videoSize(movie.asset)
        try Task.checkCancellation()
        try await Task.detached { try movie.file.check() }.value
        try Task.checkCancellation()
        pinVideo(movie.file, asset: movie.asset, size: size, sourceID: sourceID)
    }

    static func videoSize(_ asset: AVAsset) async throws -> CGSize {
        guard let track = try await asset.loadTracks(withMediaType: .video).first else {
            throw LibraryMediaError.invalidRecording
        }
        let (size, transform) = try await track.load(.naturalSize, .preferredTransform)
        return CGRect(origin: .zero, size: size).applying(transform).size
    }

    func pinVideo(_ file: StorageSelection, from player: AVPlayer, sourceID: UUID) {
        guard let video = player.currentItem else { return }
        player.pause()
        pinVideo(file, asset: video.asset, size: video.presentationSize, position: player.currentTime().seconds,
                 muted: player.isMuted, looping: player.actionAtItemEnd == .none, sourceID: sourceID)
    }

    func pinVideo(_ file: StorageSelection, asset: AVAsset, size: CGSize,
                  position: Double = 0, muted: Bool = false, looping: Bool = false, sourceID: UUID? = nil) {
        guard let stamp = file.fileStamp else { return }
        let ratio = size.width / size.height
        let aspect = ratio.isFinite && ratio > 0 ? min(4, max(0.35, ratio)) : 16.0 / 9
        let width = min(520, 480 * aspect)
        let placement = Self.placement(size: CGSize(width: width, height: width / aspect),
                                       capture: nil, selection: nil, mouse: NSEvent.mouseLocation,
                                       index: sessions.count, screens: PinScreen.all)
        let reference = PinVideoReference(path: file.url.path, stamp: stamp,
                                          seconds: position.isFinite ? max(0, position) : 0, muted: muted, looping: looping)
        let state = PinState(sourceID: sourceID, video: reference, placement: placement)
        let session = open(state, nil, videoAsset: asset)
        persist(session.state)
    }

    func duplicate(_ source: PinSession) {
        guard source.owner === self, !source.state.folded else { return }
        source.useCurrentImage { document in
            let screens = PinScreen.all
            let frame = source.panel.frame
            var occupied = sessions.filter { $0 !== source && $0.state.hidden == source.state.hidden }
                .map { $0.panel.frame }
            if let inspector, inspector.isVisible { occupied.append(inspector.frame) }
            let screen = PinScreen.best(for: frame, screens: screens)
            let next = screen?.comparison(nextTo: frame, avoiding: occupied) ?? frame
            let state = PinState(sourceID: source.state.sourceID, placement: PinPlacement(next, screens: screens),
                                 hidden: source.state.hidden)
            let copy = CaptureDocument(original: document.original, composite: document.composite, markup: document.markup)
            create(state, copy)
        }
    }

    func sample(document: CaptureDocument, sourceID: UUID) {
        if let session = createImagePin(document, sourceID: sourceID) { showSampling(session) }
    }

    private func createImagePin(_ document: CaptureDocument, sourceID: UUID?, hidden: Bool = false) -> PinSession? {
        do {
            let size = try CaptureBitmap.image(document.composite).captureSize
            let scale = min(1, 520 / max(size.width, size.height))
            return create(text: nil, document: document, sourceID: sourceID,
                          size: CGSize(width: size.width * scale, height: size.height * scale), hidden: hidden)
        } catch { message(error.localizedDescription); return nil }
    }

    nonisolated static func placement(size: CGSize, capture: CGRect?, selection: CGRect?,
                                      mouse: CGPoint, index: Int, screens: [PinScreen]) -> PinPlacement {
        if let capture {
            return PinPlacement(capture, screens: screens, fromCapture: true)
        }
        if let selection, !selection.isNull, !selection.isInfinite,
           let screen = PinScreen.best(for: selection, screens: screens),
           screen.bounds.intersects(selection.insetBy(dx: -1, dy: -1)) {
            let frame = screen.inspector(size: size, anchor: selection.insetBy(dx: -1, dy: -1))
            return PinPlacement(preview: frame, preferredSize: size, screen: screen)
        }
        let offset = CGFloat(index % 7) * 22
        let anchor = CGRect(x: mouse.x + 14 + offset, y: mouse.y - size.height - offset,
                            width: size.width, height: size.height)
        guard let screen = PinScreen.best(for: CGRect(origin: mouse, size: .zero), screens: screens) else {
            return PinPlacement(anchor, screens: screens)
        }
        return PinPlacement(preview: screen.fit(anchor), preferredSize: size, screen: screen)
    }

    @discardableResult
    private func create(text: String?, document: CaptureDocument?, sourceID: UUID?, size: CGSize,
                        selection: CGRect? = nil, hidden: Bool = false) -> PinSession {
        let placement = Self.placement(size: size, capture: document?.screenRect, selection: selection,
                                       mouse: NSEvent.mouseLocation, index: sessions.count, screens: PinScreen.all)
        let state = PinState(sourceID: sourceID, text: text, placement: placement, hidden: hidden)
        return create(state, document)
    }

    @discardableResult
    private func create(_ state: PinState, _ document: CaptureDocument?) -> PinSession {
        let session = open(state, document)
        persist(state, document: document)
        return session
    }

    @discardableResult
    private func open(_ state: PinState, _ document: CaptureDocument?, videoAsset: AVAsset? = nil) -> PinSession {
        if document != nil { imageCount += 1 }
        let session = PinSession(controller: self, state: state, document: document, imageNumber: imageCount)
        if let videoAsset, let video = state.video { session.playback?.open(videoAsset, reference: video) }
        if state.text != nil, let id = state.sourceID, let notes,
           let note = try? recovery.store.item(id: id, withEvents: false), note.kind == .note {
            session.noteID = id
            let latest = notes.draftNotes[id] ?? note.text
            if !latest.utf8.elementsEqual((state.text ?? "").utf8) { session.state.text = latest }
        }
        sessions.append(session)
        session.present()
        return session
    }

    func convertToNote(_ pin: PinSession) {
        guard sessions.contains(where: { $0 === pin }), pin.noteID == nil, notes != nil,
              let text = pin.state.text else { return }
        do {
            let saved = try recovery.store.save(LibraryItem(
                kind: .note, title: String(text.prefix(48).prefix { !$0.isNewline }), text: text))
            pin.noteID = saved.id
            pin.state.sourceID = saved.id
            pin.toggleNoteEditor()
        } catch { message(error.localizedDescription) }
    }

    func updateNote(_ id: UUID, text: String) {
        for pin in sessions where pin.noteID == id && pin.state.text?.utf8.elementsEqual(text.utf8) != true {
            pin.state.text = text
        }
    }

    func detachNotes(_ deleted: Set<UUID>) {
        guard !deleted.isEmpty else { return }
        for pin in sessions where pin.noteID.map(deleted.contains) == true {
            pin.editingNote = false
            pin.noteID = nil
            pin.state.sourceID = nil
        }
    }

    func restore() {
        guard !restored else { return }
        restored = true
        do {
            let saved = try recovery.restore { [weak self] error in self?.message(error.localizedDescription) }
            for (state, document) in saved where !sessions.contains(where: { $0.id == state.id }) {
                open(state, document)
            }
        } catch { message(error.localizedDescription) }
    }

    func persist(_ state: PinState, document: CaptureDocument? = nil) {
        let recovery = recovery
        writes.async { [weak self] in
            do { try recovery.save(state, document: document) }
            catch { Task { @MainActor in self?.message(String(localized: "无法保存贴窗。\(error.localizedDescription)")) } }
        }
    }

    func flush() {
        do { try flushSafely() }
        catch { message(String(localized: "贴窗副本尚未保存。\(error.localizedDescription)")) }
    }

    func flushSafely(forSources sources: Set<UUID>? = nil) throws {
        // During deletion, only the affected references need durable copies.
        // Exit and backup also drain pending removals, even with no open pins.
        let affected = sources.map { ids in
            sessions.filter { $0.state.sourceID.map(ids.contains) == true }
        } ?? sessions
        if sources != nil && affected.isEmpty { return }
        var firstFailure: Error?
        for session in affected {
            do { try session.checkpoint() }
            catch { firstFailure = firstFailure ?? error }
        }
        do { try writes.sync { try recovery.retryFailedWrites(forSources: sources) } }
        catch { firstFailure = firstFailure ?? error }
        if sources != nil, let firstFailure {
            throw LibraryError.conflict(String(localized: "未能保存关联贴窗，已取消删除。\(firstFailure.localizedDescription)"))
        }
        if let firstFailure { throw firstFailure }
    }

    func close(_ session: PinSession) {
        guard !session.composingNote else { message(String(localized: "请先完成笔记输入。")); return }
        if let id = session.noteID, let notes {
            notes.flush(id)
            if let error = notes.noteErrors[id] { message(error); return }
        }
        hideAlignment()
        session.shutdown()
        sessions.removeAll { $0 === session }
        let id = session.id
        let recovery = recovery
        writes.async { [weak self] in
            do { try recovery.remove(id) }
            catch { Task { @MainActor in self?.message(String(localized: "未能移除贴窗恢复副本。\(error.localizedDescription)")) } }
        }
    }

    // A desktop click need not produce a key-window transition. A nil
    // window represents a mouse down delivered outside this application.
    func pointerDown(in window: NSWindow?) {
        for pin in sessions where pin.tools.isVisible || pin.optionsOpen {
            var target = window
            while let current = target {
                if pin.ownsControl(current) || (pin === selected && current === inspector) { break }
                target = current.parent ?? current.sheetParent
            }
            if target == nil { pin.dismissControls() }
        }
    }

    func toggleAll() {
        setAllHidden(sessions.contains { !$0.state.hidden })
    }

    func setAllHidden(_ hidden: Bool) {
        for session in sessions where session.state.hidden != hidden { session.hide(hidden) }
        objectWillChange.send()
    }

    func manage() {
        manager.show(PinManagerView(controller: self), title: String(localized: "管理贴窗"),
                     size: CGSize(width: 570, height: 410), min: CGSize(width: 475, height: 260),
                     autosave: "AndThen.PinManager")
    }

    func message(_ text: String) { onMessage?(text) }

    func copy(text: String) {
        do {
            guard let onCopyText else { return }
            try onCopyText(text)
            message(String(localized: "已复制"))
        } catch { message(error.localizedDescription) }
    }

    func copy(document: CaptureDocument) {
        do {
            guard let onCopyImage else { return }
            try onCopyImage(document)
            message(String(localized: "已复制图片"))
        } catch { message(error.localizedDescription) }
    }

    func saveAsNew(_ document: CaptureDocument) {
        guard let onSave else { message(String(localized: "当前无法另存截图。")); return }
        var copy = document
        copy.id = UUID()
        copy.screenRect = nil
        Task {
            do { try await onSave(copy); message(String(localized: "已另存为新截图")) }
            catch { message(error.localizedDescription) }
        }
    }

    @objc private func screensChanged() {
        hideAlignment()
        motionClock.stop()
        screenUpdate?.cancel()
        screenUpdate = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(250))
            guard !Task.isCancelled, let self else { return }
            let screens = PinScreen.all
            for session in sessions { session.reposition(on: screens) }
            motionClock.refresh(self)
            if let selected { layoutInspector(for: selected) }
            hideLoupe()
        }
    }

    func followIfSampling(_ session: PinSession) -> Bool {
        guard session.owner === self, selected != nil, selected !== session, !session.state.folded,
              session.document != nil, !session.state.hidden, !session.panel.ignoresMouseEvents else { return false }
        showSampling(session)
        return true
    }

    @discardableResult
    func selectSamplingSource(_ session: PinSession) -> Bool {
        guard session.owner === self, session.canStartSampling else { return false }
        suspendedSampling = nil
        hideAlignment()
        if selected !== session {
            selected?.stopSampling()
            hideLoupe()
            selected = session
        }
        session.startSampling()
        return true
    }

    func showSampling(_ session: PinSession, makeKey: Bool = true) {
        guard session.owner === self, !session.state.hidden, !session.state.folded,
              !session.state.pass || session.interacting || session.editing else { return }
        guard selectSamplingSource(session) else {
            message(String(localized: "请先完成当前标注，再使用贴图。"))
            return
        }
        let panel = inspector ?? PinPanel(titled: true)
        if inspector == nil {
            panel.title = String(localized: "颜色参考")
            panel.delegate = self
            panel.level = NSWindow.Level(rawValue: NSWindow.Level.floating.rawValue + 2)
            panel.contentMinSize = CGSize(width: 300, height: 410)
            panel.onKey = { [weak self] event in self?.selected?.sampleKey(event) ?? false }
            inspector = panel
        }
        let host = NSHostingController(rootView: PinInspector(session: session))
        host.sizingOptions = []
        panel.contentViewController = host
        if panel.frameAutosaveName.isEmpty { _ = panel.setFrameAutosaveName("AndThen.PinColors") }
        layoutInspector(for: session)
        panel.orderFrontRegardless()
        if makeKey { panel.makeKey() }
    }

    func layoutInspector(for session: PinSession) {
        guard selected === session, let inspector else { return }
        let frame = session.panel.frame
        guard let screen = PinScreen.best(for: frame, screens: PinScreen.all) else { return }
        let size = inspector.frame.width >= 300 ? inspector.frame.size : CGSize(width: 330, height: 535)
        let target = inspector.isVisible
            ? screen.inspector(current: inspector.frame, anchor: frame)
            : screen.inspector(size: size, anchor: frame)
        if target != inspector.frame { inspector.setFrame(target, display: true) }
    }

    func syncSamplingVisibility(_ session: PinSession, resume: () -> Void) {
        // Hiding and folding may overlap. Restore only the last active source,
        // once, without reviving a dismissed panel or taking over another pin.
        guard session.owner === self else { return }
        if session.state.hidden || session.state.folded {
            guard selected === session else { return }
            stopSampling(session)
            suspendedSampling = session
        } else if suspendedSampling === session {
            suspendedSampling = nil
            guard selected == nil, session.canStartSampling, !session.state.pass || session.interacting || session.editing else { return }
            resume()
        }
    }

    func stopSampling(_ session: PinSession? = nil) {
        if session == nil || session === suspendedSampling { suspendedSampling = nil }
        if let session, session !== selected { return }
        selected?.stopSampling()
        selected = nil
        hideLoupe()
        inspector?.orderOut(nil)
        inspector?.contentViewController = nil
    }

    func windowWillClose(_ notification: Notification) {
        if notification.object as? NSWindow === inspector { stopSampling() }
    }

    func showLoupe(_ session: PinSession, at sample: PinSample, briefly: Bool = false) {
        guard selected === session, session.panel.isVisible, session.canUseColors,
              let raster = session.raster else { return }
        dismissLens?.cancel()
        if !briefly, lastLensPoint == sample, loupe?.isVisible == true { return }
        lastLensPoint = sample
        let lens = loupe ?? PinPanel()
        lens.ignoresMouseEvents = true
        lens.level = .popUpMenu
        lens.hasShadow = false
        let anchor = session.screenPoint(sample)
        let screens = lensScreens ?? PinScreen.all
        lensScreens = screens
        guard let screen = screens.first(where: { $0.bounds.contains(anchor) }) else {
            hideLoupe()
            return
        }
        let controls = [inspector, session.tools, session.closeControl].compactMap { $0 }.filter(\.isVisible).map(\.frame)
        let frame = screen.loupe(at: anchor, avoiding: controls)
        if let host = lens.contentView as? NSHostingView<PinLoupe> {
            host.rootView = PinLoupe(raster: raster, point: sample, source: session.colorSource)
        } else {
            lens.contentView = NSHostingView(rootView: PinLoupe(raster: raster, point: sample, source: session.colorSource))
        }
        lens.setFrame(frame, display: true)
        if !lens.isVisible { lens.orderFrontRegardless() }
        loupe = lens
        if briefly {
            dismissLens = Task { [weak self] in
                try? await Task.sleep(for: .milliseconds(820))
                if !Task.isCancelled { self?.hideLoupe() }
            }
        }
    }

    func hideLoupe() {
        dismissLens?.cancel()
        lensScreens = nil
        lastLensPoint = nil
        loupe?.orderOut(nil)
        loupe?.contentView = nil
    }
}

@MainActor
final class PinPanel: NSPanel {
    var onKey: ((NSEvent) -> Bool)?
    var onClick: ((NSEvent) -> Bool)?
    var onContextClick: ((NSEvent) -> Bool)?
    override var canBecomeKey: Bool { !ignoresMouseEvents }
    override var canBecomeMain: Bool { false }

    init(titled: Bool = false) {
        let mask: NSWindow.StyleMask = titled
            ? [.titled, .closable, .resizable, .nonactivatingPanel]
            : [.borderless, .nonactivatingPanel]
        super.init(contentRect: .zero, styleMask: mask, backing: .buffered, defer: false)
        isReleasedWhenClosed = false
        isFloatingPanel = true
        hidesOnDeactivate = false
        level = .floating
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        animationBehavior = .none
        if !titled { isOpaque = false; backgroundColor = .clear }
    }

    override func sendEvent(_ event: NSEvent) {
        if let onContextClick, event.type == .rightMouseDown ||
            (event.type == .leftMouseDown && event.modifierFlags.contains(.control)) {
            if !onContextClick(event) { super.sendEvent(event) }
            return
        }
        if event.type == .leftMouseDown, onClick?(event) == true { return }
        if event.type == .keyDown, !(firstResponder is NSTextView) {
            let adjustsControl = (firstResponder is NSSegmentedControl || firstResponder is NSSlider)
                && (123...126).contains(event.keyCode)
            if !adjustsControl, onKey?(event) == true { return }
        }
        super.sendEvent(event)
    }
}
