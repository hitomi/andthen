import AppKit
import SwiftUI

@MainActor
final class AITextPanel: TextTipPanel {
    func install(controller: AIController, session: AISession) {
        install(AITextTip(
            controller: controller, session: session, heightLimit: .infinity,
            active: { [weak self] in self?.onDismiss != nil }, dismiss: { [weak self] in self?.close() }))
    }
}

@MainActor
struct AITextTip: TextTipContent {
    @ObservedObject var controller: AIController
    @ObservedObject var session: AISession
    var heightLimit: CGFloat
    var widthLimit: CGFloat = .infinity
    let active: () -> Bool
    let dismiss: () -> Void
    var resize: (CGSize) -> Void = { _ in }
    @State private var stopping = false

    // The previous turn remains in history until retry preparation succeeds.
    // Don't present its response or error as part of the new request.
    private var visibleTurn: AITurn? {
        guard let turn = session.history.last, !session.busy || turn.status == .running else {
            return nil
        }
        return turn
    }

    private var actionableTurn: AITurn? {
        guard !session.busy, session.review == nil, let turn = session.history.last, turn.hasAnswerText else {
            return nil
        }
        return turn
    }

    private var retryTurn: AITurn? {
        guard !session.busy, !session.unsaved, session.review == nil, let turn = session.history.last,
            turn.status != .running, turn.status != .complete || !turn.hasAnswerText
        else { return nil }
        return turn
    }

    func handleShortcut(_ event: NSEvent) -> Bool {
        guard active(), !session.template.isFree, !event.isARepeat else { return false }
        let modifiers = event.modifierFlags.intersection([.command, .control, .shift, .option])
        let key = event.charactersIgnoringModifiers?.lowercased()
        if modifiers == .command, event.keyCode == 36 || event.keyCode == 76 {
            controller.expand(session)
        } else if modifiers == [.command, .shift], key == "c",
            let answer = actionableTurn?.answer, let copy = controller.onCopy
        {
            copy(answer)
        } else if modifiers == .command, key == "r", let turn = retryTurn {
            controller.request(session, retry: turn)
        } else {
            return false
        }
        return true
    }

    private var compact: Bool { heightLimit < AITextPanel.reviewHeight }

    var body: some View {
        Group {
            if session.template.isFree {
                choices
            } else if let answer = shortAnswer {
                HStack(spacing: 2) {
                    Text(verbatim: answer)
                        .font(.system(size: 14, weight: .medium))
                        .textSelection(.enabled)
                        .padding(.horizontal, 10)
                        .help(session.title)
                    Divider().frame(height: 14).padding(.horizontal, 3)
                    answerActions
                    expand
                    icon(String(localized: "关闭"), "xmark", action: dismiss)
                }
                .padding(.horizontal, 6).padding(.vertical, 4)
            } else {
                VStack(alignment: .leading, spacing: compact ? 4 : 7) {
                    header
                    if let plan = session.review {
                        review(plan)
                    } else if session.awaitingParameters && !controller.settings.targets.isEmpty {
                        ParameterPrompt(definitions: session.template.inputs(language: controller.settings.language),
                                        values: $session.arguments, limit: heightLimit, error: session.error, title: String(localized: "发送")) {
                            if active(), session.awaitingParameters { controller.request(session) }
                        }
                    } else if session.awaitingParameters {
                        Button("设置 AI 服务…") {
                            guard active() else { return }
                            dismiss()
                            controller.onSettings?()
                        }.foregroundStyle(.tint)
                    } else {
                        result
                    }
                }
                .padding(.horizontal, 13).padding(.vertical, compact ? 6 : 9)
                .frame(width: min(widthLimit, AITextPanel.standardWidth), alignment: .leading)
                .frame(maxHeight: heightLimit)
            }
        }
        .buttonStyle(.plain)
        .onChange(of: session.busy) { stopping = false }
        .fixedSize(horizontal: true, vertical: true)
        .floatingGlass(radius: 17, interactive: false)
        .onGeometryChange(for: CGSize.self, of: { $0.size }) { resize($0) }
    }

