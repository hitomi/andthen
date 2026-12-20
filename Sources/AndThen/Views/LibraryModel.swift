import AppKit
import Combine
import SwiftUI

enum LibrarySection: String, CaseIterable, Sendable {
    var label: String { self == .recordings ? String(localized: "录屏", table: "Library") : L10n.text(rawValue) }
    case all = "资料库"
    case favorites = "收藏"
    case images = "图片"
    case clipboard = "剪贴板"
    case notes = "笔记"
    case conversations = "AI 对话"
    case recordings = "录屏"
    case followUps = "后续操作"
    case storage = "存储管理"
    var icon: String {
        switch self {
        case .all: return "square.grid.2x2"
        case .favorites: return "star"
        case .images: return "photo.on.rectangle"
        case .clipboard: return "clipboard"
        case .notes: return "note.text"
        case .conversations: return "bubble.left.and.bubble.right"
        case .recordings: return "video"
        case .followUps: return "arrow.triangle.branch"
        case .storage: return "externaldrive"
        }
    }
    var browsesRecords: Bool { self != .storage && self != .followUps }
    var gallery: Bool { self == .all || self == .favorites || self == .images }
    var kind: ItemKind? {
        switch self {
        case .clipboard: return .clipboard
        case .notes: return .note
        case .recordings: return .recording
        case .conversations: return .conversation
        default: return nil
        }
    }
    static func category(_ item: LibraryItem) -> Self {
        switch item.kind {
        case .capture: return .images
        case .conversation: return .conversations
        case .note: return .notes
        case .clipboard: return .clipboard
        case .recording: return .recordings
        }
    }
}

struct LibraryFilter: Equatable, Sendable {
    var query = "", source = "", tag = ""
    var status: AITurn.Status?
    var online = 0
    var kind: ItemKind?
    var starred = false
    var byDate = false
    var start = Date(), end = Date()
    var restricted: Bool {
        !source.isEmpty || !tag.isEmpty || status != nil || online != 0 || kind != nil || starred || byDate
    }
    struct Fields {
        let kind: ItemKind?
        var imageAvailability: Bool { kind != .note && kind != .recording }
        var source: Bool { kind != .note && kind != .recording }
        var tags: Bool { kind != .recording }
        var includesClipboard: Bool { kind == nil || kind == .clipboard }
    }
    func fields(in section: LibrarySection) -> Fields {
        Fields(kind: section.kind ?? kind)
    }
    func applicable(to section: LibrarySection) -> Self {
        var filter = self
        let fields = fields(in: section)
        if !fields.imageAvailability { filter.online = 0 }
        if !fields.source { filter.source = "" }
        if !fields.tags { filter.tag = "" }
        return filter
    }
    func matches(date: Date, app: String?) -> Bool {
        guard source.isEmpty || app?.localizedCaseInsensitiveContains(source) == true else { return false }
        guard byDate else { return true }
        let day = Calendar.current.startOfDay(for: date)
        return Calendar.current.startOfDay(for: start) <= day && day <= Calendar.current.startOfDay(for: end)
    }
    func matchEvent(_ item: LibraryItem) -> UsageEvent? {
        item.events.first { $0.action == .copy && matches(date: $0.date, app: $0.app) }
    }
    func includes(_ item: LibraryItem, section: LibrarySection) -> Bool {
        if (starred || section == .favorites) && !item.favorite { return false }
        if section == .images && item.imageID == nil { return false }
        if let expected = section.kind ?? kind, expected != item.kind { return false }
        if !tag.isEmpty && !item.tags.contains(where: { $0.localizedCaseInsensitiveContains(tag) }) {
            return false
        }
        if let status, (try? AIConversation.decode(item))?.turns.contains(where: { $0.status == status }) != true
        {
            return false
        }
        if item.kind == .clipboard && !item.events.isEmpty { return matchEvent(item) != nil }
        return matches(date: item.created, app: item.source)
    }
    private func result(
        for row: LibraryItem, in store: LibraryStore, section: LibrarySection, availability: inout BrowseAvailability
    ) throws -> (item: LibraryItem, missing: [Int]?)? {
        var item = row
        if row.kind == .clipboard {
            if byDate || !source.isEmpty {
                var dates: Range<Date>?
                if byDate {
                    let calendar = Calendar.current
                    let lower = calendar.startOfDay(for: start)
                    guard let upper = calendar.dateInterval(of: .day, for: end)?.end, lower < upper else { return nil }
                    dates = lower..<upper
                }
                let match = try store.matchingCopy(id: item.id, dates: dates, source: source)
                guard match.event != nil || !match.hasHistory else { return nil }
                item.events = match.event.map { [$0] } ?? []
            } else {
                item.events = try store.usageMetadata(id: item.id, latestCopyOnly: true)
            }
        }
        guard includes(item, section: section) else { return nil }
        let ids = Set(item.attachments + [item.imageID, item.originalID].compactMap { $0 })
        guard online == 0 || !ids.isEmpty else { return nil }
        let missing = try availability.missingVolumes(for: ids, in: store)
        if online == 1 && missing != nil || online == 2 && missing == nil { return nil }
        return (item, missing)
    }

