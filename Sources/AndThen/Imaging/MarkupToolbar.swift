import AppKit
import SwiftUI

extension CaptureColor {
    var swatch: Color { Color(.sRGB, red: Double(red), green: Double(green), blue: Double(blue)) }
    init?(_ color: Color) {
        guard let rgb = NSColor(color).usingColorSpace(.sRGB) else { return nil }
        self.init(red: rgb.redComponent, green: rgb.greenComponent, blue: rgb.blueComponent)
    }
}

private struct MarkupButtonStyle: ButtonStyle {
    let selected: Bool
    var indicator: Namespace.ID?
    @State private var hovered = false
    @Environment(\.onClearGlass) private var clear
    @Environment(\.isEnabled) private var enabled
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        let tint = clear ? Color.white : (selected ? Color.accentColor : Color.primary)
        let highlight = configuration.isPressed ? 0.22 : (hovered && enabled ? 0.11 : 0)
        configuration.label
            .foregroundStyle(clear && selected ? Color.black : tint)
            .shadow(color: clear && !selected ? .black.opacity(0.36) : .clear, radius: 0.8, y: 0.5)
            .floatingPress(configuration.isPressed, reduceMotion: reduceMotion)
            .background(tint.opacity(highlight), in: Circle())
            .background {
                // Only the tint moves. Animating the whole HStack can shift
                // the symbols while the host is measuring a new panel.
                ZStack {
                    if selected {
                        let shape = Circle().fill(clear ? Color.white : Color.accentColor.opacity(0.15))
                        if let indicator, !reduceMotion {
                            shape.matchedGeometryEffect(id: "activeTool", in: indicator)
                        } else {
                            shape
                        }
                    }
                }
                .animation(indicator == nil || reduceMotion ? nil : .snappy(duration: 0.16, extraBounce: 0),
                           value: selected)
            }
            .contentShape(Rectangle())
            .onHover { hovered = $0 }
            .opacity(enabled ? 1 : 0.32)
            .animation(reduceMotion ? nil : .easeOut(duration: 0.1), value: highlight)
    }
}

// SF Symbols localizes textformat.alt (e.g. “格式”). Keep the tool glyph literal.
struct CaptureGlyph: View {
    let symbol: String?
    var body: some View {
        if let symbol {
            Image(systemName: symbol).symbolRenderingMode(.monochrome)
        } else {
            Text(verbatim: "T").fontWeight(.semibold).accessibilityHidden(true)
        }
    }
}

