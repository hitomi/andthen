import SwiftUI

actor BeautyPreviewRenderer {
    func render(_ source: CGImage, options: CaptureBeauty, maxEdge: CGFloat = 960) throws -> CGImage {
        try Task.checkCancellation()
        let result = try options.preview(source, maxEdge: maxEdge)
        try Task.checkCancellation()
        return result
    }
}

struct CaptureEditorInspector: View {
    @ObservedObject var owner: CaptureController
    @ObservedObject var canvas: MarkupCanvas

    var body: some View {
        ScrollView {
            VStack(spacing: 0) {
                CaptureStylePanel(canvas: canvas)
                Divider()
                CaptureBeautyView(source: canvas.base, options: canvas.beauty ?? CaptureBeauty(),
                                  enabled: canvas.frameStyle != nil,
                                  onCancel: { canvas.setFrameStyle(nil) },
                                  onOutput: { canvas.setFrameStyle($0, adjusting: $1) },
                                  preferences: owner.beautyPreferences)
            }
        }
        .scrollBounceBehavior(.basedOnSize)
        .disabled(owner.busy || owner.picking || owner.editorCrop != nil)
        .background(Color(nsColor: .windowBackgroundColor))
        .overlay(alignment: .leading) { Color(nsColor: .separatorColor).frame(width: 1) }
    }
}

/// The inspector only edits the current canvas. It owns no preview or output actions.
struct CaptureBeautyView: View {
    let source: CGImage
    let options: CaptureBeauty
    let enabled: Bool
    let onCancel: () -> Void
    let onOutput: (CaptureBeauty, PartialKeyPath<CaptureBeauty>?) -> Void
    @ObservedObject private var prefs: CapturePreferences
    @State private var name = ""
    @State private var deleting = false
    @FocusState private var naming: Bool

    init(source: CGImage, options: CaptureBeauty, enabled: Bool = true, onCancel: @escaping () -> Void,
         onOutput: @escaping (CaptureBeauty, PartialKeyPath<CaptureBeauty>?) -> Void,
         preferences: CapturePreferences? = nil) {
        self.source = source
        self.options = options
        self.enabled = enabled
        self.onCancel = onCancel
        self.onOutput = onOutput
        prefs = preferences ?? .shared
    }

    private func binding<T>(_ key: WritableKeyPath<CaptureBeauty, T>, continuous: Bool = false) -> Binding<T> {
        Binding(get: { options[keyPath: key] }, set: { value in
            var next = options
            next[keyPath: key] = value
            onOutput(next, continuous ? key : nil)
        })
    }

    private var key: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var canSave: Bool {
        prefs.presetsAvailable && !key.isEmpty && options.isValid && prefs.presets[key] != options
    }

    private func savePreset() {
        guard canSave else { return }
        prefs.presets[key] = options
        name = key
    }

    private func swatch(_ key: WritableKeyPath<CaptureBeauty, CaptureColor>) -> Binding<Color> {
        Binding(get: { options[keyPath: key].swatch }, set: { value in
            if let color = CaptureColor(value) { binding(key, continuous: true).wrappedValue = color }
        })
    }

    private func slider(_ title: String, _ key: WritableKeyPath<CaptureBeauty, CGFloat>, _ limit: CGFloat) -> some View {
        let binding = binding(key, continuous: true)
        return HStack(spacing: 9) {
            Text(title)
            Slider(value: Binding(get: { binding.wrappedValue }, set: { binding.wrappedValue = $0.rounded() }),
                   in: 0...max(limit, binding.wrappedValue))
                .accessibilityLabel(title)
                .accessibilityValue("\(Int(binding.wrappedValue)) 像素")
            Text("\(Int(binding.wrappedValue)) px")
                .font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                .frame(width: 46, alignment: .trailing)
        }
    }

    private static let colors: [(String, CaptureColor, CaptureColor)] = [
        (String(localized: "雾蓝"), CaptureBeauty().background, CaptureBeauty().second),
        (String(localized: "薄荷"), .init(red: 0.82, green: 0.96, blue: 0.87), .init(red: 0.29, green: 0.68, blue: 0.72)),
        (String(localized: "暮紫"), .init(red: 0.94, green: 0.83, blue: 1), .init(red: 0.46, green: 0.52, blue: 0.92)),
        (String(localized: "杏色"), .init(red: 1, green: 0.93, blue: 0.71), .init(red: 1, green: 0.59, blue: 0.51)),
        (String(localized: "墨色"), .init(red: 0.26, green: 0.28, blue: 0.33), .init(red: 0.07, green: 0.08, blue: 0.10))
    ]