    // The ID order is independent of the loaded window. Crossing a page
    // boundary need not retain every intervening note and attachment in RAM.
    private func adjacentImage(
        to start: Int, step: Int, in ids: [UUID], store: LibraryStore,
        section: LibrarySection, availability: inout BrowseAvailability
    ) throws -> UUID {
        var cursor = start
        var remaining = ids.count - 1
        while remaining > 0 {
            try Task.checkCancellation()
            let length = min(100, remaining)
            let keys = (1...length).map { ids[(cursor + step * $0 + ids.count) % ids.count] }
            for row in try store.items(ids: keys[...], requiringImage: true) where row.imageID != nil {
                if try result(for: row, in: store, section: section, availability: &availability) != nil {
                    return row.id
                }
            }
            remaining -= length
            cursor = (cursor + step * length + ids.count) % ids.count
        }
        return ids[start]
    }

    func read(
        _ store: LibraryStore, section: LibrarySection, count: Int, through target: UUID?,
        continuing previous: LibraryPage? = nil, direction: LibraryRead = .refresh,
        preserving anchors: Set<UUID> = []
    ) throws -> LibraryPage {
        try Task.checkCancellation()
        guard count > 0 else { return LibraryPage() }
        let revision = store.recordRevision
        var page: LibraryPage
        if let previous, previous.filter == self, previous.section == section, previous.revision == revision {
            page = previous
        } else {
            page = LibraryPage()
            page.filter = self
            page.section = section
            page.revision = revision
            page.candidates = try store.matchingIDs(
                kind: section.kind ?? kind, query: query, creationOrder: section != .conversations,
                requiringImage: section == .images || online != 0)
        }
        let ids = page.candidates
        var availability = BrowseAvailability()
        page.previewDestination = nil
        var focus = target
        if case let .preview(step) = direction, let target, let index = ids.firstIndex(of: target) {
            focus = try adjacentImage(to: index, step: step, in: ids, store: store,
                                      section: section, availability: &availability)
            page.previewDestination = focus
            if page.items.contains(where: { $0.id == focus }) { return page }
            page.items.removeAll()
            page.missing.removeAll()
            page.start = 0
            page.end = 0
        }
        let fresh = page.items.isEmpty
        if fresh {
            // A new copy can push the end of a selected range just beyond
            // the first page. Centering on focus alone would drop its start.
            var keep = page.previewDestination == nil ? anchors : []
            if let focus { keep.insert(focus) }
            var first = ids.count, last = -1
            if !keep.isEmpty {
                for index in ids.indices {
                    if index.isMultiple(of: 1024) { try Task.checkCancellation() }
                    if keep.remove(ids[index]) != nil {
                        first = min(first, index)
                        last = index
                        if keep.isEmpty { break }
                    }
                }
            }
            if last >= count,
                let row = try store.item(id: ids[last], withEvents: false),
                try result(for: row, in: store, section: section, availability: &availability) != nil {
                let centered = min(last - count / 2, ids.count - count)
                page.start = min(first, max(last - count + 1, centered))
                page.end = page.start
            }
        }
        try fill(&page, backwards: direction == .newer && !fresh, count: count,
                 store: store, section: section, availability: &availability)
        // The index only narrows the candidates. A hundred records might
        // contain just one favorite, so complete the page on the other side.
        if fresh && page.start > 0 &&
            (page.items.count < count || restricted || section == .favorites || section == .images) {
            try fill(&page, backwards: true, count: count, store: store, section: section,
                     availability: &availability)
        }
        page.groupByDay(conversations: section == .conversations)
        return page
    }

