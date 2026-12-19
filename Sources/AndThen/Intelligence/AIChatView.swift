import AppKit
import ImageIO
import SwiftUI
import UniformTypeIdentifiers

private extension EnvironmentValues {
    @Entry var aiVolumeGeneration: UInt64 = 0
}

@MainActor
struct AIChatView: View {
    @ObservedObject var controller: AIController
    let item: LibraryItem?
    var draftID: UUID? = nil
    var volumeGeneration: UInt64 = 0

    var body: some View {
        if item != nil || draftID != nil, let session = controller.session(item: item, draftID: draftID) {
            AISessionView(controller: controller, session: session, embedded: true).id(session.id)
                .environment(\.aiVolumeGeneration, volumeGeneration)
        } else if item != nil {
            ContentUnavailableView(
                "无法读取会话", systemImage: "exclamationmark.bubble", description: Text("已保留原记录，请检查资料库。"))
        } else {
            ContentUnavailableView {
                Label("选择会话或开始新对话", systemImage: "bubble.left.and.bubble.right")
            } actions: {
                Button("新建对话") { controller.onOpen?(controller.newDraft()) }
            }
        }
    }
}

@MainActor
struct AISessionView: View {
    @ObservedObject var controller: AIController
    @ObservedObject var session: AISession
    var embedded = false
    @State private var details = false
    @State private var following = true
    @FocusState private var composerFocused: Bool
    private var target: AITarget? { controller.settings.target(session.targetID) }
    // Retrying uses the original service; the next question may use another.
    var displayedTarget: AITarget? {
        if let last = session.history.last, last.status == .running { return last.target }
        return target
    }
    private var isDraft: Bool { session.conversation == nil }

    var body: some View {
        let problem = controller.blockingReason(session)
        ZStack {
            VStack(spacing: 0) {
                header
                Divider()
                Group {
                    if isDraft {
                        AIInputView(controller: controller, session: session).disabled(session.busy)
                    } else {
                        thread
                    }
                }
                .overlay(alignment: .top) {
                    if session.unsaved {
                        FloatingFeedback(text: session.error ?? String(localized: "回答尚未写入资料库。"), action: String(localized: "重试保存"),
                                         perform: { controller.checkpoint(session) }).padding(12)
                    }
                }
                .floatingFeedback(feedback(problem), progress: preparing)
                composer(problem)
            }.disabled(session.review != nil || details)
            if let plan = session.review {
                AIReviewView(
                    controller: controller, session: session, plan: plan,
                    close: {
                        if session.review?.id == plan.id { controller.cancelReview(session) }
                    })
                    .id(plan.id)
            } else if details {
                AIReviewView(controller: controller, session: session, plan: nil, close: { details = false })
            }
        }
        .frame(minWidth: 300, minHeight: 290)
        .onChange(of: session.question) { _, _ in
            if !session.quick { controller.updateDrafts() }
        }
        .onChange(of: session.fields) { _, _ in if !session.quick { controller.updateDrafts() } }
        .onChange(of: session.review?.id) { _, new in
            if new != nil {
                details = false
                composerFocused = false
            }
        }
        .onExitCommand {
            if session.review != nil {
                controller.cancelReview(session)
            } else if details {
                details = false
            } else if !embedded {
                NSApp.keyWindow?.performClose(nil)
            }
        }
    }

