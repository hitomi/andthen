import AppKit
import QuartzCore

// CATextLayer lays a single line against its top edge. Offset the line by
// half the spare height without moving the rounded background.
private final class DimensionLabel: CATextLayer {
    override func draw(in context: CGContext) {
        context.saveGState()
        context.translateBy(x: 0, y: -floor((bounds.height - ceil(fontSize * 1.2)) / 2))
        super.draw(in: context)
        context.restoreGState()
    }
}

/// Purely visual. The controller always hit-tests the actual frozen window, never
/// an interpolated rectangle. Each display keeps its own stationary backing image.
@MainActor final class CaptureSnapOverlay {
    let layer = CALayer()
    let shade = CAShapeLayer()
    let outline = CAShapeLayer()
    let dimensions: CATextLayer = DimensionLabel()
    private let screen: CaptureScreen
    private var localTarget: CGRect?

    init(screen: CaptureScreen) {
        self.screen = screen
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        defer { CATransaction.commit() }
        layer.frame = CGRect(origin: .zero, size: screen.frame.size)
        layer.masksToBounds = true
        layer.opacity = 0
        shade.frame = layer.bounds
        shade.fillRule = .evenOdd
        shade.fillColor = CGColor(gray: 0, alpha: 0.38)
        outline.frame = layer.bounds
        outline.strokeColor = CGColor(gray: 1, alpha: 0.96)
        outline.lineWidth = 1.25
        outline.fillColor = nil
        dimensions.font = CTFontCreateWithName("Menlo-Medium" as CFString, 11, nil)
        dimensions.fontSize = 11
        dimensions.alignmentMode = .center
        dimensions.foregroundColor = CGColor(gray: 1, alpha: 1)
        dimensions.backgroundColor = CGColor(gray: 0.05, alpha: 0.78)
        dimensions.cornerRadius = 6
        dimensions.anchorPoint = .zero
        for part in [shade, outline, dimensions] {
            part.contentsScale = screen.scale
            layer.addSublayer(part)
        }
    }

    private func animate(
        _ part: CALayer, _ key: String, from: Any, to: Any, at time: CFTimeInterval,
        duration: CFTimeInterval = 0.135
    ) {
        let animation = CABasicAnimation(keyPath: key)
        animation.fromValue = from
        animation.toValue = to
        animation.beginTime = part.convertTime(time, from: nil)
        animation.duration = duration
        animation.timingFunction = CAMediaTimingFunction(controlPoints: 0.22, 0.74, 0.22, 1)
        part.add(animation, forKey: key)
    }

    private func shadePath(_ box: CGRect) -> CGPath {
        let path = CGMutablePath()
        path.addRect(layer.bounds)
        path.addRect(box)
        return path
    }

    /// In display-local coordinates. Prefer the space just outside the crop,
    /// then a clear corner for full-screen selections.
    private func labelOrigin(piece: CGRect, size: CGSize, avoiding controls: CGRect?) -> CGPoint? {
        let area = layer.bounds.insetBy(dx: 6, dy: 6)
        guard size.width <= area.width, size.height <= area.height else { return nil }
        let bar = controls?.offsetBy(dx: -screen.frame.minX, dy: -screen.frame.minY) ?? .null
        let left = max(area.minX, min(piece.minX, area.maxX - size.width))
        let top = min(area.maxY, piece.maxY) - size.height
        let gap: CGFloat = 6
        func free(_ x: CGFloat, _ y: CGFloat) -> CGPoint? {
            let box = CGRect(origin: CGPoint(x: x, y: y), size: size)
            return area.contains(box) && !bar.intersects(box) ? box.origin : nil
        }
        let above = piece.maxY + gap
        let below = piece.minY - gap - size.height
        if let point = free(left, above) ?? free(left, below) { return point }
        let sideY = max(area.minY, top)
        if let point = free(piece.maxX + gap, sideY) ?? free(piece.minX - gap - size.width, sideY) {
            return point
        }
        // A toolbar can occupy the very strip we would normally choose.
        // Slide along it or go just beyond it before covering any pixels.
        if !bar.isEmpty {
            for x in [bar.minX - size.width, bar.maxX] {
                if let point = free(x, above) ?? free(x, below) { return point }
            }
            if let point = free(left, max(above, bar.maxY)) ?? free(left, min(below, bar.minY - size.height)) {
                return point
            }
        }
        let high = max(area.minY, top - gap)
        let low = min(area.maxY - size.height, max(piece.minY + gap, area.minY))
        return free(left, high) ?? free(left, low)
            ?? free(area.maxX - size.width, high) ?? free(area.minX, high)
    }

