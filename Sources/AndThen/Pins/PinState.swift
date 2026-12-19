import AppKit
import Synchronization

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
        func pixel(_ n: CGFloat) -> CGFloat { (n * backingScale).rounded() / backingScale }
        return CGRect(x: pixel(frame.minX), y: pixel(frame.minY),
                      width: pixel(frame.width), height: pixel(frame.height))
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
    fileprivate var canRestore: Bool {
        if let video {
            guard text == nil, video.isValid else { return false }
        }
        guard placement.isValid, icon?.isValid != false, (0...1).contains(opacity),
              fontSize > 0, fontSize <= CGFloat(Int32.max) else { return false }
        if let box = sampling.region,
           ![box.minX, box.minY, box.maxX, box.maxY].allSatisfy({ abs($0) <= CGFloat(Int32.max) }) { return false }
        return sampling.points.allSatisfy { UInt32(exactly: $0.x) != nil && UInt32(exactly: $0.y) != nil }
    }

    fileprivate mutating func normalizeControls() {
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

private struct PinDocumentCopy: Codable {
    // The same document can be pinned twice and independently edited. A
    // missing composite must never silently turn an edited copy into its
    // unredacted original. Older copies predate this field.
    private struct Contents: Codable {
        let pinID: UUID
        let original: Int
        let composite: Int?
        let markup: Int?
        let hashes: [String]?
    }
    private let contents: Contents?
    let id: UUID
    // Older copies carried the full base image inline, even across sibling pins.
    private let original: Data?
    let composite: Data?
    let markup: Data?
    let screenRect: CGRect?

    init(_ document: CaptureDocument, pinID: UUID, baseHash: String) {
        id = document.id
        original = nil
        composite = document.original == document.composite ? nil : document.composite
        markup = document.markup
        screenRect = document.screenRect
        contents = Contents(pinID: pinID, original: document.original.count, composite: composite?.count, markup: markup?.count,
                            hashes: Self.hashes(baseHash, composite, markup))
    }

    // Lengths alone do not distinguish two equally sized valid images.
    // Compute only on document save/restore, never on a window move.
    private static func hashes(_ baseHash: String, _ composite: Data?, _ markup: Data?) -> [String] {
        [baseHash] + [composite, markup].compactMap { $0.map(LibraryDigest.hash) }
    }

    func document(for pinID: UUID, base: (hash: String, bytes: Data)?) throws -> CaptureDocument {
        guard (original == nil) != (base == nil), let original = original ?? base?.bytes else {
            throw LibraryError.damaged("贴图恢复底图缺失或不匹配")
        }
        if let contents {
            guard contents.pinID == pinID, contents.original == original.count,
                  contents.composite == composite?.count, contents.markup == markup?.count,
                  contents.hashes == nil || contents.hashes == Self.hashes(base?.hash ?? LibraryDigest.hash(original), composite, markup)
            else { throw LibraryError.damaged("贴图恢复副本与窗口或标注不匹配") }
        } else if composite == nil, try CaptureMarkup.decode(markup).marks.contains(where: { $0.tool.isMask }) {
            // Legacy copies have no manifest. A sealed mask already belongs
            // to flattened pixels, but editable redactions need a composite.
            throw LibraryError.damaged("旧贴图缺少已遮挡的合成图")
        }
        return CaptureDocument(id: id, original: original, composite: composite ?? original,
                               markup: markup, screenRect: screenRect)
    }
}

final class PinRecovery: Sendable {
    let store: LibraryStore
    private let states = "pin-state"
    private let documents = "pin-document"
    private let bases = "pin-base"
    private let references = "pin-base-ref"
    private enum Change: Sendable {
        case save(PinState, CaptureDocument?)
        case remove
    }
    private let pending = Mutex([UUID: Change]())

    init(store: LibraryStore) { self.store = store }

    func save(_ state: PinState, document: CaptureDocument?) throws {
        try pending.withLock { changes in
            // A later change to position or opacity must not discard a failed edit.
            var image = document
            if image == nil, case let .save(_, previous) = changes[state.id] { image = previous }
            let update = Change.save(state, image)
            changes[state.id] = update
            try write(update, id: state.id)
            changes[state.id] = nil
        }
    }

    private func write(_ update: Change, id: UUID) throws {
        let key = id.uuidString
        switch update {
        case let .save(state, image):
            let encoder = PropertyListEncoder()
            var changes: [(String, String, Data?)] = [(states, key, try encoder.encode(state))]
            guard let image else { return try store.setValues(changes) }
            let hash = LibraryDigest.hash(image.original)
            let copy = PinDocumentCopy(image, pinID: id, baseHash: hash)
            changes.append((documents, key, try encoder.encode(copy)))
            try commit(changes, for: key, base: (hash, image.original))
        case .remove:
            try commit([(states, key, nil), (documents, key, nil)], for: key, base: nil)
        }
    }

    // Keep the last-reference decision and all writes under the same store
    // lock, even when another recovery instance operates on this library.
    private func commit(_ changes: [(String, String, Data?)], for key: String,
                        base: (hash: String, bytes: Data)?) throws {
        try store.locked {
            var updates = changes
            let refs = try store.values(namespace: references)
            let next = base.map { Data($0.hash.utf8) }
            if let base, try store.value(namespace: bases, key: base.hash) != base.bytes {
                updates.append((bases, base.hash, base.bytes))
            }
            if refs[key] != next {
                updates.append((references, key, next))
                if let old = refs[key], !refs.contains(where: { $0.key != key && $0.value == old }),
                   let hash = String(data: old, encoding: .utf8) {
                    updates.append((bases, hash, nil))
                }
            }
            try store.setValues(updates)
        }
    }

    func retryFailedWrites(forSources sources: Set<UUID>? = nil) throws {
        try pending.withLock { changes in
            // A single bad document must not block a different window's save
            // or close. Keep failed entries only, and still signal an unsafe quit.
            var failure: Error?
            for (id, update) in changes {
                if let sources {
                    guard case let .save(state, _) = update, let source = state.sourceID,
                          sources.contains(source) else { continue }
                }
                do {
                    try write(update, id: id)
                    changes[id] = nil
                } catch {
                    if failure == nil { failure = error }
                }
            }
            if let failure { throw failure }
        }
    }

    func restore(_ onIssue: (Error) -> Void) throws -> [(PinState, CaptureDocument?)] {
        let decoder = PropertyListDecoder()
        var loaded: [String: Data] = [:]
        let saved = try store.values(namespace: states)
        return saved.compactMap { key, data -> (PinState, CaptureDocument?)? in
            do {
                var state = try decoder.decode(PinState.self, from: data)
                guard state.id.uuidString == key else { throw LibraryError.damaged("贴窗标识") }
                guard state.canRestore else { throw LibraryError.damaged("贴窗位置或取色数据") }
                state.normalizeControls()
                if state.text != nil || state.video != nil { return (state, nil) }
                let document = try store.locked {
                    guard let bytes = try store.value(namespace: documents, key: key) else {
                        throw LibraryError.damaged("缺少贴图恢复副本")
                    }
                    let copy = try decoder.decode(PinDocumentCopy.self, from: bytes)
                    guard let ref = try store.value(namespace: references, key: key) else {
                        return try copy.document(for: state.id, base: nil)
                    }
                    let hash = String(decoding: ref, as: UTF8.self)
                    if let existing = loaded[hash] { return try copy.document(for: state.id, base: (hash, existing)) }
                    guard let base = try store.value(namespace: bases, key: hash), LibraryDigest.hash(base) == hash else {
                        throw LibraryError.damaged("贴图恢复底图缺失或不匹配")
                    }
                    loaded[hash] = base
                    return try copy.document(for: state.id, base: (hash, base))
                }
                return (state, document)
            } catch {
                onIssue(error)
                return nil
            }
        }.sorted { $0.0.created < $1.0.created }
    }

    func remove(_ id: UUID) throws {
        try pending.withLock { changes in
            changes[id] = .remove
            try write(.remove, id: id)
            changes[id] = nil
        }
    }
}
