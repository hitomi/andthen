import AppKit

/// A nonactivating destination for a completed capture. Its lifetime is
/// independent of the selection panels and of the saved library record.
@MainActor final class WindowThumbnail {
    private(set) var panel: NSPanel?
    private(set) var destination: CGRect?
    private var lifetime: Task<Void, Never>?
    private var open: (() -> Void)?

    static func placement(image: CGSize, in area: CGRect) -> CGRect {
        let inset = min(16, min(area.width, area.height) / 8)
        let scale = min(1, min(220, area.width - 2 * inset) / image.width,
                        min(156, area.height - 2 * inset) / image.height)
        let size = CGSize(width: ceil(image.width * scale), height: ceil(image.height * scale))
        return CGRect(x: area.maxX - inset - size.width, y: area.minY + inset,
                      width: size.width, height: size.height)
    }

    func show(_ image: CGImage, from source: CGRect, on display: CaptureScreen,
              duration: Duration = .seconds(5), edit: @escaping () -> Void) {
        dismiss()
        guard let screen = NSScreen.screens.first(where: { $0.frame == display.frame }) ?? NSScreen.main else { return }
        let target = Self.placement(image: image.captureSize, in: screen.visibleFrame)
        destination = target
        let motion = !NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
        let panel = NSPanel(contentRect: target, styleMask: [.borderless, .nonactivatingPanel],
                            backing: .buffered, defer: false)
        panel.isReleasedWhenClosed = false
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hasShadow = false
        panel.level = .popUpMenu
        panel.hidesOnDeactivate = false
        panel.collectionBehavior = [.moveToActiveSpace, .fullScreenAuxiliary, .ignoresCycle]
        panel.animationBehavior = .none
        self.panel = panel
        open = edit

        // Animate the pixels once on the compositor. The large transparent
        // flight surface never intercepts clicks or becomes the key window.
        if motion {
            let stage = source.union(target).intersection(screen.frame)
            panel.ignoresMouseEvents = true
            panel.setFrame(stage, display: false)
            let view = NSView(frame: CGRect(origin: .zero, size: stage.size))
            view.wantsLayer = true
            panel.contentView = view
            let photo = CALayer()
            photo.contents = image
            photo.contentsGravity = .resizeAspect
            photo.frame = target.offsetBy(dx: -stage.minX, dy: -stage.minY)
            view.layer?.addSublayer(photo)
            panel.orderFrontRegardless()
            let flight = CABasicAnimation(keyPath: "position")
            flight.fromValue = CGPoint(x: source.midX - stage.minX, y: source.midY - stage.minY)
            let shrink = CABasicAnimation(keyPath: "transform.scale")
            shrink.fromValue = min(source.width / target.width, source.height / target.height)
            let group = CAAnimationGroup()
            group.animations = [flight, shrink]
            group.duration = 0.32
            group.timingFunction = CAMediaTimingFunction(controlPoints: 0.3, 0.08, 0.16, 1)
            photo.add(group, forKey: "fly")
        }
        lifetime = Task { [weak self, weak panel] in
            if motion { try? await Task.sleep(for: .milliseconds(340)) }
            guard !Task.isCancelled, let panel, self?.panel === panel else { return }
            let button = NSButton(image: NSImage(cgImage: image, size: target.size),
                                  target: self, action: #selector(WindowThumbnail.clicked))
            button.isBordered = false
            button.imageScaling = .scaleProportionallyUpOrDown
            button.setAccessibilityLabel(String(localized: "编辑窗口截图"))
            panel.setFrame(target, display: false)
            panel.contentView = button
            panel.ignoresMouseEvents = false
            panel.orderFrontRegardless()
            try? await Task.sleep(for: duration)
            guard !Task.isCancelled, self?.panel === panel else { return }
            if motion {
                NSAnimationContext.runAnimationGroup { context in
                    context.duration = 0.16
                    panel.animator().alphaValue = 0
                }
                try? await Task.sleep(for: .milliseconds(170))
            }
            if !Task.isCancelled, self?.panel === panel { self?.dismiss() }
        }
    }

    @objc private func clicked() {
        let action = open
        dismiss()
        action?()
    }

    func dismiss() {
        lifetime?.cancel()
        lifetime = nil
        open = nil
        panel?.orderOut(nil)
        panel?.close()
        panel = nil
        destination = nil
    }
}
