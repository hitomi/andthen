import AppKit
import SwiftUI

/// Keep wheel changes and the corresponding inspector sliders in sync.
enum MarkupSize {
    case stroke, font, lens, filter

    init?(_ tool: CaptureTool) {
        switch tool {
        case .pen, .rectangle, .oval, .arrow, .line: self = .stroke
        case .text, .number, .measure: self = .font
        case .lens: self = .lens
        case .mosaic, .blur: self = .filter
        case .select, .mask, .spotlight, .watermark: return nil
        }
    }

    var property: WritableKeyPath<CaptureStyle, CGFloat> {
        switch self {
        case .stroke: return \.width
        case .font: return \.fontSize
        case .lens, .filter: return \.strength
        }
    }

    var title: String {
        switch self {
        case .stroke: return String(localized: "线宽")
        case .font: return String(localized: "字号")
        case .lens: return String(localized: "镜面大小")
        case .filter: return String(localized: "强度")
        }
    }

    var range: ClosedRange<CGFloat> {
        switch self {
        case .stroke: return 1...26
        case .font: return 8...180
        case .lens, .filter: return 2...60
        }
    }

    func adjusted(_ value: CGFloat, steps: Int) -> CGFloat {
        let increment: CGFloat = self == .font ? 2 : 1
        let next = value + increment * CGFloat(steps)
        // Reframing across displays can produce styles outside the slider's
        // normal range. Always move toward that range without jumping.
        return min(max(value, range.upperBound), max(min(value, range.lowerBound), next))
    }

    static func steps(for event: NSEvent) -> Int? {
        // Phased gestures and inertia belong to trackpad panning. Option
        // reserves the same path for a conventional wheel when zoomed in.
        guard event.type == .scrollWheel, event.phase.isEmpty, event.momentumPhase.isEmpty,
              event.modifierFlags.intersection([.command, .option, .control, .shift]).isEmpty,
              abs(event.scrollingDeltaY) > abs(event.scrollingDeltaX) else { return nil }
        let delta = event.scrollingDeltaY * (event.isDirectionInvertedFromDevice ? -1 : 1)
        let lines = event.hasPreciseScrollingDeltas ? delta / 12 : delta
        let ticks = Int(min(4, max(1, abs(lines).rounded())))
        return lines < 0 ? -ticks : ticks
    }
}

/// This view never enters the image renderer or captures a pointer event.
@MainActor final class MarkupWheelHint: NSHostingView<FloatingFeedback> {
    private var expiry: Task<Void, Never>?

    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    func show(_ text: String, in host: NSView, near point: CGPoint,
              clearance: CGFloat, expired: @escaping () -> Void) {
        expiry?.cancel()
        rootView = FloatingFeedback(text: text)
        if superview !== host {
            removeFromSuperview()
            host.addSubview(self)
        }
        let size = fittingSize
        let x = min(host.bounds.maxX - size.width - 6, max(host.bounds.minX + 6, point.x - size.width / 2))
        let below = point.y - size.height - clearance
        let above = point.y + clearance
        let preferred = below >= host.bounds.minY + 6 || point.y > host.bounds.midY ? below : above
        let y = min(host.bounds.maxY - size.height - 6, max(host.bounds.minY + 6, preferred))
        frame = CGRect(origin: CGPoint(x: x, y: y), size: size).integral
        expiry = Task {
            do { try await Task.sleep(for: .milliseconds(900)) } catch { return }
            expired()
        }
    }

    func hide() {
        expiry?.cancel()
        expiry = nil
        removeFromSuperview()
    }
}
