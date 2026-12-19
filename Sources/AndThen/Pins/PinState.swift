import AppKit

struct PinScreen: Equatable {
    var id: String
    var area: CGRect
    var displayFrame: CGRect?
    var backingScale: CGFloat = 1
    var bounds: CGRect { displayFrame ?? area }

    @MainActor static var all: [Self] {
        NSScreen.screens.map { screen in
            let displayID = (screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?.uint32Value ?? 0
            let stableID = CGDisplayCreateUUIDFromDisplayID(displayID)?.takeRetainedValue()
            let identifier = stableID.map { CFUUIDCreateString(nil, $0) as String } ?? String(displayID)
            return Self(id: identifier, area: screen.visibleFrame.insetBy(dx: 6, dy: 6),
                        displayFrame: screen.frame, backingScale: screen.backingScaleFactor)
        }
    }

    static func best(for frame: CGRect, screens: [Self]) -> Self? {
        // Choose a display by its physical bounds. Only after the choice do
        // we fit inside its visible area, which may exclude a side Dock.
        let center = CGPoint(x: frame.midX, y: frame.midY)
        func area(_ screen: Self) -> CGFloat {
            let overlap = frame.intersection(screen.bounds)
            return overlap.isNull ? 0 : overlap.width * overlap.height
        }
        func distance(_ s: Self) -> CGFloat {
            let dx = max(0, s.bounds.minX - center.x, center.x - s.bounds.maxX)
            let dy = max(0, s.bounds.minY - center.y, center.y - s.bounds.maxY)
            return hypot(dx, dy)
        }
        return screens.max { a, b in
            let x = area(a), y = area(b)
            if x != y { return x < y }
            if a.bounds.contains(center) != b.bounds.contains(center) { return b.bounds.contains(center) }
            return distance(a) > distance(b)
        }
    }

    // AppKit can round a fractional frame differently before and after ordering a panel front.
    func pixelAligned(_ frame: CGRect) -> CGRect {
        frame.offsetBy(dx: -bounds.minX, dy: -bounds.minY).alignedToPixels(scale: backingScale)
            .offsetBy(dx: bounds.minX, dy: bounds.minY)
    }

    func fit(_ frame: CGRect) -> CGRect {
        let scale = min(1, area.width / max(1, frame.width), area.height / max(1, frame.height))
        // A round trip through the scale can overshoot a screen edge by one ULP.
        let size = CGSize(width: min(area.width, max(1, frame.width * scale)),
                          height: min(area.height, max(1, frame.height * scale)))
        let origin = CGPoint(x: min(max(area.minX, frame.minX), area.maxX - size.width),
                             y: min(max(area.minY, frame.minY), area.maxY - size.height))
        return CGRect(origin: origin, size: size)
    }

    static let closeDiameter: CGFloat = 26

    func toolbar(size: CGSize, anchor: CGRect) -> CGRect {
        // Horizontal overflow collapses actions into the More menu. Never
        // scale the height of the pointer targets to match a narrow screen.
        let size = CGSize(width: min(size.width, area.width), height: min(size.height, area.height))
        // A small pin flush with the screen edge still needs space for the
        // close control beside it without covering the whole drag target.
        let top = max(anchor.maxY, area.minY + Self.closeDiameter)
        let bottom = min(anchor.minY, area.maxY - Self.closeDiameter)
        var rect = CGRect(x: anchor.midX - size.width / 2, y: top + 4, width: size.width, height: size.height)
        if rect.maxY > area.maxY { rect.origin.y = bottom - 4 - size.height }
        if rect.minY < area.minY { rect.origin.y = anchor.maxY - size.height - 6 }
        return fit(rect)
    }

    func closeButton(size: CGSize, anchor: CGRect, toolbar: CGRect, sampling: Bool) -> CGRect? {
        // Straddle the corner like a window control. Leave all pixels available
        // when sampling, and leave tiny pins enough room for dragging.
        let gap: CGFloat = 4
        let obstacle = toolbar.insetBy(dx: -gap, dy: -gap)
        var corner = CGRect(x: anchor.minX - size.width / 2, y: anchor.maxY - size.height / 2,
                            width: size.width, height: size.height)
        if toolbar.minY >= anchor.maxY, corner.intersects(obstacle) {
            corner.origin.y = obstacle.minY - size.height
        }
        let outside = [
            CGPoint(x: anchor.minX - size.width - gap, y: anchor.maxY - size.height),
            CGPoint(x: anchor.minX, y: anchor.maxY + gap),
            CGPoint(x: anchor.maxX + gap, y: anchor.maxY - size.height),
            CGPoint(x: anchor.minX, y: anchor.minY - size.height - gap)
        ]
        let fitted = fit(corner)
        let clear = !fitted.intersects(obstacle)
        if !sampling, clear, anchor.width >= 60, anchor.height >= 60,
           fitted.maxX <= anchor.minX + 16, fitted.minY >= anchor.maxY - size.height {
            return fitted
        }
        for origin in outside {
            let rect = fit(CGRect(origin: origin, size: size))
            if !rect.intersects(anchor), !rect.intersects(obstacle) { return rect }
        }
        if sampling { return nil }
        if clear { return fitted }
        let below = fit(CGRect(x: corner.minX, y: obstacle.minY - size.height,
                               width: size.width, height: size.height))
        return below.intersects(obstacle) ? nil : below
    }

    private func adjacent(size: CGSize, anchor: CGRect) -> [CGRect] {
        let candidates = [
            CGPoint(x: anchor.maxX + 12, y: anchor.maxY - size.height),
            CGPoint(x: anchor.minX - size.width - 12, y: anchor.maxY - size.height),
            CGPoint(x: anchor.midX - size.width / 2, y: anchor.maxY + 12),
            CGPoint(x: anchor.midX - size.width / 2, y: anchor.minY - size.height - 12)
        ]
        return candidates.map { fit(CGRect(origin: $0, size: size)) }
    }

    func comparison(nextTo source: CGRect, avoiding occupied: [CGRect]) -> CGRect {
        let size = fit(source).size
        let windows = [source] + occupied.filter { area.intersects($0) }
        // Keep the current zoom and try the source first, then its neighbours.
        for anchor in windows {
            for frame in adjacent(size: size, anchor: anchor) where !windows.contains(where: frame.intersects) {
                return frame
            }
        }
        // A free slot can be offset from every neighbour. Slide down from
        // the top edge at each possible left boundary, in screen coordinates.
        let sorted = windows.sorted { $0.maxY > $1.maxY }
        for gap in [CGFloat(12), 0] {
            let obstacles = sorted.map { $0.insetBy(dx: -gap, dy: -gap) }
            for x in [area.minX] + obstacles.map(\.maxX) where x + size.width <= area.maxX {
                var slot = CGRect(x: x, y: area.maxY - size.height, width: size.width, height: size.height)
                for obstacle in obstacles where !slot.intersection(obstacle).isEmpty {
                    slot.origin.y = obstacle.minY - size.height
                    if slot.minY < area.minY { break }
                }
                if area.contains(slot) { return slot }
            }
        }
        // No free slot. Stagger repeated copies too, keeping a grab edge
        // exposed even when the source fills the entire display.
        let step: CGFloat = 22
        let dx: CGFloat = source.midX < area.midX ? step : -step
        let dy: CGFloat = source.midY < area.midY ? step : -step
        // A frame just shy of full screen cannot stagger by a usable amount
        // either. Leave a grab edge without resizing the source window.
        let room = max(area.width - size.width, area.height - size.height)
        let scale = room < step ? max(0.85, 1 - 2 * step / max(1, min(size.width, size.height))) : 1
        let base = fit(source).insetBy(dx: size.width * (1 - scale) / 2, dy: size.height * (1 - scale) / 2)
        var best = base
        var fewestCovered = Int.max
        for anchor in [base] + windows {
            let frame = CGRect(origin: anchor.origin, size: base.size)
            for (x, y) in [(0, 0), (dx, dy), (-dx, dy), (dx, -dy), (-dx, -dy)] {
                let candidate = fit(frame.offsetBy(dx: x, dy: y))
                let covered = windows.count { candidate.insetBy(dx: -1, dy: -1).contains($0) }
                if covered == 0 { return candidate }
                if covered < fewestCovered { best = candidate; fewestCovered = covered }
            }
        }
        return best
    }

    func inspector(size: CGSize, anchor: CGRect) -> CGRect {
        func overlap(_ rect: CGRect) -> CGFloat {
            let shared = anchor.intersection(rect)
            return shared.isNull ? 0 : shared.width * shared.height
        }
        return adjacent(size: size, anchor: anchor)
            .min { overlap($0) < overlap($1) } ?? fit(anchor)
    }

    func inspector(current: CGRect, anchor: CGRect) -> CGRect {
        area.contains(current) && !current.intersects(anchor)
            ? current : inspector(size: current.size, anchor: anchor)
    }

    func loupe(at p: CGPoint, avoiding controls: [CGRect]) -> CGRect {
        let size = CGSize(width: 164, height: 196)
        let candidates = [
            CGPoint(x: p.x + 24, y: p.y - 54), CGPoint(x: p.x - 24 - size.width, y: p.y - 54),
            CGPoint(x: p.x - size.width / 2, y: p.y + 24),
            CGPoint(x: p.x - size.width / 2, y: p.y - 24 - size.height)
        ]
        func penalty(_ rect: CGRect) -> CGFloat {
            let covered = controls.reduce(CGFloat.zero) { result, control in
                let part = rect.intersection(control)
                return result + (part.isNull ? 0 : part.width * part.height)
            }
            return covered + (rect.insetBy(dx: -10, dy: -10).contains(p) ? 1_000_000 : 0)
        }
        return candidates.map { fit(CGRect(origin: $0, size: size)) }
            .min { penalty($0) < penalty($1) } ?? area
    }
}

struct PinPlacement: Codable {
    var frame: CGRect
    var screenID: String?
    var relativeCenter: CGPoint?
    // Capture coordinates are already in global points. Preserve a selection
    // that spans displays while those displays still form the same layout.
    var captureLayout: [String: CGRect]?
    // A moved icon, rather than the much larger expanded rectangle, chooses
    // the fallback display and the relative position after a layout change.
    private var movedIcon: CGRect?
    // After a drag on a smaller screen the preferred frame can extend far
    // outside that display. Only the on-screen preview is a fallback anchor.
    private var movedPreview: CGRect?

