import Combine
import Foundation

extension AITemplate {
    var displayName: String {
        if isFree || Self.defaults.contains(self) { return L10n.text(name) }
        return name
    }
}

extension UserScript {
    var displayName: String { Self.defaults.contains(self) ? L10n.text(name) : name }
}

/// Keep the definition shown to the user, not just its (editable) display name.
enum FollowUpAction: Identifiable, Equatable {
    case ai(AITemplate)
    case script(UserScript)

    var id: String {
        switch self {
        case .ai(let item): GlobalAction.template(item.id)
        case .script(let item): GlobalAction.script(item.id)
        }
    }
    var name: String {
        switch self {
        case .ai(let item): item.name
        case .script(let item): item.name
        }
    }
    var displayName: String {
        switch self {
        case .ai(let item): item.displayName
        case .script(let item): item.displayName
        }
    }
    func parameters(language: String?) -> [ActionParameter] {
        switch self {
        case .ai(let item): item.inputs(language: language)
        case .script(let item): item.parameters ?? []
        }
    }

    func singleChoice(language: String?) -> ActionParameter? {
        let fields = parameters(language: language)
        guard fields.count == 1, fields.first?.kind == .choice else { return nil }
        return fields.first
    }

    var typeName: String {
        switch self {
        case .ai: "AI"
        case .script: String(localized: "本地脚本")
        }
    }
    var symbol: String {
        switch self {
        case .ai: "sparkles"
        case .script: "terminal"
        }
    }
    var enabled: Bool {
        if case .script(let item) = self { return item.enabled }
        return true
    }
    fileprivate var isDefault: Bool {
        switch self {
        case .ai(let item): item.pinned
        case .script(let item): UserScript.defaultToolbarIDs.contains(item.id)
        }
    }
    func accepts(_ value: PasteContent) -> Bool {
        switch self {
        case .ai(let template):
            return template.allows(text: value.isText, imageCount: value.image == nil ? 0 : 1,
                                   ocr: nil, requireImageField: true)
        case .script(let script):
            return script.enabled && value.isText
        }
    }
}

struct FollowUpList {
    var toolbar: [FollowUpAction] = []
    var other: [FollowUpAction] = []
    var all: [FollowUpAction] { toolbar + other }

    func recommended(_ suggestion: ContentSuggestion?) -> [FollowUpAction] {
        guard case .script(let id) = suggestion else { return [] }
        let ids = id == UserScript.formatJSON.id ? [id, UserScript.compactJSON.id] : [id]
        // Never promote arbitrary code with a built-in name, even after a replacement.
        return ids.compactMap { id in
            guard let original = UserScript.defaults.first(where: { $0.id == id }),
                  all.contains(.script(original)) else { return nil }
            return .script(original)
        }
    }

    func applicable(to value: PasteContent, suggestion: ContentSuggestion? = nil) -> Self {
        guard value.files.isEmpty else { return Self() }
        let first = value.isText ? recommended(suggestion) : []
        let seen = Set(first.map(\.id))
        func eligible(_ item: FollowUpAction) -> Bool { !seen.contains(item.id) && item.accepts(value) }
        return Self(toolbar: first + toolbar.filter(eligible), other: other.filter(eligible))
    }
}

@MainActor final class FollowUpCatalog: ObservableObject {
    @Published private(set) var list = FollowUpList()
    @Published private(set) var issue: String?
    private let store: LibraryStore
    private var order: [String]?
    private var subscription: AnyCancellable?
    private var definitions = [FollowUpAction]()
    private var readable = true

    init(store: LibraryStore, ai: AIController, scripts: ScriptController) {
        self.store = store
        do {
            if let data = try store.value(namespace: "followUps", key: "toolbar") {
                order = try JSONDecoder().decode([String].self, from: data)
            }
        } catch {
            readable = false
            issue = String(localized: "无法读取后续操作顺序，已临时显示默认布局。")
        }
        subscription = ai.$templates.combineLatest(scripts.$scripts).sink { [weak self] templates, scripts in
            guard let self else { return }
            definitions = templates.map(FollowUpAction.ai) + scripts.map(FollowUpAction.script)
            refresh()
        }
        // Import existing pins once. After this, renaming a script or reordering
        // the AI chooser must not change the user's shared toolbar.
        if order == nil, readable, ai.issue == nil, scripts.error == nil {
            save(list.toolbar.map(\.id))
        }
    }

    private func refresh() {
        let preferred = order ?? definitions.filter(\.isDefault).map(\.id)
        var available = Dictionary(definitions.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        let toolbar = preferred.compactMap { available.removeValue(forKey: $0) }
        let other = definitions.compactMap { available.removeValue(forKey: $0.id) }
        list = FollowUpList(toolbar: toolbar, other: other)
    }

    func setPinned(_ item: FollowUpAction, _ pinned: Bool) {
        guard list.all.contains(item), list.toolbar.contains(item) != pinned else { return }
        var ids = list.toolbar.map(\.id)
        if pinned { ids.append(item.id) } else { ids.removeAll { $0 == item.id } }
        save(ids)
    }

    func move(_ item: FollowUpAction, by step: Int) {
        guard let index = list.toolbar.firstIndex(of: item), list.toolbar.indices.contains(index + step) else { return }
        var ids = list.toolbar.map(\.id)
        ids.swapAt(index, index + step)
        save(ids)
    }

    private func save(_ ids: [String]) {
        guard readable else { return }
        do {
            try store.setValue(JSONEncoder().encode(ids), namespace: "followUps", key: "toolbar")
            order = ids
            issue = nil
            refresh()
        } catch { issue = String(localized: "未能保存后续操作顺序。请检查资料库后重试。") }
    }
}
