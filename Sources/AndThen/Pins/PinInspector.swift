import AppKit
import SwiftUI
import CoreText

enum PinPaletteImage {
    static func render(_ colors: [CaptureColor], includeHex: Bool) throws -> Data {
        guard !colors.isEmpty else { throw CaptureError.invalidSelection }
        // Preserve a single strip for usual palettes. Wrap very long lists in
        // reading order before the bitmap or its HEX labels would be clipped.
        let side = colors.count <= 204 ? 160 : 80
        let columns = colors.count <= 204 ? colors.count : Int(ceil(sqrt(Double(colors.count))))
        let rowHeight = side + (includeHex ? 32 : 0)
        let height = rowHeight * ((colors.count + columns - 1) / columns)
        let context = try CaptureBitmap.context(CGSize(width: side * columns, height: height))
        let font = NSFont.monospacedSystemFont(ofSize: 14, weight: .medium)
        for (index, color) in colors.enumerated() {
            let x = index % columns * side
            let y = height - (1 + index / columns) * rowHeight
            context.setFillColor(color.color)
            context.fill(CGRect(x: x, y: y + rowHeight - side, width: side, height: side))
            if includeHex {
                context.setFillColor(CGColor(gray: 1, alpha: 1))
                context.fill(CGRect(x: x, y: y, width: side, height: 32))
                let label = NSAttributedString(string: color.hex, attributes: [
                    .font: font,
                    .foregroundColor: NSColor.black
                ])
                let line = CTLineCreateWithAttributedString(label)
                let width = CTLineGetTypographicBounds(line, nil, nil, nil)
                context.textPosition = CGPoint(x: CGFloat(x) + (CGFloat(side) - width) / 2, y: CGFloat(y) + 11)
                CTLineDraw(line, context)
            }
        }
        guard let image = context.makeImage() else { throw CaptureError.invalidImage }
        return try CaptureBitmap.png(image)
    }
}

/// Resolve only at invocation time. A point or palette can be masked or
/// regenerated while an accessibility action is queued.
enum PinColorCopy {
    case sample(Int, PinSample)
    case swatch(Int, CaptureColor)
    case palette

    @MainActor func value(in session: PinSession) -> String? {
        guard session.canUseColors else { return nil }
        let state = session.state.sampling
        switch self {
        case .sample(let index, let point):
            guard state.points.indices.contains(index), state.points[index] == point else { return nil }
            return session.raster?.color(at: point)?.pinString(state.format)
        case .swatch(let index, let expected):
            let current = session.palette
            guard !session.choosingRegion, current.indices.contains(index), current[index] == expected else { return nil }
            return current[index].pinString(state.format)
        case .palette:
            let current = session.palette
            guard !session.choosingRegion, !current.isEmpty else { return nil }
            return current.map { $0.pinString(state.format) }.joined(separator: " ")
        }
    }

    @MainActor func copy(in session: PinSession) {
        if let value = value(in: session) { session.owner?.copy(text: value) }
    }
}

struct PinEffectPicker: View {
    @ObservedObject var session: PinSession
    var compact = false
    var availableProfiles: [URL]?
    var generation: Int?
    @State private var profiles = [URL]()
    private func apply(_ effect: PinEffect, profile: URL? = nil) {
        guard session.acceptsInspectorAction(generation) else { return }
        session.apply(effect: effect, profile: profile)
    }
    private var current: String {
        switch session.state.sampling.effect {
        case .original: return String(localized: "原色")
        case .gray: return String(localized: "灰度")
        case .proof: return session.state.sampling.profile?.deletingPathExtension().lastPathComponent ?? "ICC"
        }
    }
    var body: some View {
        HStack {
            if !compact {
                Text("预览效果")
                Spacer()
            }
            Menu {
                Button("原色") { apply(.original) }
                Button("灰度") { apply(.gray) }
                Divider()
                Menu("ICC 软打样") {
                    ForEach(profiles, id: \.self) { path in
                        Button(path.deletingPathExtension().lastPathComponent) {
                            apply(.proof, profile: path)
                        }
                    }
                    Divider()
                    Button("选择其他配置…") { session.chooseProfile(generation: generation) }
                }
            } label: { Text(current).lineLimit(1).truncationMode(.middle) }
            .accessibilityLabel(String(localized: "预览效果 · ") + current)
            .help(current)
            .frame(width: compact ? 99 : 143, alignment: .trailing)
        }.task {
            if let availableProfiles { profiles = availableProfiles; return }
            let result = await Task.detached(priority: .utility) { PinColorSync.installed }.value
            if !Task.isCancelled { profiles = result }
        }
    }
}