struct CaptureIconButton: View {
    let title: String
    let icon: String?
    var selected = false
    var indicator: Namespace.ID?
    let action: () -> Void
    init(_ title: String, _ icon: String?, selected: Bool = false, indicator: Namespace.ID? = nil,
         action: @escaping () -> Void) {
        self.indicator = indicator
        self.title = title
        self.icon = icon
        self.selected = selected
        self.action = action
    }
    var body: some View {
        Button(action: action) {
            CaptureGlyph(symbol: icon)
                .font(.system(size: icon == "oval" ? 15 : 16, weight: .medium))
                .frame(width: 30, height: 30)
        }.buttonStyle(MarkupButtonStyle(selected: selected, indicator: indicator)).help(title).accessibilityLabel(title)
            .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

struct MarkupToolbar: View {
    @Environment(\.onClearGlass) private var clear
    @ObservedObject var canvas: MarkupCanvas
    var compact = false
    var useCaptureLayout = false
    var reserveCorrection = false
    @ObservedObject var prefs: CapturePreferences = .shared
    @State private var showingStyle = false
    @State private var showingTools = false
    @Namespace private var indicator
    private var visible: [CaptureTool] {
        prefs.toolbarTools(compact: compact, useCaptureLayout: useCaptureLayout)
    }
    func title(for tool: CaptureTool) -> String {
        prefs.title(for: tool.rawValue)
    }
    private func activate(_ tool: CaptureTool) {
        showingTools = false
        canvas.tool = tool == canvas.tool ? .select : tool
    }
    var body: some View {
        HStack(spacing: 1) {
            ForEach(visible) { tool in
                CaptureIconButton(title(for: tool), tool.symbol, selected: canvas.tool == tool, indicator: indicator) {
                    activate(tool)
                }
            }
            let inPicker = !visible.contains(canvas.tool)
            CaptureIconButton(
                inPicker ? "更多标注 · " + title(for: canvas.tool) : "更多标注",
                inPicker ? canvas.tool.symbol : "square.grid.2x2",
                selected: inPicker, indicator: indicator
            ) { showingTools.toggle() }
            .overlay(alignment: .bottomTrailing) {
                if inPicker {
                    Image(systemName: "arrowtriangle.down.fill").font(.system(size: 6))
                        .foregroundStyle(clear ? Color.black : Color.accentColor).padding(1)
                        .allowsHitTesting(false).accessibilityHidden(true)
                }
            }
            .popover(isPresented: $showingTools) {
                MarkupToolPicker(canvas: canvas, keys: prefs.keys, activate: activate)
                    .markupPopoverSurface()
            }
            Button {
                showingStyle.toggle()
            } label: {
                Group {
                    if canvas.activeTool.usesInk {
                        MarkupSwatch(color: canvas.style.color.swatch, selected: true, diameter: 18)
                    } else {
                        Image(systemName: "slider.horizontal.3").font(.system(size: 16))
                    }
                }.frame(width: 30, height: 30)
            }.help("标注样式").accessibilityLabel("标注样式")
                .buttonStyle(MarkupButtonStyle(selected: showingStyle))
                .popover(isPresented: $showingStyle) {
                    CaptureStylePanel(canvas: canvas).markupPopoverSurface()
                }
            if !compact {
                CaptureIconButton("撤销 (⌘Z)", "arrow.uturn.backward") { canvas.undoStep() }.disabled(
                    !canvas.canUndo)
                CaptureIconButton("重做 (⇧⌘Z)", "arrow.uturn.forward") { canvas.redoStep() }.disabled(
                    !canvas.canRedo)
                if reserveCorrection || canvas.correction != nil {
                    CaptureIconButton(
                        canvas.correction.map { "修正为" + $0.rawValue } ?? "手绘近似直线、矩形或椭圆后可修正",
                        "wand.and.stars"
                    ) { canvas.acceptCorrection() }
                    .disabled(canvas.correction == nil)
                }
            }
        }
    }
}

private extension View {
    // The desktop behind a popover can be nearly black even in light mode.
    // Give the system label colors their matching, opaque window surface.
    func markupPopoverSurface() -> some View {
        foregroundStyle(.primary)
            .background(Color(nsColor: .windowBackgroundColor))
            .environment(\.onClearGlass, false)
    }
}

struct MarkupToolPicker: View {
    @ObservedObject var canvas: MarkupCanvas
    let keys: [String: String]
    let activate: (CaptureTool) -> Void
    @State private var hovered: CaptureTool?

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            LazyVGrid(columns: [GridItem(.flexible()), GridItem(.flexible())], spacing: 2) {
                ForEach(CaptureTool.allCases) { tool in
                    let current = canvas.tool == tool
                    Button { activate(tool) } label: {
                        HStack(spacing: 5) {
                            CaptureGlyph(symbol: tool.symbol).frame(width: 18)
                            Text(tool.rawValue)
                            Spacer(minLength: 0)
                            if let key = keys[tool.rawValue] {
                                Text(key).font(.caption.monospaced()).foregroundStyle(Color.secondary)
                            }
                        }
                        .padding(.horizontal, 6).frame(height: 28).contentShape(Rectangle())
                        .foregroundStyle(current ? Color.accentColor : .primary)
                        .background(.tint.opacity(current ? 0.13 : 0), in: .rect(cornerRadius: 7))
                        .background(.primary.opacity(hovered == tool ? 0.08 : 0), in: .rect(cornerRadius: 7))
                    }
                    .buttonStyle(.plain)
                    .onHover { over in
                        if over { hovered = tool } else if hovered == tool { hovered = nil }
                    }
                    .keyboardShortcut(keys[tool.rawValue]?.lowercased().first.map {
                        KeyboardShortcut(KeyEquivalent($0), modifiers: [])
                    })
                    .accessibilityLabel(tool.rawValue)
                    .accessibilityHint(keys[tool.rawValue].map { "快捷键 " + $0 } ?? "")
                    .accessibilityAddTraits(current ? .isSelected : [])
                }
            }
            Divider()
            HStack {
                Button("撤销") { canvas.undoStep() }.disabled(!canvas.canUndo).help("撤销 (⌘Z)")
                    .keyboardShortcut("z", modifiers: .command)
                Button("重做") { canvas.redoStep() }.disabled(!canvas.canRedo).help("重做 (⇧⌘Z)")
                    .keyboardShortcut("Z", modifiers: [.command, .shift])
                Spacer(minLength: 0)
                Button("删除标注") { canvas.deleteSelection() }.disabled(canvas.selected == nil)
                    .help("删除所选标注 (⌫)")
                    .keyboardShortcut(.delete, modifiers: [])
            }
            if let shape = canvas.correction {
                Button("将笔迹修正为" + shape.rawValue) { canvas.acceptCorrection() }
            }
            Text("在图片上滚动鼠标滚轮调节大小。用选择工具拖动标注或调整端点。双击文字或序号可修改。")
                .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        }
        .padding(12).frame(width: 288)
    }
}

