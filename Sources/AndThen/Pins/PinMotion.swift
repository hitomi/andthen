import AppKit
import QuartzCore

struct PinPauseKey: Hashable {
    let flags: NSEvent.ModifierFlags
    let title: String

    func hash(into hasher: inout Hasher) { hasher.combine(flags.rawValue) }

    static let option = PinPauseKey(flags: .option, title: "⌥ Option")
    static let singles: [Self] = [
        .option, Self(flags: .control, title: "⌃ Control"),
        Self(flags: .shift, title: "⇧ Shift"), Self(flags: .command, title: "⌘ Command")
    ]
    static let pairs: [Self] = [
        Self(flags: [.control, .option], title: "⌃⌥"), Self(flags: [.control, .shift], title: "⌃⇧"),
        Self(flags: [.control, .command], title: "⌃⌘"), Self(flags: [.option, .shift], title: "⌥⇧"),
        Self(flags: [.option, .command], title: "⌥⌘"), Self(flags: [.shift, .command], title: "⇧⌘")
    ]
}

@MainActor final class PinMotionPreferences: ObservableObject {
    private let defaults: UserDefaults
    static let speedRange = 0.25...3.0
    @Published var pauseKey: PinPauseKey {
        didSet { defaults.set(Int(pauseKey.flags.rawValue), forKey: "pins.pauseKey") }
    }
    @Published var speed: Double {
        didSet { defaults.set(speed, forKey: "pins.speed") }
    }

    init(defaults: UserDefaults) {
        self.defaults = defaults
        let saved = defaults.integer(forKey: "pins.pauseKey")
        pauseKey = (PinPauseKey.singles + PinPauseKey.pairs).first { $0.flags.rawValue == saved } ?? .option
        let speed = defaults.double(forKey: "pins.speed")
        self.speed = Self.speedRange.contains(speed) ? speed : 1
    }

    func isHeld(_ modifiers: NSEvent.ModifierFlags) -> Bool {
        modifiers.contains(pauseKey.flags)
    }
}

enum PinMotionMode: String, CaseIterable {
    case still = "静止"
    case bounce = "DVD 弹跳"
    case follow = "跟随鼠标"
    case dodge = "躲避鼠标"

    var symbol: String {
        switch self {
        case .still: "pause.circle"
        case .bounce: "arrow.up.left.and.arrow.down.right"
        case .follow: "cursorarrow.motionlines"
        case .dodge: "arrowshape.turn.up.right"
        }
    }
}

/// Logical positions retain subpixel motion independently of AppKit rounding.
/// Neither the animated frame nor the velocity belongs to PinPlacement.
struct PinTrajectory {
    private(set) var frame: CGRect
    private var velocity = CGVector(dx: 156, dy: -108)
    private var destination: CGPoint?
    private var lastPointer: CGPoint?
    private var left = false
    private var above = false
    private(set) var screen: PinScreen
    private let size: CGSize

    init(frame: CGRect, screen: PinScreen, size: CGSize) {
        self.frame = frame
        self.screen = screen
        self.size = size
    }

    func resting(mode: PinMotionMode, pointer: CGPoint) -> Bool {
        mode != .bounce && destination == nil && lastPointer == pointer
    }

    mutating func advance(mode: PinMotionMode, seconds: Double, pointer: CGPoint,
                          screens: [PinScreen], speed: Double = 1) -> CGRect {
        guard mode != .still else { return frame }
        var snap = lastPointer == nil
        lastPointer = pointer
        if mode == .follow, let next = screens.first(where: { $0.bounds.contains(pointer) }), next != screen {
            snap = true
            screen = next
            left = false
            above = false
        }
        let area = screen.area
        guard area.width > 1, area.height > 1 else { return frame }
        // A large capture still needs room to bounce, or to clear the pointer
        // on at least one axis. This scale applies only to the presentation.
        let horizontal = area.width / max(size.width, 1), vertical = area.height / max(size.height, 1)
        let scale = mode == .bounce ? min(1, 0.9 * min(horizontal, vertical))
            : min(1, horizontal, vertical, 0.42 * max(horizontal, vertical))
        frame = screen.fit(CGRect(origin: frame.origin, size: CGSize(width: size.width * scale, height: size.height * scale)))
        let dt = min(max(0, seconds), 0.05) * speed
        switch mode {
        case .still: break
        case .bounce:
            frame.origin.x = Self.reflect(frame.minX, speed: &velocity.dx, dt: dt,
                                          low: area.minX, high: area.maxX - frame.width)
            frame.origin.y = Self.reflect(frame.minY, speed: &velocity.dy, dt: dt,
                                          low: area.minY, high: area.maxY - frame.height)
        case .follow:
            // Switch sides only when the cursor would catch the window.
            let wasLeft = left, wasAbove = above
            let gap: CGFloat = 20
            if pointer.x + gap + frame.width > area.maxX { left = true }
            if pointer.x - gap - frame.width < area.minX { left = false }
            if pointer.y - gap - frame.height < area.minY { above = true }
            if pointer.y + gap + frame.height > area.maxY { above = false }
            let origin = CGPoint(x: left ? pointer.x - gap - frame.width : pointer.x + gap,
                                 y: above ? pointer.y + gap : pointer.y - gap - frame.height)
            let target = screen.fit(CGRect(origin: origin, size: frame.size)).origin
            // Never glide across the pointer or through a gap between displays.
            if snap || wasLeft != left || wasAbove != above {
                frame.origin = target
                destination = nil
            } else {
                destination = target
                approach(dt: dt, rate: 36)
                if frame.contains(pointer) { frame.origin = target; destination = nil }
            }
        case .dodge:
            dodge(pointer, dt: dt)
        }
        frame = screen.fit(frame)
        return frame
    }

