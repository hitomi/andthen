import AppKit
import SwiftUI

struct AIReview: Identifiable {
    var id = UUID()
    var target: AITarget
    var template: AITemplate
    var prompt: AIPrompt
    var history: [AITurn]
    var sources: [String]
    var retryOf: UUID?
    var reason = ""
    var foreign = Set<UUID>()
    var switching = false
    var revision = 0
    var draftRevision: Int
    var source: AIInput?
}

@MainActor
final class AISession: ObservableObject, Identifiable {
    let id: UUID
    let created = Date()
    // A pasteboard provider may run a nested event loop. A late field edit
    // can also arrive after a review is displayed but before confirmation.
    fileprivate private(set) var draftRevision = 0
    fileprivate var readingClipboard = false
    @Published var input: AIInput {
        didSet {
            draftRevision += 1
            if oldValue.text != input.text || oldValue.images != input.images { materialEdited = true }
        }
    }
    private var materialEdited = false
    @Published var conversation: AIConversation?
    @Published var template: AITemplate {
        didSet {
            draftRevision += 1
            if oldValue.id != template.id || oldValue.parameters != template.parameters || oldValue.body != template.body {
                arguments = [:]
            }
        }
    }
    @Published var arguments: [String: String] = [:] { didSet { draftRevision += 1 } }
    @Published var awaitingParameters = false
    func arguments(for item: AITemplate) -> [String: String] {
        item == template ? arguments : [:]
    }
    @Published var targetID: UUID? { didSet { draftRevision += 1 } }
    @Published var question = "" { didSet { draftRevision += 1 } }
    @Published var fields: [AITemplate.Field: String] = [:] { didSet { draftRevision += 1 } }
    @Published var excluded: Set<UUID> = [] { didSet { draftRevision += 1 } }
    @Published var review: AIReview?
    @Published var error: String?
    @Published var busy = false
    @Published var unsaved = false
    @Published var quick = false
    fileprivate var tipOnly = false
    var approved: [String: Set<UUID>] = [:]
    var switched: AIReview?
    var destinationChanged = false
    var lastCheckpoint = Date()
    fileprivate var pendingAnswer = ""
    fileprivate var progressWrite: Task<Void, Never>?
    fileprivate var flushTask: Task<Void, Never>?

    init(id: UUID = UUID(), input: AIInput, template: AITemplate, targetID: UUID?) {
        self.id = id
        self.input = input
        self.template = template
        self.targetID = targetID
    }
    var history: [AITurn] { conversation?.turns ?? [] }
    var title: String { conversation?.title ?? (template.isFree ? String(localized: "新对话") : template.displayName) }
    var context: [AITurn] {
        history.filter { $0.status == .complete && $0.hasAnswerText && !excluded.contains($0.id) }
    }
    var hasDraft: Bool {
        !question.aiTrimmed.isEmpty || !arguments.isEmpty || fields.values.contains { !$0.aiTrimmed.isEmpty }
            || (materialEdited && (input.text?.isEmpty == false || !input.images.isEmpty))
    }
    func pasteText(_ text: String, app: String?) {
        // A shortcut with no selection may still carry the front app and URL.
        // Only retain its attribution when its image or OCR remains attached.
        if !input.images.isEmpty || input.ocr != nil, let source = input.app, !input.sourceApps.contains(source) {
            input.sourceApps.append(source)
        }
        input.text = text
        input.app = app
        input.url = nil
        fields[.app] = nil
        fields[.url] = nil
        fields[.text] = nil
        if template.isFree { template = .free(input) }
    }
    func replaceImages(_ images: [AIImage]) {
        if let original = input.images.first(where: { $0.id != nil }),
            !images.contains(where: { $0.id == original.id })
        {
            input.sourceRecordID = nil
            input.sourceVersion = nil
        }
        input.images = images
        input.ocr = nil
        input.temporaryOCR = false
        if template.isFree { template = .free(input) }
        error = nil
    }
    var summary: AIDraftSummary {
        let text =
            [question, input.text ?? "", fields[.text] ?? "", input.images.first?.title ?? ""]
            .first(where: { !$0.isEmpty }) ?? String(localized: "尚未发送")
        return AIDraftSummary(id: id, title: title, text: text, created: created)
    }
    func values(language: String) -> [AITemplate.Field: String] {
        var result = fields
        result[.input] = question
        result[.clipboard] = nil
        if let text = input.text { result[.text] = text }
        if let app = input.app { result[.app] = app }
        if let url = input.url { result[.url] = url }
        result[.ocr] = input.ocr
        if !template.fields.contains(.language) || result[.language] == nil { result[.language] = language }
        return result
    }

    func abandonCapture() {
        let restore = input.onAbandon
        input.beforeSend = nil
        input.onAbandon = nil
        restore?()
    }
}