    private var header: some View {
        HStack(spacing: 8) {
            Text(session.title).font(.headline).lineLimit(1)
                .frame(minWidth: 52, alignment: .leading).layoutPriority(-1).help(session.title)
            Spacer(minLength: 2)
            if controller.settings.targets.isEmpty {
                Button("设置 AI…") { controller.onSettings?() }
            } else {
                Menu {
                    ForEach(controller.settings.targets) { model in
                        Button {
                            controller.switchModel(session, to: model.id)
                        } label: {
                            Label(
                                model.label + " · " + model.model.capability,
                                systemImage: target?.id == model.id ? "checkmark" : "cpu")
                        }
                    }
                    Divider()
                    Button("设置 AI…") { controller.onSettings?() }
                } label: {
                    Text(displayedTarget?.label ?? String(localized: "选择模型")).lineLimit(1).truncationMode(.middle)
                }.fixedSize(horizontal: false, vertical: true).frame(maxWidth: 190).disabled(session.busy)
                    .help(displayedTarget.map { $0.label + " · " + $0.address + " · " + $0.model.capability } ?? String(localized: "选择模型"))
            }
            Button {
                details = true
            } label: {
                Image(systemName: "info.circle")
            }.help("会话详情与上下文")
            if !embedded {
                Button {
                    controller.expand(session)
                } label: {
                    Image(systemName: "arrow.up.right.square")
                }
                .disabled(session.input.onAbandon != nil)
                .help(session.input.onAbandon == nil ? "展开完整对话" : "发送截图后可展开完整对话")
            }
        }.buttonStyle(.borderless)
            .padding(.horizontal, 14).padding(.vertical, 12)
            .padding(.leading, embedded ? 0 : 64)
    }

    private var thread: some View {
        ScrollViewReader { scroll in
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    // Keep the actively growing answer outside the lazy stack.
                    // Its estimated height otherwise changes the visible offset.
                    let history = session.history
                    if history.count > 1 {
                        LazyVStack(alignment: .leading, spacing: 20) {
                            ForEach(history.dropLast()) { turn in
                                turnView(turn, scroll: scroll)
                            }
                        }
                    }
                    if let last = history.last {
                        turnView(last, scroll: scroll).id(last.id)
                    }
                    // The stack's spacing supplies the bottom inset. Extra padding
                    // below this target looks like a manual scroll away from the end.
                    Color.clear.frame(height: 1).id("bottom")
                }.frame(maxWidth: 750).padding([.top, .horizontal], 16).frame(maxWidth: .infinity)
            }
            .onAppear { scroll.scrollTo("bottom", anchor: .bottom) }
            .onScrollPhaseChange { _, phase, _ in
                if phase == .interacting || phase == .tracking { following = false }
            }
            .onScrollGeometryChange(for: ScrollGeometry.self) { $0 } action: { old, new in
                // TextKit can finish measuring a long answer after the first
                // lazy-stack layout. Follow actual growth, not token counts.
                if old.contentSize != new.contentSize || old.containerSize != new.containerSize {
                    if following && new.visibleRect.maxY < new.contentSize.height - 1 {
                        scroll.scrollTo("bottom", anchor: .bottom)
                    }
                } else {
                    following = new.visibleRect.maxY >= new.contentSize.height - 12
                }
            }
            .onChange(of: session.history.last?.id) { _, _ in
                following = true
                scroll.scrollTo("bottom", anchor: .bottom)
            }
        }
    }

    private func turnView(_ turn: AITurn, scroll: ScrollViewProxy) -> some View {
        AITurnView(controller: controller, session: session, turn: turn) {
            following = true
            composerFocused = true
            scroll.scrollTo("bottom", anchor: .bottom)
        }
    }

    private func submit() {
        guard !session.busy else { return }
        following = true
        controller.request(session)
    }
    private var preparing: Bool { session.busy && session.history.last?.status != .running }

    private func feedback(_ problem: String?) -> String? {
        if session.unsaved { return nil }
        if preparing { return String(localized: "正在处理本地输入") }
        let issue = [String(localized: "请输入追问。"), String(localized: "缺少问题，请补充后再发送。")].contains(problem ?? "") ? nil : problem
        return session.error ?? controller.issue ?? issue
    }

    private func composer(_ problem: String?) -> some View {
        VStack(spacing: 7) {
            if !session.excluded.isEmpty {
                Button("已排除 \(session.excluded.count) 轮上下文 · 调整") { details = true }
                    .buttonStyle(.link).font(.caption)
            }
            HStack(alignment: .bottom, spacing: 10) {
                if isDraft && !session.template.fields.contains(.input) {
                    Text(session.question.aiTrimmed.isEmpty ? "按模板发送" : "此模板不使用问题，已保留为追问草稿")
                        .font(.callout).foregroundStyle(.secondary).padding(.vertical, 6)
                        .frame(maxWidth: .infinity, alignment: .leading)
                } else {
                    TextField(isDraft ? "输入问题…" : "继续追问…", text: $session.question, axis: .vertical)
                        .textFieldStyle(.plain).lineLimit(1...6).focused($composerFocused)
                        .padding(.vertical, 6)
                        .disabled(session.busy && isDraft)
                        .onKeyPress(keys: [.return]) { event in
                            guard !event.modifiers.contains(.shift),
                                (NSApp.keyWindow?.firstResponder as? NSTextView)?.hasMarkedText() != true
                            else { return .ignored }
                            if !session.busy { submit() }
                            return .handled
                        }
                }
                if session.busy {
                    Button {
                        controller.stop(session)
                    } label: {
                        Image(systemName: "stop.circle.fill").font(.title)
                    }
                    .buttonStyle(.plain).help("停止生成").accessibilityLabel("停止生成")
                } else {
                    Button {
                        submit()
                    } label: {
                        Image(systemName: "arrow.up.circle.fill").font(.title).foregroundStyle(Color.accentColor)
                    }
                    .buttonStyle(.plain).disabled(problem != nil || session.unsaved)
                    .help(session.unsaved ? String(localized: "请先重试保存") : problem ?? String(localized: "发送")).accessibilityLabel("发送")
                }
            }.padding(.leading, 12).padding(.trailing, 6).padding(.vertical, 5)
                .floatingGlass(radius: 20, interactive: false)
                .overlay {
                    if composerFocused {
                        RoundedRectangle(cornerRadius: 20).strokeBorder(Color.accentColor.opacity(0.55), lineWidth: 1.5)
                            .allowsHitTesting(false)
                    }
                }
        }.padding(12)
    }
}