    private static func reflect(_ x: CGFloat, speed: inout CGFloat, dt: Double,
                                low: CGFloat, high: CGFloat) -> CGFloat {
        guard high > low else { return low }
        let next = x + speed * dt
        if next >= high { speed = -abs(speed); return max(low, 2 * high - next) }
        if next <= low { speed = abs(speed); return min(high, 2 * low - next) }
        return next
    }

    private mutating func dodge(_ p: CGPoint, dt: Double) {
        let margin = min(40, min(screen.area.width, screen.area.height) * 0.05)
        let gap = margin * 2.4
        func near(_ rect: CGRect) -> Bool { rect.insetBy(dx: -margin, dy: -margin).contains(p) }
        if !screen.bounds.contains(p) { destination = nil; return }
        if let target = destination, near(CGRect(origin: target, size: frame.size)) { destination = nil }
        if destination == nil, near(frame) {
            // Pick the nearest feasible exit, including at corners. Lock it
            // until clear so small pointer movements cannot reverse each frame.
            let options = [
                CGPoint(x: p.x + gap, y: frame.minY), CGPoint(x: p.x - frame.width - gap, y: frame.minY),
                CGPoint(x: frame.minX, y: p.y + gap), CGPoint(x: frame.minX, y: p.y - frame.height - gap)
            ]
            let exits = options.map { screen.fit(CGRect(origin: $0, size: frame.size)) }.filter { !near($0) }
            func distance(_ rect: CGRect) -> CGFloat { hypot(rect.minX - frame.minX, rect.minY - frame.minY) }
            destination = exits.min { distance($0) < distance($1) }?.origin
        }
        approach(dt: dt, rate: 18)
    }

    private mutating func approach(dt: Double, rate: Double) {
        guard let target = destination else { return }
        let dx = target.x - frame.minX, dy = target.y - frame.minY
        if hypot(dx, dy) < 0.5 {
            frame.origin = target
            destination = nil
        } else {
            let step = 1 - exp(-rate * dt)
            frame.origin.x += dx * step
            frame.origin.y += dy * step
        }
    }
}

/// One display clock for all moving windows. Read the modifier flags once per
/// frame, without an event tap or any additional input-monitoring permission.
@MainActor final class PinMotionClock: NSObject {
    weak var owner: PinController?
    private var link: CADisplayLink?
    private var last: CFTimeInterval?
    private var screens: [PinScreen] = []
    var running: Bool { link != nil }

    func refresh(_ controller: PinController) {
        owner = controller
        let active = controller.sessions.filter(\.needsMotionClock)
        guard !active.isEmpty else { stop(); return }
        if link == nil, let screen = NSScreen.main {
            let display = screen.displayLink(target: self, selector: #selector(tick))
            screens = PinScreen.all
            display.add(to: .main, forMode: .common)
            link = display
        }
        let fps: Float = active.contains { $0.motionMode != .still } ? 60 : 30
        link?.preferredFrameRateRange = CAFrameRateRange(minimum: 20, maximum: fps, preferred: fps)
        let held = controller.motionPreferences.isHeld(NSEvent.modifierFlags)
        for pin in active { pin.updateInteraction(held: held) }
    }

    func stop() {
        link?.invalidate()
        link = nil
        last = nil
    }

    @objc private func tick(_ display: CADisplayLink) {
        let now = display.timestamp
        let elapsed = last.map { now - $0 } ?? 0
        last = now
        advance(seconds: elapsed, pointer: NSEvent.mouseLocation, modifiers: NSEvent.modifierFlags)
    }

    func advance(seconds elapsed: Double, pointer: CGPoint, modifiers: NSEvent.ModifierFlags) {
        guard let owner else { stop(); return }
        let held = owner.motionPreferences.isHeld(modifiers)
        for pin in owner.sessions where pin.needsMotionClock {
            pin.updateInteraction(held: held)
            pin.advanceMotion(seconds: elapsed, pointer: pointer, screens: screens)
        }
    }
}