@MainActor
final class AIController: ObservableObject {
    let store: LibraryStore
    let credentials: any AICredentials
    let transport: any AITransport
    @Published private(set) var settings = AISettings()
    @Published private(set) var templates: [AITemplate] = []
    @Published private(set) var drafts: [AIDraftSummary] = []
    @Published private(set) var activeDraftID: UUID?
    @Published private(set) var issue: String?
    @Published private(set) var runningIDs = Set<UUID>()
    var onOpen: ((UUID?) -> Void)?
    var onCompleted: (() -> Void)?
    var onSettings: (() -> Void)?
    var onScript: ((String) -> Void)?
    var onNote: ((String) -> Void)?
    var onPin: ((String, UUID) -> Void)?
    var onCopy: ((String) -> Void)?
    var onQR: ((String) -> Void)?
    var readClipboard: () -> (text: String?, app: String?) = { (nil, nil) }
    private var sessions = [UUID: AISession]()
    private var librarySessionID: UUID?
    private var windows = [UUID: NSPanel]()
    var onManageTemplates: (() -> Void)?
    private var tasks = [UUID: (turn: UUID, work: Task<Void, Never>)]()
    private var trusted = Set<String>()
    private var revision = 0
    private let preferencesKey = "settings"

    init(
        store: LibraryStore, credentials: any AICredentials = AIKeychain(),
        transport: any AITransport = AIHTTPTransport()
    ) {
        self.store = store
        self.credentials = credentials
        self.transport = transport
        do {
            if let data = try store.value(namespace: "ai", key: preferencesKey) {
                settings = try JSONDecoder().decode(AISettings.self, from: data)
                // Upgrade only the stock prompt, never saved conversation snapshots or edited bodies.
                let translation = AITemplate.defaults[0]
                if let i = settings.templates.firstIndex(where: {
                    $0.id == translation.id && $0.parameters == nil &&
                    $0.body == "将下文译成{{language}}，保留段落和代码。只输出译文。\n{{text}}"
                }) {
                    settings.templates[i].body = translation.body
                    settings.templates[i].parameters = translation.parameters
                }
            }
        } catch { issue = String(localized: "无法读取 AI 设置。请核对资料库。") }
        templates = orderedTemplates()
        recoverInterrupted()
    }

    private func recoverInterrupted() {
        do {
            for item in try store.items(kind: .conversation, query: AITurn.Status.running.rawValue) {
                guard var conversation = try? AIConversation.decode(item),
                    conversation.turns.contains(where: { $0.status == .running })
                else { continue }
                for index in conversation.turns.indices where conversation.turns[index].status == .running {
                    conversation.turns[index].status = .interrupted
                }
                _ = try store.save(conversation.record(merging: item))
            }
        } catch { issue = String(localized: "未能完全标记上次中断的调用，请检查资料库是否可写。") }
    }
    private func orderedTemplates() -> [AITemplate] {
        settings.templates.filter(\.pinned) + settings.templates.filter { !$0.pinned }
    }

    func saveSettings(_ new: AISettings) throws {
        guard !new.language.aiTrimmed.isEmpty else { throw AIError(String(localized: "请填写目标语言。")) }
        for service in new.services { try service.validate(services: new.services) }
        try store.setValue(JSONEncoder().encode(new), namespace: "ai", key: preferencesKey)
        let previous = settings
        revision += 1
        settings = new
        templates = orderedTemplates()
        issue = nil
        for s in sessions.values {
            // Defer the address review until a button supplies the actual prompt.
            if s.tipOnly && s.template.isFree && s.conversation == nil {
                let id = new.preferred(s.template)
                if let old = previous.target(s.targetID), new.target(id)?.url != old.url {
                    s.destinationChanged = true
                }
                s.targetID = id
                continue
            }
            if let old = previous.target(s.targetID), new.target(s.targetID)?.url != old.url {
                // UI services can be edited in place, keeping the model UUID.
                // A previously trusted URL still needs a fresh review for this input.
                s.destinationChanged = true
                s.switched = nil
            }
            guard !s.busy else { continue }
            if s.review != nil {
                s.review = nil
                s.error = String(localized: "设置已更新，请重新核对后提交。")
            }
            guard s.conversation == nil else { continue }
            guard
                let item = s.template.isFree ? s.template : new.templates.first(where: { $0.id == s.template.id })
            else {
                s.error = String(localized: "模板已删除，请重新选择。")
                continue
            }
            if item != s.template || previous.preferred(item) != new.preferred(item) || s.targetID == nil {
                let id = new.preferred(item)
                if let id, let target = new.target(id),
                    previous.target(s.targetID)?.url != target.url
                {
                    switchModel(s, to: id, template: item)
                } else {
                    s.template = item
                    s.targetID = id
                }
            }
        }
        updateDrafts()
    }

    func saveService(_ service: AIService, key: String?, removeKey: Bool = false) throws {
        try service.validate(services: settings.services)
        guard let endpoint = service.endpoint else { throw AIError(String(localized: "服务地址无效。")) }
        var updated = settings
        let old = updated.services.first(where: { $0.id == service.id })
        if let i = updated.services.firstIndex(where: { $0.id == service.id }) {
            updated.services[i] = service
            // A provider model ID is part of the selected target. Renaming it
            // must not redirect templates or ongoing conversations to a new model.
            for (index, model) in service.models.enumerated() {
                if let previous = old?.models.first(where: { $0.id == model.id }), previous.name != model.name {
                    updated.services[i].models[index].id = UUID()
                }
            }
        } else {
            updated.services.append(service)
        }
        if settings.services.isEmpty && updated.defaultModelID == nil {
            updated.defaultModelID = updated.services.first?.models.first?.id
        }
        if let key, !key.isEmpty {
            guard !key.contains(where: \.isNewline) else { throw AIError(String(localized: "密钥中不能包含换行。")) }
        }
        let replacement = removeKey || key?.isEmpty != false ? nil : key
        if let oldURL = old?.endpoint, oldURL != endpoint {
            // A blank field keeps a key only at the original address. Never
            // revive an orphaned credential when returning to an old endpoint.
            try changingKey(service.id, endpoint: endpoint, to: replacement) {
                try changingKey(service.id, endpoint: oldURL, to: nil) { try saveSettings(updated) }
            }
        } else if removeKey || replacement != nil {
            try changingKey(service.id, endpoint: endpoint, to: replacement) { try saveSettings(updated) }
        } else {
            try saveSettings(updated)
        }
    }

