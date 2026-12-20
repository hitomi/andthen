import AppKit
import SwiftUI

/// File references must opt into path-text actions explicitly. A single
/// movie has its own direct pin action, which uses the video itself.
struct ClipboardPathActions: View {
    let files: [String]
    let command: (ContentAction) -> () -> Void

    var body: some View {
        if PinController.singleVideo(in: files) == nil {
            Button("贴出路径", systemImage: "pin", action: command(.pin))
        }
        Button("用 AI 处理路径文本…", action: command(.chooseAI))
        Button("对路径运行脚本…", action: command(.chooseScript))
        Button("用路径生成二维码…", action: command(.qr))
    }
}

struct ContentChoices: View {
    let value: PasteContent
    let suggestion: ContentSuggestion?
    private let command: (ContentAction) -> () -> Void

    init(value: PasteContent, suggestion: ContentSuggestion?,
         action: @escaping (ContentAction) -> Void) {
        self.value = value
        self.suggestion = suggestion
        command = { choice in { action(choice) } }
    }

    init(input: InputCoordinator, item: LibraryItem, suggestion: ContentSuggestion?) {
        self.value = PasteContent(text: item.text)
        self.suggestion = suggestion
        command = { input.historyCommand($0, for: item) }
    }

    @ViewBuilder var body: some View {
        switch suggestion {
        case .link(let url), .mail(let url):
            Button(url.scheme == "mailto" ? "撰写邮件" : "打开网址", action: command(.open(url)))
                .help(value.text)
        case .rgb(let rgb):
            Button("复制 RGB", action: command(.copyText(rgb))).help(rgb)
        case .time(let date):
            Text(ContentSuggestion.timestampPreview(date, source: value.text))
                .font(.callout.monospacedDigit()).textSelection(.enabled)
        case .script, nil:
            EmptyView()
        }
    }
}

/// The host measures without a proposed width. Give ViewThatFits the screen
/// limit during that first pass and return the size of the row it chose.
struct InputRowSize: Layout {
    let width: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        subviews[0].sizeThatFits(ProposedViewSize(width: width, height: nil))
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        subviews[0].place(at: bounds.origin, anchor: .topLeading, proposal: ProposedViewSize(width: width, height: nil))
    }
}

struct SelectionBar: View {
    let input: InputCoordinator
    let source: ContentSource
    let choices: FollowUpList
    let availableWidth: CGFloat
    private let special: Bool
    private let peek: Bool
    private let suggestion: ContentSuggestion?
    private let preview: String
    @State private var expanded = false

    init(input: InputCoordinator, source: ContentSource, choices: [FollowUpAction]? = nil, availableWidth: CGFloat = 640) {
        self.input = input
        self.source = source
        self.availableWidth = availableWidth
        special = input.mode == .special
        peek = input.mode == .peek
        let detected = source.value.isText ? ContentSuggestion.detect(source.value.text) : nil
        let list = choices.map { FollowUpList(toolbar: $0) } ?? input.followUps
        self.choices = list.applicable(to: source.value, suggestion: detected)
        if case .script = detected { suggestion = nil } else { suggestion = detected }
        preview = special ? Self.summary(source.value) : ""
    }

    static func summary(_ value: PasteContent) -> String {
        LibraryItem.fileSummary(value.files) ?? LibraryItem.inputSummary(value.summary, limit: 80)
    }

    private func act(_ action: ContentAction) { input.dispatch(action, source) }

    @ViewBuilder private func symbol(_ title: String, _ name: String, action: @escaping () -> Void) -> some View {
        ToolbarIconButton(title, name, action: action)
    }

    private func status(symbolOnly: Bool) -> some View {
        HStack(spacing: 5) {
            Image(systemName: "checkmark.circle.fill").foregroundStyle(.tint)
            if !symbolOnly { Text("已复制").foregroundStyle(.secondary) }
        }
        .padding(.leading, symbolOnly ? 0 : 6).accessibilityElement(children: .ignore).accessibilityLabel("已复制")
    }

    private func receipt(compact: Bool, symbolOnly: Bool) -> some View {
        let color = ContentSuggestion.hexColor(source.value.text)
        let extra: CGFloat = source.value.image != nil ? 30 : color != nil ? 20 : 0
        let reserve: CGFloat = (symbolOnly ? 155 : 204) + extra
        let summaryWidth = compact ? max(20, min(128, availableWidth - reserve)) : (symbolOnly ? 74 : 128)
        return Button { expanded.toggle() } label: {
            HStack(spacing: 5) {
                if let color {
                    Circle().fill(Color(nsColor: color)).frame(width: 15, height: 15)
                        .overlay(Circle().strokeBorder(.primary.opacity(0.12)))
                }
                if let bytes = source.value.image {
                    let shape = RoundedRectangle(cornerRadius: 5, style: .continuous)
                    LibraryThumbnail(bytes: bytes, maxPixels: 72, fill: true)
                        .frame(width: 24, height: 22)
                        .background(.quaternary, in: shape)
                        .clipShape(shape)
                        .overlay(shape.strokeBorder(.primary.opacity(0.12)))
                }
                if !symbolOnly || source.value.image == nil {
                    Text(verbatim: preview).truncationMode(.middle)
                        .frame(maxWidth: summaryWidth, alignment: .leading)
                }
            }.padding(.horizontal, 4)
        }
        .help("预览本次复制内容").accessibilityLabel("预览本次复制内容，\(preview)")
        .popover(isPresented: $expanded) {
            if let bytes = source.value.image {
                LibraryThumbnail(bytes: bytes, maxPixels: 720)
                    .frame(width: max(1, min(320, availableWidth - 32)), height: 200).padding(12)
            } else {
                ScrollView {
                    ClipboardTextPreview(text: source.value.text, height: 180)
                        .lineLimit(nil)
                        .fixedSize(horizontal: false, vertical: true)
                        .frame(maxWidth: .infinity, alignment: .leading)
                }.frame(width: max(1, min(320, availableWidth - 32))).frame(idealHeight: 80, maxHeight: 190)
                    .padding(14)
            }
        }
    }