    private func fill(_ page: inout LibraryPage, backwards: Bool, count: Int, store: LibraryStore,
                      section: LibrarySection, availability: inout BrowseAvailability) throws {
        let ids = page.candidates
        var cursor = backwards ? page.start : page.end
        var added = [LibraryItem]()
        scan: while backwards ? cursor > 0 : cursor < ids.count {
            try Task.checkCancellation()
            let needed = count - page.items.count - added.count
            let postFilter = restricted || section == .images || section == .favorites
            let batchSize = postFilter ? 100 : min(100, max(1, needed))
            let keys = backwards ? ids[..<cursor].suffix(batchSize) : ids[cursor...].prefix(batchSize)
            let rows = try store.items(ids: keys)
            for row in backwards ? Array(rows.reversed()) : rows {
                try Task.checkCancellation()
                guard let hit = try result(for: row, in: store, section: section, availability: &availability)
                else { continue }
                if page.items.count + added.count >= count, let next = keys.firstIndex(of: row.id) {
                    cursor = backwards ? next + 1 : next
                    break scan
                }
                if let missing = hit.missing { page.missing[row.id] = missing }
                added.append(hit.item)
            }
            cursor = backwards ? keys.startIndex : keys.endIndex
        }
        if backwards {
            page.start = cursor
            page.items.insert(contentsOf: added.reversed(), at: 0)
        } else {
            page.end = cursor
            page.items.append(contentsOf: added)
        }
    }
}

enum LibraryRead: Equatable, Sendable {
    case refresh, newer, older, preview(Int)
}

struct LibraryPage: Sendable {
    struct Day: Identifiable, Sendable {
        let id: Date
        let indices: [Int]
    }
    private(set) var days: [Day] = []

    // Resolve dates in the search worker once, not on every scroll/selection.
    // Indices keep in-place note edits visible without duplicating records.
    mutating func groupByDay(conversations: Bool, calendar: Calendar = .current) {
        let groups = Dictionary(grouping: items.indices) { index in
            calendar.startOfDay(for: conversations ? items[index].lastUsed : items[index].created)
        }
        days = groups.map { Day(id: $0.key, indices: $0.value) }.sorted { $0.id > $1.id }
    }

    var items: [LibraryItem] = []
    var missing: [UUID: [Int]] = [:]
    fileprivate var candidates: [UUID] = []
    fileprivate var start = 0, end = 0
    fileprivate var previewDestination: UUID?
    fileprivate var revision: UInt64 = 0
    fileprivate var filter: LibraryFilter?
    fileprivate var section: LibrarySection?
    var more: Bool { end < candidates.count }
    var hasNewer: Bool { start > 0 }
}
struct SectionState {
    var selectedCopies: [UUID: UsageEvent] = [:]
    var filter = LibraryFilter()
    var compact = false
    var chosen: Set<UUID> = []
    var anchor: UUID?
    var focus: UUID?
    var top: UUID?
    var count = 100
}
struct FrozenBatch: Identifiable {
    let id = UUID()
    let items: [LibraryItem]
    let mode: BatchMode
}