    private var shortAnswer: String? {
        guard !session.busy, session.review == nil, session.error == nil,
            let turn = actionableTurn, turn.status == .complete,
            fitsInline(turn.answer)
        else { return nil }
        return turn.answer
    }

    @ViewBuilder private var answerActions: some View {
        let id = session.history.last?.id
        icon(String(localized: "复制回答"), "doc.on.doc", shortcut: "⇧⌘C") {
            if let turn = actionableTurn, turn.id == id { controller.onCopy?(turn.answer) }
        }
        icon(String(localized: "贴屏"), "pin") {
            if let turn = actionableTurn, turn.id == id { controller.pinAction(for: session)?(turn.answer) }
        }
    }

    private var expand: some View {
        icon(String(localized: "展开完整对话"), "arrow.up.right", shortcut: "⌘↩") { controller.expand(session) }
    }

    private var choices: some View {
        // Reserve both action icons, the separator and all horizontal insets.
        let labelWidth = min(112, max(0, (widthLimit - 132) / 2))
        return HStack(spacing: 4) {
            ForEach(controller.textActions(session.input).prefix(2)) { template in
                Button {
                    guard active() else { return }
                    controller.runTextAction(template, in: session, askForParameters: true)
                } label: {
                    Text(template.displayName).lineLimit(1).frame(maxWidth: labelWidth).fixedSize()
                        .padding(.horizontal, 8).frame(height: 30).contentShape(Rectangle())
                }.buttonStyle(FloatingActionStyle())
                    .help(template.displayName + " · " + controller.settings.destinationLabel(for: template))
            }
            Divider().frame(height: 14).padding(.horizontal, 3)
            icon(String(localized: "自由提问与更多模板"), "ellipsis") {
                controller.showQuickEditor(session)
            }
            icon(String(localized: "关闭"), "xmark", action: dismiss)
        }
        .font(.system(size: 13, weight: .medium))
        .padding(.horizontal, 7).padding(.vertical, 4)
    }

    private var header: some View {
        HStack(spacing: 3) {
            if session.busy {
                ProgressView().controlSize(.small).frame(width: 16, height: 16).accessibilityLabel("正在生成")
            } else {
                Image(systemName: session.template.fields.contains(.language) ? "translate" : "text.alignleft")
                    .foregroundStyle(.secondary).accessibilityHidden(true)
            }
            if compact, let plan = session.review {
                Text(plan.target.label).font(.callout.weight(.medium))
                    .lineLimit(3).fixedSize(horizontal: false, vertical: true)
                    .help(session.title + " · " + plan.target.label)
            } else {
                Text(session.title).font(.callout.weight(.medium)).foregroundStyle(.secondary)
                    .lineLimit(1).padding(.leading, 3)
                    .help(
                        session.history.last?.target.label ?? controller.settings.target(session.targetID)?.label ?? ""
                    )
            }
            Spacer(minLength: 4)
            if session.busy {
                let runningID = visibleTurn?.id
                Group {
                    if stopping {
                        Text("正在停止")
                    } else if let turn = visibleTurn {
                        if !turn.hasAnswerText { TipWaitLabel(start: turn.created) }
                    } else {
                        Text("准备中")
                    }
                }
                .font(.caption.monospacedDigit()).foregroundStyle(.secondary).fixedSize()
                icon(String(localized: "停止生成"), "stop.fill") {
                    guard session.busy, !stopping, visibleTurn?.id == runningID else { return }
                    controller.stop(session)
                    // A committed turn ends immediately. Preparation may still be unwinding.
                    stopping = session.busy
                }.disabled(stopping)
            } else if session.review == nil {
                if actionableTurn != nil { answerActions }
                if let retryTurn {
                    icon(String(localized: "按原快照重试"), "arrow.clockwise", shortcut: "⌘R") {
                        guard self.retryTurn?.id == retryTurn.id else { return }
                        controller.request(session, retry: retryTurn)
                    }
                }
            }
            expand
            icon(String(localized: "关闭"), "xmark", action: dismiss)
        }
    }

