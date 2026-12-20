import AppKit
import SwiftUI

/// One result at a time, anchored where recognition started. A dismissed
/// result must lose its authority before a replacement can appear.
@MainActor final class RecognitionHost {
    private(set) var window: TextTipPanel?

    func show<T: TextTipContent>(_ tip: T, anchor: CGRect, present: Bool, onClose: @escaping () -> Void) {
        let panel = TextTipPanel(anchor: anchor)
        window = panel
        panel.onDismiss = { [weak self, weak panel] in
            if self?.window === panel { self?.window = nil }
            onClose()
        }
        panel.install(tip)
        if present { panel.present() }
    }

    func close() { window?.close() }

    static var pointer: CGRect {
        CGRect(origin: NSEvent.mouseLocation, size: .zero).insetBy(dx: -6, dy: -15)
    }
}

@MainActor final class OCRResult: ObservableObject {
    enum State {
        case reading
        case text(String, copied: Bool)
        case error(String)
    }
    @Published var state: State = .reading
}

/// Keep readable text over either a light page or a dark desktop. Use the
/// same single layer of glass as capture feedback.
struct RecognitionSurface: ViewModifier {
    @Environment(\.colorScheme) private var scheme
    let widthLimit: CGFloat
    let resize: (CGSize) -> Void

    func body(content: Content) -> some View {
        content
            .foregroundStyle(scheme == .dark ? Color.white : Color.black)
            .padding(.horizontal, 12).padding(.vertical, 7)
            .frame(width: min(350, widthLimit), alignment: .leading)
            .fixedSize(horizontal: false, vertical: true)
            .feedbackSurface()
            .onGeometryChange(for: CGSize.self, of: { $0.size }) { resize($0) }
    }
}

struct RecognitionActions: View {
    let input: InputCoordinator?
    let text: String
    let action: (ContentAction) -> Void

    var body: some View {
        HStack(spacing: 3) {
            ToolbarIconButton(String(localized: "贴成文字"), "pin") { action(.pin) }
            ToolbarIconButton(String(localized: "存笔记"), "square.and.pencil") { action(.note) }
            if let input {
                FollowUpStrip(input: input, text: text) { choice in { action(choice) } }
                    .layoutPriority(-1)
            }
            Spacer(minLength: 0)
            ToolbarIconButton(String(localized: "复制原文"), "doc.on.doc") { action(.copy) }
        }
    }
}

struct OCRTip: TextTipContent {
    @ObservedObject var result: OCRResult
    let input: InputCoordinator
    let active: () -> Bool
    let dismiss: () -> Void
    let action: (ContentAction, String) -> Void
    var heightLimit: CGFloat = .infinity
    var widthLimit: CGFloat = .infinity
    var resize: (CGSize) -> Void = { _ in }

    func handleShortcut(_ event: NSEvent) -> Bool { false }

    var body: some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(spacing: 6) {
                if case .reading = result.state {
                    ProgressView().controlSize(.small)
                    Text("正在识别文字…")
                } else {
                    Label("识别文字", systemImage: "text.viewfinder")
                }
                Spacer(minLength: 4)
                if case .text(_, true) = result.state {
                    Label("已复制", systemImage: "checkmark").foregroundStyle(.secondary)
                }
                ToolbarIconButton(String(localized: "关闭"), "xmark", shortcut: "Esc", action: dismiss)
            }.font(.callout.weight(.medium))
            switch result.state {
            case .reading: EmptyView()
            case .error(let reason):
                TipText(text: reason, font: .callout, maximumHeight: max(30, min(100, heightLimit - 58)))
            case .text(let text, _):
                TipText(text: text, maximumHeight: max(32, min(210, heightLimit - 100)))
                Divider()
                RecognitionActions(input: input, text: text) { choice in
                    guard active(), case .text(let current, _) = result.state,
                          current.utf8.elementsEqual(text.utf8) else { return }
                    action(choice, current)
                }
            }
        }
        .modifier(RecognitionSurface(widthLimit: widthLimit, resize: resize))
    }
}

/// An overlay keeps the button's hit target and its neighbours stationary.
struct QRButton: View {
    let detected: Bool
    let action: () -> Void
    var body: some View {
        let title = detected ? String(localized: "检测到二维码，点击查看") : String(localized: "识别二维码")
        ToolbarIconButton(title, "qrcode.viewfinder", action: action)
            .qrIndicator(detected)
    }
}

extension View {
    func qrIndicator(_ detected: Bool) -> some View {
        overlay(alignment: .topTrailing) {
            if detected {
                Circle().fill(Color.accentColor)
                    .overlay { Circle().strokeBorder(.background, lineWidth: 1) }
                    .frame(width: 9, height: 9).padding(1)
                    .allowsHitTesting(false).accessibilityHidden(true)
            }
        }
    }
}