@MainActor final class LibraryModel: ObservableObject {
    let storageActivity = StorageActivity()
    let inspectorDrafts = InspectorDrafts()
    let qrHint = LibraryQRHint()
    unowned let workspace: Workspace
    var store: LibraryStore { workspace.store }
    @Published private(set) var section = LibrarySection.all
    @Published var state = SectionState()
    @Published private(set) var page = LibraryPage()
    @Published private(set) var volumeGeneration: UInt64 = 0
    @Published var quickVideo: LibraryQuickVideo? {
        willSet { quickVideo?.stop() }
    }
    let pinDisplayedRecording = PassthroughSubject<LibraryItem, Never>()
    @Published var preview: UUID?
    @Published var batch: FrozenBatch?
    @Published var removal: LibraryRemoval?
    @Published var showInfo = false
    @Published var hideList = false
    @Published var error: String?
    @Published var loading = false
    @Published var scrollTo: UUID?
    @Published var draftNotes: [UUID: String] = [:]
    @Published private(set) var noteErrors: [UUID: String] = [:]
    private var draftBases: [UUID: NoteDraft] = [:]
    private var memory: [LibrarySection: SectionState] = [:]
    private var search: Task<LibraryPage, Error>?
    private var request = UUID()
    private var destination: UUID?
    private var saves: [UUID: Task<Void, Never>] = [:]
    var selected: [LibraryItem] { page.items.filter { state.chosen.contains($0.id) } }
    var active: LibraryItem? { page.items.first { $0.id == state.focus } }
    var noMatchingConversations: Bool {
        section == .conversations && !loading && page.filter == state.filter
            && (state.filter.restricted || !state.filter.query.isEmpty)
            && page.items.isEmpty && drafts.isEmpty
    }
    var draft: UUID? { section == .conversations ? workspace.ai.drafts.first { $0.id == state.focus }?.id : nil }
    var drafts: [AIDraftSummary] {
        guard section == .conversations, !state.filter.restricted else { return [] }
        let query = LibrarySearchText.query(state.filter.query)
        guard !query.isEmpty else { return workspace.ai.drafts }
        let needle = LibrarySearchText.normalized(query)
        return workspace.ai.drafts.filter { draft in
            [draft.title, draft.text].contains {
                LibrarySearchText.normalized($0).range(of: needle, options: .literal) != nil
            }
        }
    }
    init(workspace: Workspace) { self.workspace = workspace }
    func navigate(_ section: LibrarySection, id: UUID? = nil) {
        flush()
        if quickVideo != nil { quickVideo = nil }
        memory[self.section] = state
        self.section = section
        state = memory[section] ?? SectionState()
        page = LibraryPage()
        scrollTo = nil
        preview = nil
        showInfo = false
        error = nil
        if let id {
            state.filter = LibraryFilter()
            state.top = nil
            state.count = 100
            state.selectedCopies[id] = nil
            select(id)
        }
        destination = id ?? state.top ?? state.focus
        reload()
    }
    // A selection is one change. Observers must never see an action bar for a
    // record that has just been removed from the selection.
    private func applySelection(_ ids: Set<UUID>, focus: UUID?, anchor: UUID?) {
        guard state.chosen != ids || state.focus != focus || state.anchor != anchor else { return }
        if let quickVideo, ids != [quickVideo.item.id] { self.quickVideo = nil }
        var updated = state
        updated.chosen = ids
        updated.focus = focus
        updated.anchor = anchor
        state = updated
    }

    func select(_ id: UUID?) {
        applySelection(id.map { [$0] } ?? [], focus: id, anchor: id)
    }

    func selectBox(_ ids: Set<UUID>) {
        guard ids != state.chosen else { return }
        let current = ids.isEmpty ? nil : page.items.first(where: { ids.contains($0.id) })?.id
        applySelection(ids, focus: current, anchor: current)
    }

