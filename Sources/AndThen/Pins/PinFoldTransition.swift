import QuartzCore

/// Keep the live content at its expanded layout size. Only the presentation
/// scales, so text never reflows and video doesn't need a captured frame.
struct PinFoldTransition {
    let collapsing: Bool
    let expanded: CGRect
    let icon: CGRect
    let start = CACurrentMediaTime()
    var duration: TimeInterval { collapsing ? 0.26 : 0.31 }

    var progress: CGFloat {
        let t = min(1, max(0, (CACurrentMediaTime() - start) / duration))
        // Accelerate toward the icon, then ease into it. The opening has
        // a quicker initial response and a longer deceleration.
        if collapsing { return t * t * (3 - 2 * t) }
        return pow(1 - t, 3)
    }

    var iconOffset: CGSize {
        CGSize(width: icon.minX - expanded.minX, height: expanded.maxY - icon.maxY)
    }

    var travel: CGSize {
        CGSize(width: icon.midX - expanded.midX, height: expanded.midY - icon.midY)
    }

    var scale: CGFloat {
        min(1, icon.width / expanded.width, icon.height / expanded.height)
    }
}