extension CaptureTool {
    fileprivate var usesInk: Bool { ![.mosaic, .blur, .spotlight, .watermark].contains(self) }
    fileprivate var usesStroke: Bool {
        [.select, .pen, .line, .arrow, .measure, .rectangle, .oval, .lens].contains(self)
    }
}

// Both circles use one coordinate space. Padding an odd-sized dot inside
// an even-sized ring rounds their centers differently on 1× displays.
struct MarkupSwatch: View {
    let color: Color
    let selected: Bool
    let diameter: CGFloat

    var body: some View {
        ZStack {
            Circle().inset(by: 3).fill(color)
            Circle().inset(by: 3).stroke(.primary.opacity(0.14), lineWidth: 0.75)
            if selected { Circle().strokeBorder(.primary.opacity(0.72), lineWidth: 1.3) }
        }
        .frame(width: diameter, height: diameter)
        .contentShape(Circle())
    }
}

struct CaptureStylePanel: View {
    private static let swatches: [(name: String, color: CaptureColor)] = [
        ("朱红", .scarlet), ("橙色", .init(red: 1, green: 0.56, blue: 0)),
        ("黄色", .init(red: 1, green: 0.82, blue: 0)), ("绿色", .init(red: 0.13, green: 0.74, blue: 0.36)),
        ("蓝色", .init(red: 0, green: 0.47, blue: 1)), ("黑色", .init(red: 0, green: 0, blue: 0)),
        ("白色", .init(red: 1, green: 1, blue: 1)),
    ]
    private var tool: CaptureTool { canvas.activeTool }
    @ObservedObject var canvas: MarkupCanvas
    func binding<T>(_ key: WritableKeyPath<CaptureStyle, T>) -> Binding<T> {
        Binding(
            get: { canvas.style[keyPath: key] },
            set: { value in
                var next = canvas.style
                next[keyPath: key] = value
                canvas.applyStyle(next)
            })
    }
    func slider(
        _ title: String, _ key: WritableKeyPath<CaptureStyle, CGFloat>, _ range: ClosedRange<CGFloat>
    )
        -> some View
    {
        HStack {
            Text(title).frame(width: 54, alignment: .leading)
            Slider(value: binding(key), in: range, onEditingChanged: canvas.setStyleEditing)
                .accessibilityLabel(title)
            Text(canvas.style[keyPath: key], format: .number.precision(.fractionLength(1))).font(
                .caption.monospacedDigit()
            ).frame(width: 40)
        }
    }
    private func slider(_ size: MarkupSize) -> some View {
        slider(size.title, size.property, size.range)
    }
    private var ink: some View {
        HStack(spacing: 5) {
            ForEach(Self.swatches, id: \.name) { item in
                let selected = canvas.style.color.bytes == item.color.bytes
                Button {
                    binding(\.color).wrappedValue = item.color
                } label: {
                    MarkupSwatch(color: item.color.swatch, selected: selected, diameter: 24)
                }.buttonStyle(.plain).help(item.name).accessibilityLabel(item.name)
                    .accessibilityAddTraits(selected ? .isSelected : [])
            }
            Spacer(minLength: 2)
            ColorPicker(
                "自选颜色",
                selection: Binding(
                    get: { canvas.style.color.swatch },
                    set: { if let c = CaptureColor($0) { binding(\.color).wrappedValue = c } }),
                supportsOpacity: false
            ).labelsHidden().fixedSize()
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Label { Text(tool == .select ? "默认样式" : tool.rawValue) } icon: { CaptureGlyph(symbol: tool.symbol) }
                    .font(.headline)
                Spacer()
                if tool.usesInk {
                    Text(canvas.style.color.hex).font(.caption.monospaced()).foregroundStyle(.secondary)
                }
            }
            if tool.usesInk { ink }
            if tool.usesStroke { slider(.stroke) }
            if [.select, .text, .number, .measure].contains(tool) { slider(.font) }
            if tool == .lens {
                slider(.lens)
                slider("放大倍率", \.magnification, 1.1...8)
            }
            if tool == .number {
                MarkupNumberControl(number: $canvas.nextNumber)
            }
            if tool.usesStroke {
                HStack(spacing: 18) {
                    Toggle("虚线", isOn: binding(\.dashed))
                    if tool == .arrow { Toggle("双向箭头", isOn: binding(\.doubleArrow)) }
                }
            }
            if tool == .blur || tool == .mosaic { slider(.filter) }
            if tool == .spotlight || tool == .watermark { slider("不透明度", \.opacity, 0.05...1) }
            if tool == .watermark { Button("选取水印图片…") { canvas.chooseWatermark() } }
        }
        .padding(16).frame(width: 284)
        .onDisappear { canvas.setStyleEditing(false) }
    }
}