    init(_ frame: CGRect, screens: [PinScreen], fromCapture: Bool = false) {
        self.frame = frame
        guard let screen = PinScreen.best(for: frame, screens: screens) else { return }
        if fromCapture {
            let participants = screens.filter { !$0.bounds.intersection(frame).isEmpty }
            if !participants.isEmpty {
                captureLayout = Dictionary(participants.map { ($0.id, $0.bounds) }, uniquingKeysWith: { a, _ in a })
            }
        }
        screenID = screen.id
        relativeCenter = CGPoint(x: (frame.midX - screen.area.minX) / max(1, screen.area.width),
                                 y: (frame.midY - screen.area.minY) / max(1, screen.area.height))
    }

    fileprivate var isValid: Bool {
        func valid(_ rect: CGRect) -> Bool {
            rect.size.width > 0 && rect.size.height > 0 &&
                [rect.minX, rect.maxX, rect.minY, rect.maxY].allSatisfy { abs($0) <= CGFloat(Int32.max) }
        }
        if let relativeCenter, !relativeCenter.x.isFinite || !relativeCenter.y.isFinite { return false }
        return valid(frame) && (movedIcon.map(valid) ?? true) && (movedPreview.map(valid) ?? true)
            && (captureLayout?.values.allSatisfy(valid) ?? true)
    }

