import AndThenCore
import AppKit
import Carbon.HIToolbox
import Combine
import SwiftUI

struct PastePlan: Identifiable, Hashable {
    let id: UUID
    let version: Int
    let eventID: UUID?
    let hasOriginalFormat: Bool
    var plain: Bool
    init(_ item: LibraryItem, event: UsageEvent? = nil, requestedID: UUID? = nil, plain: Bool = false) {
        id = item.id
        version = item.version
        let copy = event ?? item.recentCopy
        eventID = requestedID ?? copy?.id
        hasOriginalFormat = copy?.id == eventID && copy?.hasOriginalFormat == true
        self.plain = plain
    }

    private func record(in store: LibraryStore) throws -> LibraryItem {
        guard let row = try store.item(id: id, withEvents: false),
              row.kind == .clipboard, row.version == version else { throw InputFailure.deleted }
        return row
    }

    // nil means the particular record/version is gone. A failed read is
    // retryable and must never grant permission to skip an intact entry.
    func caption(in store: LibraryStore) throws -> String? {
        do {
            let row = try record(in: store)
            if let eventID, try store.clipboardItemID(copyEventID: eventID) != id { return nil }
            return row.inputSummary
        } catch InputFailure.deleted { return nil }
    }

    func resolve(in store: LibraryStore) throws -> (LibraryItem, PasteContent) {
        let row = try record(in: store)
        var event: UsageEvent?
        if let eventID {
            if plain {
                guard try store.clipboardItemID(copyEventID: eventID) == id else { throw InputFailure.deleted }
            } else {
                event = try store.copyEvent(id: id, eventID: eventID)
                if event == nil { throw InputFailure.deleted }
            }
        }
        return (row, try PasteContent(row, store: store, event: event, plain: plain))
    }
}

struct PasteSequence {
    let id = UUID()
    let entries: [PastePlan]
    private(set) var index = 0
    private(set) var failure: String?
    var current: PastePlan? { entries.indices.contains(index) ? entries[index] : nil }
    mutating func pause(_ message: String) { failure = message }
    mutating func advance() {
        guard index < entries.count else { return }
        index += 1
        failure = nil
    }
    @MainActor mutating func deliver(_ expected: PastePlan, using engine: ClipboardEngine,
                                     to target: any PasteDestination, beforeWrite: () throws -> Void = {}) throws {
        guard current == expected else { throw CancellationError() }
        try target.validate()
        let (row, content) = try expected.resolve(in: engine.store)
        try beforeWrite()
        try engine.send(content, from: row, to: target)
        advance()
    }

    mutating func skipMissing(_ expected: PastePlan, in store: LibraryStore) throws {
        guard current == expected, try expected.caption(in: store) == nil else { return }
        advance()
    }

    func contains(_ ids: Set<UUID>) -> Bool { entries.dropFirst(index).contains { ids.contains($0.id) } }
}

/// One activation owns its original binding until explicitly cancelled or released.
struct PasteCycle {
    let binding: Shortcut
    private(set) var finished = false
    init(_ binding: Shortcut) { self.binding = binding }
    mutating func release(modifiers: NSEvent.ModifierFlags, registered: Shortcut?) -> Bool {
        guard !finished else { return false }
        guard registered == binding else {
            finished = true
            return false
        }
        guard Shortcut.mask(modifiers) & binding.modifiers == 0 else { return false }
        finished = true
        return true
    }
}

enum InputKeyPolicy {
    static func selectsText(_ key: Int, modifiers: NSEvent.ModifierFlags) -> Bool {
        if key == kVK_ANSI_A {
            return modifiers.intersection([.shift, .control, .option, .command]) == .command
        }
        return modifiers.contains(.shift)
            && [
                kVK_LeftArrow, kVK_RightArrow, kVK_UpArrow, kVK_DownArrow, kVK_Home, kVK_End, kVK_PageUp,
                kVK_PageDown,
            ].contains(key)
    }
    static func acceptsReturn(key: Int, modifiers: NSEvent.ModifierFlags, repeated: Bool, marked: Bool)
        -> Bool
    {
        !marked && !repeated && (key == kVK_Return || key == kVK_ANSI_KeypadEnter)
            && modifiers.intersection([.control, .option, .command, .shift]).isEmpty
    }
}

enum ContentAction {
    case followUp(FollowUpAction, arguments: [String: String]? = nil)
    case chooseAI
    case pin, qr, ocr
    case chooseScript
    case note, history, copy
    case copyText(String)
    case open(URL)
}
struct ContentSource {
    let id = UUID()
    var value: PasteContent
    var item: LibraryItem?
    var app: String?
    var url: String?
    var origin: String
    var anchor: CGRect? = nil
    var copyEventID: UUID? = nil
    var sourceApps: [String] = []
    enum Entry { case content, shortcut }
    var entry: Entry = .content
}

