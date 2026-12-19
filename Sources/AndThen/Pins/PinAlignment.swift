import AppKit

enum PinAlignment {
    static func eligible(_ state: PinState, sampling: Bool, editing: Bool, captureActive: Bool) -> Bool {
        !captureActive && !sampling && !editing && state.text == nil && !state.hidden && !state.folded && !state.pass
    }

    /// Compare edges in global AppKit points. The only output is a drawing rect;
    /// no pin frame or persisted window placement is changed.
    static func guides(for frame: CGRect, near neighbors: [CGRect], within screen: CGRect) -> [CGRect] {
        guard frame.intersects(screen) else { return [] }
        return [true, false].compactMap { vertical in
            func orient(_ r: CGRect) -> CGRect {
                vertical ? r : CGRect(x: r.minY, y: r.minX, width: r.height, height: r.width)
            }
            let a = orient(frame)
            var best: CGRect?
            var bestScore = CGFloat.infinity
            for neighbor in neighbors where neighbor.intersects(screen) {
                let b = orient(neighbor)
                let gap = max(0, max(a.minY, b.minY) - min(a.maxY, b.maxY))
                guard gap <= 72 else { continue }
                for edge in [b.minX, b.maxX] {
                    let distance = min(abs(a.minX - edge), abs(a.maxX - edge))
                    let score = distance + gap / 100
                    guard distance <= 4, score < bestScore else { continue }
                    let line = CGRect(x: edge.rounded() - 1, y: min(a.minY, b.minY) - 4,
                                      width: 2, height: max(a.maxY, b.maxY) - min(a.minY, b.minY) + 8)
                    let visible = orient(line).intersection(screen)
                    guard !visible.isEmpty else { continue }
                    best = visible
                    bestScore = score
                }
            }
            return best
        }
    }

    @MainActor static func panel() -> PinPanel {
        let panel = PinPanel()
        panel.level = .init(rawValue: NSWindow.Level.floating.rawValue + 1)
        panel.hasShadow = false
        panel.ignoresMouseEvents = true
        panel.backgroundColor = .controlAccentColor
        panel.alphaValue = 0.86
        panel.setAccessibilityElement(false)
        return panel
    }
}