    private var palette: some View {
        HStack(spacing: 6) {
            ForEach(Self.colors, id: \.0) { title, start, end in
                let active = enabled && options.gradient && options.background == start && options.second == end
                Button {
                    var next = options
                    next.gradient = true
                    next.background = start
                    next.second = end
                    onOutput(next, nil)
                } label: {
                    RoundedRectangle(cornerRadius: 6)
                        .fill(LinearGradient(colors: [start.swatch, end.swatch], startPoint: .bottomLeading, endPoint: .topTrailing))
                        .frame(height: 26)
                        .overlay { RoundedRectangle(cornerRadius: 6).strokeBorder(.black.opacity(0.08)) }
                        .padding(3)
                        .overlay { if active { RoundedRectangle(cornerRadius: 8).strokeBorder(.tint, lineWidth: 2) } }
                }
                .buttonStyle(.plain).help(title).accessibilityLabel(title)
                .accessibilityAddTraits(active ? .isSelected : [])
            }
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Label("画布", systemImage: "photo.artframe").font(.headline)
                Spacer()
                Toggle("画布背景", isOn: Binding(get: { enabled }, set: { value in
                    if value { onOutput(options, nil) } else { onCancel() }
                })).labelsHidden().toggleStyle(.switch).controlSize(.small)
            }
            palette
            HStack {
                Text("预设")
                Menu {
                    Button("恢复默认参数") { name = ""; onOutput(CaptureBeauty(), nil) }
                    if !prefs.presets.isEmpty { Divider() }
                    ForEach(prefs.presets.keys.sorted(), id: \.self) { title in
                        Button(title) {
                            guard let value = prefs.presets[title] else { return }
                            name = title
                            onOutput(value, nil)
                        }
                    }
                } label: {
                    Text(prefs.presets[key] == nil ? String(localized: "选取预设") : key).lineLimit(1).truncationMode(.middle)
                }
            }
            if enabled {
                adjustments
            } else {
                Text("原图尺寸 · \(Int(source.width)) × \(Int(source.height)) px").font(.callout).foregroundStyle(.secondary)
            }
        }
        .padding(16)
        .floatingFeedback(prefs.presetsAvailable ? prefs.presetIssue : nil)
        .overlay(alignment: .top) {
            if !prefs.presetsAvailable, let issue = prefs.presetIssue {
                FloatingFeedback(text: issue, action: String(localized: "重新读取预设"), perform: prefs.loadPresets).padding(12)
            }
        }
    }

    private var adjustments: some View {
        Group {
            Picker("画布比例", selection: binding(\.ratio)) {
                Text("适合原图").tag(CGFloat.zero)
                ForEach(CaptureBeauty.aspectRatios, id: \.0) { width, height in
                    Text("\(width) : \(height)").tag(CGFloat(width) / CGFloat(height))
                }
                if options.ratio != 0 && !CaptureBeauty.aspectRatios.contains(where: {
                    CGFloat($0.0) / CGFloat($0.1) == options.ratio
                }) {
                    Text("自定义比例").tag(options.ratio)
                }
            }
            Picker("背景", selection: binding(\.gradient)) {
                Text("纯色").tag(false)
                Text("渐变").tag(true)
            }.pickerStyle(.segmented)
            HStack {
                ColorPicker(options.gradient ? "起点" : "背景色", selection: swatch(\.background), supportsOpacity: false)
                Spacer()
                if options.gradient {
                    ColorPicker("终点", selection: swatch(\.second), supportsOpacity: false)
                }
            }
            slider(String(localized: "边距"), \.padding, 320)
            slider(String(localized: "圆角"), \.radius, 120)
            slider(String(localized: "阴影"), \.shadow, 100)
            Divider()
            HStack {
                TextField("预设名称", text: $name)
                    .focused($naming)
                    .onSubmit { savePreset(); naming = false }
                Button(prefs.presets[key] == nil ? "保存" : "更新") { savePreset() }.disabled(!canSave)
                Button(role: .destructive) { deleting = true } label: { Image(systemName: "trash") }
                    .buttonStyle(.borderless)
                    .help("删除预设").accessibilityLabel("删除预设")
                    .disabled(!prefs.presetsAvailable || prefs.presets[key] == nil)
            }
            .confirmationDialog("删除预设「\(key)」？", isPresented: $deleting) {
                Button("删除", role: .destructive) {
                    prefs.presets.removeValue(forKey: key)
                    if prefs.presets[key] == nil { name = "" }
                }
            }
        }
    }
}