struct PinInspector: View {
    @ObservedObject var session: PinSession
    private let profiles: [URL]?
    private let generation: Int
    private var active: Bool { session.acceptsInspectorAction(generation) }
    private var settings: PinSampling { session.state.sampling }

    init(session: PinSession, profiles: [URL]? = nil) {
        self.session = session
        self.profiles = profiles
        // AppKit may deliver an old control's target/action after the host
        // has been replaced, even when the user has returned to this pin.
        generation = session.samplingGeneration
    }

    private func setting<Value: Equatable>(_ key: WritableKeyPath<PinSampling, Value>,
                                           changed: @escaping () -> Void = {}) -> Binding<Value> {
        Binding(get: { settings[keyPath: key] }, set: { value in
            // Segmented controls may call their setter during SwiftUI layout.
            // Recheck ownership after that transaction before publishing.
            Task { @MainActor in
                guard active, settings[keyPath: key] != value else { return }
                session.state.sampling[keyPath: key] = value
                changed()
            }
        })
    }

    // Reselecting a marker, nudging it or deleting a non-final point can keep the same row number.
    // Both independently scrollable views still need to reveal that row.
    private struct Selection: Equatable {
        let index: Int
        let point: PinSample
        let count: Int
        let revision: Int
        var swatch: Int?
    }

    private struct ScrollTarget: Equatable {
        let selection: Selection?
        let viewport: CGSize
    }

