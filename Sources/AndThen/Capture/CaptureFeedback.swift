import AppKit
import SwiftUI

/// A separate subview keeps the toolbar's fitting size and the image's
/// coordinate transform independent of the current message.
@MainActor final class CaptureFeedback {
    private final class Host: NSHostingView<FloatingFeedback> {
        override func hitTest(_ point: NSPoint) -> NSView? {
            rootView.dismiss == nil ? nil : super.hitTest(point)
        }
    }

    private var host: Host?
    private var expiry: Task<Void, Never>?
    var frame: CGRect? { host?.frame }

    func hide() {
        expiry?.cancel()
        expiry = nil
        host?.removeFromSuperview()
        host = nil
    }

    func show(_ content: FloatingFeedback, in parent: NSView, avoiding toolbar: CGRect?, expired: @escaping () -> Void) {
        hide()
        var content = content
        content.maximumWidth = min(396, max(140, parent.bounds.width - 24))
        let view = Host(rootView: content)
        view.translatesAutoresizingMaskIntoConstraints = false
        parent.addSubview(view)
        let size = view.fittingSize
        let margin: CGFloat = 14
        let top = CGRect(x: parent.bounds.midX - size.width / 2, y: parent.bounds.maxY - size.height - margin,
                         width: size.width, height: size.height)
        let bottom = toolbar?.intersects(top) == true
        NSLayoutConstraint.activate([
            view.centerXAnchor.constraint(equalTo: parent.centerXAnchor),
            bottom ? view.bottomAnchor.constraint(equalTo: parent.bottomAnchor, constant: -margin)
                   : view.topAnchor.constraint(equalTo: parent.topAnchor, constant: margin)
        ])
        host = view
        if !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion {
            view.alphaValue = 0
            NSAnimationContext.runAnimationGroup { context in
                context.duration = 0.12
                view.animator().alphaValue = 1
            }
        }
        if content.dismiss == nil && !content.progress {
            expiry = Task { [weak self] in
                do { try await Task.sleep(for: .seconds(3)) } catch { return }
                guard let self, !Task.isCancelled else { return }
                hide()
                expired()
            }
        }
    }
}