    // Anchor to the visible preview, whether the pin was created here or
    // dragged from a larger display. Fitting a screen is not a manual resize.
    init(preview: CGRect, preferredSize size: CGSize, screen: PinScreen) {
        self.init(preview, screens: [screen])
        guard size != frame.size else { return }
        movedPreview = frame
        frame.size = size
    }

    fileprivate func expanding(to size: CGSize) -> Self {
        var expanded = self
        expanded.movedIcon = frame
        expanded.frame = CGRect(x: frame.minX, y: frame.maxY - size.height, width: size.width, height: size.height)
        return expanded
    }

    func resolved(on screens: [PinScreen]) -> CGRect {
        let anchor: CGRect
        if let movedIcon {
            anchor = resolvedFrame(movedIcon, on: screens)
        } else if let movedPreview, !screens.contains(where: { $0.id == screenID }) {
            anchor = movedPreview
        } else {
            return resolvedFrame(frame, on: screens)
        }
        guard let target = PinScreen.best(for: anchor, screens: screens) else { return frame }
        let size = target.fit(frame).size
        return target.fit(CGRect(x: anchor.minX, y: anchor.maxY - size.height, width: size.width, height: size.height))
    }

    private func resolvedFrame(_ frame: CGRect, on screens: [PinScreen]) -> CGRect {
        if let screen = screens.first(where: { $0.id == screenID }), let center = relativeCenter {
            if let layout = captureLayout, let original = layout[screen.id] {
                let dx = screen.bounds.minX - original.minX, dy = screen.bounds.minY - original.minY
                if layout.allSatisfy({ id, rect in
                    screens.contains { $0.id == id && $0.bounds == rect.offsetBy(dx: dx, dy: dy) }
                }) {
                    let capture = frame.offsetBy(dx: dx, dy: dy)
                    // Keep the original point coordinates across scale factors
                    // and transparent gaps, but never trust an impossible
                    // restored size or count a transparent gap as a drag target.
                    let desktop = screens.reduce(CGRect.null) { $0.union($1.bounds) }
                    if capture.width <= desktop.width, capture.height <= desktop.height,
                       screens.contains(where: { layout[$0.id] != nil && !$0.area.intersection(capture).isEmpty }) {
                        return capture
                    }
                    return screen.fit(capture)
                }
            }
            // The anchor belongs to the visible preview, even when the saved
            // size is larger than the screen the user dragged it onto.
            let size = screen.fit(frame).size
            let x = screen.area.minX + center.x * screen.area.width - size.width / 2
            let y = screen.area.minY + center.y * screen.area.height - size.height / 2
            return screen.fit(CGRect(origin: CGPoint(x: x, y: y), size: size))
        }
        return PinScreen.best(for: frame, screens: screens)?.fit(frame) ?? frame
    }
}

struct PinState: Codable, Identifiable {
    var id = UUID()
    var sourceID: UUID?
    var text: String?
    var video: PinVideoReference?
    var placement: PinPlacement
    var icon: PinPlacement?
    var created = Date()
    var opacity: Double = 1
    var fontSize: Double = 15
    var pass = false
    var hidden = false
    var sampling = PinSampling()
    var folded: Bool { icon != nil }
    var allowsPass: Bool { pass && !folded }