    func deleteService(_ service: AIService) throws {
        var updated = settings
        updated.services.removeAll { $0.id == service.id }
        if updated.services.isEmpty { updated.defaultModelID = nil }
        if let url = service.endpoint {
            try changingKey(service.id, endpoint: url, to: nil) { try saveSettings(updated) }
        } else {
            try saveSettings(updated)
        }
    }

    // The key never enters LibraryStore. Compensate the Keychain operation if
    // the corresponding settings transaction fails (e.g. a full main volume).
    private func changingKey(_ serviceID: UUID, endpoint: URL, to key: String?, commit: () throws -> Void) throws {
        let previous = try credentials.key(serviceID: serviceID, endpoint: endpoint)
        try credentials.write(key, serviceID: serviceID, endpoint: endpoint)
        do { try commit() } catch {
            do { try credentials.write(previous, serviceID: serviceID, endpoint: endpoint) } catch {
                throw AIError(String(localized: "未能保存设置或还原钥匙串，请重新设置此服务的密钥。"))
            }
            throw error
        }
    }

    func applicable(_ input: AIInput) -> [AITemplate] { templates.filter { $0.allows(input) } }
    func makeSession(_ input: AIInput, templateID: UUID? = nil) -> AISession {
        let template = templates.first(where: { $0.id == templateID }) ?? AITemplate.free(input)
        let s = AISession(input: input, template: template, targetID: settings.preferred(template))
        // A direct template shortcut starts with no picker, but it must apply
        // the same address review as choosing that template from the picker.
        s.destinationChanged = settings.changesAddress(from: settings.defaultModelID, to: s.targetID)
        if templateID != nil && template.isFree { s.error = String(localized: "模板已删除，请重新选择。") }
        sessions[s.id] = s
        return s
    }

    func session(item: LibraryItem?, draftID: UUID?) -> AISession? {
        guard let item else { return (draftID ?? activeDraftID).flatMap { sessions[$0] } }
        if librarySessionID != item.id {
            librarySessionID = item.id
            releaseArchivedSessions()
        }
        if let known = sessions[item.id] {
            // The library may have opened this result while its tip is still up.
            known.tipOnly = false
            return known
        }
        // A gallery row can predate a tip's final checkpoint. Reading that row
        // back as the live session could overwrite a completed turn or retry.
        guard let current = try? store.item(id: item.id, withEvents: false),
            let conversation = try? AIConversation.decode(current) else { return nil }
        let s = AISession(
            id: item.id, input: AIInput(origin: conversation.origin), template: conversation.template,
            targetID: conversation.targetID)
        s.conversation = conversation
        // Forwarding consent covered exactly the turns sent to each address.
        // Reopening a saved transcript must not extend it to newer answers.
        for turn in conversation.turns {
            s.approved[turn.target.address, default: []].formUnion(turn.context)
        }
        sessions[s.id] = s
        return s
    }

    // The library has one detail pane. Other persisted transcripts can be read
    // back from SQLite unless they still carry live UI state or a pending write.
    private func releaseArchivedSessions() {
        for (id, session) in sessions {
            guard id != librarySessionID, windows[id] == nil, !session.quick,
                  let chat = session.conversation, !session.busy, !session.unsaved,
                  session.question.isEmpty, session.fields.isEmpty, session.excluded.isEmpty,
                  session.review == nil, session.switched == nil, session.error == nil,
                  !session.destinationChanged, session.targetID == chat.targetID else { continue }
            sessions.removeValue(forKey: id)
        }
    }

    func updateDrafts() {
        drafts = sessions.values.filter { !$0.quick && $0.conversation == nil }
            .sorted { $0.created > $1.created }.map(\.summary)
    }

    @discardableResult func newDraft() -> UUID {
        let s = makeSession(AIInput())
        activateDraft(s.id)
        return s.id
    }
    func activateDraft(_ id: UUID) {
        guard let s = sessions[id], s.conversation == nil else { return }
        activeDraftID = id
        s.quick = false
        updateDrafts()
    }
    func discardDraft(_ id: UUID) {
        guard let s = sessions[id], s.conversation == nil, !s.busy else { return }
        s.abandonCapture()
        sessions.removeValue(forKey: id)
        if id == activeDraftID { activeDraftID = nil }
        updateDrafts()
    }
    func pinAction(for session: AISession) -> ((String) -> Void)? {
        guard let onPin, let id = session.conversation?.id else { return nil }
        return { [weak self, weak session] text in
            guard let session, self?.sessions[id] === session else { return }
            onPin(text, id)
        }
    }