    private var selection: Selection? {
        let index = settings.selected
        guard settings.points.indices.contains(index) else { return nil }
        return Selection(index: index, point: settings.points[index], count: settings.points.count,
                         revision: session.sampleSelectionRevision)
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 9) {
                if let thumb = session.referenceThumbnail {
                    Image(decorative: thumb, scale: 2).resizable().scaledToFill().frame(width: 40, height: 38)
                        .clipShape(RoundedRectangle(cornerRadius: 7))
                        .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(.primary.opacity(0.09)))
                }
                VStack(alignment: .leading, spacing: 3) {
                    Text(session.title).font(.headline).lineLimit(1)
                    Text(session.sourceName).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                        .truncationMode(.middle).help(String(localized: "源配置 · ") + session.sourceName)
                        .accessibilityLabel(String(localized: "源配置 · ") + session.sourceName)
                }
                Spacer(minLength: 0)
                PinEffectPicker(session: session, compact: true, availableProfiles: profiles, generation: generation)
            }
            HStack {
                if session.previewPending {
                    ProgressView().controlSize(.small).accessibilityLabel("正在准备取色")
                }
                Text("取色来源").foregroundStyle(.secondary)
                Spacer()
                Picker("取色来源", selection: setting(\.original) { session.render() }) {
                    Text("当前预览").tag(false)
                    Text("原图").tag(true)
                }.labelsHidden().pickerStyle(.segmented)
            }
            Divider()
            HStack(spacing: 5) {
                Text("取色点").fontWeight(.medium)
                Text(settings.points.count, format: .number).monospacedDigit().foregroundStyle(.secondary)
                Spacer(minLength: 2)
                Picker("格式", selection: setting(\.format)) {
                    Text("HEX").tag(PinColorFormat.hex)
                    Text("RGB").tag(PinColorFormat.rgb)
                }.labelsHidden().frame(width: 66).controlSize(.small)
                ToolbarIconButton(settings.visible ? String(localized: "隐藏全部取色点") : String(localized: "显示全部取色点"),
                          settings.visible ? "eye" : "eye.slash") { if active { session.state.sampling.visible.toggle() } }
                ToolbarIconButton(String(localized: "删除所选取色点"), "trash") { if active { session.deleteSample() } }
                    .disabled(settings.points.isEmpty || !session.canUseColors)
            }
            if settings.points.isEmpty {
                VStack(spacing: 5) {
                    Image(systemName: "eyedropper").font(.title2).foregroundStyle(.secondary)
                    Text("点按贴图添加取色点").font(.callout)
                    Text("方向键微调 · 按住 ⌥ 移动或缩放贴图").font(.caption).foregroundStyle(.secondary)
                }.frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                let points = settings.points
                let selected = selection
                GeometryReader { proxy in
                    ScrollViewReader { reader in
                        ScrollView {
                            LazyVStack(spacing: 2) {
                                ForEach(points.indices, id: \.self) { i in
                                    row(i, points[i]).id(i)
                                }
                            }
                        }
                        .task(id: ScrollTarget(selection: selected, viewport: proxy.size)) {
                            guard let index = selected?.index else { return }
                            await Task.yield()
                            if !Task.isCancelled { reader.scrollTo(index, anchor: .center) }
                        }
                    }
                }.frame(minHeight: 54)
            }
            Divider()
            palette
        }
        .padding(14)
    }

    private func row(_ index: Int, _ point: PinSample) -> some View {
        let color = session.canUseColors ? session.raster?.color(at: point) : nil
        let value = color?.pinString(settings.format)
        return HStack(spacing: 7) {
            Button {
                guard active, settings.points.indices.contains(index), settings.points[index] == point else { return }
                session.select(index)
            } label: {
                HStack(spacing: 9) {
                    Text("\(index + 1)").font(.caption).monospacedDigit().foregroundStyle(.secondary).frame(minWidth: 18)
                    RoundedRectangle(cornerRadius: 5).fill(color?.swatch ?? .clear)
                        .frame(width: 25, height: 24).overlay(RoundedRectangle(cornerRadius: 5).stroke(.primary.opacity(0.12)))
                        .overlay {
                            if color == nil { Image(systemName: "line.diagonal").foregroundStyle(.secondary) }
                        }
                    Text(value ?? String(localized: "不可取样")).font(.system(.callout, design: .monospaced)).lineLimit(1)
                        .minimumScaleFactor(0.85)
                    Spacer(minLength: 0)
                }
                .contentShape(Rectangle())
            }.buttonStyle(.plain)
            .disabled(!session.canUseColors)
            .accessibilityAddTraits(settings.selected == index ? .isSelected : [])
            .accessibilityLabel("取色点 \(index + 1)")
            .accessibilityValue(value ?? String(localized: "不可取样"))
            .accessibilityHint("方向键可微调取色位置")
            .help("坐标 \(point.x), \(point.y) · 方向键微调")
            ToolbarIconButton(String(localized: "复制取色点 \(index + 1) · ") + (value ?? String(localized: "不可取样")), "doc.on.doc") {
                if active { PinColorCopy.sample(index, point).copy(in: session) }
            }.disabled(value == nil)
        }
        .padding(.horizontal, 6).padding(.vertical, 3)
        .background(settings.selected == index ? Color.accentColor.opacity(0.15) : .clear, in: RoundedRectangle(cornerRadius: 7))
    }

    // Unavailable samples keep their row numbers but are omitted from the
    // manual strip and its PNG. Never highlight the next valid colour instead.
    private var swatchSelection: Selection? {
        guard !settings.automatic, !session.choosingRegion, session.canUseColors,
              var current = selection, let raster = session.raster,
              raster.color(at: current.point) != nil else { return nil }
        current.swatch = settings.points.prefix(current.index).count { raster.color(at: $0) != nil }
        return current
    }

    private func swatch(_ i: Int, colors: [CaptureColor], selected: Bool) -> some View {
        let color = colors[i]
        return Button {
            if active { PinColorCopy.swatch(i, color).copy(in: session) }
        } label: {
            Rectangle().fill(color.swatch)
                .overlay(alignment: .leading) {
                    if i > 0, colors[i - 1] == color {
                        Color.primary.opacity(0.20).frame(width: 1)
                    }
                }
                .overlay {
                    if selected, colors.count > 1 {
                        RoundedRectangle(cornerRadius: 4).strokeBorder(.black.opacity(0.72), lineWidth: 3)
                            .overlay(RoundedRectangle(cornerRadius: 3).strokeBorder(.white, lineWidth: 1).padding(1))
                            .padding(2)
                    }
                }
        }
        .buttonStyle(.plain).help(color.pinString(settings.format))
        .accessibilityAddTraits(selected ? .isSelected : [])
        .accessibilityLabel(String(localized: "复制色块 \(i + 1) ") + color.pinString(settings.format))
    }

    private var palette: some View {
        let colors = session.choosingRegion ? [] : session.palette
        let selected = swatchSelection
        return VStack(alignment: .leading, spacing: 6) {
            HStack {
                Picker("色板来源", selection: setting(\.automatic) {
                    session.dragBox = nil
                    session.choosingRegion = false
                    session.refreshPalette()
                }) {
                    Text("手选色板").tag(false)
                    Text("自动色板").tag(true)
                }.labelsHidden().pickerStyle(.segmented)
                Spacer(minLength: 0)
                Button(String(localized: "复制 ") + settings.format.rawValue, systemImage: "doc.on.doc") {
                    if active { PinColorCopy.palette.copy(in: session) }
                }.controlSize(.small).buttonStyle(.bordered).disabled(colors.isEmpty)
                    .help(String(localized: "复制全部 \(settings.format.rawValue) 色值"))
            }
            if settings.automatic {
                HStack {
                    Button("全图") {
                        guard active, session.canUseColors, settings.automatic else { return }
                        session.state.sampling.region = nil
                        session.dragBox = nil
                        session.choosingRegion = false
                        session.refreshPalette()
                    }
                    Spacer()
                    Button(session.choosingRegion ? "取消框选" : settings.region == nil ? "框选提色" : "重新框选") {
                        guard active, session.canUseColors, settings.automatic else { return }
                        session.dragBox = nil
                        session.choosingRegion.toggle()
                        session.owner?.hideLoupe()
                    }
                }.controlSize(.small).disabled(!session.canUseColors)
            }
            GeometryReader { proxy in
                if colors.isEmpty {
                    let reason = session.choosingRegion ? String(localized: "拖动贴图选择提色范围") : String(localized: "没有可用颜色")
                    Text(session.previewPending ? String(localized: "正在准备颜色…") : reason)
                        .foregroundStyle(.secondary).font(.caption)
                        .frame(maxWidth: .infinity, maxHeight: .infinity).background(.quaternary)
                } else {
                    let width = max(26, proxy.size.width / CGFloat(colors.count))
                    ScrollViewReader { reader in
                        ScrollView(.horizontal, showsIndicators: false) {
                            LazyHStack(spacing: 0) {
                                ForEach(colors.indices, id: \.self) { i in
                                    swatch(i, colors: colors, selected: selected?.swatch == i)
                                        .frame(width: width, height: proxy.size.height).id(i)
                                }
                            }
                        }
                        .id(settings.automatic)
                        .task(id: ScrollTarget(selection: selected, viewport: proxy.size)) {
                            guard let index = selected?.swatch, width * CGFloat(colors.count) > proxy.size.width else { return }
                            await Task.yield()
                            if !Task.isCancelled { reader.scrollTo(index, anchor: .center) }
                        }
                    }
                }
            }.frame(height: 38)
                .background(Color(nsColor: .controlBackgroundColor))
                .clipShape(RoundedRectangle(cornerRadius: 7))
                .overlay(RoundedRectangle(cornerRadius: 7).strokeBorder(.primary.opacity(0.09)).allowsHitTesting(false))
            HStack {
                Text(session.colorSource + " · " + (settings.automatic ? settings.region == nil ? String(localized: "全图") : String(localized: "选区") : String(localized: "手选")))
                Spacer()
                Text("\(colors.count) 色 · sRGB").monospacedDigit()
            }.font(.caption).foregroundStyle(.secondary)
            HStack {
                Toggle("附带 HEX", isOn: setting(\.labelPalette)).controlSize(.small)
                Spacer()
                Button("复制色板图片") {
                    if active && session.canUseColors && !session.choosingRegion { session.copyPalette() }
                }.disabled(colors.isEmpty)
                ToolbarIconButton(String(localized: "另存色板 PNG"), "square.and.arrow.down") {
                    if active && session.canUseColors && !session.choosingRegion { session.exportPNG(palette: true) }
                }.disabled(colors.isEmpty)
            }
        }
    }
}

