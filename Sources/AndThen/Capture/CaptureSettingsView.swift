import AppKit
import SwiftUI

enum CaptureBinding: Hashable {
    case tool(CaptureTool), picker, previous

    var storageKey: String {
        switch self {
        case .tool(let tool): tool.rawValue
        case .picker: "取色"
        case .previous: "上次选区"
        }
    }

    init?(storageKey: String) {
        switch storageKey {
        case "取色": self = .picker
        case "上次选区": self = .previous
        default:
            guard let tool = CaptureTool(rawValue: storageKey) else { return nil }
            self = .tool(tool)
        }
    }

    var label: String { L10n.text(storageKey) }
}

@MainActor final class CapturePreferences: ObservableObject {
    static let shared = CapturePreferences()
    static let defaultTools: [CaptureTool] = [.select, .rectangle, .oval, .arrow, .pen, .text]
    static let toolbarCapacity = 6

    func toolbarTools(compact: Bool, useCaptureLayout: Bool = true) -> [CaptureTool] {
        Array((useCaptureLayout ? tools : Self.defaultTools).prefix(compact ? 1 : Self.toolbarCapacity))
    }

    func setIncluded(_ tool: CaptureTool, _ included: Bool) {
        guard tools.contains(tool) != included else { return }
        if included {
            // Give the new tool a visible place. Keep displaced tools in order.
            tools.insert(tool, at: min(tools.count, Self.toolbarCapacity - 1))
        } else {
            tools.removeAll { $0 == tool }
        }
    }

    func move(_ tool: CaptureTool, to target: Int) {
        guard let source = tools.firstIndex(of: tool), tools.indices.contains(target), source != target else { return }
        var order = tools
        order.remove(at: source)
        order.insert(tool, at: target)
        tools = order
    }

    static let bindings: [CaptureBinding] = [.tool(.rectangle), .tool(.text), .tool(.arrow), .tool(.mosaic), .picker, .previous]
    static let defaultKeys: [CaptureBinding: String] = [
        .tool(.rectangle): "R", .tool(.text): "T", .tool(.arrow): "A", .tool(.mosaic): "M", .picker: "I", .previous: "F"
    ]
    private let defaults: UserDefaults
    private let store: LibraryStore?
    @Published var includePins: Bool { didSet { defaults.set(includePins, forKey: "capture.includePins") } }
    @Published var tools: [CaptureTool] {
        didSet {
            let unknown = defaults.stringArray(forKey: "capture.tools")?.filter { CaptureTool(rawValue: $0) == nil } ?? []
            defaults.set(tools.map(\.rawValue) + unknown, forKey: "capture.tools")
        }
    }
    @Published private(set) var keys: [CaptureBinding: String] {
        didSet {
            var saved = defaults.dictionary(forKey: "capture.keys")?.filter { CaptureBinding(storageKey: $0.key) == nil } ?? [:]
            for (action, key) in keys { saved[action.storageKey] = key }
            defaults.set(saved, forKey: "capture.keys")
        }
    }
    @Published private var savedPresets: [String: CaptureBeauty] = [:]
    @Published private(set) var presetIssue: String?
    private(set) var presetsAvailable = false
    var presets: [String: CaptureBeauty] {
        get { savedPresets }
        set {
            guard presetsAvailable, newValue != savedPresets else { return }
            do {
                guard newValue.values.allSatisfy(\.isValid) else { throw CaptureError.unsupportedMarkup }
                let data = try JSONEncoder().encode(newValue)
                if let store {
                    try store.setValue(data, namespace: "capture", key: "presets")
                } else {
                    defaults.set(data, forKey: "capture.presets")
                }
                savedPresets = newValue
                presetIssue = nil
            } catch {
                presetIssue = String(localized: "预设未保存。\(error.localizedDescription)")
            }
        }
    }
    init(defaults: UserDefaults = .standard, store: LibraryStore? = nil) {
        self.defaults = defaults
        self.store = store
        includePins = defaults.object(forKey: "capture.includePins") as? Bool ?? true
        var seen = Set<CaptureTool>()
        tools = defaults.stringArray(forKey: "capture.tools")?
            .compactMap(CaptureTool.init(rawValue:)).filter { seen.insert($0).inserted } ?? Self.defaultTools
        let saved = defaults.dictionary(forKey: "capture.keys") as? [String: String]
        var bindings = saved == nil ? Self.defaultKeys : [:]
        for (name, key) in saved ?? [:] {
            if let action = CaptureBinding(storageKey: name) { bindings[action] = key }
        }
        // Older configurations lack this action. Respect a custom F and an explicit unbinding.
        if bindings[.previous] == nil, let key = Self.defaultKeys[.previous], saved?.values.contains(key) != true {
            bindings[.previous] = key
        }
        keys = bindings
        loadPresets()
    }

