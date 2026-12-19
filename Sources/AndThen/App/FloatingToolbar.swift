import SwiftUI

enum GlassBackdrop {
    case standard, media, dimmedMedia

    func resolved(reduceTransparency: Bool, increasedContrast: Bool) -> Self {
        reduceTransparency || increasedContrast ? .standard : self
    }
}

/// Use an opaque surface so the app receiving keyboard input never
/// determines the toolbar's appearance. Only the drop shadow depends on
/// the content underneath.
private struct FloatingToolbar: ViewModifier {
    let radius: CGFloat
    let backdrop: GlassBackdrop
    @Environment(\.accessibilityReduceTransparency) private var reduceTransparency
    @Environment(\.colorSchemeContrast) private var contrast
    @Environment(\.displayScale) private var scale

    private var shadowOpacity: Double {
        switch backdrop.resolved(reduceTransparency: reduceTransparency, increasedContrast: contrast == .increased) {
        case .standard: 0.10
        case .media: 0.22
        case .dimmedMedia: 0.14
        }
    }

    func body(content: Content) -> some View {
        let shape = RoundedRectangle(cornerRadius: radius, style: .continuous)
        content.background {
            shape.fill(Color(nsColor: .windowBackgroundColor.withAlphaComponent(1)))
                .overlay(shape.strokeBorder(.primary.opacity(contrast == .increased ? 0.55 : 0.20),
                                            lineWidth: contrast == .increased ? 1 : 1 / scale))
                .shadow(color: .black.opacity(shadowOpacity), radius: 3, y: 1)
                .allowsHitTesting(false)
        }
    }
}

extension View {
    func floatingToolbar(radius: CGFloat = 19, backdrop: GlassBackdrop = .standard) -> some View {
        modifier(FloatingToolbar(radius: radius, backdrop: backdrop))
    }

    /// Use macOS help timing and positioning. The hint never participates in layout.
    func toolbarTooltip(_ title: String, shortcut: String = "", accessibilityTitle: String? = nil) -> some View {
        help(Text(verbatim: shortcut.isEmpty ? title : title + "  " + shortcut))
            .accessibilityLabel(Text(verbatim: accessibilityTitle ?? title))
            .accessibilityHint(Text(verbatim: shortcut))
    }
}

struct ToolbarButtonStyle: ButtonStyle {
    var selected = false
    @State private var hovered = false
    @Environment(\.isEnabled) private var enabled
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    func makeBody(configuration: Configuration) -> some View {
        let tint = selected ? Color.accentColor : Color(nsColor: .labelColor)
        let highlight = configuration.isPressed ? 0.21 : (hovered && enabled ? 0.1 : 0)
        configuration.label
            .foregroundStyle(tint)
            .background {
                Circle().fill(tint.opacity(selected ? 0.15 : 0))
                    .overlay(Circle().fill(tint.opacity(highlight)))
                    .animation(reduceMotion ? nil : .easeOut(duration: 0.09), value: highlight)
            }
            .contentShape(Rectangle())
            .onHover { hovered = $0 }
            .opacity(enabled ? 1 : 0.32)
    }
}

// SF Symbols localizes textformat.alt (e.g. “格式”). Keep the tool glyph literal.
struct ToolbarGlyph: View {
    let symbol: String?
    var body: some View {
        if let symbol {
            Image(systemName: symbol).symbolRenderingMode(.monochrome)
        } else {
            Text(verbatim: "T").fontWeight(.semibold).accessibilityHidden(true)
        }
    }
}

extension EnvironmentValues {
    @Entry var toolbarButtonWidth: CGFloat = 30
}

struct ToolbarIconButton: View {
    @Environment(\.toolbarButtonWidth) private var buttonWidth
    let title: String
    let icon: String?
    let selected: Bool
    let shortcut: String
    let action: () -> Void

    init(_ title: String, _ icon: String?, selected: Bool = false, shortcut: String = "",
         action: @escaping () -> Void) {
        self.title = title
        self.icon = icon
        self.selected = selected
        self.shortcut = shortcut
        self.action = action
    }

    var body: some View {
        Button(action: action) {
            Label {
                Text(verbatim: title)
            } icon: {
                ToolbarGlyph(symbol: icon)
            }
            .labelStyle(.iconOnly)
            .font(.system(size: icon == "oval" ? 15 : 16, weight: .medium))
            .frame(width: buttonWidth, height: 30)
        }
        .buttonStyle(ToolbarButtonStyle(selected: selected))
        .toolbarTooltip(title, shortcut: shortcut)
        .accessibilityAddTraits(selected ? .isSelected : [])
    }
}

/// Native menus retain keyboard navigation, appearance and focus restoration.
/// Keep the outer slot stable even if the system adjusts the label's insets.
struct ToolbarMenu<Content: View, Label: View>: View {
    let title: String
    private let iconOnly: Bool
    private let content: () -> Content
    private let label: () -> Label

    init(_ title: String, iconOnly: Bool = false,
         @ViewBuilder content: @escaping () -> Content, @ViewBuilder label: @escaping () -> Label) {
        self.title = title
        self.iconOnly = iconOnly
        self.content = content
        self.label = label
    }

    var body: some View {
        let menu = Menu(content: content, label: label)
        Group {
            if iconOnly {
                menu.menuStyle(.button).menuIndicator(.hidden).buttonStyle(ToolbarButtonStyle())
            } else {
                menu.menuStyle(.borderlessButton).menuIndicator(.visible)
            }
        }
        .fixedSize()
        .toolbarTooltip(title)
    }
}

struct ToolbarMenuIcon: View {
    @Environment(\.toolbarButtonWidth) private var buttonWidth
    let title: String
    let symbol: String

    var body: some View {
        Label(title, systemImage: symbol).labelStyle(.iconOnly)
            .font(.system(size: 16, weight: .medium))
            .frame(width: buttonWidth, height: 30).contentShape(Rectangle())
    }
}

extension ToolbarMenu where Label == ToolbarMenuIcon {
    init(_ title: String, symbol: String = "ellipsis", @ViewBuilder content: @escaping () -> Content) {
        self.init(title, iconOnly: true, content: content) { ToolbarMenuIcon(title: title, symbol: symbol) }
    }
}