    func pick(_ id: UUID, modifiers: NSEvent.ModifierFlags = []) {
        guard draft == nil, !drafts.contains(where: { $0.id == id }) else {
            select(id)
            return
        }
        if modifiers.contains(.shift), let a = page.items.firstIndex(where: { $0.id == state.anchor }),
            let b = page.items.firstIndex(where: { $0.id == id })
        {
            let range = Set(page.items[min(a, b)...max(a, b)].map(\.id))
            applySelection(modifiers.contains(.command) ? state.chosen.union(range) : range,
                           focus: id, anchor: state.anchor)
        } else if modifiers.contains(.command) {
            var chosen = state.chosen
            let current: UUID?
            if chosen.remove(id) != nil {
                current = state.focus.flatMap { chosen.contains($0) ? $0 : nil }
                    ?? page.items.first(where: { chosen.contains($0.id) })?.id
            } else {
                chosen.insert(id)
                current = id
            }
            applySelection(chosen, focus: current, anchor: current)
        } else {
            select(id)
        }
    }
    func volumesChanged() {
        volumeGeneration &+= 1
        reload()
    }
    func filterChanged() {
        state.count = 100
        state.top = nil
        destination = nil
        let filter = state.filter
        state.selectedCopies = state.selectedCopies.filter { filter.matches(date: $0.value.date, app: $0.value.app) }
        reload(delay: 130)
    }
    func more() {
        guard !loading, page.more, preview == nil else { return }
        state.count += 100
        reload(direction: .older)
    }
    func newer() {
        guard !loading, page.hasNewer else { return }
        state.count += 100
        reload(direction: .newer)
    }
    func cancelReload() {
        search?.cancel()
        search = nil
        request = UUID()
    }
    func reload(delay: Int = 0, direction: LibraryRead = .refresh) {
        cancelReload()
        let token = request
        guard section.browsesRecords else {
            loading = false
            return
        }
        // A gallery type change can hide a previously active constraint.
        let section = self.section
        let filter = state.filter.applicable(to: section)
        if filter != state.filter { state.filter = filter }
        let limit = state.count
        let previous = direction == .refresh ? nil : page
        // A gallery may be scrolled far into the archive without a selected
        // item. Keep the top visible record in the window on background writes.
        let through = state.focus ?? destination ?? state.top
        let target = workspace.ai.drafts.contains(where: { $0.id == through }) ? nil : through
        var anchors = Set<UUID>()
        if delay == 0, page.filter == nil || page.filter == filter {
            anchors = state.chosen
            if let top = state.top { anchors.insert(top) }
        }
        loading = true
        let worker = Task.detached(priority: .userInitiated) { [store, anchors] in
            if delay > 0 { try await Task.sleep(for: .milliseconds(delay)) }
            return try filter.read(store, section: section, count: limit, through: target,
                                   continuing: previous, direction: direction, preserving: anchors)
        }
        search = worker
        Task { [weak self] in
            let result = await worker.result
            guard let self, token == self.request else { return }
            self.loading = false
            switch result {
            case .success(let page):
                if case .preview = direction {
                    guard self.preview == target, self.state.focus == target else { return }
                    if let id = page.previewDestination, page.items.contains(where: { $0.id == id }) {
                        self.showPreview(id)
                    }
                }
                let oldFirst = self.page.items.first?.id
                self.page = page
                if let video = self.quickVideo, !LibraryMedia.matches(video.item, self.active) {
                    self.quickVideo = nil
                }
                let count = max(100, page.items.count)
                if self.state.count != count { self.state.count = count }
                let ids = Set(page.items.map(\.id) + self.drafts.map(\.id))
                let retained = self.state.chosen.intersection(ids)
                if self.state.focus.map(ids.contains) != true && (!section.gallery || self.state.focus != nil) {
                    let focus = page.items.first(where: { retained.contains($0.id) })?.id
                        ?? page.items.first?.id ?? self.drafts.first?.id
                    if retained.isEmpty {
                        self.select(focus)
                    } else {
                        self.applySelection(retained, focus: focus, anchor: focus)
                    }
                } else {
                    let anchor = self.state.anchor.flatMap { retained.contains($0) ? $0 : nil } ?? self.state.focus
                    self.applySelection(retained, focus: self.state.focus, anchor: anchor)
                }
                if let id = self.preview, !ids.contains(id) { self.preview = nil }
                if let dest = self.destination {
                    self.scrollTo = ids.contains(dest) ? dest : (ids.contains(target ?? dest) ? target : nil)
                    self.destination = nil
                } else if delay > 0 {
                    self.scrollTo = self.state.focus
                }
                if direction == .newer, let oldFirst, ids.contains(oldFirst) { self.scrollTo = oldFirst }
                if self.active == nil || self.state.chosen.count != 1 { self.showInfo = false }
            case .failure(let e): self.error = e.localizedDescription
            }
        }
    }
    func open(_ item: LibraryItem) {
        select(item.id)
        if item.imageID != nil {
            preview = item.id
        } else if section.gallery {
            // Opening the category clears gallery filters. Preserve their matched
            // copy (or the user's explicit choice), not the category's old one.
            // The search field can already show a newer query while these rows remain visible.
            let filter = page.filter ?? state.filter
            let specific = state.selectedCopies[item.id] != nil || filter.byDate || !filter.source.isEmpty
            let copy = item.kind == .clipboard && specific ? event(item) : nil
            navigate(.category(item), id: item.id)
            if let copy { selectCopy(copy, for: item.id) }
        }
    }