    func isRunning(_ id: UUID) -> Bool { runningIDs.contains(id) }
    var hasRunningTasks: Bool { !runningIDs.isEmpty }
    func didDelete(ids: Set<UUID>) {
        for id in ids {
            tasks.removeValue(forKey: id)?.work.cancel()
            runningIDs.remove(id)
            sessions[id]?.flushTask?.cancel()
            sessions[id]?.progressWrite?.cancel()
            sessions[id]?.busy = false
            windows[id]?.close()
            sessions.removeValue(forKey: id)
        }
        updateDrafts()
    }

    func textActions(_ input: AIInput) -> [AITemplate] {
        templates.filter { $0.pinned && $0.canRunInTip(input) }
    }

    func runTextAction(_ template: AITemplate, in s: AISession, askForParameters: Bool = false) {
        guard sessions[s.id] === s, s.template.isFree, !s.busy, s.conversation == nil, s.review == nil,
            template.pinned, templates.contains(template), template.canRunInTip(s.input) else { return }
        let id = settings.preferred(template)
        if settings.changesAddress(from: s.targetID, to: id) {
            s.destinationChanged = true
        }
        s.template = template
        s.targetID = id
        s.awaitingParameters = askForParameters && !template.inputs(language: settings.language).isEmpty
        if !s.awaitingParameters { request(s) }
    }

    func dismissTextPanels() {
        // One transient surface at a time. Closing it only detaches the view,
        // leaving any already-submitted job in its own conversation.
        for tip in windows.values.compactMap({ $0 as? AITextPanel }) { tip.close() }
    }

    func makeTextPanel(for s: AISession, near anchor: CGRect, visibleFrame: CGRect? = nil) -> AITextPanel {
        if let existing = windows[s.id] as? AITextPanel { return existing }
        dismissTextPanels()
        s.quick = true
        s.tipOnly = true
        let panel = AITextPanel(anchor: anchor, visibleFrame: visibleFrame)
        panel.onDismiss = { [weak self, weak s] in
            guard let self, let s else { return }
            self.panelClosed(s)
        }
        windows[s.id] = panel
        if !s.template.isFree && s.conversation == nil && !s.awaitingParameters { request(s) }
        panel.install(controller: self, session: s)
        return panel
    }

    @discardableResult func start(
        _ input: AIInput, templateID: UUID? = nil, near anchor: CGRect? = nil, offerActions: Bool = false,
        arguments: [String: String]? = nil
    ) -> AISession {
        let s = makeSession(input, templateID: templateID)
        s.arguments = arguments ?? [:]
        s.awaitingParameters = arguments == nil && !s.template.inputs(language: settings.language).isEmpty
        s.quick = true
        if s.template.canRunInTip(input) || (offerActions && templateID == nil && !textActions(input).isEmpty) {
            makeTextPanel(for: s, near: anchor ?? CGRect(origin: NSEvent.mouseLocation, size: .zero)).present()
            return s
        }
        dismissTextPanels()
        showQuickEditor(s)
        if templateID != nil && !s.template.isFree && !s.awaitingParameters && blockingReason(s) == nil { request(s) }
        return s
    }

    func makeQuickPanel(for s: AISession) -> AIQuickPanel? {
        guard sessions[s.id] === s, s.quick, !s.busy, s.conversation == nil, s.review == nil else { return nil }
        if let current = windows[s.id] {
            // “More templates” changes the surface, not the input. Recreating
            // the session would lose any pending destination change review.
            guard let tip = current as? AITextPanel, tip.onDismiss != nil, s.tipOnly, s.template.isFree
            else { return nil }
            tip.onDismiss = nil
            tip.close()
            s.tipOnly = false
        }
        let panel = AIQuickPanel(
            contentRect: NSRect(x: 0, y: 0, width: 470, height: 500),
            styleMask: [.titled, .closable, .resizable, .fullSizeContentView],
            backing: .buffered, defer: false)
        panel.isFloatingPanel = true
        panel.isReleasedWhenClosed = false
        panel.hidesOnDeactivate = false
        panel.titleVisibility = .hidden
        panel.titlebarAppearsTransparent = true
        panel.collectionBehavior = [.moveToActiveSpace, .fullScreenAuxiliary]
        panel.contentView = NSHostingView(rootView: AISessionView(controller: self, session: s))
        panel.minSize = NSSize(width: 360, height: 335)
        panel.onClose = { [weak self, weak s] in
            guard let self, let s else { return }
            self.panelClosed(s)
        }
        windows[s.id] = panel
        return panel
    }