    private static let iconSize = CGSize(width: 48, height: 48)

    static func iconFrame(for content: CGRect) -> CGRect {
        CGRect(origin: CGPoint(x: content.minX, y: content.maxY - iconSize.height), size: iconSize)
    }

    func displayFrame(on screens: [PinScreen]) -> CGRect {
        let content = placement.resolved(on: screens)
        guard let icon else { return content }
        let proposed = icon.resolved(on: screens)
        // When a display is unplugged, the tiny icon and its expanded window
        // can independently pick different fallback displays. Keep the icon
        // on a screen with usable content, including a spanning capture.
        if screens.contains(where: { $0.area.contains(proposed) && !$0.area.intersection(content).isEmpty }) {
            return proposed
        }
        return PinScreen.best(for: content, screens: screens)?.fit(Self.iconFrame(for: content)) ?? proposed
    }

    // A property list can decode successfully yet contain non-finite geometry
    // or coordinates that overflow during keyboard adjustment. Validate before
    // creating any native window; leave an unreadable recovery copy intact.
    var canRestore: Bool {
        if let video {
            guard text == nil, video.isValid else { return false }
        }
        guard placement.isValid, icon?.isValid != false, (0...1).contains(opacity),
              fontSize > 0, fontSize <= CGFloat(Int32.max) else { return false }
        if let box = sampling.region,
           ![box.minX, box.minY, box.maxX, box.maxY].allSatisfy({ abs($0) <= CGFloat(Int32.max) }) { return false }
        return sampling.points.allSatisfy { UInt32(exactly: $0.x) != nil && UInt32(exactly: $0.y) != nil }
    }

    mutating func normalizeControls() {
        // Recover the reference, even if an old control value would make
        // it invisible, impossible to click or unsafe to lay out as text.
        fontSize = min(48, max(10, fontSize))
        opacity = max(0.15, opacity)
        icon?.frame.size = Self.iconSize
    }

    mutating func rememberMove(_ frame: CGRect, screens: [PinScreen]) {
        guard folded else {
            guard let target = PinScreen.best(for: frame, screens: screens) else { return }
            let size = placement.frame.size
            let origin = CGPoint(x: frame.minX, y: frame.maxY - target.fit(placement.frame).height)
            let visible = target.fit(CGRect(origin: origin, size: size))
            placement = PinPlacement(preview: visible, preferredSize: size, screen: target)
            return
        }
        // Only a user drag changes the expanded anchor. A temporary fallback
        // after unplugging a display must never look like a manual move.
        guard let target = PinScreen.best(for: frame, screens: screens) else { return }
        let moved = PinPlacement(target.fit(frame), screens: [target])
        icon = moved
        placement = moved.expanding(to: placement.frame.size)
    }
}
