import Combine
import Foundation

/// The library window can close or change sections without ending the edit.
@MainActor final class FollowUpEditor: ObservableObject {
    enum Draft {
        case ai(AITemplateDraft)
        case script(ScriptEditor)
    }

    let catalog: FollowUpCatalog
    let ai: AIController
    let scripts: ScriptController
    @Published private(set) var draft: Draft?
    private var changes: AnyCancellable?
    private var deciding = false

    init(catalog: FollowUpCatalog, ai: AIController, scripts: ScriptController) {
        self.catalog = catalog
        self.ai = ai
        self.scripts = scripts
        load(catalog.list.all.first)
    }

    var current: FollowUpAction? {
        switch draft {
        case .ai(let model): .ai(model.current)
        case .script(let model): .script(model.script)
        case nil: nil
        }
    }
    var saved: FollowUpAction? {
        let id = current?.id
        return catalog.list.all.first { $0.id == id }
    }
    var composing: Bool {
        switch draft {
        case .ai(let model): model.composing
        case .script(let model): model.composing
        case nil: false
        }
    }
    var dirty: Bool {
        switch draft {
        case .ai(let model): model.isDirty(in: ai.templates)
        case .script(let model): model.isDirty
        case nil: false
        }
    }

    func close() {
        changes = nil
        if case .script(let model) = draft { model.close() }
        draft = nil
    }

    private func load(_ item: FollowUpAction?) {
        close()
        switch item {
        case .ai(let value):
            let model = AITemplateDraft(value)
            draft = .ai(model)
            observe(model.objectWillChange)
        case .script(let value):
            let model = scripts.editor(for: value)
            draft = .script(model)
            observe(model.objectWillChange)
        case nil: break
        }
    }

    private func observe(_ publisher: ObservableObjectPublisher) {
        changes = publisher.sink { [weak self] _ in self?.objectWillChange.send() }
    }

    // A separate result window may have edited the same script. Keep local
    // changes for conflict handling, but refresh an untouched editor in place.
    func reconcile() {
        if draft == nil { load(catalog.list.all.first); return }
        guard !composing, case .script(let model) = draft, !model.isDirty else { return }
        if case .script(let value) = saved, value != model.script {
            model.select(value)
        } else if model.wasSaved && saved == nil {
            load(catalog.list.all.first)
        }
    }

    @discardableResult
    func select(_ item: FollowUpAction, decide: (() -> EditorCloseChoice)? = nil) -> Bool {
        guard !deciding, !composing else { return false }
        if item.id == current?.id { return true }
        guard confirm(decide: decide), let live = catalog.list.all.first(where: { $0.id == item.id }) else { return false }
        load(live)
        return true
    }

    func create(_ item: FollowUpAction, decide: (() -> EditorCloseChoice)? = nil) {
        guard confirm(decide: decide), !catalog.list.all.contains(where: { $0.id == item.id }) else { return }
        load(item)
    }

    func cancelDraft() {
        guard saved == nil, !composing, !deciding else { return }
        if !dirty || confirm() { load(catalog.list.all.first) }
    }

    func confirm(decide: (() -> EditorCloseChoice)? = nil) -> Bool {
        guard !deciding, !composing else { return false }
        guard dirty, let original = current else { return true }
        deciding = true
        defer { deciding = false }
        let name = original.name.aiTrimmed
        let choice = decide?() ?? .ask(name.isEmpty ? String(localized: "保存新后续操作？") : String(localized: "保存对「\(name.prefix(48))」的修改？"))
        // NSAlert services events while open. A decision only covers the
        // exact draft the user saw, including Unicode representation.
        guard !composing, let current, current == original else { return false }
        if case .ai(let old) = original, case .ai(let live) = current,
           !old.body.utf8.elementsEqual(live.body.utf8) { return false }
        switch choice {
        case .discard: return true
        case .cancel: return false
        case .save:
            switch draft {
            case .ai(let model): return model.save(in: ai)
            case .script(let model): return model.save()
            case nil: return false
            }
        }
    }

    func duplicate() {
        guard let saved, !dirty, !deciding, !composing else { return }
        let names = Set(catalog.list.all.map(\.name))
        let base = String(localized: "\(saved.name) 副本")
        var name = base
        var suffix = 1
        while names.contains(name) {
            suffix += 1
            name = base + " \(suffix)"
        }
        switch saved {
        case .ai(var copy):
            copy.id = UUID()
            copy.pinned = false
            copy.name = name
            load(.ai(copy))
        case .script(let value):
            load(.script(UserScript()))
            if case .script(let model) = draft {
                model.script = UserScript(id: model.script.id, name: name, code: value.code, enabled: value.enabled,
                                          parameters: value.parameters)
            }
        }
    }

    func canMoveTemplate(_ item: AITemplate, by step: Int) -> Bool {
        guard !dirty, !composing, let index = ai.templates.firstIndex(of: item),
              ai.templates.indices.contains(index + step) else { return false }
        return ai.templates[index + step].pinned == item.pinned
    }

    func moveTemplate(_ item: AITemplate, by step: Int) {
        guard canMoveTemplate(item, by: step), let index = ai.templates.firstIndex(of: item) else { return }
        var revised = ai.templates
        revised.swapAt(index, index + step)
        do {
            var settings = ai.settings
            settings.templates = revised
            try ai.saveSettings(settings)
        } catch {
            if case .ai(let model) = draft { model.message = error.localizedDescription }
        }
    }

    func remove(_ item: FollowUpAction) {
        guard !deciding, !composing, item == saved, let index = catalog.list.all.firstIndex(of: item) else { return }
        switch draft {
        case .ai(let model):
            let revised = ai.templates.filter { $0.id != model.current.id }
            guard model.commit(revised, in: ai) else { return }
        case .script(let model):
            guard model.remove() else { return }
        case nil: return
        }
        let items = catalog.list.all
        load(items.isEmpty ? nil : items[min(index, items.count - 1)])
    }
}
