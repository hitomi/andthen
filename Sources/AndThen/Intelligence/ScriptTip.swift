import AppKit
import SwiftUI

@MainActor
struct ScriptTip: TextTipContent {
    @ObservedObject var controller: ScriptController
    @ObservedObject var model: ScriptEditor
    @State var choosing: Bool
    let active: () -> Bool
    let dismiss: () -> Void
    var heightLimit: CGFloat = .infinity
    var widthLimit: CGFloat = .infinity
    var resize: (CGSize) -> Void = { _ in }

    func handleShortcut(_ event: NSEvent) -> Bool {
        guard active(), !event.isARepeat else { return false }
        let modifiers = event.modifierFlags.intersection([.command, .control, .shift, .option])
        if modifiers == .command, event.keyCode == 36 || event.keyCode == 76 {
            controller.expand(model)
        } else if modifiers == [.command, .shift], event.charactersIgnoringModifiers?.lowercased() == "c",
            model.output?.isEmpty == false, let copy = controller.onCopy
        {
            model.send(to: copy)
        } else {
            return false
        }
        return true
    }

    var body: some View {
        Group {
            if let output = model.output, !output.isEmpty, fitsInline(output), !output.aiTrimmed.isEmpty {
                HStack(spacing: 2) {
                    Text(verbatim: output).font(.system(size: 14, weight: .medium))
                        .textSelection(.enabled).padding(.horizontal, 10).help(model.script.displayName)
                    Divider().frame(height: 14).padding(.horizontal, 3)
                    actions
                }
                .padding(.horizontal, 6).padding(.vertical, 4)
            } else {
                VStack(alignment: .leading, spacing: 5) {
                    HStack(spacing: 3) {
                        if model.running {
                            ProgressView().controlSize(.small).frame(width: 16, height: 16)
                                .accessibilityLabel("正在运行")
                        } else {
                            Image(systemName: "terminal").accessibilityHidden(true)
                        }
                        Text(verbatim: choosing ? String(localized: "选择脚本") : (model.script.displayName.isEmpty ? String(localized: "脚本") : model.script.displayName))
                            .font(.callout.weight(.medium)).lineLimit(1).padding(.leading, 3)
                        Spacer(minLength: 4)
                        actions
                    }
                    if choosing {
                        choices
                    } else if !model.running, model.output == nil, !model.parameters.isEmpty, controller.error == nil {
                        ParameterPrompt(definitions: model.parameters, values: $model.arguments, limit: heightLimit,
                                        error: model.error, title: String(localized: "运行")) {
                            if active() { model.run() }
                        }
                    } else if let error = controller.error ?? model.error {
                        TipText(text: error, font: .callout, maximumHeight: min(100, heightLimit - 60))
                    } else if let output = model.output {
                        let preview = ScriptPreview(output)
                        if preview.shortened {
                            Text("仅预览开头，复制与贴屏使用全文").font(.caption).foregroundStyle(.secondary)
                        }
                        TipText(text: output.isEmpty ? String(localized: "（空字符串）") : preview.text,
                                maximumHeight: min(198, heightLimit - 80)).id(model.outputID)
                    }
                }
                .padding(.horizontal, 12).padding(.vertical, 8)
                .frame(width: min(widthLimit, TextTipPanel.standardWidth), alignment: .leading)
                .frame(maxHeight: heightLimit)
            }
        }
        .buttonStyle(.plain)
        .fixedSize(horizontal: true, vertical: true)
        .floatingGlass(radius: 17, interactive: false)
        .onGeometryChange(for: CGSize.self, of: { $0.size }) { resize($0) }
    }

    @ViewBuilder private var actions: some View {
        if model.output?.isEmpty == false {
            let id = model.outputID
            icon(String(localized: "复制结果"), "doc.on.doc", shortcut: "⇧⌘C") { model.send(to: controller.onCopy, matching: id) }
            icon(String(localized: "贴屏"), "pin") { model.send(to: controller.onPin, matching: id) }
        }
        icon(String(localized: "在脚本编辑器中展开"), "arrow.up.right", shortcut: "⌘↩") { controller.expand(model) }
        icon(String(localized: "关闭"), "xmark", action: dismiss)
    }

    @ViewBuilder private var choices: some View {
        let enabled = controller.scripts.filter(\.enabled)
        if enabled.isEmpty {
            Text(controller.error ?? String(localized: "没有已启用的脚本，可在编辑器中添加或启用。"))
                .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        } else {
            ScrollView {
                VStack(spacing: 0) {
                    ForEach(enabled) { item in
                        Button {
                            guard active(), choosing else { return }
                            choosing = false
                            model.runSelected(item)
                        } label: {
                            Text(verbatim: item.displayName).lineLimit(1).padding(.horizontal, 8)
                                .frame(maxWidth: .infinity, minHeight: 30, alignment: .leading)
                                .contentShape(Rectangle())
                        }.buttonStyle(FloatingActionStyle()).help(item.displayName)
                    }
                }
            }
            .scrollBounceBehavior(.basedOnSize)
            .frame(height: min(CGFloat(enabled.count) * 30, 240, max(30, heightLimit - 56)))
        }
    }
}