private struct MarkupNumberControl: View {
    @Binding var number: Int
    @State private var draft: String?

    var body: some View {
        HStack {
            Text("下个序号")
            Spacer()
            TextField("下个序号", text: Binding(
                get: { draft ?? String(number) },
                set: { draft = $0 }
            ))
            .labelsHidden().frame(width: 76).monospacedDigit()
            .onSubmit(apply)
            Group {
                if let draft {
                    Button("应用", action: apply).controlSize(.small)
                        .disabled(MarkupTextEditor.parseNumber(draft) == nil)
                } else {
                    Stepper("调整下个序号", value: $number, in: 0...99999).labelsHidden()
                }
            }.frame(width: 48, alignment: .leading)
        }
        if let draft, MarkupTextEditor.parseNumber(draft) == nil {
            Text("请输入 0 – 99999 的整数").font(.caption).foregroundStyle(.red)
        }
    }

    private func apply() {
        guard let draft, let n = MarkupTextEditor.parseNumber(draft) else { return }
        number = n
        self.draft = nil
    }
}

private struct EmbeddedMarkupCanvas: NSViewRepresentable {
    let canvas: MarkupCanvas
    func makeNSView(context: Context) -> MarkupCanvas { canvas }
    func updateNSView(_ nsView: MarkupCanvas, context: Context) {}
}

struct CaptureEditorView: View {
    let document: CaptureDocument
    let onCancel: () -> Void
    let onDone: (CaptureDocument) -> Void
    let onPickColor: (() -> Void)?
    let onCanvasReady: ((MarkupCanvas) -> Void)?
    @State private var canvas: MarkupCanvas?
    @State private var warning: String?
    init(
        document: CaptureDocument, onCancel: @escaping () -> Void,
        onDone: @escaping (CaptureDocument) -> Void, onPickColor: (() -> Void)? = nil,
        onCanvasReady: ((MarkupCanvas) -> Void)? = nil
    ) {
        self.document = document
        self.onCancel = onCancel
        self.onDone = onDone
        self.onPickColor = onPickColor
        self.onCanvasReady = onCanvasReady
    }

    var body: some View {
        VStack(spacing: 8) {
            if let canvas {
                EmbeddedMarkupCanvas(canvas: canvas).aspectRatio(
                    canvas.base.captureSize.width / canvas.base.captureSize.height, contentMode: .fit
                )
                .frame(maxWidth: .infinity, maxHeight: .infinity).clipped()
                .onReceive(canvas.$revision.map { _ in canvas.hasMasks }.removeDuplicates().dropFirst()) { masked in
                    if masked { warning = CaptureController.maskNotice }
                    else if warning == CaptureController.maskNotice { warning = nil }
                }
                GeometryReader { geo in
                    HStack(spacing: 3) {
                        CaptureIconButton("取消", "xmark", action: onCancel)
                        Spacer(minLength: 0)
                        MarkupToolbar(canvas: canvas, compact: geo.size.width < 520, prefs: canvas.preferences)
                        if onPickColor != nil {
                            CaptureIconButton(canvas.preferences.title(for: "取色"), "eyedropper") {
                                canvas.onPickColor?()
                            }
                        }
                        Spacer(minLength: 0)
                        Button("完成") { finish(canvas) }.buttonStyle(.borderedProminent).controlSize(.small)
                    }
                    .padding(.vertical, 5).padding(.leading, 5).padding(.trailing, 10)
                    .floatingGlass(radius: 20)
                }.frame(height: 40)
            } else {
                Spacer()
                Button("取消", action: onCancel)
            }
        }
        .padding(8)
        .floatingFeedback(warning, persistent: canvas == nil) { warning = nil }
        .onAppear {
            do {
                let editor = try MarkupCanvas(document: document)
                editor.onPickColor = onPickColor
                editor.onError = { warning = $0 }
                editor.onConfirm = { [weak editor] in if let editor { finish(editor) } }
                canvas = editor
                onCanvasReady?(editor)
                DispatchQueue.main.async { editor.window?.makeFirstResponder(editor) }
            } catch { warning = error.localizedDescription }
        }
        .onDisappear {
            canvas?.dismissSizeHint()
            canvas?.finishText(commit: false)
            canvas?.onError = nil
            canvas?.onConfirm = nil
            canvas?.onPickColor = nil
        }
    }
    private func finish(_ canvas: MarkupCanvas) {
        guard canvas.finishText(), !canvas.hasUnfinishedEdit else {
            warning = "请先完成当前标注。"
            return
        }
        do { onDone(try canvas.snapshot()) } catch { warning = error.localizedDescription }
    }
}