private struct AIInputView: View {
    @ObservedObject var controller: AIController
    @ObservedObject var session: AISession
    private var template: AITemplate { session.template }
    private var input: AIInput { session.input }
    private var preview: String {
        (try? template.expand(
            values: session.values(language: controller.settings.language), images: input.images, arguments: session.arguments, preview: true))?
            .text
            ?? ""
    }
    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 16) {
                HStack {
                    Menu {
                        Button("自由提问") { controller.choose(.free(input), for: session) }
                        ForEach(controller.applicable(input)) { item in
                            Button {
                                controller.choose(item, for: session)
                            } label: {
                                Label(item.displayName, systemImage: item.pinned ? "pin.fill" : "text.quote")
                            }
                        }
                    } label: {
                        Label(template.displayName, systemImage: "text.quote")
                    }
                    .fixedSize(horizontal: false, vertical: true)
                    Button("管理模板…") { controller.onManageTemplates?() }.buttonStyle(.link)
                }
                if !template.isFree {
                    Text(template.body).font(.callout).foregroundStyle(.secondary).textSelection(.enabled)
                }
                if let text = input.text {
                    GroupBox {
                        Text(text).frame(maxWidth: .infinity, alignment: .leading).textSelection(.enabled)
                    } label: {
                        Label(input.originLabel, systemImage: "doc.plaintext")
                    }
                }
                if !input.images.isEmpty {
                    AIImagesView(
                        controller: controller, images: input.images,
                        purpose: template.fields.contains(.image) ? String(localized: "按此顺序发送") : String(localized: "本轮不发送图片"),
                        edit: session.input.beforeSend == nil ? replaceImages : nil)
                }
                if input.beforeSend == nil {
                    HStack {
                        Button("添加图片…") { pickImages() }
                        if input.text == nil { Button("粘贴文字") { controller.pasteText(in: session) } }
                    }
                }
                ParameterFields(definitions: template.inputs(language: controller.settings.language),
                                values: $session.arguments)
                ForEach(template.fields, id: \.rawValue) { field in
                    switch field {
                    case .text where input.text == nil: fieldEditor(field, multiple: true)
                    case .language: fieldEditor(field)
                    case .app where input.app == nil: fieldEditor(field)
                    case .url where input.url == nil: fieldEditor(field)
                    case .ocr:
                        Text(input.ocr ?? String(localized: "当前图片没有可用的 OCR 文字。")).textSelection(.enabled)
                    case .clipboard:
                        Label("提交时读取一次剪贴板纯文本，确认后才发送。", systemImage: "doc.on.clipboard")
                            .font(.caption).foregroundStyle(.secondary)
                    default: EmptyView()
                    }
                }
                DisclosureGroup("本次输入预览") {
                    Text(preview).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading).padding(
                        .vertical, 7)
                }
            }.padding(18).frame(maxWidth: 660).frame(maxWidth: .infinity)
        }
    }

    private func fieldEditor(_ field: AITemplate.Field, multiple: Bool = false) -> some View {
        let value = Binding<String>(
            get: { session.fields[field] ?? (field == .language ? controller.settings.language : "") },
            set: { session.fields[field] = $0 })
        return VStack(alignment: .leading, spacing: 5) {
            Text(field.label).font(.caption).foregroundStyle(.secondary)
            TextField(String(localized: "输入\(field.label)"), text: value, axis: multiple ? .vertical : .horizontal)
                .lineLimit(1...8).textFieldStyle(.roundedBorder)
        }
    }
    private func replaceImages(_ images: [AIImage]) {
        session.replaceImages(images)
        controller.updateDrafts()
    }
    private func pickImages() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.png, .jpeg, .gif, .webP, .heic, .tiff]
        panel.allowsMultipleSelection = true
        guard panel.runModal() == .OK else { return }
        let urls = panel.urls
        Task {
            do {
                let selected = try await Task.detached {
                    try urls.map { url in
                        let data = try Data(contentsOf: url)
                        guard CGImageSourceCreateWithData(data as CFData, nil) != nil else {
                            throw AIError(String(localized: "无法读取所选图片。"))
                        }
                        return AIImage(data: data, title: url.lastPathComponent)
                    }
                }.value
                if session.conversation == nil && !session.busy && session.review == nil {
                    replaceImages(input.images + selected)
                }
            } catch { session.error = String(localized: "无法读取所选图片，未更改当前素材。") }
        }
    }
}