    func showQuickEditor(_ s: AISession) {
        guard let panel = makeQuickPanel(for: s) else { return }
        let pointer = NSEvent.mouseLocation
        if let frame = (NSScreen.screens.first { $0.frame.contains(pointer) } ?? NSScreen.main)?.visibleFrame {
            let size = panel.frame.size
            panel.setFrameOrigin(
                NSPoint(
                    x: max(frame.minX, min(pointer.x + 14, frame.maxX - size.width)),
                    y: max(frame.minY, min(pointer.y - size.height - 14, frame.maxY - size.height))))
        }
        NSApp.activate(ignoringOtherApps: true)
        panel.makeKeyAndOrderFront(nil)
    }
    func panelClosed(_ s: AISession) {
        let wasTip = windows.removeValue(forKey: s.id) is AITextPanel
        guard s.quick else { return }
        // A review opened in the library belongs to that live session too.
        if !wasTip || s.tipOnly { s.review = nil }
        if s.conversation != nil {
            s.quick = false
            releaseSavedTip(s)
            return
        }
        if !s.busy {
            if s.hasDraft && s.input.onAbandon == nil {
                s.quick = false
                updateDrafts()
            } else {
                discardDraft(s.id)
            }
        }
    }
    private func releaseSavedTip(_ s: AISession) {
        guard s.tipOnly, windows[s.id] == nil, !s.busy, !s.unsaved, !s.hasDraft,
            s.conversation != nil, sessions[s.id] === s else { return }
        sessions.removeValue(forKey: s.id)
    }
    func expand(_ s: AISession) {
        guard sessions[s.id] === s, s.input.onAbandon == nil else { return }
        s.tipOnly = false
        s.quick = false
        windows[s.id]?.close()
        if s.conversation == nil { activateDraft(s.id) }
        onOpen?(s.id)
    }
    func cancelReview(_ s: AISession) {
        s.review = nil
        if s.input.onAbandon != nil && !s.busy {
            if let window = windows[s.id] { window.close() } else { discardDraft(s.id) }
        }
    }

    func choose(_ template: AITemplate, for s: AISession) {
        guard sessions[s.id] === s, !s.busy, s.conversation == nil, s.review == nil else { return }
        guard let id = settings.preferred(template) else {
            s.template = template
            s.targetID = nil
            return
        }
        switchModel(s, to: id, template: template)
    }
    func switchModel(_ s: AISession, to id: UUID, template: AITemplate? = nil) {
        guard sessions[s.id] === s, !s.busy, s.review == nil else { return }
        s.error = nil
        let item = template ?? s.template
        guard let next = settings.target(id) else {
            s.template = item
            s.targetID = id
            s.error = String(localized: "指定的模型已不可用，请重新选择。")
            return
        }
        let old = settings.target(s.targetID)
        if old?.url == next.url {
            s.template = item
            s.targetID = id
            return
        }
        let prompt =
            (s.conversation == nil
                ? try? item.expand(
                    values: s.values(language: settings.language), images: s.input.images, arguments: s.arguments(for: item), preview: true)
                : nil) ?? AIPrompt(before: s.question)
        let context = s.context
        s.review = AIReview(
            target: next, template: item, prompt: prompt, history: context, sources: sources(s, context),
            reason: String(localized: "切换服务"), switching: true, revision: revision, draftRevision: s.draftRevision)
    }
    private func sources(_ s: AISession, _ history: [AITurn]) -> [String] {
        Array(Set(history.flatMap(\.sources) + s.input.sourceApps + [s.input.app].compactMap { $0 }))
    }

    private func clipboardSnapshot(for s: AISession) -> (text: String?, app: String?)? {
        guard !s.readingClipboard else { return nil }
        let settingsVersion = revision
        let draftVersion = s.draftRevision
        s.readingClipboard = true
        defer { s.readingClipboard = false }
        let snapshot = readClipboard()
        guard sessions[s.id] === s, s.review == nil else { return nil }
        guard revision == settingsVersion, s.draftRevision == draftVersion else {
            s.error = String(localized: "输入或设置已变更，请重试。")
            return nil
        }
        return snapshot
    }

    func pasteText(in s: AISession) {
        guard sessions[s.id] === s, !s.busy, s.review == nil, s.conversation == nil,
            s.input.text == nil, s.input.beforeSend == nil, let snapshot = clipboardSnapshot(for: s)
        else { return }
        guard let text = snapshot.text, !text.aiTrimmed.isEmpty else {
            s.error = String(localized: "剪贴板没有纯文字。")
            return
        }
        s.error = nil
        s.pasteText(text, app: snapshot.app)
        updateDrafts()
    }

    func blockingReason(_ s: AISession) -> String? {
        if s.unsaved { return String(localized: "回答尚未写入资料库，请重试保存。") }
        guard let id = s.targetID, let target = settings.target(id) else {
            return settings.targets.isEmpty ? String(localized: "请先在设置中添加 AI 服务。") : String(localized: "模型不可用，请重新选择。")
        }
        do {
            let prompt: AIPrompt
            if s.conversation == nil {
                guard s.template.isFree || templates.contains(s.template) else { return String(localized: "当前模板已更改或删除，请重新选择。") }
                if s.input.images.count > 1 && !s.template.allows(s.input) {
                    return String(localized: "请选择含 {{image}} 且不含 {{ocr}} 的模板，以便按顺序发送全部图片。")
                }
                var values = s.values(language: settings.language)
                // Validate the smallest possible non-empty text before the
                // user submits. Count the actual clipboard once at submission.
                values[.clipboard] = "\u{fffc}"
                prompt = try s.template.expand(values: values, images: s.input.images, arguments: s.arguments)
            } else {
                if s.question.aiTrimmed.isEmpty { return String(localized: "请输入追问。") }
                prompt = AIPrompt(before: s.question)
            }
            try validate(target, history: s.context, prompt: prompt)
        } catch { return error.localizedDescription }
        return nil
    }
    private func validate(_ target: AITarget, history: [AITurn], prompt: AIPrompt) throws {
        let images = history.reduce(prompt.images.count) { $0 + $1.prompt.images.count }
        guard images <= target.model.maxImages else {
            throw AIError(String(localized: "包含 \(images) 张图片，所选模型\(target.model.capability)。请调整素材、上下文或模型。"))
        }
        let count = history.reduce(prompt.characterCount) { $0 + $1.prompt.characterCount + $1.answer.count }
        guard count <= target.model.contextCharacters else { throw AIError(String(localized: "超过模型设置的上下文长度。请缩短输入、减少上下文或新建对话。")) }
    }