    private func more(_ buttons: FollowUpButtons, recommendations: Bool) -> some View {
        ToolbarMenu(String(localized: "更多")) {
            if !recommendations, suggestion != nil {
                ContentChoices(value: source.value, suggestion: suggestion, action: act)
            }
            if suggestion?.destination != nil { Button("复制地址") { act(.copyText(source.value.text)) } }
            if case .rgb = suggestion { Button("复制 HEX") { act(.copyText(source.value.text)) } }
            if source.value.image != nil {
                if !peek || !recommendations { Button("识别文字") { act(.ocr) } }
                if !recommendations { Button("识别二维码") { act(.qr) } }
            }
            if source.value.files.isEmpty {
                buttons.overflow
                if source.value.isText {
                    Button("生成二维码…") { act(.qr) }
                    Button("保存为笔记") { act(.note) }
                }
            } else {
                Button("复制路径") { act(.copyText(source.value.files.joined(separator: "\n"))) }
                ClipboardPathActions(files: source.value.files) { action in { act(action) } }
            }
            if special && !recommendations { Button("历史详情…") { act(.history) } }
            if input.canDisableSelection {
                Divider()
                Button("在此应用关闭划词气泡") { input.dismissBubble(source, exclude: true) }
            }
        }
    }

    private func row(recommendations: Bool, shown: Int, symbolOnly: Bool = false) -> some View {
        HStack(spacing: 4) {
            if special {
                status(symbolOnly: symbolOnly)
                receipt(compact: !recommendations, symbolOnly: symbolOnly)
                Divider().frame(height: 18)
            } else {
                symbol(String(localized: "复制"), "doc.on.doc") { act(.copy) }
            }
            if source.value.files.isEmpty {
                symbol(String(localized: "贴屏"), "pin") { act(.pin) }
            } else if PinController.singleVideo(in: source.value.files) != nil {
                symbol(String(localized: "贴视频"), "pin") { act(.pin) }
            }
            if recommendations {
                if !special, let color = ContentSuggestion.hexColor(source.value.text) {
                    Circle().fill(Color(nsColor: color)).frame(width: 15, height: 15)
                }
                ContentChoices(value: source.value, suggestion: suggestion, action: act)
                if source.value.image != nil {
                    if peek { symbol(String(localized: "识别文字"), "text.viewfinder") { act(.ocr) } }
                    symbol(String(localized: "识别二维码"), "qrcode.viewfinder") { act(.qr) }
                }
            }
            let buttons = FollowUpButtons(input: input, list: choices, shown: shown) { action in { act(action) } }
            if shown > 0 && !choices.toolbar.isEmpty {
                Divider().frame(height: 18).padding(.horizontal, 2)
                buttons
            }
            if special && recommendations { symbol(String(localized: "历史详情"), "clock.arrow.circlepath") { act(.history) } }
            more(buttons, recommendations: recommendations)
            if special { symbol(String(localized: "关闭"), "xmark") { input.dismissBubble(source) } }
        }.fixedSize()
    }

    var body: some View {
        InputRowSize(width: max(1, availableWidth - 14)) {
            ViewThatFits(in: .horizontal) {
                if choices.toolbar.count >= 4 {
                    row(recommendations: true, shown: 4)
                    if special { row(recommendations: true, shown: 4, symbolOnly: true) }
                }
                if choices.toolbar.count >= 3 { row(recommendations: true, shown: 3) }
                row(recommendations: true, shown: 2)
                if choices.toolbar.count > 1 { row(recommendations: true, shown: 1) }
                if suggestion != nil { row(recommendations: true, shown: 0) }
                if !choices.toolbar.isEmpty { row(recommendations: false, shown: 2) }
                if choices.toolbar.count > 1 { row(recommendations: false, shown: 1) }
                row(recommendations: false, shown: 0)
                if special { row(recommendations: false, shown: 0, symbolOnly: true) }
            }
        }
        .buttonStyle(FloatingActionStyle(minimumHeight: 30)).font(.system(size: 13, weight: .medium)).lineLimit(1)
        .padding(.horizontal, 7).padding(.vertical, 5)
        .floatingToolbar(radius: 20)
    }
}