private struct AIImagesView: View {
    @Environment(\.aiVolumeGeneration) private var volumeGeneration
    let controller: AIController
    let images: [AIImage]
    var purpose = String(localized: "原始顺序")
    var edit: (([AIImage]) -> Void)?
    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text("\(images.count) 张图片 · \(purpose)").font(.caption).foregroundStyle(.secondary)
            ForEach(images.indices, id: \.self) { i in
                HStack {
                    AIPreviewImage(store: controller.store, image: images[i])
                        // Refresh just the disk-backed preview. Keep the review,
                        // reply selection and conversation scroll position intact.
                        .id(images[i].data == nil ? volumeGeneration : 0)
                    Text("\(i+1). " + images[i].title).lineLimit(1).truncationMode(.middle)
                    Spacer()
                    if let edit {
                        Button {
                            move(i, -1, edit)
                        } label: {
                            Image(systemName: "chevron.up")
                        }.disabled(i == 0).help("前移")
                        Button {
                            move(i, 1, edit)
                        } label: {
                            Image(systemName: "chevron.down")
                        }.disabled(i + 1 == images.count).help("后移")
                        Button {
                            var next = images
                            next.remove(at: i)
                            edit(next)
                        } label: {
                            Image(systemName: "xmark.circle")
                        }.help("移除此图")
                    }
                }.buttonStyle(.borderless)
            }
        }
    }
    private func move(_ index: Int, _ offset: Int, _ edit: ([AIImage]) -> Void) {
        var next = images
        next.swapAt(index, index + offset)
        edit(next)
    }
}