    func request(_ s: AISession, retry: AITurn? = nil) {
        guard sessions[s.id] === s, !s.busy, !s.unsaved, !s.readingClipboard, s.review == nil else { return }
        s.error = nil
        do {
            if retry == nil, let problem = blockingReason(s) { throw AIError(problem) }
            s.awaitingParameters = false
            if let retry, !s.history.contains(retry) || retry.status == .running {
                throw AIError(String(localized: "只能重试当前会话中已结束的调用。"))
            }
            guard var target = settings.target(retry?.target.id ?? s.targetID) else {
                throw AIError(String(localized: "原模型已不可用，请重新选择。"))
            }
            if let retry, retry.target.url != target.url || retry.target.model.name != target.model.name {
                throw AIError(String(localized: "原服务地址或模型已经更改，无法按旧快照重试。请用原文新建对话。"))
            }
            if let retry {
                target.directAnswer = retry.target.directAnswer
            } else if target.model.directAnswers == .all
                || (target.model.directAnswers == .textTools && s.conversation == nil && s.template.canRunInTip(s.input))
            {
                target.directAnswer = true
            }
            let context =
                retry.map { previous in
                    s.history.filter { previous.context.contains($0.id) && $0.status == .complete }
                } ?? s.context
            if let retry, context.map(\.id) != retry.context {
                throw AIError(String(localized: "原调用上下文不完整，无法按快照重试。请使用原文新建对话。"))
            }
            var apps = retry?.sources ?? sources(s, context)
            let prompt: AIPrompt
            if let retry {
                prompt = retry.prompt
            } else if s.conversation != nil {
                prompt = AIPrompt(before: s.question)
            } else {
                var values = s.values(language: settings.language)
                if s.template.fields.contains(.clipboard) {
                    guard let clipboard = clipboardSnapshot(for: s) else { return }
                    values[.clipboard] = clipboard.text
                    if let source = clipboard.app { apps.append(source) }
                }
                prompt = try s.template.expand(values: values, images: s.input.images, arguments: s.arguments)
            }
            try validate(target, history: context, prompt: prompt)
            let extra = Set(
                context.filter {
                    $0.target.url != target.url && s.approved[target.address]?.contains($0.id) != true
                }
                .map(\.id))
            var reason = ""
            if !trusted.contains(target.address) { reason = String(localized: "首次使用此地址") }
            if s.destinationChanged { reason = String(localized: "核对服务地址") }
            if let switched = s.switched, switched.target.url != target.url || switched.prompt != prompt {
                reason = String(localized: "核对变更后的输入")
            }
            if s.history.last(where: { $0.retryOf == nil })?.target.url != target.url && s.conversation != nil
                && s.switched?.target.url != target.url
            {
                reason = String(localized: "核对服务地址")
            }
            if retry == nil && s.conversation == nil
                && s.template.fields.contains(where: { [.clipboard, .url].contains($0) })
            {
                reason = String(localized: "核对引用内容")
            }
            if prompt.images.count > 1 { reason = String(localized: "确认图片与顺序") }
            if !extra.isEmpty { reason = String(localized: "确认新增上下文") }
            if retry != nil { reason = String(localized: "确认重试") }
            let plan = AIReview(
                target: target, template: s.template, prompt: prompt, history: context, sources: apps,
                retryOf: retry?.id, reason: reason, foreign: extra, revision: revision, draftRevision: s.draftRevision,
                source: s.conversation == nil ? s.input : nil)
            if reason.isEmpty { execute(plan, in: s) } else { s.review = plan }
        } catch { s.error = error.localizedDescription }
    }

    func confirm(_ s: AISession) {
        guard sessions[s.id] === s, let plan = s.review, !s.busy else { return }
        if plan.revision != revision {
            s.review = nil
            s.error = String(localized: "设置已变更，请重新核对。")
            return
        }
        if plan.draftRevision != s.draftRevision {
            s.review = nil
            s.error = String(localized: "输入已变更，请重新核对。")
            return
        }
        if plan.switching {
            s.targetID = plan.target.id
            s.template = plan.template
            s.switched = plan
            s.destinationChanged = false
            s.approved[plan.target.address, default: []].formUnion(plan.history.map(\.id))
            s.review = nil
            s.error = nil
            return
        }
        s.review = nil
        execute(plan, in: s)
    }

