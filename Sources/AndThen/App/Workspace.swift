import AppKit
import Combine
import SwiftUI

@MainActor final class Workspace {
    let store: LibraryStore
    let prefs: Preferences
    let keys: ShortcutRegistry
    let clipboard: ClipboardEngine
    let input: InputCoordinator
    let notice = MessageBar()
    let catalog: ImageCatalog
    let capture: CaptureController
    let pins: PinController
    let scripts: ScriptController
    let followUps: FollowUpCatalog
    lazy var followUpEditor = FollowUpEditor(catalog: followUps, ai: ai, scripts: scripts)
    let ai: AIController
    let recorder: RecordingController
    let libraryHost = WindowHost(), settingsHost = WindowHost(), codeHost = WindowHost(), scanHost = WindowHost()
    let settings: SettingsRoute
    let accessHost = WindowHost()
    let permissions = Permissions(MacAccess())
    let trial: Bool
    private var activeListener: NSObjectProtocol?
    lazy var library = LibraryModel(workspace: self)
    private var listener: NSObjectProtocol?
    private weak var generator: QRGeneration?
    private var scanSourceIsCurrent: (() -> Bool)?
    private var actionBindings: AnyCancellable?
    var status: ((String?) -> Void)?
    var libraryOpenChanged: ((Bool) -> Void)?
    var imports = 0
    var busy: Bool {
        capture.isActive || !capture.editors.isEmpty || recorder.isActive || ai.hasRunningTasks || imports > 0 || catalog.saving > 0
            || recorder.pendingSnapshots > 0 || store.hasActiveMaintenance
    }
    private var checkingExit = false
    private var pendingRestart: (() throws -> Void)?

    func canTerminate(
        scriptChoice: ((ScriptEditor) -> EditorCloseChoice)? = nil,
        templateChoice: ((AITemplate) -> EditorCloseChoice)? = nil
    ) -> Bool {
        guard !checkingExit else { return false }
        checkingExit = true
        defer { checkingExit = false }
        guard !busy else {
            notice.show("请先完成当前的截图、录屏、导入、保存、资料库维护或 AI 回答。")
            return false
        }
        guard !pins.sessions.contains(where: { $0.composingNote }),
              (libraryHost.window?.firstResponder as? NSTextInputClient)?.hasMarkedText() != true,
              scripts.confirmTermination(decide: scriptChoice, remainingEditors: {
                  confirmFollowUpExit(scriptChoice: scriptChoice, templateChoice: templateChoice)
              }), !busy else { return false }
        library.flush()
        if !library.draftNotes.isEmpty {
            openLibrary(.notes, id: library.draftNotes.keys.first)
            library.error = "笔记未保存，退出已取消。请检查剩余空间或将文字另存。"
            return false
        }
        guard ai.flushHistoryForExit() else { return false }
        do { try pins.flushSafely() }
        catch {
            notice.show("贴窗未能保存，退出已取消。" + error.localizedDescription)
            return false
        }
        if let launch = pendingRestart {
            pendingRestart = nil
            do { try launch() }
            catch is CancellationError { return false }
            catch {
                notice.show("未能重启，仍使用当前资料库。" + error.localizedDescription)
                return false
            }
        }
        return true
    }

    private func confirmFollowUpExit(
        scriptChoice: ((ScriptEditor) -> EditorCloseChoice)?, templateChoice: ((AITemplate) -> EditorCloseChoice)?
    ) -> Bool {
        let editor = followUpEditor
        guard editor.dirty else { return !editor.composing }
        let decide: (() -> EditorCloseChoice)?
        switch editor.draft {
        case .ai(let draft): decide = templateChoice.map { choose in { choose(draft.current) } }
        case .script(let model): decide = scriptChoice.map { choose in { choose(model) } }
        case nil: return true
        }
        if decide == nil { openLibrary(.followUps) }
        return editor.confirm(decide: decide)
    }

    // Only the application's termination callback may launch a replacement.
    // If quitting is cancelled, a later ordinary quit must not restart the app.
    func requestRestart(launch: @escaping () throws -> Void, terminate: () -> Void) {
        guard !checkingExit, pendingRestart == nil else { return }
        pendingRestart = launch
        defer { pendingRestart = nil }
        terminate()
    }