private struct AIPreviewImage: View {
    let store: LibraryStore
    let image: AIImage
    @State private var preview: NSImage?
    @State private var issue: String?
    var body: some View {
        ZStack {
            if let preview {
                Image(nsImage: preview).resizable().scaledToFit()
            } else if let issue {
                Label(issue, systemImage: "externaldrive.badge.xmark").font(.caption).foregroundStyle(.orange)
            } else {
                ProgressView().controlSize(.small)
            }
        }.frame(width: 90, height: 62).background(.quaternary, in: RoundedRectangle(cornerRadius: 7))
            .task(id: image) {
                preview = nil
                issue = nil
                let result = await Task.detached { [store, image] () -> (CGImage?, String?) in
                    guard let bytes = image.data ?? image.id.flatMap({ try? store.image(id: $0) }) else {
                        return (nil, image.offlineLabel(in: store))
                    }
                    guard let source = CGImageSourceCreateWithData(bytes as CFData, nil),
                        let thumbnail = CGImageSourceCreateThumbnailAtIndex(
                            source, 0,
                            [
                                kCGImageSourceCreateThumbnailFromImageAlways: true,
                                kCGImageSourceCreateThumbnailWithTransform: true,
                                kCGImageSourceShouldCacheImmediately: true,
                                kCGImageSourceThumbnailMaxPixelSize: 220,
                            ] as CFDictionary)
                    else { return (nil, String(localized: "无法预览")) }
                    return (thumbnail, nil)
                }.value
                guard !Task.isCancelled else { return }
                if let thumbnail = result.0 {
                    preview = NSImage(cgImage: thumbnail, size: .zero)
                } else {
                    issue = result.1
                }
            }
    }
}

/// Keep a consistent hit target even on narrow transcripts.
private struct ReplyActionStyle: ButtonStyle {
    @Environment(\.isEnabled) private var enabled
    @State private var hovering = false

    func makeBody(configuration: Configuration) -> some View {
        configuration.label.font(.system(size: 13, weight: .medium))
            .frame(width: 28, height: 28)
            .foregroundStyle(enabled && hovering ? .primary : .secondary)
            .background(.primary.opacity(enabled ? (configuration.isPressed ? 0.14 : hovering ? 0.07 : 0) : 0),
                        in: .rect(cornerRadius: 8))
            .contentShape(Rectangle()).onHover { hovering = $0 }
            .opacity(enabled ? 1 : 0.45)
    }
}

private struct AIReplyProgress: View {
    let start: Date
    let waiting: Bool

    var body: some View {
        HStack(spacing: 7) {
            ProgressView().controlSize(.small).accessibilityHidden(true)
            Text(waiting ? "等待服务响应" : "正在生成")
            // Only the elapsed label ticks. The conversation does not need
            // to remeasure every answer while waiting for the first token.
            Text(start, style: .timer).monospacedDigit().foregroundStyle(.secondary)
        }
        .font(.caption)
        .accessibilityElement(children: .combine)
    }
}