    private nonisolated static func prepare(_ plan: AIReview, store: LibraryStore) async throws -> AIRequest {
        var request = AIRequest(target: plan.target, history: plan.history, prompt: plan.prompt)
        typealias Snapshot = (reusableID: String?, bytes: Data)
        var loaded = [String: Snapshot]()
        func snapshot(_ image: AIImage) throws -> Snapshot {
            try Task.checkCancellation()
            let sourceID = image.data == nil ? image.id : nil
            if let sourceID, let cached = loaded[sourceID] { return cached }
            guard let bytes = try image.data ?? sourceID.flatMap({ try store.image(id: $0) }) else {
                throw AIError(String(localized: "「\(image.title)」\(image.offlineLabel(in: store))。请接回图片卷、移除此图或缩小上下文。"))
            }
            // A valid volume checksum does not imply a complete image.
            guard CaptureBitmap.readableType(of: bytes) != nil else {
                throw AIError(String(localized: "「\(image.title)」图片损坏或无法读取，未发送请求。请检查原件后重试。"))
            }
            let wire = try AIRequest.wireImage(bytes, title: image.title)
            let result: Snapshot = (wire.converted ? nil : sourceID, wire.data)
            if let sourceID { loaded[sourceID] = result }
            return result
        }
        // Older conversations may reference a TIFF/HEIF source. Convert it
        // for context without rewriting that historical turn.
        for turn in request.history {
            for image in turn.prompt.images {
                guard let id = image.id else { throw AIError(String(localized: "历史图片缺少原件标识，请缩小上下文。")) }
                request.images[id] = try snapshot(image).bytes
            }
        }
        // Validate the entire batch before writing any new attachments.
        let parts = try request.prompt.images.map(snapshot)
        for (index, part) in parts.enumerated() {
            try Task.checkCancellation()
            let id = try part.reusableID ?? store.putImage(part.bytes)
            let title = request.prompt.images[index].title
            request.prompt.images[index] = AIImage(id: id, title: title)
            request.images[id] = part.bytes
        }
        return request
    }

    // A stopped transport can return after a retry has already started, or
    // after the library has reopened this conversation in another session.
    private func isCurrent(_ s: AISession, turn: UUID) -> Bool {
        sessions[s.id] === s && tasks[s.id]?.turn == turn
    }

    private func endRequest(_ s: AISession, turn: UUID) {
        guard isCurrent(s, turn: turn) else { return }
        tasks.removeValue(forKey: s.id)
        runningIDs.remove(s.id)
        s.busy = false
        if s.quick && windows[s.id] == nil && s.conversation == nil {
            if s.input.onAbandon != nil {
                discardDraft(s.id)
            } else {
                s.quick = false
                updateDrafts()
            }
        } else if windows[s.id] == nil {
            s.quick = false
            releaseSavedTip(s)
        }
    }

    private func execute(_ plan: AIReview, in s: AISession) {
        guard !s.busy else { return }
        let submittedQuestion = s.question
        let turnID = UUID()
        s.busy = true
        s.error = nil
        runningIDs.insert(s.id)
        let work = Task { [weak self, weak s] in
            guard let self, let s else { return }
            defer { self.endRequest(s, turn: turnID) }
            do {
                try Task.checkCancellation()
                if let before = s.input.beforeSend {
                    try await before()
                    guard isCurrent(s, turn: turnID) else { return }
                    s.input.beforeSend = nil
                    s.input.onAbandon = nil
                    try Task.checkCancellation()
                }
                let request = try await Self.prepare(plan, store: store)
                try Task.checkCancellation()
                guard plan.revision == revision else { throw AIError(String(localized: "设置有变，请核对服务和输入后重试。")) }
                var conversation =
                    s.conversation ?? AIConversation(id: s.id, origin: s.input.origin, template: plan.template)
                let first = conversation.turns.isEmpty
                let turn = AITurn(
                    id: turnID, target: plan.target, prompt: request.prompt, context: plan.history.map(\.id),
                    retryOf: plan.retryOf, sources: plan.sources)
                conversation.turns.append(turn)
                // No credential access or network I/O until the running record is durable.
                do { try store.saveConversation(conversation, firstSource: plan.source) } catch let error as AIError {
                    throw error
                } catch {
                    throw AIError(String(localized: "无法保存调用历史，未发送请求。") + error.localizedDescription)
                }
                s.conversation = conversation
                s.lastCheckpoint = Date()
                s.unsaved = false
                s.approved[plan.target.address, default: []].formUnion(plan.history.map(\.id))
                trusted.insert(plan.target.address)
                if plan.retryOf == nil {
                    s.switched = nil
                    s.destinationChanged = false
                    if !first || plan.template.fields.contains(.input), s.question == submittedQuestion {
                        s.question = ""
                    }
                    s.fields = [:]
                    s.arguments = [:]
                }
                if first {
                    s.input = AIInput(origin: s.input.origin)
                    if activeDraftID == s.id { activeDraftID = nil }
                    // Keep the draft's UUID and let the list reload without
                    // reopening a closed window or overriding a newer selection.
                    updateDrafts()
                }
                do {
                    try Task.checkCancellation()
                    try await transport.complete(request, credentials: credentials) { [weak self, weak s] text in
                        guard let self, let s else { return }
                        await self.append(text, session: s, turn: turn.id)
                    }
                    try Task.checkCancellation()
                    finish(s, turn: turnID, .complete)
                } catch {
                    if Task.isCancelled || error is CancellationError {
                        finish(s, turn: turnID, .stopped)
                    } else {
                        let message =
                            (error as? AIError)?.message
                            ?? (error is DecodingError ? String(localized: "无法解析服务响应，请核对接口格式。") : String(localized: "连接服务失败，请检查网络和服务地址。"))
                        finish(s, turn: turnID, .failed, message)
                    }
                }
            } catch {
                guard isCurrent(s, turn: turnID) else { return }
                if !Task.isCancelled {
                    s.error = error.localizedDescription
                } else if s.conversation == nil && s.tipOnly {
                    s.error = String(localized: "已停止，未发送请求。")
                }
            }
        }
        tasks[s.id] = (turnID, work)
    }

