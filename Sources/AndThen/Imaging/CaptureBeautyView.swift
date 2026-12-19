import SwiftUI

// Core Graphics drawing cannot be interrupted halfway. Serialize it per panel
// so slider updates can cancel queued work without rendering stale frames.
actor BeautyPreviewRenderer {
    func render(_ source: CGImage, options: CaptureBeauty) throws -> CGImage {
        try Task.checkCancellation()
        let result = try options.preview(source)
        try Task.checkCancellation()
        return result
    }
}

struct CaptureBeautyView: View {
    let source: CGImage
    @State private var options: CaptureBeauty
    let onCancel: () -> Void
    let onOutput: (CaptureBeauty, CaptureAction) -> Void
    @ObservedObject private var prefs: CapturePreferences
    @State private var name = ""
    @State private var renderer = BeautyPreviewRenderer()
    @State private var preview: (options: CaptureBeauty, image: CGImage)?
    @State private var message: String?
    @State private var deleting = false
    @FocusState private var naming: Bool

    init(source: CGImage, options: CaptureBeauty, onCancel: @escaping () -> Void,
         onOutput: @escaping (CaptureBeauty, CaptureAction) -> Void, preferences: CapturePreferences? = nil) {
        self.source = source
        _options = State(initialValue: options)
        self.onCancel = onCancel
        self.onOutput = onOutput
        prefs = preferences ?? .shared
    }

    private var key: String { name.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var canSave: Bool {
        prefs.presetsAvailable && !key.isEmpty && options.isValid && prefs.presets[key] != options
    }
    private var ready: Bool { preview?.options == options && message == nil }

    private func savePreset() {
        guard canSave else { return }
        prefs.presets[key] = options
        name = key
    }

    private func swatch(_ key: WritableKeyPath<CaptureBeauty, CaptureColor>) -> Binding<Color> {
        Binding(
            get: { options[keyPath: key].swatch },
            set: { if let color = CaptureColor($0) { options[keyPath: key] = color } })
    }

    private func slider(_ title: String, _ binding: Binding<CGFloat>, _ limit: CGFloat) -> some View {
        HStack(spacing: 9) {
            Text(title)
            Slider(value: binding, in: 0...max(limit, binding.wrappedValue), step: 1)
                .accessibilityLabel(title)
                .accessibilityValue("\(Int(binding.wrappedValue)) 像素")
            Text("\(Int(binding.wrappedValue)) px")
                .font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                .frame(minWidth: 42, alignment: .trailing)
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                Button("取消", action: onCancel).keyboardShortcut(.cancelAction)
                Text("截图美化").font(.headline)
                Spacer(minLength: 2)
                Group {
                    Button("导出美化图…") { onOutput(options, .exportBeauty) }
                    Button("复制美化图") { onOutput(options, .copyBeauty) }
                        .keyboardShortcut(naming ? nil : .defaultAction)
                        .buttonStyle(.borderedProminent)
                }.disabled(!ready)
            }.padding(.horizontal, 16).padding(.vertical, 12)
            Divider()
            HStack(spacing: 0) {
                canvas
                Divider()
                ScrollView {
                    controls.padding(16)
                }
                .scrollBounceBehavior(.basedOnSize)
                .frame(width: 252)
            }
        }
        .task(id: options) { await updatePreview(options) }
    }

    private var canvas: some View {
        let size = options.outputSize(for: source.captureSize)
        return VStack(spacing: 12) {
            ZStack {
                if let preview {
                    Image(decorative: preview.image, scale: 1).resizable().scaledToFit()
                        .opacity(message == nil ? 1 : 0.2)
                }
                if let message {
                    Text(message).multilineTextAlignment(.center).padding(12)
                } else if preview == nil {
                    ProgressView().controlSize(.small)
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .accessibilityElement(children: .combine)
            .accessibilityLabel(message ?? "美化预览")
            Text("\(Int(size.width)) × \(Int(size.height)) px")
                .monospacedDigit().foregroundStyle(.secondary).font(.callout)
                .overlay(alignment: .leading) {
                    if preview != nil && !ready && message == nil {
                        ProgressView().controlSize(.mini).offset(x: -22)
                    }
                }
        }
        .padding(18)
    }

    private var controls: some View {
        VStack(alignment: .leading, spacing: 13) {
            if let issue = prefs.presetIssue {
                Text(issue).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                if !prefs.presetsAvailable { Button("重新读取预设", action: prefs.loadPresets) }
            }
            HStack {
                Text("预设")
                Menu {
                    Button("恢复默认参数") { name = ""; options = CaptureBeauty() }
                    if !prefs.presets.isEmpty { Divider() }
                    ForEach(prefs.presets.keys.sorted(), id: \.self) { title in
                        Button(title) {
                            guard let value = prefs.presets[title] else { return }
                            name = title
                            options = value
                        }
                    }
                } label: {
                    Text(prefs.presets[key] == nil ? "选取预设" : key).lineLimit(1).truncationMode(.middle)
                }
            }
            Divider()
            Picker("画布比例", selection: $options.ratio) {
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
            Picker("背景", selection: $options.gradient) {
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
            slider("边距", $options.padding, 320)
            slider("圆角", $options.radius, 120)
            slider("阴影", $options.shadow, 100)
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

    private func updatePreview(_ value: CaptureBeauty) async {
        guard !Task.isCancelled else { return }
        message = nil
        guard preview?.options != value else { return }
        do {
            if preview != nil { try await Task.sleep(for: .milliseconds(35)) }
            let rendered = try await renderer.render(source, options: value)
            try Task.checkCancellation()
            preview = (value, rendered)
        } catch is CancellationError {} catch {
            if !Task.isCancelled { message = error.localizedDescription }
        }
    }
}