private struct AITurnView: View {
    let controller: AIController
    @ObservedObject var session: AISession
    let turn: AITurn
    let onAsk: () -> Void
    @State private var selected = ""
    @State private var hovered = false
    @FocusState private var focused: Bool
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOver
    private var showActions: Bool {
        session.history.last?.id == turn.id || hovered || focused || !selected.isEmpty || voiceOver
    }
    private var content: String { selected.isEmpty ? turn.answer : selected }
    var body: some View {
        let hasAnswer = turn.hasAnswerText
        VStack(alignment: .leading, spacing: 9) {
            if !turn.prompt.images.isEmpty { AIImagesView(controller: controller, images: turn.prompt.images) }
            Text(verbatim: turn.prompt.text).font(.system(size: 14)).lineSpacing(3).textSelection(.enabled)
                .padding(.horizontal, 13).padding(.vertical, 9)
                .background(Color.accentColor.opacity(0.11), in: RoundedRectangle(cornerRadius: 17))
                .frame(maxWidth: .infinity, alignment: .trailing)
            HStack(spacing: 7) {
                Text(turn.target.label).lineLimit(1).truncationMode(.middle).fontWeight(.medium)
                if turn.retryOf != nil { Label("重试", systemImage: "arrow.clockwise").fixedSize() }
                Text(turn.created, format: .dateTime.hour().minute()).monospacedDigit().fixedSize()
            }.font(.caption).foregroundStyle(.secondary)
                .help(turn.target.label + " · " + turn.created.formatted())
            if hasAnswer {
                AIAnswerText(text: turn.answer, selection: $selected).frame(
                    maxWidth: .infinity, alignment: .leading)
            }
            if turn.status == .running {
                AIReplyProgress(start: turn.created, waiting: !hasAnswer)
            } else {
                if turn.status != .complete {
                    Text(turn.failure ?? turn.status.label).font(.callout).foregroundStyle(.secondary)
                }
                HStack(spacing: 3) {
                    if hasAnswer {
                        action(String(localized: "复制"), "doc.on.doc", controller.onCopy)
                        action(String(localized: "贴屏"), "pin", controller.pinAction(for: session))
                        action(String(localized: "存笔记"), "square.and.pencil", controller.onNote)
                        action(String(localized: "脚本"), "chevron.left.forwardslash.chevron.right", controller.onScript)
                        action(String(localized: "生成二维码"), "qrcode", controller.onQR)
                        Button {
                            controller.start(turn.replyInput(selection: selected))
                        } label: {
                            Image(systemName: "text.badge.plus")
                        }
                        .help("用作新输入").accessibilityLabel("用作新输入")
                    }
                    Spacer()
                    Button(action: onAsk) { Image(systemName: "arrowshape.turn.up.left") }
                        .help("追问").accessibilityLabel("追问")
                    Button {
                        controller.request(session, retry: turn)
                    } label: {
                        Image(systemName: "arrow.clockwise")
                    }
                    .disabled(session.busy || session.unsaved).help("按原快照重试").accessibilityLabel("重试")
                }.buttonStyle(ReplyActionStyle()).opacity(showActions ? 1 : 0)
                    .allowsHitTesting(showActions)
            }
        }
        .contentShape(Rectangle())
        .onHover { hovered = $0 }
        .panelKeyboardFocus($focused)
    }
    @ViewBuilder private func action(_ label: String, _ symbol: String, _ callback: ((String) -> Void)?)
        -> some View
    {
        if let callback {
            Button {
                callback(content)
            } label: {
                Image(systemName: symbol)
            }.help(label).accessibilityLabel(label)
        }
    }
}

private struct AIReviewView: View {
    @ObservedObject var controller: AIController
    @ObservedObject var session: AISession
    let plan: AIReview?
    let close: () -> Void