    func selectCopy(_ event: UsageEvent?, for id: UUID) {
        guard var event else {
            state.selectedCopies[id] = nil
            return
        }
        guard event.action == .copy else { return }
        event.payload = nil
        state.selectedCopies[id] = event
    }
    func stepPreview(_ offset: Int) {
        guard let preview, state.focus == preview, offset == 1 || offset == -1 else { return }
        let images = page.items.filter { $0.imageID != nil }
        guard let index = images.firstIndex(where: { $0.id == preview }) else { return }
        let next = index + offset
        if !images.indices.contains(next) && (page.more || page.hasNewer) {
            reload(direction: .preview(offset))
        } else {
            showPreview(images[(next + images.count) % images.count].id)
        }
    }
    private func showPreview(_ id: UUID) {
        select(id)
        preview = id
        scrollTo = id
    }
    func mutate(_ id: UUID, _ body: (inout LibraryItem) -> Void) {
        do {
            try store.updateDetails(id: id, body)
        } catch { self.error = error.localizedDescription }
    }
    func newNote() {
        do {
            let note = try store.save(LibraryItem(kind: .note))
            navigate(.notes, id: note.id)
        } catch { self.error = error.localizedDescription }
    }
    func edit(_ id: UUID, text: String, base: String? = nil) {
        let original: String
        if let existing = draftBases[id] {
            original = existing.original
        } else {
            // A delayed field callback must not create an orphan draft after deletion.
            do {
                guard let current = try page.items.first(where: { $0.id == id })
                    ?? store.item(id: id, withEvents: false), current.kind == .note else { return }
                original = base ?? current.text
            } catch { self.error = error.localizedDescription; return }
        }
        workspace.pins.updateNote(id, text: text)
        let draft = draftBases[id] ?? NoteDraft(id: id, original: original)
        if !draft.submitted && text.utf8.elementsEqual(original.utf8) {
            clearNoteDraft(id)
            return
        }
        draftBases[id] = draft
        draftNotes[id] = text
        saves[id]?.cancel()
        saves[id] = Task { [weak self, store] in
            do {
                try await Task.sleep(for: .milliseconds(550))
                try Task.checkCancellation()
                draft.submitted = true
                let latest = try await store.autosave(draft, text: text)
                guard !Task.isCancelled else { return }
                self?.didSave(latest)
            } catch {
                guard !Task.isCancelled else { return }
                self?.failedSave(id, error: error)
            }
        }
    }

    private func didSave(_ latest: LibraryItem) {
        if let index = page.items.firstIndex(where: { $0.id == latest.id }) { page.items[index] = latest }
        clearNoteDraft(latest.id)
    }

    private func failedSave(_ id: UUID, error: Error) {
        noteErrors[id] = error.localizedDescription
        if state.focus != id { self.error = error.localizedDescription }
    }

    private func clearNoteDraft(_ id: UUID) {
        saves.removeValue(forKey: id)?.cancel()
        draftBases[id] = nil
        noteErrors[id] = nil
        draftNotes[id] = nil
    }

    // A filtered or deleted source has no note editor to offer recovery.
    var detachedNoteDraft: (id: UUID, text: String)? {
        guard section == .notes, !loading, !noteErrors.isEmpty else { return nil }
        let visibleID = active?.kind == .note ? active?.id : nil
        for id in noteErrors.keys where id != visibleID {
            if let text = draftNotes[id] { return (id, text) }
        }
        return nil
    }