struct PinLoupe: View {
    let raster: PinRaster
    let point: PinSample
    let source: String

    var body: some View {
        let current = raster.color(at: point)
        VStack(spacing: 6) {
            Canvas { context, _ in
                for row in 0..<11 {
                    for col in 0..<11 {
                        let sample = PinSample(x: point.x + col - 5, y: point.y + row - 5)
                        let rect = CGRect(x: col * 12, y: row * 12, width: 12, height: 12)
                        let color = raster.color(at: sample)?.swatch ?? ((row + col).isMultiple(of: 2) ? .gray : .white)
                        context.fill(Path(rect), with: .color(color))
                    }
                }
                var grid = Path()
                for i in 1..<11 {
                    let position = CGFloat(i * 12)
                    grid.move(to: CGPoint(x: position, y: 0))
                    grid.addLine(to: CGPoint(x: position, y: 132))
                    grid.move(to: CGPoint(x: 0, y: position))
                    grid.addLine(to: CGPoint(x: 132, y: position))
                }
                context.stroke(grid, with: .color(.black.opacity(0.4)), lineWidth: 0.5)
                let center = Path(CGRect(x: 60, y: 60, width: 12, height: 12))
                context.stroke(center, with: .color(.black), lineWidth: 4)
                context.stroke(center, with: .color(.white), lineWidth: 2)
                if current == nil {
                    // A single gray tile of the checkerboard can otherwise
                    // look like a valid sample, especially on a gray preview.
                    var slash = Path()
                    slash.move(to: CGPoint(x: 61, y: 71))
                    slash.addLine(to: CGPoint(x: 71, y: 61))
                    context.stroke(slash, with: .color(.black), lineWidth: 3)
                    context.stroke(slash, with: .color(.white), lineWidth: 1)
                }
            }
            .frame(width: 132, height: 132).clipShape(Circle()).overlay(Circle().stroke(.white, lineWidth: 2))
            .shadow(radius: 6, y: 2)
            VStack(spacing: 2) {
                Text(current?.hex ?? String(localized: "不可取样")).font(.system(.body, design: .monospaced, weight: .semibold))
                // Keep the origin and all three channel positions fixed while
                // moving between pixels with one- and three-digit components.
                let channels = current?.bytes.map { String(format: "%3ld", $0) }.joined(separator: " ")
                Text(source + (channels.map { " · " + $0 } ?? ""))
                    .font(.system(.caption, design: .monospaced)).lineLimit(1).minimumScaleFactor(0.85)
            }.frame(width: 148).padding(.vertical, 6)
                .floatingGlass(radius: 14, interactive: false)
                .accessibilityElement(children: .combine)
                .accessibilityLabel(source + " · sRGB")
                .accessibilityValue(current.map { $0.hex + "，" + $0.pinString(.rgb) } ?? String(localized: "不可取样"))
        }
    }
}
