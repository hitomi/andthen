import Combine
import Foundation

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
    func singleChoice(language: String?) -> ActionParameter? {
        let fields: [ActionParameter]
        switch self {
        case .ai(let item): fields = item.inputs(language: language)
        case .script(let item): fields = item.parameters ?? []
        }
        guard fields.count == 1, fields.first?.kind == .choice else { return nil }
        return fields.first
    }

    var typeName: String {
        switch self {
        case .ai: "AI"
        case .script: "本地脚本"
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
        case .script(let item): UserScript.defaultToolbarNames.contains(item.name)
        }
    }
    func accepts(_ input: AIInput) -> Bool {
        switch self {
        case .ai(let template):
            return (input.images.isEmpty || template.fields.contains(.image)) && template.allows(input)
        case .script(let script):
            return script.enabled && input.images.isEmpty && input.text != nil
        }
    }
}

struct FollowUpList {
    var toolbar: [FollowUpAction] = []
    var other: [FollowUpAction] = []
    var all: [FollowUpAction] { toolbar + other }

    func recommended(_ suggestion: ContentSuggestion?) -> [FollowUpAction] {
        guard case .script(let name) = suggestion else { return [] }
        let names = name == "整理 JSON" ? [name, "压缩 JSON"] : [name]
        return names.compactMap { name in
            all.first {
                if case .script(let item) = $0 { return item.enabled && item.name == name }
                return false
            }
        }
    }

    func applicable(to value: PasteContent, suggestion: ContentSuggestion? = nil) -> Self {
        guard value.files.isEmpty else { return Self() }
        let input = AIInput(text: value.isText ? value.text : nil,
                            images: value.image.map { [AIImage(data: $0)] } ?? [])
        let first = value.isText ? recommended(suggestion) : []
        let seen = Set(first.map(\.id))
        func eligible(_ item: FollowUpAction) -> Bool { !seen.contains(item.id) && item.accepts(input) }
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
            issue = "无法读取后续操作顺序，已临时显示默认布局。"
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
        } catch { issue = "未能保存后续操作顺序。请检查资料库后重试。" }
    }
}