    func saveNoteCopy(_ id: UUID) {
        guard let text = draftNotes[id] else { return }
        do {
            saves.removeValue(forKey: id)?.cancel()
            let (copy, original) = try store.saveNoteCopy(of: id, text: text)
            clearNoteDraft(id)
            // Linked pins displayed the draft while it belonged to the source.
            // Saving a separate note must not leave them editing the wrong text.
            if let original, original.kind == .note {
                workspace.pins.updateNote(id, text: original.text)
            } else {
                workspace.pins.detachNotes([id])
            }
            navigate(.notes, id: copy.id)
        } catch { self.error = error.localizedDescription }
    }

    func flush(_ only: UUID? = nil) {
        for (id, text) in draftNotes where only == nil || id == only {
            saves[id]?.cancel()
            saves[id] = nil
            do {
                guard let draft = draftBases[id] else { throw InputFailure.deleted }
                didSave(try store.saveNote(draft, text: text))
            } catch { failedSave(id, error: error) }
        }
    }
    func requestDelete(_ rows: [LibraryItem]) {
        requestDelete(ids: rows.map(\.id))
    }
    func requestClear(_ kind: ItemKind) {
        do {
            if kind == .clipboard {
                let snapshot = try store.clipboardClear(.all, filter: .init())
                requestDelete(ids: snapshot.orderedIDs, clipboard: snapshot)
            } else {
                requestDelete(ids: try store.ids(of: kind))
            }
        } catch { self.error = error.localizedDescription }
    }
    private func requestDelete(ids: [UUID], clipboard: ClipboardClear? = nil) {
        guard !ids.isEmpty else {
            error = String(localized: "此分类没有可删除的记录。")
            return
        }
        let set = Set(ids)
        do {
            let detail = try store.deletionSummary(ids: set)
            var notes = [String(localized: "保留 \(workspace.pins.count(for:set)) 个关联贴窗。图片原件须在存储管理中另行确认清理，原文件与视频不受影响。")]
            if !detail.isEmpty { notes.append(detail) }
            if workspace.input.sequence?.contains(set) == true { notes.append(String(localized: "粘贴队列中包含这些记录，届时将暂停。")) }
            removal = LibraryRemoval(records: ids, description: notes.joined(separator: "\n"), clipboard: clipboard)
        } catch { self.error = error.localizedDescription }
    }
    func delete(_ records: [UUID], requestID: UUID? = nil) {
        if let requestID, removal?.id != requestID { return }
        if let removal, removal.records != records { return }
        let clipboard = removal?.clipboard
        let ids = Set(records)
        removal = nil
        guard !ids.contains(where: workspace.ai.isRunning) else {
            error = String(localized: "请先停止正在生成的回答。")
            return
        }
        do {
            try workspace.pins.flushSafely(forSources: ids)
            if let clipboard {
                try store.clearClipboard(clipboard)
            } else {
                try store.delete(ids: records)
            }
            state.selectedCopies = state.selectedCopies.filter { !ids.contains($0.key) }
            for key in Array(memory.keys) {
                guard let copies = memory[key]?.selectedCopies, !copies.isEmpty else { continue }
                memory[key]?.selectedCopies = copies.filter { !ids.contains($0.key) }
            }
            for id in ids {
                inspectorDrafts.discard(id)
                clearNoteDraft(id)
            }
            workspace.ai.didDelete(ids: ids)
            reload()
        } catch { self.error = error.localizedDescription }
    }
    func restored(_ newStore: LibraryStore) {
        let a = NSAlert()
        a.messageText = String(localized: "已恢复到独立资料库")
        a.informativeText = String(localized: "\(newStore.root.path)\n当前资料库保留在 \(store.root.path)。是否重启并切换到恢复的资料库？")
        a.addButton(withTitle: String(localized: "重启并切换"))
        a.addButton(withTitle: String(localized: "继续使用当前资料库"))
        if a.runModal() == .alertFirstButtonReturn { workspace.restart(root: newStore.root) }
    }
}