    init(
        store: LibraryStore, prefs: Preferences, board: any PasteboardAccess, trial: Bool = false,
        acquireShortcut: ShortcutRegistry.Acquire? = nil,
        aiTransport: any AITransport = AIHTTPTransport()
    ) {
        self.store = store
        self.prefs = prefs
        self.trial = trial
        settings = SettingsRoute(defaults: prefs.defaults)
        keys = ShortcutRegistry(defaults: prefs.defaults, acquire: acquireShortcut)
        clipboard = ClipboardEngine(store: store, board: board)
        input = InputCoordinator(engine: clipboard, prefs: prefs, keys: keys, notice: notice)
        let reader = prefs.recognitionReader
        catalog = ImageCatalog(store: store, reader: reader)
        pins = PinController(store: store, defaults: prefs.defaults)
        let freezer = ScreenKitFreezer(excludedAccessories: { [weak pins] in pins?.accessoryWindowIDs ?? [] })
        capture = CaptureController(reader: reader, freezer: freezer, defaults: prefs.defaults, store: store)
        pins.markupPreferences = capture.preferences
        recorder = RecordingController(
            freezer: freezer, defaults: prefs.defaults, defaultFolder: trial ? store.root : nil)
        ai = AIController(store: store, transport: aiTransport)
        scripts = ScriptController(store: store)
        followUps = FollowUpCatalog(store: store, ai: ai, scripts: scripts)
        connect()
    }
    private func connect() {
        actionBindings = followUps.$list.map { Set($0.all.filter(\.enabled).map(\.id)) }.removeDuplicates().sink { [weak keys] ids in
            keys?.pruneFollowUpBindings(keeping: ids)
        }
        let tell: (String) -> Void = { [weak self] in self?.notice.show($0) }
        let copyText: (String) -> Void = { [weak self] text in
            self?.perform {
                try self?.clipboard.copyText(text)
                tell("已复制")
            }
        }
        let note: (String) -> Void = { [weak self] text in self?.note(text) }
        let pinText: (String) -> Void = { [weak self] text in self?.pins.pin(text: text) }
        let qr: (String) -> Void = { [weak self] text in self?.generate(text) }
        let pinIDs: () -> [CGWindowID] = { [weak self] in self?.pins.windowIDs ?? [] }
        let startAI: (String, String) -> Void = { [weak self] text, origin in
            self?.ai.start(AIInput(text: text, origin: origin), offerActions: true)
        }
        keys.trigger = { [weak self] id, binding in self?.fire(id, binding: binding) }
        clipboard.allowed = { [weak self] in self?.prefs.allowed($0) == true }
        clipboard.onMessage = tell
        input.onNeedsAccessibility = { [weak self] app in self?.openPermissions(.accessibility, target: app) }
        permissions.onChange = { [weak self] kind, status in
            guard let self else { return }
            if kind == .accessibility { self.input.accessibilityChanged() }
            if kind == .paste && status == .denied && self.prefs.record { self.clipboard.onDenied() }
        }
        clipboard.onDenied = { [weak self] in
            self?.prefs.record = false
            tell("剪贴板访问受限。请允许读取后再试。")
            self?.openPermissions(.paste)
        }
        clipboard.onImage = { [weak self] in self?.catalog.recognize($0) }
        pins.notes = library
        input.onPointerDown = { [weak pins] window in pins?.pointerDown(in: window) }
        input.pinCount = { [weak self] in self?.pins.count(for: $0) ?? 0 }
        input.preservePins = { [weak self] in try self?.pins.flushSafely(forSources: $0) }
        followUps.$list.assign(to: &input.$followUps)
        input.manageFollowUps = { [weak self] in
            self?.input.close()
            self?.openLibrary(.followUps)
        }
        input.targetLanguage = { [weak ai] in ai?.settings.language }
        input.templateDestination = { [weak ai] id in
            guard let ai, let template = ai.templates.first(where: { $0.id == id }) else { return nil }
            return ai.settings.destinationLabel(for: template)
        }
        input.onAction = { [weak self] in self?.process($0, source: $1) }
        input.onWillShowBubble = { [weak self] in self?.dismissTextTips() }
        scripts.onWillShowTip = { [weak ai] in ai?.dismissTextPanels() }
        capture.onMessage = tell
        capture.onFreezeFailure = { [weak self] error, previous in
            self?.handleCaptureFailure(error, action: previous ? .previous : .capture)
        }
        capture.pinWindowIDs = pinIDs
        capture.currentWindows = { [weak pins] in
            guard let primary = NSScreen.screens.first else { return [] }
            let excluded = pins?.accessoryWindowIDs ?? []
            return CaptureWindow.visible(primaryTop: primary.frame.maxY, pins: Set(pinIDs()))
                .filter { $0.ownerPID != getpid() || !excluded.contains($0.id) }
        }
        capture.onCopyText = { [weak self] in try self?.clipboard.copyText($0) }
        capture.onRecord = { [weak recorder] desktop, region, window, completion in
            guard let recorder else { throw CancellationError() }
            try recorder.chooseFromCapture(desktop, region: region, window: window, completion: completion)
        }
        let output = CaptureOutput(
            catalog: catalog, clipboard: clipboard,
            chooseExport: { try ImageExport.destination(name: "截图") },
            pin: { [weak pins] doc in pins?.pin(document: doc, sourceID: doc.id) },
            presentAI: { [weak self] input, doc in self?.startImageAI(input, doc: doc) },
            notice: tell)
        capture.onSave = { [weak self] doc, action in
            guard let self else { throw CancellationError() }
            try await output.save(doc, action: action, source: self.capture.sourceApplication)
        }
        capture.onQR = { [weak self] owner, doc, codes in
            self?.scanSelection(doc, codes: codes, in: owner)
        }
        pins.allowsAlignment = { [weak self] in
            guard let self else { return false }
            return !self.recorder.isActive && !self.capture.isActive
        }
        pins.onMessage = tell
        pins.onCopyText = { [weak self] in try self?.clipboard.copyText($0) }
        pins.onCopyImage = { [weak self] in try self?.clipboard.copyImage($0) }
        pins.onSave = { [weak self] doc in _ = try await self?.catalog.save(doc, source: "AndThen", title: "贴图副本")
        }
        pins.onAI = { [weak self] doc in
            self?.startImageAI(AIInput(images: [AIImage(data: doc.composite)], origin: "贴图"), doc: doc)
        }
        pins.onRecognize = { [weak self] in self?.scan($0, pin: $1) }
        pins.onTextAI = { text in startAI(text, "贴文") }
        pins.onQR = qr
        recorder.pinWindowIDs = pinIDs
        recorder.onMessage = { [weak recorder] message in
            if let warning = recorder?.warning, message.contains(warning.file.path) {
                tell(warning.title + "。可在资料库「录屏」中查看详情。")
            } else if message.hasPrefix("录屏已保存至 ") {
                tell("录屏已保存")
            } else {
                tell(message)
            }
        }
        recorder.onSetupFailure = { [weak self] error in
            if case RecordingIssue.mic = error {
                self?.openPermissions(.microphone)
            } else {
                self?.handleCaptureFailure(error, action: .record)
            }
        }
        recorder.onStatus = { [weak self] in self?.status?($0) }
        recorder.onRecordingShortcuts = { [keys] shortcuts in
            if let issue = keys.setRecordingMode(shortcuts != nil) { tell(issue) }
            guard let shortcuts else { return }
            keys.$bindings.map { $0[GlobalAction.recordingSnapshot.rawValue] }
                .removeDuplicates().assign(to: &shortcuts.$snapshot)
            keys.$bindings.map { $0[GlobalAction.toggleRecording.rawValue] }
                .removeDuplicates().assign(to: &shortcuts.$toggle)
        }
        recorder.onSnapshot = { [catalog] doc in
            try await catalog.save(doc, source: "AndThen", title: "录屏截图")
        }
        recorder.onFinish = { [store, prefs] output, cover, _ in
            try await LibraryMedia.register(output, cover: cover, store: store)
            SettingsNotifications.post("录屏已保存", defaults: prefs.defaults)
        }
        ai.onCompleted = { [prefs] in SettingsNotifications.post("AI 回答已完成", defaults: prefs.defaults) }
        ai.onOpen = { [weak self] in self?.openLibrary(.conversations, id: $0) }
        ai.onSettings = { [weak self] in self?.openSettings(.ai) }
        ai.onManageTemplates = { [weak self] in
            guard let self else { return }
            openLibrary(.followUps)
            if case .ai = followUpEditor.draft { return }
            if let first = ai.templates.first { followUpEditor.select(.ai(first)) }
            else { followUpEditor.create(.ai(AITemplate())) }
        }
        ai.onScript = { [weak self] in self?.scripts.open($0) }
        ai.onCopy = copyText
        ai.onNote = note
        ai.onQR = qr
        ai.onPin = { [weak pins] text, id in pins?.pin(text: text, sourceID: id) }
        ai.readClipboard = { [weak self] in self?.clipboard.promptClipboard() ?? (nil, nil) }
        scripts.onAI = { text in startAI(text, "脚本") }
        scripts.onCopy = copyText
        scripts.onNote = note
        scripts.onQR = qr
        scripts.onPin = pinText
        listener = NotificationCenter.default.addObserver(forName: .libraryStoreChanged, object: nil, queue: .main)
        { [weak self] n in
            MainActor.assumeIsolated {
                guard let self, let db = n.object as? LibraryStore, db === self.store else { return }
                if self.scanSourceIsCurrent?() == false { self.scanHost.close() }
                self.pins.detachNotes(n.deletedLibraryIDs)
                self.input.reload(deleted: n.deletedLibraryIDs)
                if self.libraryHost.visible { self.library.reload() }
            }
        }
    }
    func start() {
        pins.restore()
        keys.start()
        input.start()
        activeListener = NotificationCenter.default.addObserver(
            forName: NSApplication.didBecomeActiveNotification, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                if self.prefs.bubble || self.permissions.state[.accessibility] != nil {
                    _ = self.permissions.check(.accessibility)
                }
            }
        }
        let historyBlocked = prefs.record && clipboard.readDenied
        if historyBlocked { prefs.record = false }
        clipboard.start()
        let startupMessages = [
            historyBlocked ? "剪贴板访问受限，已暂停记录。可从菜单栏打开「权限与访问」。" : nil,
            prefs.recognitionStartupMessage,
            keys.issues.isEmpty ? nil : "部分快捷键注册失败，请在设置中检查。",
            store.recoveryIssues.first,
        ].compactMap { $0 }
        if !startupMessages.isEmpty { notice.show(startupMessages.joined(separator: "\n")) }
    }
    func shutdown() {
        library.flush()
        library.cancelReload()
        library.quickVideo = nil
        for editor in capture.editors { editor.cancel() }
        input.stop()
        actionBindings = nil
        keys.stop()
        clipboard.stop()
        catalog.shutdown()
        pins.flush()
        followUpEditor.close()
        ai.cancelAll()
        scripts.cancelAll()
        if let listener { NotificationCenter.default.removeObserver(listener) }
        if let activeListener { NotificationCenter.default.removeObserver(activeListener) }
    }
    func perform(_ body: () throws -> Void) {
        do { try body() } catch is CancellationError {} catch { notice.show(error.localizedDescription) }
    }
    func openLibrary(_ section: LibrarySection? = nil, id: UUID? = nil) {
        if let section { library.navigate(section, id: id) } else { library.reload() }
        if libraryHost.window == nil {
            libraryOpenChanged?(true)
            libraryHost.show(
                LibraryRoot(model: library, ai: ai).defaultAppStorage(prefs.defaults),
                title: "AndThen", size: CGSize(width: 1110, height: 740),
                min: CGSize(width: 690, height: 470), autosave: trial ? nil : "AndThen.library",
                onClose: { [weak self] in
                    self?.library.quickVideo = nil
                    self?.libraryOpenChanged?(false)
                })
            if trial { libraryHost.window?.subtitle = "临时资料库" }
        } else {
            libraryHost.front()
        }
    }
    private func handleCaptureFailure(_ error: Error, action: GlobalAction) {
        if permissions.needsScreenGuidance(after: error) {
            openPermissions(.screen, pending: action)
        } else {
            notice.show("无法开始" + action.rawValue + "。" + error.localizedDescription)
        }
    }
    func enableHistory() {
        guard permissions.check(.paste) != .denied else {
            openPermissions(.paste)
            return
        }
        SettingsNotifications.requestRecording(prefs)
        if prefs.record {
            clipboard.resumeRecording()
            _ = permissions.check(.paste)
        }
    }
    func openPermissions(
        _ focus: AccessKind? = nil, pending: GlobalAction? = nil, target: NSRunningApplication? = nil
    ) {
        permissions.selectTarget(target?.bundleIdentifier, name: target?.localizedName)
        permissions.focus = focus
        permissions.pending = pending
        permissions.message = nil
        permissions.refresh()
        if accessHost.window != nil {
            accessHost.front()
            return
        }
        accessHost.show(
            AccessWindow(workspace: self, permissions: permissions, prefs: prefs),
            title: "权限与访问", size: CGSize(width: 590, height: 568), min: CGSize(width: 524, height: 430),
            onClose: { [weak self] in self?.permissions.selectTarget(nil) })
    }
    func openSettings(_ tab: SettingsTab? = nil, present: Bool = true) {
        if let tab { settings.tab = tab }
        if settingsHost.window == nil {
            settingsHost.show(
                SettingsView(workspace: self, route: settings, prefs: prefs, keys: keys, ai: ai),
                title: settings.tab.rawValue, size: CGSize(width: 630, height: settings.tab.height),
                min: CGSize(width: 550, height: 400), present: false)
            if let window = settingsHost.window { settings.attach(to: window) }
        }
        if present { settingsHost.front() }
    }
    func generate(_ text: String = "", present: Bool = true) {
        var view = GenerateCodeView(
            text: text,
            output: { [weak self] doc, pin in
                guard let self else { return }
                if pin {
                    self.pins.pin(document: doc, hidden: !present)
                } else {
                    self.perform {
                        try self.clipboard.copyImage(doc)
                        if present { self.notice.show("已复制二维码") }
                    }
                }
            }, message: { [weak self] in self?.notice.show($0) })
        generator = view.model
        view.isCurrent = { [weak self] model in self?.generator === model }
        codeHost.show(
            view, title: "生成二维码", size: CGSize(width: 410, height: 580), min: CGSize(width: 378, height: 550),
            present: present, onClose: { [weak self] in self?.generator = nil })
    }
    func scanSelection(_ doc: CaptureDocument, codes: [CaptureQR], in owner: CaptureController? = nil, present: Bool = true) {
        let capture = owner ?? self.capture
        guard let canvas = capture.canvas else { return }
        scan(doc, codes: codes, sourceCapture: capture, present: present) { [weak capture, weak canvas] in
            // Published changes arrive before the replacement canvas is set.
            // Never resume a different selection from an old result window.
            Task { @MainActor in
                guard let canvas, capture?.canvas === canvas else { return }
                capture?.resume()
            }
        }
    }

    func scan(
        _ doc: CaptureDocument, codes: [CaptureQR]? = nil, pin: PinSession? = nil,
        item: LibraryItem? = nil, sourceCapture: CaptureController? = nil,
        present: Bool = true, onClose: (() -> Void)? = nil
    ) {
        let selection = sourceCapture?.canvas
        let sourceIsCurrent: (() -> Bool)?
        if let item {
            sourceIsCurrent = { [store, id = item.id, imageID = item.imageID, markup = item.markup] in
                guard let imageID, let live = try? store.item(id: id, withEvents: false) else { return false }
                return live.imageID == imageID && live.markup == markup
            }
        } else if let selection {
            sourceIsCurrent = { [weak capture = sourceCapture, weak selection, revision = selection.revision] in
                guard let selection, capture?.canvas === selection else { return false }
                return selection.revision == revision && !selection.hasUnfinishedEdit
            }
        } else if let pin {
            sourceIsCurrent = { [weak pin, weak pins] in
                guard let pin, let pins else { return false }
                return pin.owner === pins && pin.document != nil
            }
        } else {
            sourceIsCurrent = nil
        }
        // Validate delayed deliveries before dismissing a newer result. Closing
        // runs the old completion synchronously and may present a new scan.
        guard sourceIsCurrent?() != false else { onClose?(); return }
        if scanHost.window != nil {
            scanHost.close()
            guard scanHost.window == nil, sourceIsCurrent?() != false else { onClose?(); return }
        }
        scanSourceIsCurrent = sourceIsCurrent
        var selectionObserver: AnyCancellable?
        // An old button or source callback can be queued across a window
        // replacement. Its authority ends with that particular presentation.
        var active = true
        pin?.onScanInvalidated = { [weak self] in
            if active { self?.scanHost.close() }
        }
        // Reads only check their source. An attempted action must also close
        // a stale window if the library's change notification is still queued.
        let isCurrent = { [weak self] in
            active && self?.scanHost.window != nil && sourceIsCurrent?() != false
        }
        let canAct = { [weak self] in
            if isCurrent() { return true }
            if active { self?.scanHost.close() }
            return false
        }
        let view = ScanCodeView(
            doc: doc, reader: catalog.reader, results: codes, input: input, isCurrent: isCurrent, canAct: canAct
        ) { [weak self, weak sourceCapture] action, text in
            guard let self, canAct() else { return }
            if case .copy = action, let sourceCapture {
                perform {
                    try sourceCapture.copyResultText(text)
                    self.notice.show("已复制原文，点 ✓ 仅保存截图。")
                }
                return
            }
            process(action, source: ContentSource(value: PasteContent(text: text), origin: "二维码"))
        }
        scanHost.show(
            view, title: "识别二维码", size: CGSize(width: 560, height: 480), min: CGSize(width: 425, height: 380),
            present: present
        ) { [weak self, weak pin] in
            active = false
            selectionObserver?.cancel()
            selectionObserver = nil
            self?.scanSourceIsCurrent = nil
            pin?.onScanInvalidated = nil
            onClose?()
        }
        if let selection, let sourceCapture, active {
            selectionObserver = sourceCapture.$canvas.dropFirst().map { _ in () }
                .merge(with: selection.$revision.dropFirst().map { _ in () })
                .sink { [weak self] in
                    if active { self?.scanHost.close() }
                }
        }
    }
    func note(_ text: String) {
        perform {
            try store.save(
                LibraryItem(kind: .note, title: String(text.prefix { !$0.isNewline }.prefix(48)), text: text))
            notice.show("已存入笔记")
        }
    }
    private func dismissTextTips() {
        scripts.dismissTip()
        ai.dismissTextPanels()
    }
    func process(_ action: ContentAction, source: ContentSource) {
        let payload = source.value
        let text = payload.text
        let doc = payload.imageDocument
        perform {
            switch action {
            case .copy:
                try clipboard.copy(payload)
                notice.show("已复制")
            case .copyText(let string):
                try clipboard.copyText(string)
                notice.show("已复制")
            case .open(let address):
                guard payload.isText, ContentSuggestion.detect(text)?.destination == address else { return }
                if !NSWorkspace.shared.open(address) { notice.show("未能打开地址") }
            case .note: note(text)
            case .history: input.history(source.item?.id)
            case .followUp(let item, let arguments):
                guard item.enabled, followUps.list.all.contains(item) else {
                    notice.show("后续操作已更改，请重新选择。")
                    return
                }
                switch item {
                case .ai(let template): try runAI(template.id, source: source, arguments: arguments)
                case .script(let script):
                    guard payload.isText, source.item?.imageID == nil else { return }
                    scripts.open(text, script: script.name, near: source.anchor, arguments: arguments)
                }
            case .script(let initial): scripts.open(text, script: initial, near: source.anchor)
            case .qr: if let doc { scan(doc, item: source.item) } else { generate(text) }
            case .pin:
                if let doc {
                    pins.pin(document: doc, sourceID: source.item?.id)
                } else if let url = PinController.singleVideo(in: payload.files) {
                    pins.requestVideo(url, sourceID: source.item?.id)
                } else {
                    pins.pin(text: text, sourceID: source.item?.id, near: source.anchor)
                }
            case .ai(let id): try runAI(id, source: source)
            }
        }
    }

    private func runAI(_ id: UUID?, source: ContentSource, arguments: [String: String]? = nil) throws {
        scripts.dismissTip()
        let material = try aiMaterial(source)
        if let doc = source.value.imageDocument {
            startImageAI(material, doc: doc, templateID: id, arguments: arguments)
        } else {
            ai.start(material, templateID: id, near: source.anchor, offerActions: true, arguments: arguments)
        }
    }
    // Keep the image reference separate from OCR. An OCR-only template can
    // run with the media volume disconnected and must never send its thumbnail.
    func aiMaterial(_ source: ContentSource) throws -> AIInput {
        var material = AIInput(origin: source.origin, app: source.app, url: source.url, sourceApps: source.sourceApps)
        if let item = source.item, item.imageID != nil {
            guard let latest = try store.item(id: item.id, withEvents: false), latest.version == item.version,
                let id = latest.imageID, id == item.imageID, latest.markup == item.markup
            else { throw InputFailure.deleted }
            material.images = [AIImage(id: id, title: latest.caption, sourceRecordID: latest.id,
                                       sourceVersion: latest.version, sourceMarkup: latest.markup)]
            material.ocr = latest.ocr
            material.sourceRecordID = latest.id
            material.sourceVersion = latest.version
        } else if let data = source.value.image {
            material.images = [AIImage(data: data)]
        } else {
            material.text = source.value.text
        }
        return material
    }
    private func startImageAI(_ input: AIInput, doc: CaptureDocument, templateID: UUID? = nil,
                              arguments: [String: String]? = nil) {
        let session = ai.start(input, templateID: templateID, arguments: arguments)
        guard input.ocr == nil, ai.templates.contains(where: { $0.fields.contains(.ocr) }) else { return }
        Task { [weak session, reader = catalog.reader] in
            guard let text = try? await reader.recognizeText(doc), !text.isEmpty,
                let session, session.input.images == input.images, session.conversation == nil,
                !session.busy, session.review == nil
            else { return }
            var updated = session.input
            updated.ocr = text
            updated.temporaryOCR = true
            session.input = updated
        }
    }
    func templateShortcutInput(from target: (any PasteDestination)?) -> AIInput {
        input.close()
        guard let target else { return AIInput(origin: "快捷键") }
        let text = target.selectedText
        let url = target.documentURL
        // A browser can replace the selection without changing the focused
        // element or exposing a range. Never bind that URL to stale text.
        if let text, target.selectedText?.utf8.elementsEqual(text.utf8) != true {
            return AIInput(origin: "快捷键")
        }
        guard target.isCurrent else { return AIInput(origin: "快捷键") }
        return AIInput(text: text, origin: "快捷键", app: target.name, url: url)
    }
    func fire(_ id: String, binding: Shortcut? = nil) {
        guard let action = GlobalAction(rawValue: id) else {
            guard let action = followUps.list.all.first(where: { $0.id == id && $0.enabled }) else { return }
            let target = InputTarget.current(trackPosition: true)
            let anchor = target?.anchor
            let material = templateShortcutInput(from: target)
            guard followUps.list.all.contains(action) else { return }
            dismissTextTips()
            switch action {
            case .ai(let template):
                ai.start(material, templateID: template.id, near: anchor)
            case .script(let script):
                guard let text = material.text, !text.isEmpty else {
                    notice.show("请先选择要处理的文字。")
                    return
                }
                scripts.open(text, script: script.name, near: anchor)
            }
            return
        }
        if [.record, .capture, .previous].contains(action) {
            guard permissions.check(.screen) == .allowed else {
                openPermissions(.screen, pending: action)
                return
            }
            permissions.willRetryScreenAccess()
        }
        if [.special, .paste, .cycle].contains(action) {
            let app = NSWorkspace.shared.frontmostApplication
            if let app, app.processIdentifier != getpid(), !AppControl.allowed(app.bundleIdentifier) {
                openPermissions(.accessibility, target: app)
                return
            }
        }
        switch action {
        case .capture, .previous:
            guard !capture.isActive else {
                notice.show("请先完成或取消当前截图。")
                return
            }
            capture.sourceApplication = NSWorkspace.shared.frontmostApplication?.localizedName
            input.close()
            dismissTextTips()
            capture.start(repeatLast: action == .previous)
        case .paste: input.quick()
        case .cycle: input.quick(cycle: binding)
        case .special: input.special()
        case .visibility: pins.toggleAll()
        case .recordingSnapshot: recorder.snapshotFromShortcut()
        case .toggleRecording: recorder.toggleFromShortcut()
        case .record:
            if capture.isActive, !recorder.isActive {
                capture.chooseRecording()
                return
            }
            capture.pinTransition.finish()
            capture.thumbnail.dismiss()
            input.close()
            dismissTextTips()
            recorder.start()
        case .pin: perform { try pinClipboard() }
        }
    }

    private func pinClipboard() throws {
        let snapshot = try clipboard.current()
        guard snapshot.image != nil else {
            process(.pin, source: ContentSource(value: snapshot, origin: "剪贴板"))
            return
        }
        imports += 1
        Task {
            defer { imports -= 1 }
            do {
                let value = try await clipboard.resolvingMasks(snapshot)
                process(.pin, source: ContentSource(value: value, origin: "剪贴板"))
            } catch is CancellationError {
            } catch { notice.show(error.localizedDescription) }
        }
    }
}
