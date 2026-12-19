import SwiftUI

extension View {
    // A subtle base keeps text legible while a window is being composited
    // or when the media below has high-frequency detail.
    func feedbackSurface() -> some View {
        floatingGlass(radius: 18, interactive: false)
            .background(.background.opacity(0.78), in: RoundedRectangle(cornerRadius: 18, style: .continuous))
    }
}

/// Feedback never participates in the host's layout. Ordinary messages pass
/// clicks through; recovery controls remain available until explicitly closed.
struct FloatingFeedback: View {
    let text: String
    var action: String?
    var perform: (() -> Void)?
    var dismiss: (() -> Void)?
    var progress = false
    var maximumWidth: CGFloat = 440
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        ViewThatFits(in: .horizontal) {
            row.fixedSize()
            row
        }
        .frame(maxWidth: maximumWidth)
        .fixedSize(horizontal: false, vertical: true)
        .allowsHitTesting(dismiss != nil || perform != nil)
    }

    private var row: some View {
        HStack(spacing: 9) {
            if progress { ProgressView().controlSize(.small) }
            let label = Text(verbatim: text).font(.callout).foregroundStyle(scheme == .dark ? Color.white : Color.black)
                .multilineTextAlignment(.center).fixedSize(horizontal: false, vertical: true)
            if dismiss != nil {
                ViewThatFits(in: .vertical) {
                    label.textSelection(.enabled)
                    ScrollView { label.textSelection(.enabled) }.scrollBounceBehavior(.basedOnSize)
                }.frame(maxHeight: 86).help(text)
            } else {
                label.lineLimit(4).help(text)
            }
            if let action, let perform {
                Button(action, action: perform).controlSize(.small).fixedSize()
            }
            if let dismiss {
                Button("关闭提示", systemImage: "xmark", action: dismiss)
                    .labelStyle(.iconOnly).buttonStyle(.borderless).help("关闭提示")
            }
        }
        .padding(.horizontal, 15).padding(.vertical, 10)
        .feedbackSurface()
    }
}

extension View {
    func floatingFeedback(_ message: String?, alignment: Alignment = .top, progress: Bool = false,
                          persistent: Bool = false, clear: (() -> Void)? = nil) -> some View {
        overlay(alignment: alignment) {
            if let message, !message.isEmpty {
                FeedbackOverlay(message: message, progress: progress, persistent: persistent, clear: clear)
                    .id(message).frame(maxWidth: 440).padding(12)
            }
        }
    }
}

private struct FeedbackOverlay: View {
    let message: String
    let progress: Bool
    let persistent: Bool
    let clear: (() -> Void)?
    @State private var visible = true

    var body: some View {
        if visible {
            FloatingFeedback(text: message, dismiss: persistent ? { visible = false; clear?() } : nil, progress: progress)
                .task(id: progress) {
                    guard !progress, !persistent else { return }
                    do { try await Task.sleep(for: .seconds(3)) } catch { return }
                    visible = false
                    clear?()
                }
        }
    }
}