    func loadPresets() {
        do {
            // Only the active persistent library may claim legacy presets.
            // Trials and restored catalogs must never import another library's settings.
            let catalog = try store?.value(namespace: "capture", key: "presets")
            let legacy = defaults.data(forKey: "capture.presets")
            let migrate = try store != nil && catalog == nil && legacy != nil
                && defaults.url(forKey: "libraryRoot")?.standardizedFileURL.path == store?.root.path
                && !defaults.bool(forKey: "capture.presets.migrated")
                && store?.restoredFromSnapshot == false
            let data = catalog ?? ((store == nil || migrate) ? legacy : nil)
            let values = try data.map { try JSONDecoder().decode([String: CaptureBeauty].self, from: $0) } ?? [:]
            guard values.values.allSatisfy(\.isValid) else { throw CaptureError.unsupportedMarkup }
            if migrate, let store, let data {
                try store.setValue(data, namespace: "capture", key: "presets")
                defaults.set(true, forKey: "capture.presets.migrated")
            }
            savedPresets = values
            presetsAvailable = true
            presetIssue = nil
        } catch {
            presetsAvailable = false
            presetIssue = String(localized: "无法读取预设，原数据已保留。\(error.localizedDescription)")
        }
    }
    func action(key: String) -> CaptureBinding? {
        guard !key.isEmpty else { return nil }
        return keys.first { $0.value == key }?.key
    }
    func title(for action: CaptureBinding) -> String {
        guard let key = keys[action], !key.isEmpty else { return action.label }
        return "\(action.label) (\(key))"
    }
    func bind(_ name: CaptureBinding, to key: String) -> String? {
        let key = key.uppercased()
        guard key.isEmpty || (key.count == 1 && key.first!.isASCII && key.first!.isLetter) else {
            return String(localized: "请使用单个英文字母。")
        }
        if let existing = action(key: key), existing != name { return String(localized: "按键 \(key) 已用于「\(existing.label)」，原绑定已保留。") }
        if key.isEmpty && name != .previous { keys.removeValue(forKey: name) } else { keys[name] = key }
        return nil
    }
    func restoreKeys() { keys = Self.defaultKeys }
}

struct CaptureEditKeysView: View {
    @ObservedObject var prefs: CapturePreferences
    @State private var warning: String?
    var body: some View {
        VStack(alignment: .leading, spacing: 9) {
            ForEach(CapturePreferences.bindings, id: \.self) { name in
                HStack {
                    Text(name.label)
                    Spacer()
                    Picker(
                        name.label,
                        selection: Binding(
                            get: { prefs.keys[name] ?? "" }, set: { warning = prefs.bind(name, to: $0) })
                    ) {
                        Text("未设置").tag("")
                        ForEach(Array("ABCDEFGHIJKLMNOPQRSTUVWXYZ").map(String.init), id: \.self) { key in
                            Text(key).tag(key)
                        }
                    }.labelsHidden().frame(width: 100)
                }
            }
            HStack {
                Text("「上次选区」只在截图框选前生效，选中后可继续调整。").font(.caption).foregroundStyle(.secondary)
                Spacer()
                Button("恢复默认") {
                    prefs.restoreKeys()
                    warning = nil
                }
            }
        }
        .floatingFeedback(warning) { warning = nil }
    }
}

struct CaptureSettingsView: View {
    @ObservedObject var prefs: CapturePreferences
    var onShortcuts: (() -> Void)? = nil
    var body: some View {
        VStack(alignment: .leading, spacing: 11) {
            Toggle("截图时包含可见贴窗", isOn: $prefs.includePins)
            CaptureToolOrder(prefs: prefs)
            LazyVGrid(columns: Array(repeating: GridItem(.flexible(), alignment: .leading), count: 3), spacing: 8) {
                ForEach(CaptureTool.allCases) { tool in
                    Toggle(isOn: Binding(
                        get: { prefs.tools.contains(tool) },
                        set: { prefs.setIncluded(tool, $0) })
                    ) {
                        HStack(spacing: 5) {
                            ToolbarGlyph(symbol: tool.symbol).frame(width: 18)
                            Text(tool.label)
                        }
                    }
                    .toggleStyle(.checkbox).help(prefs.title(for: .tool(tool)))
                }
            }
            Divider()
            if let onShortcuts {
                Button("编辑快捷键…", action: onShortcuts)
            } else {
                DisclosureGroup("编辑快捷键") { CaptureEditKeysView(prefs: prefs).padding(.top, 8) }
            }
        }
    }
}

/// Reordering is a preview until the gesture ends. Keep a slot under the
/// pointer, even when the drag crosses the edge of the window.
struct CaptureToolDrag {
    static let slot: CGFloat = 30
    let tool: CaptureTool
    let source: Int
    let distance: CGFloat
    var target: Int { source + Int((distance / Self.slot).rounded()) }