    @ViewBuilder private var result: some View {
        if let turn = visibleTurn {
            if turn.hasAnswerText { TipText(text: turn.answer, followTail: true).id(turn.id) }
            if let failure = turn.tipFailure {
                HStack(alignment: .top, spacing: 6) {
                    Image(systemName: "exclamationmark.triangle").foregroundStyle(.secondary)
                        .accessibilityLabel("生成失败")
                    TipText(text: failure, font: .callout, maximumHeight: 68).id(failure)
                }
            } else if !session.busy && turn.status != .running && turn.status != .complete {
                Text(turn.status.rawValue).foregroundStyle(.secondary).font(.caption)
            }
        }
        if let error = session.error {
            TipText(text: error, font: .callout, maximumHeight: 68).id(error)
            if session.unsaved {
                Button("重新保存") {
                    if active(), session.unsaved { controller.checkpoint(session) }
                }.foregroundStyle(.tint)
            } else if controller.settings.targets.isEmpty {
                Button("设置 AI 服务…") {
                    guard active() else { return }
                    dismiss()
                    controller.onSettings?()
                }.foregroundStyle(.tint)
            }
        }
        if !session.busy, session.conversation == nil, !controller.settings.targets.isEmpty {
            if session.template.canRunInTip(session.input), controller.templates.contains(session.template),
                controller.settings.target(session.targetID) != nil
            {
                Button(session.error == nil ? "发送" : "重新发送") {
                    guard active(), session.conversation == nil else { return }
                    controller.request(session)
                }.foregroundStyle(.tint)
            } else {
                Button("展开并核对输入与模型") {
                    if active() { controller.expand(session) }
                }.foregroundStyle(.tint)
            }
        }
    }

    // Expanding transfers this very review to the library. A queued click
    // from the detached panel must not confirm or cancel it there.
    func canReview(_ plan: AIReview) -> Bool {
        active() && !session.busy && session.review?.id == plan.id
    }

    private func review(_ plan: AIReview) -> some View {
        let extra = max(0, heightLimit - AITextPanel.compactHeight)
        return VStack(alignment: .leading, spacing: compact ? 4 : 8) {
            if !compact {
                Text(plan.target.label).font(.callout.weight(.medium)).lineLimit(2).help(plan.target.label)
            }
            TipText(text: plan.target.address, font: .system(size: 12, design: .monospaced),
                    minimumHeight: compact ? 20 : 30, maximumHeight: min(50, 20 + extra))
                .id(plan.target.address)
            Divider()
            TipText(text: plan.prompt.text, minimumHeight: compact ? 40 : 30).id(plan.id)
            HStack {
                Text(plan.reason).foregroundStyle(.secondary).font(.caption)
                Spacer()
                Button("取消") {
                    guard canReview(plan) else { return }
                    if session.conversation == nil { dismiss() } else { controller.cancelReview(session) }
                }.buttonStyle(.bordered)
                if !plan.history.isEmpty || !plan.prompt.images.isEmpty {
                    Button("展开核对") {
                        if canReview(plan) { controller.expand(session) }
                    }.buttonStyle(.borderedProminent)
                } else {
                    Button(plan.switching ? "切换服务" : "发送") {
                        guard canReview(plan) else { return }
                        controller.confirm(session)
                    }.buttonStyle(.borderedProminent)
                }
            }
        }
    }
}

private extension AITurn {

    var tipFailure: String? {
        if let failure, !failure.aiTrimmed.isEmpty { return failure }
        if status == .complete && !hasAnswerText { return String(localized: "服务没有返回文字内容。") }
        return nil
    }
}

private struct TipWaitLabel: View {
    let start: Date

    var body: some View {
        TimelineView(.periodic(from: .now, by: 1)) { context in
            let seconds = max(0, Int(context.date.timeIntervalSince(start)))
            Text(seconds < 3 ? "等待回复" : "已等待 \(seconds) 秒")
        }
    }
}
