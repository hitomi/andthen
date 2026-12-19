import AppKit
import QuartzCore

/// Once the pin is visible, retain only a fading shade. The old frozen desktop,
/// crop handles and toolbar must never obscure the new pin or receive input.
@MainActor final class CapturePinTransition {
    private var panels: [CapturePanel] = []
    private var cleanup: Task<Void, Never>?

    func start(_ retiring: [CapturePanel], selection: CGRect, reduceMotion: Bool) {
        finish()
        guard !retiring.isEmpty else { return }
        panels = retiring
        guard !reduceMotion else { finish(); return }

        CATransaction.begin()
        CATransaction.setDisableActions(true)
        let fade = CABasicAnimation(keyPath: "opacity")
        fade.beginTime = CACurrentMediaTime()
        fade.duration = 0.14
        fade.fromValue = Float(1)
        fade.toValue = Float(0)
        fade.timingFunction = CAMediaTimingFunction(name: .easeOut)
        for panel in panels {
            panel.ignoresMouseEvents = true
            panel.acceptsMouseMovedEvents = false
            let screen = panel.frame
            let bounds = CGRect(origin: .zero, size: screen.size)
            let path = CGMutablePath()
            path.addRect(bounds)
            let cutout = screen.intersection(selection)
            if !cutout.isEmpty {
                // The fade may cover a partial edge pixel but must never
                // uncover anything outside the selected area.
                let local = cutout.offsetBy(dx: -screen.minX, dy: -screen.minY)
                let hole = panel.backingAlignedRect(local, options: .alignAllEdgesInward)
                if !hole.isEmpty { path.addRect(hole) }
            }
            let host = NSView(frame: bounds)
            let shade = CAShapeLayer()
            shade.frame = bounds
            shade.path = path
            shade.fillRule = .evenOdd
            shade.fillColor = CGColor(gray: 0, alpha: 0.38)
            host.layer = shade
            host.wantsLayer = true
            panel.contentView = host
            shade.opacity = 0
            shade.add(fade, forKey: "opacity")
        }
        CATransaction.commit()

        cleanup = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(150))
            guard !Task.isCancelled else { return }
            self?.finish()
        }
    }

    func finish() {
        cleanup?.cancel()
        cleanup = nil
        for panel in panels {
            panel.orderOut(nil)
            panel.contentView = nil
            panel.close()
        }
        panels.removeAll()
    }
}