    var body: some View {
        ZStack {
            Color.black.opacity(0.15).ignoresSafeArea().onTapGesture { close() }
            VStack(spacing: 10) {
                HStack {
                    Text(plan?.reason ?? String(localized: "会话详情")).font(.headline)
                    Spacer()
                    Button(action: close) { Image(systemName: "xmark.circle.fill") }.buttonStyle(.plain)
                        .accessibilityLabel("关闭")
                }
                Divider()
                ScrollView {
                    VStack(alignment: .leading, spacing: 12) {
                        if let target = plan?.target ?? controller.settings.target(session.targetID) {
                            Text(target.label).fontWeight(.medium)
                            Text(target.address).font(.system(.caption, design: .monospaced)).textSelection(
                                .enabled)
                        }
                        let template = plan?.template ?? session.template
                        DisclosureGroup(String(localized: "模板 · ") + template.name) { Text(template.body).textSelection(.enabled) }
                        if plan == nil && !session.context.isEmpty {
                            Text("勾选后续追问需要的已完成轮次。原记录和重试快照不变。").font(.caption).foregroundStyle(.secondary)
                        }
                        ForEach(plan?.history ?? session.history) { turn in
                            Divider()
                            if plan == nil && turn.status == .complete {
                                Toggle(
                                    "纳入上下文",
                                    isOn: Binding(
                                        get: { !session.excluded.contains(turn.id) },
                                        set: { included in
                                            if included {
                                                session.excluded.remove(turn.id)
                                            } else {
                                                session.excluded.insert(turn.id)
                                            }
                                        }))
                            }
                            if plan?.foreign.contains(turn.id) == true { Text("新增转发").foregroundStyle(.orange) }
                            Text(
                                turn.target.label + " · " + turn.status.label + " · " + turn.created.formatted()
                            )
                            .font(.caption).foregroundStyle(.secondary)
                            if plan == nil || turn.target.url != plan?.target.url {
                                Text(turn.target.address).font(.system(.caption, design: .monospaced))
                                    .foregroundStyle(.secondary).textSelection(.enabled)
                            }
                            if turn.retryOf != nil { Text("重试 · 原输入快照").font(.caption) }
                            input(turn.prompt)
                            Text(turn.answer).textSelection(.enabled)
                            if let error = turn.failure { Text(error).foregroundStyle(.orange) }
                        }
                        if let plan {
                            Divider()
                            Text(plan.switching ? "切换时预览" : "本轮输入").fontWeight(.medium)
                            input(plan.prompt)
                            if plan.switching {
                                Text("确认后仍可修改，发送时检查最终输入。").font(.caption).foregroundStyle(.secondary)
                            }
                        }
                    }.frame(maxWidth: .infinity, alignment: .leading).padding(.trailing, 8)
                }
                if let plan {
                    Divider()
                    HStack {
                        Spacer()
                        Button("取消", action: close).keyboardShortcut(.cancelAction)
                        Button(plan.switching ? "确认切换" : plan.retryOf == nil ? "确认发送" : "重新生成") {
                            guard session.review?.id == plan.id else { return }
                            controller.confirm(session)
                        }
                        .buttonStyle(.borderedProminent)
                    }
                }
            }.padding(18).frame(maxWidth: 520).floatingGlass(radius: 22, interactive: false)
                .padding(14)
        }
    }
    @ViewBuilder private func input(_ prompt: AIPrompt) -> some View {
        Text(prompt.before).textSelection(.enabled)
        if !prompt.images.isEmpty { AIImagesView(controller: controller, images: prompt.images) }
        if !prompt.after.isEmpty { Text(prompt.after).textSelection(.enabled) }
    }
}

// Native selectable text keeps service replies out of a web context. Strip all links,
// attachments and embedded HTML instead of handing model-provided content to a browser.
struct AIAnswerText: NSViewRepresentable {
    private let source: NSString
    @Binding var selection: String

    init(text: String, selection: Binding<String>) {
        // Native text selection uses literal UTF-16 offsets. Canonically
        // equivalent Swift strings can have different offsets.
        self.source = text as NSString
        self._selection = selection
    }