    init?(tool: CaptureTool, tools: [CaptureTool], translation: CGFloat) {
        guard let source = tools.firstIndex(of: tool), translation.isFinite else { return nil }
        self.tool = tool
        self.source = source
        distance = min(max(-CGFloat(source) * Self.slot, translation), CGFloat(tools.count - 1 - source) * Self.slot)
    }

    func offset(at position: Int) -> CGFloat {
        if position == source { return distance }
        if source < position && position <= target { return -Self.slot }
        if target <= position && position < source { return Self.slot }
        return 0
    }
}

/// The glass strip covers the same leading tools as the full-size capture toolbar.
/// Only the final mouse-up changes preferences. A cancelled drag leaves no writes.
private struct CaptureToolOrder: View {
    @ObservedObject var prefs: CapturePreferences
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var selection: CaptureTool?
    @GestureState private var drag: CaptureToolDrag?
    private let slot = CaptureToolDrag.slot

    private var selected: CaptureTool? {
        if let drag { return drag.tool }
        if let selection, prefs.tools.contains(selection) { return selection }
        return prefs.tools.first
    }
    private var index: Int { selected.flatMap { prefs.tools.firstIndex(of: $0) } ?? 0 }

    var body: some View {
        VStack(spacing: 7) {
            HStack {
                Text("常用标注").font(.headline)
                Spacer()
                if let selected {
                    Text(selected.label).foregroundStyle(.secondary)
                    shiftButton(-1, String(localized: "左移"), "chevron.left")
                    shiftButton(1, String(localized: "右移"), "chevron.right")
                }
                Button("恢复默认") {
                    selection = nil
                    prefs.tools = CapturePreferences.defaultTools
                }.disabled(prefs.tools == CapturePreferences.defaultTools)
            }
            HStack(spacing: 0) {
                ForEach(prefs.tools) { tool in
                    icon(tool)
                }
            }
            .padding(4)
            .background(alignment: .leading) {
                let count = prefs.toolbarTools(compact: false).count
                if count > 0 {
                    Color.clear.frame(width: CGFloat(count) * slot + 8)
                        .floatingToolbar()
                }
            }
            .overlay(alignment: .leading) {
                if prefs.tools.count > CapturePreferences.toolbarCapacity {
                    Rectangle().fill(.separator).frame(width: 1, height: 16)
                        .offset(x: CGFloat(CapturePreferences.toolbarCapacity) * slot + 4)
                        .allowsHitTesting(false)
                }
            }
            .frame(maxWidth: .infinity, minHeight: 38)
            .overlay {
                if prefs.tools.isEmpty {
                    Text("从下方选择常用标注").foregroundStyle(.secondary)
                }
            }
            Text("拖动图标调整顺序。前 \(CapturePreferences.toolbarCapacity) 项显示在工具栏，窄屏只显示首项。全部工具都可从「更多标注」打开。")
                .font(.caption).foregroundStyle(.secondary)
        }
    }

    private func shiftButton(_ step: Int, _ name: String, _ symbol: String) -> some View {
        Button {
            guard let selected else { return }
            selection = selected
            prefs.move(selected, to: index + step)
        } label: {
            Image(systemName: symbol).frame(width: 14)
        }
        .controlSize(.small).disabled(!prefs.tools.indices.contains(index + step))
        .help(name).accessibilityLabel(name + (selected?.label ?? ""))
    }

    private func icon(_ tool: CaptureTool) -> some View {
        let position = prefs.tools.firstIndex(of: tool) ?? 0
        let active = selected == tool
        return Button { selection = tool } label: {
            ToolbarGlyph(symbol: tool.symbol).font(.system(size: 16, weight: .medium))
                .frame(width: slot, height: slot)
                .background { if active { Circle().fill(.tint.opacity(0.18)) } }
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .foregroundStyle(active ? Color.accentColor : position < CapturePreferences.toolbarCapacity ? .primary : .secondary)
        .accessibilityLabel(tool.label)
        .accessibilityValue("第 \(position + 1) 项")
        .accessibilityAddTraits(active ? .isSelected : [])
        .help(prefs.title(for: .tool(tool)))
        .zIndex(drag?.tool == tool ? 1 : 0)
        .offset(x: drag?.offset(at: position) ?? 0)
        .animation(reduceMotion ? nil : .snappy(duration: 0.16), value: prefs.tools)
        .simultaneousGesture(DragGesture(minimumDistance: 4, coordinateSpace: .global)
            .updating($drag) { value, state, _ in
                state = CaptureToolDrag(tool: tool, tools: prefs.tools, translation: value.translation.width)
            }
            .onEnded { value in
                guard let final = CaptureToolDrag(tool: tool, tools: prefs.tools, translation: value.translation.width)
                else { return }
                selection = tool
                prefs.move(tool, to: final.target)
            })
    }
}
