import SwiftUI

@MainActor
struct FollowUpButtons: View {
    let input: InputCoordinator
    let list: FollowUpList
    let shown: Int
    var manage: (() -> Void)?
    let command: (ContentAction) -> () -> Void

    private func description(_ item: FollowUpAction) -> String {
        if case .ai(let template) = item, let destination = input.templateDestination(template.id) {
            return item.name + " · AI · " + destination
        }
        return item.name + " · " + item.typeName
    }

    @ViewBuilder private func choices(_ field: ActionParameter, for item: FollowUpAction) -> some View {
        Section(field.label) {
            ForEach(field.options, id: \.self) { option in
                Button(action: command(.followUp(item, arguments: [field.key: option]))) {
                    if option == field.defaultValue {
                        Label(option, systemImage: "checkmark")
                    } else {
                        Text(verbatim: option)
                    }
                }
            }
        }
    }

    private func label(_ item: FollowUpAction) -> some View {
        HStack(spacing: 4) {
            Image(systemName: item.symbol).font(.system(size: 12, weight: .medium))
            Text(verbatim: item.name).lineLimit(1).frame(maxWidth: 116)
        }.padding(.horizontal, 4).frame(height: 30).contentShape(Rectangle())
    }

    var body: some View {
        ForEach(list.toolbar.prefix(shown)) { item in
            Group {
                if let field = item.singleChoice(language: input.targetLanguage()) {
                    Menu { choices(field, for: item) } label: { label(item) }
                        .menuStyle(.borderlessButton).menuIndicator(.visible).fixedSize()
                } else {
                    Button(action: command(.followUp(item))) { label(item) }
                }
            }
            .accessibilityLabel(item.typeName + "，" + item.name)
            .help(description(item))
        }
    }

    @ViewBuilder var overflow: some View {
        let remaining = Array(list.toolbar.dropFirst(shown)) + list.other
        if !remaining.isEmpty {
            Section("后续操作") {
                ForEach(remaining) { item in
                    if let field = item.singleChoice(language: input.targetLanguage()) {
                        Menu(description(item), systemImage: item.symbol) { choices(field, for: item) }
                    } else {
                        Button(description(item), systemImage: item.symbol, action: command(.followUp(item)))
                    }
                }
            }
        }
        Button("更多 AI 选项…", systemImage: "sparkles", action: command(.ai(nil)))
        Button("管理后续操作…", systemImage: "slider.horizontal.3", action: manage ?? input.manageFollowUps)
    }
}

struct FollowUpStrip: View {
    @ObservedObject var input: InputCoordinator
    let text: String
    var suggestion: ContentSuggestion?
    var manage: (() -> Void)?
    let command: (ContentAction) -> () -> Void

    var body: some View {
        let list = input.followUps.applicable(to: PasteContent(text: text), suggestion: suggestion)
        ViewThatFits(in: .horizontal) {
            ForEach((0...min(4, list.toolbar.count)).reversed(), id: \.self) { count in
                let buttons = FollowUpButtons(input: input, list: list, shown: count, manage: manage, command: command)
                HStack(spacing: 4) {
                    buttons
                    Menu {
                        buttons.overflow
                    } label: {
                        Image(systemName: "ellipsis").frame(width: 28, height: 30)
                    }.menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
                        .help("更多后续操作").accessibilityLabel("更多后续操作")
                }.fixedSize()
            }
        }
        .buttonStyle(FloatingActionStyle()).font(.system(size: 13, weight: .medium))
    }
}