@MainActor final class InputCoordinator: ObservableObject {
    enum Mode { case none, quick, cycle, history, selection, special, peek }
    let engine: ClipboardEngine
    let prefs: Preferences
    let notice: MessageBar
    let keys: ShortcutRegistry
    var store: LibraryStore { engine.store }
    var onNeedsAccessibility: ((NSRunningApplication?) -> Void)?
    private var blockedApplication: NSRunningApplication?
    @Published private(set) var historyNeedsAccessibility = false
    var onAction: ((ContentAction, ContentSource) -> Void)?
    var onWillShowBubble: (() -> Void)?
    var reservedCorner: () -> CGRect? = { nil }
    var onPointerDown: ((NSWindow?) -> Void)?
    var pinCount: ((Set<UUID>) -> Int)?
    var preservePins: ((Set<UUID>) throws -> Void)?
    @Published var followUps = FollowUpList()
    var manageFollowUps: () -> Void = {}
    var targetLanguage: () -> String? = { nil }
    var templateDestination: (UUID) -> String? = { _ in nil }
    private let popup = ToolPanel(key: true)
    private(set) var peekPages: ClipboardPeek?
    private let bubble = ToolPanel()
    private let progress = ToolPanel()
    private let hint = ClipboardHintPanel()
    private var hintPreference: AnyCancellable?
    private var monitors: [Any] = []
    private var keyMonitor: Any?
    private var pointerMonitor: Any?
    private var bubblePreference: AnyCancellable?
    private var switchObserver: NSObjectProtocol?
    private var screenChanges: AnyCancellable?
    private var selectionWork: Task<Void, Never>?
    private var sequenceTarget: InputTarget?
    private var cycle: PasteCycle?
    private enum SelectionPress: Equatable { case mouse, key(UInt16) }
    private var selectionPress: SelectionPress?
    private var validityWatch: Task<Void, Never>?
    private var sequenceBlocked = false
    @Published private var target: InputTarget?
    private var generation = 0
    @Published private(set) var sequence: PasteSequence?
    @Published var mode = Mode.none {
        didSet { if oldValue != mode { configureKeyMonitor() } }
    }
    @Published var snapshot: [LibraryItem] = []
    @Published var query = ""
    @Published var selected: UUID? {
        didSet { if selected != oldValue { loadPreview() } }
    }
    @Published var searching = false
    @Published private(set) var searchFocus = 0
    @Published var failure: String? {
        didSet { plainRetry = nil }
    }
    struct PlainRetry {
        let id = UUID()
        let request: PastePlan
    }
    private(set) var plainRetry: PlainRetry?
    @Published var filter: ClipboardCategory = .all {
        didSet {
            guard filter != oldValue, mode == .history else { return }
            resetResults()
        }
    }
    @Published var plans: [PastePlan]? {
        didSet { if oldValue != plans { queueRevision = UUID() } }
    }
    private var queueRevision = UUID()
    @Published var eventIDs: [UUID: UUID] = [:] {
        didSet {
            if let selected, eventIDs[selected] != oldValue[selected], eventIDs[selected] != previewEventID {
                loadPreview()
            }
        }
    }
    @Published var plainIDs = Set<UUID>()
    private(set) var clearing: ClipboardClear?
    @Published var remove: Set<UUID> = [] {
        didSet { if remove.isEmpty { clearing = nil } }
    }
    var historyFilter: ClipboardFilter { ClipboardFilter(query: query, category: filter) }
    var historyFiltered: Bool { historyFilter.isFiltered }
    @Published var current: ContentSource?
    private var anchor: CGRect = .zero
    private var copying = false
    private var sending = false
    var targetName: String { target?.name ?? String(localized: "原输入位置") }
    var canDisableSelection: Bool {
        guard let bundle = target?.bundle, !bundle.isEmpty else { return false }
        return allowsSelection(in: bundle)
    }
    var canPaste: Bool { target != nil && sequence == nil }
    var hasSequence: Bool { sequence != nil }
    private var menuOrder: ClipboardMenuOrder?
    @Published private var pendingHistoryCopy: UUID?
    var waitingForCopy: Bool { pendingHistoryCopy != nil }
    @Published private(set) var needsSelection = false
    private var indices: [UUID] = []
    private var firstIndex = 0
    private var offset = 0
    private var pageSize: Int { mode == .history ? 60 : 12 }
    private var preview: LibraryItem?
    private var previewEventID: UUID?
    var visible: [LibraryItem] { snapshot }
    var selectedPosition: Int? {
        guard let selected else { return nil }
        return visible.firstIndex(where: { $0.id == selected }).map { firstIndex + $0 }
    }
    var more: Bool { offset < indices.count }
    var hasPrevious: Bool { firstIndex > 0 }
    // Lists only need the chosen attribution. A history preview has the full
    // timeline but materializes rich data for exactly one selected version.
    private func summary(_ id: UUID) throws -> LibraryItem? {
        guard var row = try store.item(id: id, withEvents: false) else { return nil }
        if let requested = requestedCopy(id) {
            row.events = try store.clipboardCopyMetadata(id: id, eventID: requested).map { [$0] } ?? []
        } else {
            row.events = try store.usageMetadata(id: id, latestCopyOnly: true)
        }
        return row
    }
    private func loadPreview() {
        preview = nil
        previewEventID = nil
        guard mode == .history, let selected, var item = snapshot.first(where: { $0.id == selected }) else {
            return
        }
        do {
            item.events = try store.usageMetadata(id: selected)
            if let id = requestedCopy(selected) ?? item.recentCopy?.id {
                guard let index = item.events.firstIndex(where: { $0.id == id }),
                    let event = try store.copyEvent(id: selected, eventID: id)
                else { throw InputFailure.deleted }
                item.events[index] = event
                previewEventID = id
                if let index = snapshot.firstIndex(where: { $0.id == selected }),
                   snapshot[index].events.first?.id != id {
                    var attribution = event
                    attribution.payload = nil
                    snapshot[index].events = [attribution]
                }
            }
            preview = item
        } catch { failure = error.localizedDescription }
    }
    func nextPage() {
        do {
            if mode == .quick, offset > 0, query.isEmpty, let menuOrder {
                indices = try menuOrder.all()
            }
            while offset < indices.count {
                let end = min(offset + pageSize, indices.count)
                let rows = try indices[offset..<end].compactMap(summary)
                offset = end
                // A whole page can disappear after the menu opened. Do not
                // leave keyboard navigation or the scroll sentinel stuck.
                if !rows.isEmpty {
                    snapshot += rows
                    break
                }
                if mode == .quick, query.isEmpty, let menuOrder { indices = try menuOrder.all() }
            }
        } catch { failure = error.localizedDescription }
    }
    func previousPage() {
        do {
            while hasPrevious {
                let start = max(0, firstIndex - pageSize)
                let rows = try indices[start..<firstIndex].compactMap(summary)
                firstIndex = start
                if !rows.isEmpty {
                    snapshot.insert(contentsOf: rows, at: 0)
                    break
                }
            }
        } catch { failure = error.localizedDescription }
    }
    func clearHistory(_ scope: ClipboardClear.Scope) {
        guard mode == .history, remove.isEmpty, !sending else { return }
        do {
            let request = try store.clipboardClear(scope, filter: historyFilter)
            guard !request.ids.isEmpty else { reload(); return }
            clearing = request
            remove = request.ids
        } catch { failure = error.localizedDescription }
    }
    private func preserveSelection() {
        // New copies may merge into an existing row. Preserve the exact
        // format and attribution that were visible at selection time.
        if let selected, requestedCopy(selected) == nil, let row = active, let copy = event(row) {
            eventIDs[selected] = copy.id
        }
    }
    func refresh(preserveMissingSelection: Bool = false) {
        guard mode == .history || mode == .quick else { return }
        preserveSelection()
        do {
            if mode == .history {
                if let requested = pendingHistoryCopy, let id = try store.clipboardItemID(copyEventID: requested) {
                    pendingHistoryCopy = nil
                    eventIDs[id] = requested
                    selected = id
                }
                indices = try store.clipboardIDs(query: query, category: filter, history: true)
            } else if let menuOrder {
                let frozen = try menuOrder.all()
                if query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    indices = frozen
                } else {
                    let hits = Set(try store.clipboardIDs(query: query))
                    indices = frozen.filter { hits.contains($0) }
                }
            }
            // A library link may refer to years-old content. Materialize the
            // page around that selection instead of every item since then.
            let position = selected.flatMap { indices.firstIndex(of: $0) } ?? 0
            if position < firstIndex || position >= offset {
                firstIndex = position < pageSize ? 0 : position - pageSize / 2
                offset = firstIndex
            }
            let end = min(max(firstIndex + pageSize, offset), indices.count)
            snapshot = try indices[firstIndex..<end].compactMap(summary)
            offset = end
            if snapshot.isEmpty && more { nextPage() }
            if snapshot.isEmpty && hasPrevious { previousPage() }
            // A refresh can race deletion while the quick menu hands off to
            // history. Never make Return act on an unrelated first/pinned row.
            if mode == .history, preserveMissingSelection, let selected,
                !snapshot.contains(where: { $0.id == selected })
            {
                self.selected = nil
                needsSelection = true
            }
            reselect()
        } catch {
            snapshot = []
            indices = []
            firstIndex = 0
            offset = 0
            preview = nil
            previewEventID = nil
            failure = error.localizedDescription
        }
    }
    var active: LibraryItem? {
        if mode == .history { return preview }
        return visible.first { $0.id == selected }
    }
    private func requestedCopy(_ id: UUID) -> UUID? {
        eventIDs[id] ?? plans?.first(where: { $0.id == id })?.eventID
    }
    func event(_ x: LibraryItem) -> UsageEvent? {
        guard let requested = requestedCopy(x.id) else { return x.recentCopy }
        return x.events.first { $0.id == requested && $0.action == .copy }
    }
    func plan(_ x: LibraryItem) -> PastePlan {
        PastePlan(x, event: event(x), requestedID: requestedCopy(x.id), plain: plainIDs.contains(x.id))
    }
    init(engine: ClipboardEngine, prefs: Preferences, keys: ShortcutRegistry, notice: MessageBar) {
        self.engine = engine
        self.prefs = prefs
        self.keys = keys
        self.notice = notice
        popup.becomesKeyOnlyIfNeeded = false
        popup.onKey = { [weak self] event in self?.handle(event) ?? false }
    }
    func accessibilityChanged() {
        cancelSelection()
        // Replacing global monitors must not re-register shortcuts, discard the
        // frozen queue, or infer a new destination from the current app.
        if let pointerMonitor {
            NSEvent.removeMonitor(pointerMonitor)
            self.pointerMonitor = nil
        }
        if let keyMonitor {
            NSEvent.removeMonitor(keyMonitor)
            self.keyMonitor = nil
        }
        guard bubblePreference != nil else { return }
        pointerMonitor = NSEvent.addGlobalMonitorForEvents(matching: [
            .leftMouseDown, .leftMouseUp, .rightMouseDown, .otherMouseDown, .scrollWheel,
        ]) {
            [weak self] event in self?.observe(event)
        }
        configureKeyMonitor()
        if mode == .history {
            if target?.isLocal == true || AppControl.allowed(target?.bundle ?? blockedApplication?.bundleIdentifier) {
                historyNeedsAccessibility = false
            } else if let app = target?.app {
                blockedApplication = app
                target = nil
                historyNeedsAccessibility = true
            }
        }
    }

    func requestAccessibility(for requested: NSRunningApplication? = nil) {
        guard let onNeedsAccessibility else {
            notice.show(InputFailure.accessibility.localizedDescription)
            return
        }
        let app = requested ?? blockedApplication ?? target?.app ?? sequenceTarget?.app
        close()
        onNeedsAccessibility(app?.processIdentifier == getpid() ? nil : app)
    }

    private func inputError(_ error: Error, app: NSRunningApplication?) {
        if case InputFailure.accessibility = error {
            requestAccessibility(for: app)
        } else {
            notice.show(error.localizedDescription)
        }
    }

    private func configureKeyMonitor() {
        // Do not monitor keyboard activity when the user has not enabled selection
        // bubbles. A nonactivating copy bar only needs Escape while it is visible.
        guard bubblePreference != nil, let app = NSWorkspace.shared.frontmostApplication,
            allowsSelection(in: app.bundleIdentifier) || mode == .special || mode == .cycle,
            AppControl.allowed(app.bundleIdentifier)
        else {
            if let keyMonitor {
                NSEvent.removeMonitor(keyMonitor)
                self.keyMonitor = nil
            }
            return
        }
        guard keyMonitor == nil else { return }
        keyMonitor = NSEvent.addGlobalMonitorForEvents(matching: [.keyDown, .keyUp, .flagsChanged]) {
            [weak self] e in self?.observe(e)
        }
    }
    func start() {
        guard bubblePreference == nil else { return }
        screenChanges = NotificationCenter.default.publisher(for: NSApplication.didChangeScreenParametersNotification)
            .sink { [weak self] _ in self?.screenLayoutChanged() }
        bubblePreference = prefs.$bubble.removeDuplicates()
            .combineLatest(prefs.$selectionAppMode.removeDuplicates(),
                           prefs.$ignoredSelections.removeDuplicates(), prefs.$allowedSelections.removeDuplicates())
            .sink { [weak self] _ in
                DispatchQueue.main.async {
                    guard let self, self.bubblePreference != nil else { return }
                    let bundle = self.target?.bundle ?? NSWorkspace.shared.frontmostApplication?.bundleIdentifier
                    if !self.allowsSelection(in: bundle) {
                        self.cancelSelection()
                        if self.mode == .selection { self.close() }
                    }
                    self.configureKeyMonitor()
                }
            }
        accessibilityChanged()
        hintPreference = prefs.$copyHint.removeDuplicates()
            .combineLatest(prefs.$record.removeDuplicates(), prefs.$ignoredCopies.removeDuplicates())
            .sink { [weak engine] enabled, recording, _ in
                engine?.configureHints(enabled: enabled && recording)
            }
        engine.dismissHint = { [weak hint] in hint?.dismiss() }
        engine.onHint = { [weak self] content, generation in
            guard let self else { return }
            hint.show(content, avoiding: reservedCorner()) { [weak self] in
                guard let self, engine.canOpenHint(generation) else { return }
                if mode == .peek { close() }
                peek()
            }
        }
        engine.didCopy = { [weak self] in
            guard let self else { return }
            cancelSelection()
            if mode == .selection || mode == .special { close() }
        }
        keys.cycleCancelled = { [weak self] in if self?.mode == .cycle { self?.close() } }
        switchObserver = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didActivateApplicationNotification, object: nil, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self else { return }
                self.cancelSelection()
                self.configureKeyMonitor()
                let active = NSWorkspace.shared.frontmostApplication?.processIdentifier
                if let target = self.target {
                    if target.app.processIdentifier != active { self.close() }
                } else if active != getpid() {
                    self.close()
                }
                self.checkTarget()
            }
        }
        if let obs = NSEvent.addLocalMonitorForEvents(
            matching: [.leftMouseDown, .rightMouseDown, .otherMouseDown, .flagsChanged],
            handler: { [weak self] e in
                guard let self else { return e }
                if e.type == .flagsChanged {
                    self.checkRelease(e.modifierFlags)
                    return e
                }
                self.onPointerDown?(e.window)
                if e.type != .otherMouseDown && e.window !== self.popup && e.window !== self.bubble
                    && e.window?.parent !== self.popup
                    && e.window?.parent !== self.bubble && NSApp.currentEvent?.type != .rightMouseDragged
                {
                    if e.window?.level != .popUpMenu { self.close() }
                }
                return e
            })
        {
            monitors.append(obs)
        }
    }
    func stop() {
        screenChanges = nil
        hintPreference = nil
        engine.onHint = nil
        engine.dismissHint = nil
        hint.dismiss()
        bubblePreference = nil
        accessibilityChanged()
        monitors.forEach { NSEvent.removeMonitor($0) }
        monitors.removeAll()
        if let switchObserver { NSWorkspace.shared.notificationCenter.removeObserver(switchObserver) }
        validityWatch?.cancel()
        validityWatch = nil
        close()
        endSequence()
    }

    func screenLayoutChanged() {
        hint.dismiss()
        // A mouse release in the new coordinate space cannot complete an old
        // selection. Do not infer a replacement destination from the pointer.
        cancelSelection()
        switch mode {
        case .none:
            if copying { generation += 1 }
        case .history:
            break
        case .peek:
            close()
        case .quick, .cycle:
            guard let target, target.isCurrent else { close(); return }
            anchor = target.anchor
            popup.setFrame(Placement.floating(QuickMenu.size(count: snapshot.count), anchor: anchor), display: true)
        case .selection, .special:
            guard let target, let source = current, target.isCurrent else { close(); return }
            let rect: CGRect
            if mode == .selection {
                guard allowsSelection(in: target.bundle), let live = target.textRect,
                    selectionMatches(source.value.text, target: target) else { close(); return }
                rect = live
            } else {
                rect = target.anchor
            }
            showBubble(source, target: target, rect: rect, special: mode == .special)
        }
    }

    private func watchTarget() {
        guard validityWatch == nil else { return }
        validityWatch = Task { [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(350))
                guard !Task.isCancelled, let self else { return }
                if mode == .none && sequence == nil {
                    validityWatch = nil
                    return
                }
                checkTarget()
                // A very short press can release before the global monitor
                // was attached. Use the same single-shot release path.
                if mode == .cycle { checkRelease(NSEvent.modifierFlags) }
            }
        }
    }

    private func checkTarget() {
        if let t = target {
            switch mode {
            case .selection:
                if !allowsSelection(in: t.bundle) || !t.isCurrent
                    || !selectionMatches(current?.value.text, target: t)
                {
                    close()
                }
            case .special, .quick, .cycle:
                if !t.isCurrent { close() }
            case .history:
                if !t.isCurrent {
                    target = nil
                    historyNeedsAccessibility = !t.isLocal && !AppControl.allowed(t.bundle)
                    if historyNeedsAccessibility { blockedApplication = t.app }
                }
            case .none, .peek: break
            }
        }
        if let t = sequenceTarget {
            let blocked = !t.isCurrent
            if sequenceBlocked != blocked { showSequence() }
        }
    }

    private func checkRelease(_ flags: NSEvent.ModifierFlags) {
        guard mode == .cycle, var round = cycle else { return }
        let confirmNow = round.release(
            modifiers: flags, registered: keys.bindings[GlobalAction.cycle.rawValue])
        guard round.finished else { return }
        cycle = nil
        guard confirmNow, let active, target?.isCurrent == true else {
            close()
            return
        }
        confirm([plan(active)])
    }
    private func observe(_ event: NSEvent) {
        observe(event) {
            scheduleSelection(mouse: event.type == .leftMouseUp ? NSEvent.mouseLocation : nil)
        }
    }
    private func cancelSelection() {
        selectionPress = nil
        selectionWork?.cancel()
        selectionWork = nil
    }
    func observe(_ event: NSEvent, onSelection: () -> Void) {
        switch event.type {
        case .flagsChanged: checkRelease(event.modifierFlags)
        case .otherMouseDown: onPointerDown?(nil)
        case .leftMouseDown, .rightMouseDown:
            onPointerDown?(nil)
            // A click on the input method's candidate panel belongs to the
            // field editor, not the document behind the nonactivating panel.
            if event.type == .leftMouseDown, hasMarkedText { return }
            let startsSelection = event.type == .leftMouseDown && prefs.bubble && !copying
                && (mode == .none || mode == .selection || mode == .special)
            close()
            if startsSelection { selectionPress = .mouse }
        case .scrollWheel:
            cancelSelection()
            if mode == .selection || mode == .special { close() }
        case .keyDown:
            selectionWork?.cancel()
            if event.keyCode == kVK_Escape {
                close()
                return
            }
            if mode == .selection && Shortcut(event: event) == keys.bindings[GlobalAction.special.rawValue] {
                return
            }
            if mode == .selection || mode == .special { close() }
            // Probe only on a matching release. Holding Shift+Arrow can outlast
            // the debounce delay, and repeats can outlive a cancelled gesture.
            if event.isARepeat {
                if selectionPress != .key(event.keyCode) { selectionPress = nil }
                return
            }
            if prefs.bubble && mode == .none && !copying
                && InputKeyPolicy.selectsText(Int(event.keyCode), modifiers: event.modifierFlags)
            {
                selectionPress = .key(event.keyCode)
            } else {
                selectionPress = nil
            }
        case .leftMouseUp, .keyUp:
            let ended: SelectionPress = event.type == .leftMouseUp ? .mouse : .key(event.keyCode)
            guard selectionPress == ended else { return }
            selectionPress = nil
            onSelection()
        default: break
        }
    }
    private func scheduleSelection(mouse: CGPoint?) {
        guard mode == .none, !copying, let app = NSWorkspace.shared.frontmostApplication,
            app.processIdentifier != getpid(), allowsSelection(in: app.bundleIdentifier) else { return }
        selectionWork?.cancel()
        let pid = app.processIdentifier
        selectionWork = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(175))
            guard let self, !Task.isCancelled, mode == .none, !copying,
                NSEvent.pressedMouseButtons == 0, let app = NSWorkspace.shared.frontmostApplication,
                pid == app.processIdentifier, allowsSelection(in: app.bundleIdentifier),
                let t = InputTarget.current(trackPosition: true), pid == t.app.processIdentifier,
                let text = t.selectedText,
                let rect = t.textRect ?? mouse.map({ CGRect(origin: $0, size: .zero) })
            else { return }
            let url = t.documentURL
            guard !Task.isCancelled, t.isCurrent, selectionMatches(text, target: t) else { return }
            showBubble(
                .init(value: PasteContent(text: text), app: t.name, url: url, origin: "划词"),
                target: t, rect: rect, special: false)
        }
    }
    func allowsSelection(in bundle: String?) -> Bool {
        prefs.allowsSelection(in: bundle)
    }
    private func selectionMatches(_ text: String?, target: InputTarget) -> Bool {
        guard let text, let current = target.selectedText else { return false }
        return text.utf8.elementsEqual(current.utf8)
    }
    func shortcutSource(from target: (any PasteDestination)?, anchor: CGRect? = nil) -> ContentSource {
        close()
        var source = ContentSource(value: PasteContent(), origin: "快捷键", anchor: anchor, entry: .shortcut)
        guard let target else { return source }
        let text = target.selectedText
        let url = target.documentURL
        // A browser can replace the selection without changing the focused
        // element or exposing a range. Never bind that URL to stale text.
        if let text, target.selectedText?.utf8.elementsEqual(text.utf8) != true {
            return source
        }
        guard target.isCurrent else { return source }
        source.value.text = text ?? ""
        source.app = target.name
        source.url = url
        return source
    }

    func special() {
        guard !copying else { return }
        let previous = mode == .selection && target?.isCurrent == true ? anchor : nil
        close()
        guard let t = InputTarget.current(trackPosition: true) else {
            notice.show(InputFailure.noSelection.localizedDescription)
            return
        }
        let rect = previous ?? t.anchor
        let token = generation
        copying = true
        Task {
            defer { copying = false }
            guard token == generation, mode == .none else { return }
            do {
                let source = try await engine.special(from: t)
                guard token == generation, mode == .none, t.isCurrent else { return }
                showBubble(source, target: t, rect: rect, special: true)
            } catch is CancellationError {
            } catch { if token == generation { inputError(error, app: t.app) } }
        }
    }
    private func showBubble(_ source: ContentSource, target: InputTarget, rect: CGRect, special: Bool) {
        onWillShowBubble?()
        var source = source
        source.anchor = rect
        self.target = target
        anchor = rect
        watchTarget()
        current = source
        mode = special ? .special : .selection
        let point = CGPoint(x: rect.maxX - min(0.5, rect.width), y: rect.midY)
        let width = (Placement.screen(near: point)?.visibleFrame.width ?? 640) - 12
        bubble.show(
            SelectionBar(input: self, source: source, availableWidth: width),
            near: rect, centered: true)
    }
    private func ownsBubble(_ source: ContentSource) -> Bool {
        (mode == .selection || mode == .special) && current?.id == source.id && current?.anchor == source.anchor
    }
    func dismissBubble(_ source: ContentSource, exclude: Bool = false) {
        guard ownsBubble(source) else { return }
        if exclude, let target, target.isCurrent, let id = target.bundle, allowsSelection(in: id) {
            prefs.disableSelection(in: id)
        }
        close()
    }
    func close() {
        generation += 1
        cancelSelection()
        guard mode != .none || target != nil else { return }
        peekPages?.cancel()
        peekPages = nil
        let transient = mode == .selection || mode == .special
        bubble.orderOut(nil)
        bubble.contentView = nil
        if !transient {
            popup.orderOut(nil)
            popup.contentView = nil
        }
        mode = .none
        target = nil
        current = nil
        // A bubble never prepares a history page or owns a paste plan.
        // Resetting those @Published values would invalidate unrelated views.
        if transient { return }
        historyNeedsAccessibility = false
        blockedApplication = nil
        cycle = nil
        failure = nil
        menuOrder = nil
        pendingHistoryCopy = nil
        needsSelection = false
        indices = []
        firstIndex = 0
        offset = 0
        plans = nil
        remove = []
        query = ""
        snapshot = []
        selected = nil
        eventIDs = [:]
        plainIDs = []
        filter = .all
        searching = false
    }
    func prepareMenu(cycle: Shortcut?) throws {
        self.cycle = cycle.map(PasteCycle.init)
        mode = cycle == nil ? .quick : .cycle
        if cycle == nil {
            let order = try ClipboardMenuOrder(store: store, pageSize: pageSize)
            menuOrder = order
            indices = order.first
        } else {
            indices = try store.clipboardIDs(limit: 5)
        }
        nextPage()
        selected = snapshot.first?.id
    }

    func peek(present: Bool = true) {
        hint.dismiss()
        let dismiss = mode == .peek
        close()
        guard !dismiss else { return }
        let point = NSEvent.mouseLocation
        let rect = CGRect(origin: point, size: .zero)
        do {
            let pages = try ClipboardPeek(engine: engine, anchor: rect)
            onWillShowBubble?()
            peekPages = pages
            mode = .peek
            guard present else { return }
            let width = max(1, min(380, (Placement.screen(near: point)?.visibleFrame.width ?? 400) - 16))
            popup.show(ClipboardPeekView(input: self, pages: pages, width: width), near: rect, centered: true)
            popup.makeFirstResponder(nil)
        } catch is CancellationError {
        } catch { notice.show(error.localizedDescription) }
    }

    func quick(cycle: Shortcut? = nil) {
        if mode == .cycle, let cycle {
            if self.cycle?.binding == cycle { step(1) }
            return
        }
        if mode == .quick || mode == .history {
            if cycle == nil { popup.makeKey() }
            return
        }
        let t = InputTarget.pasteTarget(panel: popup)
        close()
        guard let t else {
            notice.show(String(localized: "没有可用的粘贴目标。可从菜单栏打开剪贴板历史。"))
            return
        }
        guard sequence == nil else {
            notice.show(String(localized: "请先完成或取消当前粘贴队列。"))
            return
        }
        do {
            try t.validate()
            target = t
            anchor = t.anchor
            try prepareMenu(cycle: cycle)
            if let failure {
                close()
                notice.show(failure)
                return
            }
            guard !snapshot.isEmpty else {
                close()
                notice.show(String(localized: "暂无剪贴板历史"))
                return
            }
            popup.show(
                QuickMenu(input: self, cycle: cycle), near: anchor,
                size: QuickMenu.size(count: snapshot.count))
            popup.makeFirstResponder(nil)
            watchTarget()
        } catch {
            close()
            inputError(error, app: t.app)
        }
    }
    func history(_ focus: UUID? = nil, keep: Bool = false, eventID: UUID? = nil) {
        if !keep {
            // Explicit item links come from the library. Never borrow a background app
            // as their paste destination.
            let t = focus == nil ? InputTarget.pasteTarget(panel: popup) : nil
            close()
            target = t
        }
        if let t = target {
            do { try t.validate() } catch {
                target = nil
                if case InputFailure.accessibility = error {
                    blockedApplication = t.app
                    historyNeedsAccessibility = true
                }
            }
        }
        let copyID = eventID ?? (mode == .special ? current?.copyEventID : nil)
        bubble.orderOut(nil)
        bubble.contentView = nil
        current = nil
        cycle = nil
        watchTarget()
        prepareHistory(focus, copyEventID: copyID)
        let frame =
            Placement.screen(near: keep ? anchor.origin : target?.anchor.origin ?? NSEvent.mouseLocation)?
            .visibleFrame ?? .zero
        let size = CGSize(width: min(920, frame.width - 16), height: min(600, frame.height - 16))
        popup.show(
            HistoryView(input: self),
            near: CGRect(x: frame.midX, y: frame.midY + size.height / 2 + 8, width: 0, height: 0), size: size,
            centered: true)
    }
    func prepareHistory(_ focus: UUID?, copyEventID: UUID? = nil) {
        if mode == .quick { preserveSelection() }
        searching = false
        mode = .history
        // Explicit library links already have a record. Only a dedicated copy
        // can still be waiting for its asynchronous catalog write.
        if let focus, let copyEventID { eventIDs[focus] = copyEventID }
        pendingHistoryCopy = focus == nil ? copyEventID : nil
        selected = pendingHistoryCopy == nil ? (focus ?? selected) : nil
        firstIndex = 0
        offset = 0
        menuOrder = nil
        reload()
        guard let pending = pendingHistoryCopy else { return }
        let token = generation
        engine.afterPendingWrites { [weak self] in
            guard let self, mode == .history, generation == token, pendingHistoryCopy == pending else { return }
            // Missing after the write completed means failure or deletion. Never
            // select another copy, even if it has exactly the same text.
            refresh(preserveMissingSelection: true)
            if pendingHistoryCopy == pending {
                pendingHistoryCopy = nil
                needsSelection = true
                if failure == nil { failure = String(localized: "未找到本次复制记录，请重新选择。") }
            }
        }
    }

    func reload(deleted: Set<UUID> = []) {
        if mode == .history {
            refresh(preserveMissingSelection: true)
        } else if (mode == .quick || mode == .cycle), !deleted.isEmpty {
            // Keep the frozen order, attribution and formats of surviving rows.
            // A fresh query here could bring a newly copied replacement to the top.
            if let selected, deleted.contains(selected) {
                if mode == .cycle { close(); return }
                self.selected = nil
                failure = nil
                needsSelection = true
            }
            if snapshot.contains(where: { deleted.contains($0.id) }) {
                snapshot.removeAll { deleted.contains($0.id) }
                if snapshot.isEmpty && more { nextPage() }
                if snapshot.isEmpty && hasPrevious { previousPage() }
            }
        }
        if sequence != nil { showSequence() }
    }
    func reselect() {
        // The dedicated copy is written asynchronously. Until its event
        // arrives, Return must not paste an unrelated pinned row.
        if waitingForCopy || needsSelection { return }
        if !visible.contains(where: { $0.id == selected }) {
            selected = visible.first?.id
        } else {
            loadPreview()
        }
    }
    func pick(_ x: LibraryItem, modifiers: NSEvent.ModifierFlags) {
        guard visible.contains(where: { $0.id == x.id && $0.version == x.version }) else { return }
        pendingHistoryCopy = nil
        needsSelection = false
        failure = nil
        let previous = active
        selected = x.id
        if modifiers.contains(.shift), let previous,
            let a = visible.firstIndex(where: { $0.id == previous.id }),
            let b = visible.firstIndex(where: { $0.id == x.id })
        {
            var list = plans ?? []
            let queued = Set(list.map(\.id))
            for row in visible[min(a, b)...max(a, b)] where !queued.contains(row.id) {
                list.append(plan(row))
            }
            setSelection(list)
        } else if plans != nil || modifiers.contains(.command) {
            var list = plans ?? previous.map { [plan($0)] } ?? []
            if let i = list.firstIndex(where: { $0.id == x.id }) {
                list.remove(at: i)
            } else {
                list.append(plan(x))
            }
            setSelection(list)
        }
    }
    private func setSelection(_ list: [PastePlan]) {
        // The chosen event belongs to the history session, even when the row
        // leaves the queue while another preview is active.
        var choices = eventIDs
        for entry in list {
            if let copy = entry.eventID { choices[entry.id] = copy }
        }
        if choices != eventIDs { eventIDs = choices }
        plans = list
    }
    func planTitle(_ plan: PastePlan) -> String {
        let row = snapshot.first(where: { $0.id == plan.id }) ?? (try? store.item(id: plan.id, withEvents: false))
        guard let row, row.version == plan.version else { return String(localized: "此项已删除或变更") }
        return row.inputSummary
    }
    func queueAction(_ action: @escaping (InputCoordinator) -> Void) -> () -> Void {
        let revision = queueRevision
        let token = generation
        return { [weak self] in
            guard let self, mode == .history, token == generation, queueRevision == revision,
                  plans != nil, remove.isEmpty, !sending else { return }
            action(self)
        }
    }
    func dragValue(_ entry: PastePlan) -> String {
        queueRevision.uuidString + "/" + entry.id.uuidString
    }
    func dropPlan(_ values: [String], onto destination: PastePlan) -> Bool {
        guard mode == .history, !sending, remove.isEmpty, values.count == 1,
              let source = plans?.first(where: { dragValue($0) == values[0] }),
              plans?.contains(destination) == true else { return false }
        return movePlan(source.id, to: destination.id)
    }
    func previewPlan(_ entry: PastePlan) {
        guard mode == .history, plans?.contains(entry) == true, remove.isEmpty else { return }
        do {
            guard try entry.caption(in: store) != nil else { throw InputFailure.deleted }
        } catch {
            failure = error.localizedDescription
            return
        }
        guard indices.contains(entry.id) else {
            failure = String(localized: "请先清除搜索或筛选，再预览这一项。")
            return
        }
        failure = nil
        pendingHistoryCopy = nil
        needsSelection = false
        selected = entry.id
        if active == nil { refresh(preserveMissingSelection: true) }
    }
    @discardableResult
    func movePlan(_ source: UUID, to destination: UUID) -> Bool {
        // A drag may outlive a deletion or a change of selection. Resolve both
        // endpoints against the current queue, never captured array offsets.
        guard var list = plans, let from = list.firstIndex(where: { $0.id == source }),
            let to = list.firstIndex(where: { $0.id == destination }), from != to
        else { return false }
        list.insert(list.remove(at: from), at: to)
        plans = list
        return true
    }
    func updatePlan(_ x: LibraryItem) {
        if let i = plans?.firstIndex(where: { $0.id == x.id }) { plans?[i] = plan(x) }
    }
    func formatBinding(for item: LibraryItem) -> Binding<Bool> {
        let token = generation
        let expected = plan(item)
        return Binding(get: { [weak self] in self?.plainIDs.contains(item.id) == true }, set: { [weak self] plain in
            guard let self, mode == .history, generation == token, remove.isEmpty, !sending,
                  let active, active.id == expected.id, active.version == expected.version,
                  plan(active).eventID == expected.eventID else { return }
            if plain { plainIDs.insert(item.id) } else { plainIDs.remove(item.id) }
            failure = nil
            updatePlan(active)
        })
    }
    func step(_ delta: Int) {
        failure = nil
        if waitingForCopy || needsSelection {
            pendingHistoryCopy = nil
            needsSelection = false
            selected = delta > 0 ? visible.first?.id : visible.last?.id
            return
        }
        if hasPrevious && selected == visible.first?.id && delta < 0 { previousPage() }
        if more && selected == visible.last?.id && delta > 0 { nextPage() }
        let rows = visible
        guard !rows.isEmpty else { return }
        let at = rows.firstIndex(where: { $0.id == selected }) ?? 0
        let next =
            mode == .cycle ? (at + delta + rows.count) % rows.count : min(rows.count - 1, max(0, at + delta))
        selected = rows[next].id
    }
    func focusSearch() {
        guard mode == .history || mode == .quick else { return }
        failure = nil
        searching = true
        searchFocus += 1
    }

    // A field editor can commit marked text while its view is being removed.
    // Keep that callback bound to the panel and quick-search session it came from.
    func searchBinding(for owner: Mode) -> Binding<String> {
        let token = generation
        let focus = searchFocus
        return Binding(get: { [weak self] in self?.query ?? "" }, set: { [weak self] value in
            guard let self, generation == token, mode == owner,
                owner == .history || (owner == .quick && searching && searchFocus == focus)
            else { return }
            updateQuery(value)
        })
    }

    // A popover or accessibility action can outlive its original row, the
    // chosen copy on its timeline, or even the entire history presentation.
    func historyAction(for item: LibraryItem, _ body: @escaping (InputCoordinator, LibraryItem) -> Void) -> () -> Void {
        let token = generation
        let expected = plan(item)
        return { [weak self] in
            guard let self, generation == token, mode == .history, remove.isEmpty,
                let active, plan(active) == expected else { return }
            do {
                guard try store.isCurrentClipboardItem(id: expected.id, version: expected.version) else {
                    reload()
                    return
                }
                body(self, active)
            } catch { failure = error.localizedDescription }
        }
    }

    func historyCommand(_ action: ContentAction, for item: LibraryItem) -> () -> Void {
        historyAction(for: item) { $0.act(action, $1) }
    }

    func rowConfirmation(for item: LibraryItem) -> () -> Void {
        let token = generation
        let revision = queueRevision
        let owner = mode
        let request = plan(item)
        return { [weak self] in
            guard let self, generation == token, mode == owner, owner == .quick || owner == .history,
                plans == nil, queueRevision == revision, remove.isEmpty, !sending,
                let live = visible.first(where: { $0.id == request.id }), plan(live) == request
            else { return }
            // A mouse click can target a different row from the keyboard highlight.
            // Keep retry, format selection and the transfer to history on that row.
            pendingHistoryCopy = nil
            needsSelection = false
            failure = nil
            if selected != request.id { selected = request.id }
            confirm([request])
        }
    }
    func updateQuery(_ text: String) {
        guard mode == .history || mode == .quick, text != query else { return }
        query = text
        resetResults()
    }
    private func resetResults() {
        pendingHistoryCopy = nil
        needsSelection = false
        failure = nil
        firstIndex = 0
        offset = 0
        refresh()
    }
    private var hasMarkedText: Bool {
        (popup.firstResponder as? NSTextInputClient)?.hasMarkedText() ?? false
    }
    private func handle(_ e: NSEvent) -> Bool {
        handle(e, marked: hasMarkedText)
    }
    func handle(_ e: NSEvent, marked: Bool) -> Bool {
        if mode == .peek, !marked {
            if e.keyCode == kVK_Escape { close(); return true }
            guard e.modifierFlags.intersection([.command, .option, .control, .shift]).isEmpty else { return false }
            switch Int(e.keyCode) {
            case kVK_LeftArrow: peekPages?.move(-1)
            case kVK_RightArrow: peekPages?.move(1)
            default: return false
            }
            return true
        }
        guard mode == .quick || mode == .history || mode == .cycle, !marked else { return false }
        if e.keyCode == kVK_Escape {
            if e.isARepeat { return true }
            if !remove.isEmpty {
                remove = []
            } else if plans != nil {
                plans = nil
            } else if searching || !query.isEmpty {
                searching = false
                updateQuery("")
                popup.makeFirstResponder(nil)
            } else {
                close()
            }
            return true
        }
        if mode == .cycle {
            if let cycle, !e.isARepeat, Shortcut(event: e) != cycle.binding { close() }
            return true
        }
        guard remove.isEmpty else { return false }
        let modifiers = e.modifierFlags.intersection([.control, .option, .command, .shift])
        if modifiers == .command, e.keyCode == kVK_ANSI_F {
            if !e.isARepeat { focusSearch() }
            return true
        }
        if mode == .quick, !searching, modifiers == .command, e.keyCode == kVK_ANSI_V {
            // Hand ordinary paste back to the captured input without writing or logging.
            if e.isARepeat { return true }
            let destination = target
            close()
            do { try destination?.send(kVK_ANSI_V) } catch { inputError(error, app: destination?.app) }
            return true
        }
        guard modifiers.isEmpty else { return false }
        if let button = popup.firstResponder as? NSButton, button.isEnabled { return false }
        switch Int(e.keyCode) {
        case kVK_DownArrow, kVK_UpArrow:
            step(e.keyCode == kVK_DownArrow ? 1 : -1)
            return true
        case kVK_Return, kVK_ANSI_KeypadEnter:
            guard
                InputKeyPolicy.acceptsReturn(
                    key: Int(e.keyCode), modifiers: e.modifierFlags, repeated: e.isARepeat, marked: marked)
            else { return true }
            // Only the explicit batch button starts the queue. A keyboard
            // preview or search confirmation must not send its first item.
            if plans == nil, let active { confirm([plan(active)]) }
            return true
        default: return false
        }
    }
    func content(_ p: PastePlan) throws -> (LibraryItem, PasteContent) {
        try p.resolve(in: store)
    }
    func reportPasteFailure(_ error: Error, for request: PastePlan) {
        failure = error.localizedDescription
        if case InputFailure.originalFormat = error, mode == .quick, request.hasOriginalFormat, !request.plain,
           let active, active.imageID == nil, active.filePaths.isEmpty, plan(active) == request {
            plainRetry = PlainRetry(request: request)
        }
    }
    func takePlainRetry(_ retry: PlainRetry) -> PastePlan? {
        guard mode == .quick, !sending, sequence == nil, remove.isEmpty, plans == nil,
              plainRetry?.id == retry.id, let active, plan(active) == retry.request else { return nil }
        failure = nil
        var entry = retry.request
        entry.plain = true
        return entry
    }
    func pastePlain(_ retry: PlainRetry) {
        guard let target, let entry = takePlainRetry(retry) else { return }
        deliver([entry], to: target)
    }
    func confirm(_ list: [PastePlan]) {
        guard let target, let first = list.first, sequence == nil, !sending, remove.isEmpty else { return }
        guard mode == .quick || mode == .history || mode == .cycle else { return }
        if let plans {
            guard mode == .history, plans == list else { return }
        } else {
            guard list.count == 1, let row = visible.first(where: { $0.id == first.id }),
                plan(row) == first else { return }
        }
        deliver(list, to: target)
    }
    private func deliver(_ list: [PastePlan], to target: InputTarget) {
        guard let first = list.first else { return }
        sending = true
        defer { sending = false }
        let token = generation
        do {
            var batch = PasteSequence(entries: list)
            try batch.deliver(first, using: engine, to: target) {
                guard generation == token, remove.isEmpty else { throw CancellationError() }
                if !target.isLocal { popup.orderOut(nil) }
            }
            if batch.current != nil {
                sequence = batch
                // The first successful paste normally advances the caret.
                // Subsequent manual steps keep document, window and field identity.
                sequenceTarget = target.afterPaste
            }
            close()
            showSequence()
        } catch {
            guard generation == token else { return }
            if mode == .cycle || (mode == .quick && !target.isCurrent) {
                close()
                inputError(error, app: target.app)
            } else if case InputFailure.accessibility = error {
                blockedApplication = target.app
                self.target = nil
                failure = nil
                historyNeedsAccessibility = true
                popup.orderFrontRegardless()
                popup.makeKey()
            } else {
                if !target.isCurrent { self.target = nil }
                reportPasteFailure(error, for: first)
                popup.orderFrontRegardless()
                popup.makeKey()
            }
        }
    }
    private func next(_ p: PastePlan, skip: Bool = false) {
        guard !sending, remove.isEmpty, var batch = sequence, batch.current == p, let sequenceTarget else { return }
        sending = true
        defer { sending = false }
        do {
            if skip {
                try batch.skipMissing(p, in: store)
            } else {
                let token = batch.id
                try batch.deliver(p, using: engine, to: sequenceTarget) {
                    guard sequence?.id == token, remove.isEmpty else { throw CancellationError() }
                }
            }
        } catch { batch.pause(error.localizedDescription) }
        guard sequence?.id == batch.id else { return }
        sequence = batch
        showSequence()
    }
    func endSequence() {
        sequence = nil
        sequenceTarget = nil
        progress.orderOut(nil)
        progress.contentView = nil
    }
    func showSequence() {
        guard let sequence, let p = sequence.current, let t = sequenceTarget else {
            endSequence()
            return
        }
        let caption: String?
        var errorText = sequence.failure
        do { caption = try p.caption(in: store) }
        catch {
            caption = String(localized: "暂时无法读取当前项")
            errorText = String(localized: "请检查资料库后重试。")
        }
        let blocked = !t.isCurrent
        sequenceBlocked = blocked
        watchTarget()
        let token = sequence.id
        let anchor = t.anchor
        let content = PasteProgress(
            position: sequence.index + 1, count: sequence.entries.count,
            caption: caption, failure: errorText,
            blocked: blocked, needsPermission: blocked && !t.isLocal && !AppControl.allowed(t.bundle),
            availableWidth: max(1, (Placement.screen(near: anchor.origin)?.visibleFrame.width ?? 640) - 16)
        ) { [weak self] action in
            guard let self, self.sequence?.id == token, self.sequence?.current == p else { return }
            switch action {
            case .cancel: endSequence()
            case .skip: next(p, skip: true)
            case .advance: next(p)
            case .copy: copyOnly(p)
            case .access: requestAccessibility(for: t.app)
            }
        }
        progress.show(content, near: anchor, centered: true)
    }
    func copyOnly(_ p: PastePlan) {
        do {
            let (x, value) = try content(p)
            try engine.send(value, from: x, to: nil)
            notice.show(String(localized: "已复制"))
        } catch { notice.show(error.localizedDescription) }
    }
    func act(_ action: ContentAction, _ item: LibraryItem) {
        do {
            let e = event(item)
            let value: PasteContent
            if action.usesAI, item.imageID != nil {
                // Text-only OCR templates work while the original volume is offline.
                // Workspace resolves the latest library image and its OCR version on demand.
                value = PasteContent()
            } else {
                var choice = plan(item)
                if !action.needsOriginalFormat { choice.plain = true }
                value = try content(choice).1
            }
            dispatch(action, .init(value: value, item: item, app: e?.app, url: e?.url, origin: "剪贴板"))
        } catch { failure = error.localizedDescription }
    }
    func dispatch(_ action: ContentAction, _ source: ContentSource) {
        if mode == .peek {
            guard peekPages?.source?.id == source.id else { return }
            if let item = source.item {
                do {
                    guard try store.isCurrentClipboardItem(id: item.id, version: item.version) else {
                        throw InputFailure.deleted
                    }
                    if case .copy = action {
                        try engine.send(source.value, from: item, to: nil)
                        close()
                        notice.show(String(localized: "已复制"))
                        return
                    }
                } catch {
                    close()
                    notice.show(error.localizedDescription)
                    return
                }
            }
        } else if source.anchor != nil {
            guard ownsBubble(source) else { return }
            guard let target, target.isCurrent,
                mode == .special
                    || (allowsSelection(in: target.bundle)
                        && selectionMatches(source.value.text, target: target))
            else {
                close()
                return
            }
        }
        if case .history = action {
            let focus = source.item?.id
            history(focus, keep: mode == .special)
            return
        }
        if case .copy = action, mode == .selection, let target {
            do {
                try engine.copySelection(source, from: target)
                close()
            } catch { notice.show(error.localizedDescription) }
            return
        }
        close()
        onAction?(action, source)
    }
    func mark(_ item: LibraryItem, star: Bool) {
        do {
            try store.updateDetails(id: item.id) { latest in
                if star { latest.favorite.toggle() } else { latest.pinned = latest.pinned == nil ? Date() : nil }
            }
            reload()
        } catch { failure = error.localizedDescription }
    }
    func delete() {
        guard !remove.isEmpty else { return }
        do {
            try preservePins?(remove)
            if let clearing {
                guard clearing.ids == remove, clearing.filter == historyFilter else {
                    throw LibraryError.conflict(String(localized: "筛选条件已变化，请重新确认删除范围。"))
                }
                try store.clearClipboard(clearing)
            } else {
                try store.delete(ids: Array(remove))
            }
            failure = nil
            remove = []
            plans = nil
            reload()
        } catch {
            failure = error.localizedDescription
            remove = []
        }
    }
}