    private func append(_ fragment: String, session s: AISession, turn: UUID) {
        guard !fragment.isEmpty, !Task.isCancelled, isCurrent(s, turn: turn),
            let index = s.conversation?.turns.indices.last,
            s.conversation?.turns[index].id == turn, s.conversation?.turns[index].status == .running
        else { return }
        // Show the first fragment immediately. Coalesce bursts before publishing
        // the conversation to the transcript, tooltip and text layout engine.
        if s.conversation?.turns[index].answer.isEmpty == true {
            s.conversation?.turns[index].answer = fragment
        } else {
            s.pendingAnswer.append(fragment)
        }
        guard s.flushTask == nil else { return }
        s.flushTask = Task { [weak self, weak s] in
            do { try await Task.sleep(for: .milliseconds(32)) } catch { return }
            guard let self, let s, self.isCurrent(s, turn: turn) else { return }
            s.flushTask = nil
            self.flushAnswer(s)
            if Date().timeIntervalSince(s.lastCheckpoint) >= 4 { self.saveProgress(s) }
        }
    }
    private func flushAnswer(_ s: AISession) {
        guard let index = s.conversation?.turns.indices.last,
            s.conversation?.turns[index].status == .running else { return }
        if !s.pendingAnswer.isEmpty {
            s.conversation?.turns[index].answer.append(s.pendingAnswer)
            s.pendingAnswer = ""
        }
    }
    private func saveProgress(_ s: AISession) {
        guard s.progressWrite == nil, let conversation = s.conversation else { return }
        s.lastCheckpoint = Date()
        s.progressWrite = Task { [weak s, store] in
            do {
                try await store.saveProgress(conversation)
                guard let s, !Task.isCancelled else { return }
                s.unsaved = false
                s.error = nil
            } catch {
                guard let s, !Task.isCancelled else { return }
                s.unsaved = true
                s.error = String(localized: "回答尚未写入资料库，请释放空间后重试保存。")
            }
            s?.progressWrite = nil
        }
    }

    func checkpoint(_ s: AISession) {
        guard sessions[s.id] === s, let conversation = s.conversation else { return }
        s.progressWrite?.cancel()
        s.progressWrite = nil
        s.lastCheckpoint = Date()
        do {
            try store.saveConversation(conversation)
            s.unsaved = false
            s.error = nil
        } catch {
            s.unsaved = true
            s.error = String(localized: "回答尚未写入资料库，请释放空间后重试保存。")
        }
    }

    func flushHistoryForExit() -> Bool {
        var failed: UUID?
        for s in sessions.values where s.unsaved && !s.busy {
            checkpoint(s)
            if s.unsaved {
                s.error = String(localized: "回答仍未保存，已取消退出。请检查资料库和可用空间后重试保存。")
                if failed == nil { failed = s.id }
            }
        }
        if let failed { onOpen?(failed) }
        return failed == nil
    }
    private func finish(_ s: AISession, turn: UUID, _ status: AITurn.Status, _ error: String? = nil) {
        guard isCurrent(s, turn: turn), let index = s.conversation?.turns.indices.last,
              s.conversation?.turns[index].id == turn, s.conversation?.turns[index].status == .running
        else {
            return
        }
        s.flushTask?.cancel()
        s.flushTask = nil
        flushAnswer(s)
        // Whitespace may be meaningful indentation. Check the assembled answer
        // only after flushing the final buffered chunk and never trim the text.
        let blank = status == .complete && s.conversation?.turns[index].hasAnswerText != true
        s.conversation?.turns[index].status = blank ? .failed : status
        s.conversation?.turns[index].failure = blank ? String(localized: "服务没有返回文字内容。") : error
        checkpoint(s)
        if status == .complete, !blank, !(windows[s.id] is AITextPanel) { onCompleted?() }
    }
    func stop(_ s: AISession) {
        guard sessions[s.id] === s, let task = tasks[s.id] else { return }
        task.work.cancel()
        // Let local capture and attachment preparation finish unwinding before
        // accepting a second submission. A committed turn can stop immediately.
        guard s.history.last?.id == task.turn else { return }
        finish(s, turn: task.turn, .stopped)
        endRequest(s, turn: task.turn)
    }
    func cancelAll() {
        dismissTextPanels()
        for id in runningIDs { if let s = sessions[id] { stop(s) } }
        for s in Array(sessions.values) where s.input.onAbandon != nil {
            windows[s.id]?.close()
            s.abandonCapture()
        }
    }
}

@MainActor final class AIQuickPanel: NSPanel {
    var onClose: (() -> Void)?
    override var canBecomeKey: Bool { true }
    override func close() {
        let handler = onClose
        onClose = nil
        super.close()
        handler?()
    }
}