    func makeCoordinator() -> Coordinator { Coordinator(selection: $selection) }
    func makeNSView(context: Context) -> NSTextView {
        // SwiftUI proposes several widths before placing the view. Tracking its
        // old frame here can reset the measured width and report zero lines.
        let view = NSTextView(usingTextLayoutManager: false)
        view.textContainer?.widthTracksTextView = false
        view.textContainer?.heightTracksTextView = false
        view.isEditable = false
        view.isSelectable = true
        view.isRichText = false
        view.drawsBackground = false
        view.textContainerInset = .zero
        view.textContainer?.lineFragmentPadding = 0
        view.isAutomaticLinkDetectionEnabled = false
        view.delegate = context.coordinator
        return view
    }
    func updateNSView(_ view: NSTextView, context: Context) {
        let text = source as String
        let coordinator = context.coordinator
        coordinator.selection = $selection
        guard !text.utf8.elementsEqual(coordinator.source.utf8) else { return }
        let range = view.selectedRange()
        let rendered = Self.render(text)
        let preserve = range.length > 0 && NSMaxRange(range) <= rendered.length
            && text.utf8.starts(with: coordinator.source.utf8)
            && (rendered.string as NSString).substring(with: range).utf8.elementsEqual(selection.utf8)
        coordinator.source = text
        coordinator.updating = true
        view.textStorage?.setAttributedString(rendered)
        if preserve { view.setSelectedRange(range) }
        coordinator.updating = false
        // Programmatic storage replacement can reset the native selection
        // without sending a delegate event. Never forward stale text.
        if !preserve && !selection.isEmpty {
            Task { @MainActor [weak view, weak coordinator] in
                guard let view, view.selectedRange().length == 0 else { return }
                coordinator?.selection.wrappedValue = ""
            }
        }
    }
    func sizeThatFits(_ proposal: ProposedViewSize, nsView view: NSTextView, context: Context) -> CGSize? {
        guard let width = proposal.width, width.isFinite, width > 0, let layout = view.layoutManager,
            let container = view.textContainer
        else { return nil }
        if container.containerSize.width != width {
            container.containerSize = NSSize(width: width, height: .greatestFiniteMagnitude)
        }
        layout.ensureLayout(for: container)
        return CGSize(width: width, height: ceil(layout.usedRect(for: container).height) + 2)
    }

    static func render(_ source: String) -> NSAttributedString {
        let result = NSMutableAttributedString()
        for (index, element) in source.components(separatedBy: "\u{60}\u{60}\u{60}").enumerated() {
            if index % 2 == 1 {
                let code =
                    element.firstIndex(of: "\n").map { String(element[element.index(after: $0)...]) } ?? element
                result.append(
                    NSAttributedString(
                        string: code,
                        attributes: [
                            .font: NSFont.monospacedSystemFont(ofSize: 12, weight: .regular),
                            .foregroundColor: NSColor.labelColor, .backgroundColor: NSColor.quaternaryLabelColor,
                        ]))
            } else if let parsed = try? AttributedString(
                markdown: element, options: .init(interpretedSyntax: .inlineOnlyPreservingWhitespace))
            {
                for run in parsed.runs {
                    let intent = run.inlinePresentationIntent ?? []
                    let weight: NSFont.Weight = intent.contains(.stronglyEmphasized) ? .semibold : .regular
                    let font =
                        intent.contains(.code)
                        ? NSFont.monospacedSystemFont(ofSize: 12, weight: weight)
                        : NSFont.systemFont(ofSize: 14, weight: weight)
                    result.append(
                        NSAttributedString(
                            string: String(parsed[run.range].characters),
                            attributes: [.font: font, .foregroundColor: NSColor.labelColor]))
                }
            } else {
                result.append(
                    NSAttributedString(
                        string: element,
                        attributes: [.font: NSFont.systemFont(ofSize: 14), .foregroundColor: NSColor.labelColor]))
            }
        }
        return result
    }
    final class Coordinator: NSObject, NSTextViewDelegate {
        var selection: Binding<String>
        var source = ""
        var updating = false
        init(selection: Binding<String>) { self.selection = selection }
        func textViewDidChangeSelection(_ notification: Notification) {
            guard !updating, let view = notification.object as? NSTextView else { return }
            let range = view.selectedRange()
            let string = view.string as NSString
            let value = range.length > 0 && NSMaxRange(range) <= string.length ? string.substring(with: range) : ""
            if !selection.wrappedValue.utf8.elementsEqual(value.utf8) { selection.wrappedValue = value }
        }
    }
}