    /// All panels use the same host time. Off-screen candidates dim the screen
    /// uniformly rather than sweeping a border across an unrelated display.
    func show(
        _ frame: CGRect?, pixels: CGSize, at time: CFTimeInterval, animated: Bool,
        avoiding controls: CGRect? = nil, dimensionsOnly: Bool = false
    ) {
        let animated = animated && !dimensionsOnly
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        defer { CATransaction.commit() }
        let opacity = animated ? (layer.presentation()?.opacity ?? layer.opacity) : layer.opacity
        let preceding = localTarget
        if !animated {
            layer.removeAllAnimations()
            layer.sublayers?.forEach { $0.removeAllAnimations() }
        }
        guard let frame else {
            layer.opacity = 0
            localTarget = nil
            if animated && opacity > 0 {
                animate(layer, "opacity", from: opacity, to: Float(0), at: time, duration: 0.085)
            } else {
                shade.path = nil
                outline.path = nil
                dimensions.string = nil
            }
            return
        }
        let local = screen.alignedFrame(frame).offsetBy(dx: -screen.frame.minX, dy: -screen.frame.minY)
        let piece = local.intersection(layer.bounds)
        let visible = !piece.isEmpty
        // After acceptance AppKit draws the editable selection, while this
        // same layer retains the label without baking it into the image.
        if dimensionsOnly {
            shade.path = nil
            outline.path = nil
            localTarget = nil
            layer.opacity = visible ? 1 : 0
            updateLabel(piece: piece, pixels: pixels, controls: controls)
            return
        }
        // Retain the full previous rectangle, even on a secondary display it
        // did not touch. The same path can then travel across the seam on both
        // panels. Never sweep across a display unrelated to either target.
        let wasVisible = preceding.map { !$0.intersection(layer.bounds).isEmpty } ?? false
        let moving = animated && preceding != nil && (visible || wasVisible)
        localTarget = local
        layer.opacity = 1
        // Replace, rather than queue, an interrupted fade. A return to a candidate
        // must not leave a stale fade-out running after the switch.
        if animated { layer.removeAnimation(forKey: "opacity") }
        if animated && opacity < 1 {
            animate(layer, "opacity", from: opacity, to: Float(1), at: time, duration: 0.11)
        }
        let cutout = shadePath(visible ? local : .zero)
        let border = CGPath(rect: local, transform: nil)
        if moving, let preceding {
            outline.removeAnimation(forKey: "opacity")
            let priorShade = shade.animation(forKey: "path") == nil ? nil : shade.presentation()?.path
            let priorBorder = outline.animation(forKey: "path") == nil ? nil : outline.presentation()?.path
            animate(shade, "path", from: priorShade ?? shadePath(preceding),
                    to: visible ? cutout : shadePath(local), at: time)
            animate(outline, "path", from: priorBorder ?? CGPath(rect: preceding, transform: nil),
                    to: border, at: time)
        } else if animated {
            shade.removeAllAnimations()
            outline.removeAllAnimations()
        }
        shade.path = cutout
        let labelWasVisible = !dimensions.isHidden
        guard visible else {
            dimensions.isHidden = true
            dimensions.removeAllAnimations()
            outline.path = nil
            return
        }
        outline.path = border
        let oldPosition = moving ? (dimensions.presentation()?.position ?? dimensions.position) : .zero
        updateLabel(piece: piece, pixels: pixels, controls: controls)
        guard !dimensions.isHidden else {
            dimensions.removeAllAnimations()
            return
        }
        let label = dimensions.position
        let width = dimensions.bounds.width
        if moving && wasVisible && labelWasVisible {
            // The string changes immediately. Keep the wider label on screen
            // from the first frame, including interrupted moves near the edge.
            let origin = CGPoint(x: min(oldPosition.x, layer.bounds.width - width - 6), y: oldPosition.y)
            animate(dimensions, "position", from: NSValue(point: origin), to: NSValue(point: label), at: time)
        } else if animated {
            dimensions.removeAllAnimations()
            if opacity > 0 {
                if !moving { animate(outline, "opacity", from: Float(0), to: Float(1), at: time, duration: 0.1) }
                animate(dimensions, "opacity", from: Float(0), to: Float(1), at: time, duration: 0.1)
            }
        }
    }

    private func updateLabel(piece: CGRect, pixels: CGSize, controls: CGRect?) {
        let text = "\(Int(pixels.width)) × \(Int(pixels.height)) px"
        let size = CGSize(width: 15 + ceil(CGFloat(text.count) * 6.7), height: 19)
        guard !piece.isEmpty, let point = labelOrigin(piece: piece, size: size, avoiding: controls) else {
            dimensions.isHidden = true
            return
        }
        dimensions.bounds = CGRect(origin: .zero, size: size)
        dimensions.string = text
        dimensions.position = point
        dimensions.isHidden = false
    }
}
