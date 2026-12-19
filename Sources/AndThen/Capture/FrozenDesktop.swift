import AppKit
import ScreenCaptureKit

struct CaptureScreen: Codable, Equatable, Sendable {
    var id: CGDirectDisplayID
    var frame: CGRect
    var scale: CGFloat
    var rotation: Double
    var identity: String
    init(id: CGDirectDisplayID, frame: CGRect, scale: CGFloat, rotation: Double = 0, identity: String? = nil)
    {
        self.id = id
        self.frame = frame
        self.scale = scale
        self.rotation = rotation
        self.identity = identity ?? String(id)
    }
    /// Match the top-left sampling convention used by sourcePixels and
    /// ScreenCaptureKit, including ties on screens with negative origins.
    func alignedFrame(_ rect: CGRect) -> CGRect {
        guard !rect.isEmpty, scale > 0 else { return rect }
        let w = max(1, roundedPixel(rect.width * scale))
        let h = max(1, roundedPixel(rect.height * scale))
        let left = roundedPixel((rect.midX - frame.minX) * scale - w / 2)
        let top = roundedPixel((frame.maxY - rect.midY) * scale - h / 2)
        return CGRect(x: frame.minX + left / scale, y: frame.maxY - (top + h) / scale,
                      width: w / scale, height: h / scale)
    }

    static func sameLayout(_ saved: [CaptureScreen], _ current: [CaptureScreen]) -> Bool {
        // NSScreen can change enumeration order without changing any pixels.
        saved.count == current.count && Set(saved.map(\.id)).count == saved.count
            && saved.allSatisfy(current.contains)
    }
    @MainActor static var current: [CaptureScreen] {
        NSScreen.screens.compactMap { screen in
            guard
                let id = (screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?
                    .uint32Value
            else { return nil }
            let uuid = CGDisplayCreateUUIDFromDisplayID(id)?.takeRetainedValue()
            return CaptureScreen(
                id: id, frame: screen.frame, scale: screen.backingScaleFactor,
                rotation: CGDisplayRotation(id),
                identity: uuid.map { CFUUIDCreateString(nil, $0) as String } ?? "")
        }
    }
}

struct CaptureWindow {
    let id: CGWindowID
    let frame: CGRect
    let isPin: Bool
    var ownerPID: pid_t?
    var ownerName: String?

    var source: CaptureDocument.Source {
        // Use the name from the same window list as the PID. A fresh process
        // lookup after editing could identify a different owner of a reused PID.
        guard let ownerPID, ownerPID > 0,
            let name = ownerName?.trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty
        else { return .window(nil) }
        return .window(name)
    }

    /// WindowServer returns front-to-back Quartz coordinates. Read geometry
    /// only while targeting a live window, never replace the frozen snap list.
    static func visible(primaryTop: CGFloat, pins: Set<CGWindowID>) -> [CaptureWindow] {
        let rows = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements],
                                              kCGNullWindowID) as? [[String: Any]] ?? []
        return rows.compactMap { row in
            guard let id = row[kCGWindowNumber as String] as? CGWindowID,
                let pid = row[kCGWindowOwnerPID as String] as? pid_t,
                (row[kCGWindowAlpha as String] as? CGFloat ?? 1) > 0
            else { return nil }
            let pin = pid == getpid() && pins.contains(id)
            guard pin || row[kCGWindowLayer as String] as? Int == 0,
                let bounds = row[kCGWindowBounds as String] as? NSDictionary,
                let rect = CGRect(dictionaryRepresentation: bounds), rect.width >= 12, rect.height >= 12
            else { return nil }
            let frame = CGRect(x: rect.minX, y: primaryTop - rect.maxY, width: rect.width, height: rect.height)
            return CaptureWindow(id: id, frame: frame, isPin: pin, ownerPID: pid,
                                 ownerName: row[kCGWindowOwnerName as String] as? String)
        }
    }
}

struct CaptureRegion: Codable {
    struct Piece: Codable {
        let screen: CaptureScreen
        let local: CGRect
    }
    var parts: [Piece]
    private var originalRect: CGRect?
    init(rect: CGRect, screens: [CaptureScreen]) {
        originalRect = rect
        parts = screens.compactMap { screen in
            let crop = rect.intersection(screen.frame)
            guard !crop.isEmpty else { return nil }
            return Piece(screen: screen, local: crop.offsetBy(dx: -screen.frame.minX, dy: -screen.frame.minY))
        }
    }

    func resolved(in screens: [CaptureScreen]) -> CGRect? {
        guard !parts.isEmpty, Set(parts.map { $0.screen.identity }).count == parts.count else { return nil }
        var offset: CGPoint?
        var box = CGRect.null
        for piece in parts {
            let old = piece.screen
            let matches = screens.filter { $0.identity == old.identity }
            guard !old.identity.isEmpty, matches.count == 1, let now = matches.first,
                old.rotation == now.rotation, old.scale == now.scale, old.frame.size == now.frame.size
            else { return nil }
            let shift = CGPoint(x: now.frame.minX - old.frame.minX, y: now.frame.minY - old.frame.minY)
            if let offset, offset != shift { return nil }
            offset = shift
            box = box.union(piece.local.offsetBy(dx: now.frame.minX, dy: now.frame.minY))
        }
        // A snap may extend past a physical edge. Preserve its transparent margin, but
        // never include a new screen that now occupies part of that margin.
        // Changing the primary display adds a large offset, so subtracting it
        // from fractional edges may lose a few low bits. Screen layout, scale
        // and identity above remain exact.
        let epsilon: CGFloat = 1e-8
        if let originalRect, let offset {
            let original = originalRect.offsetBy(dx: offset.x, dy: offset.y)
            guard original.insetBy(dx: -epsilon, dy: -epsilon).contains(box) else { return nil }
            box = original
        }
        let current = CaptureRegion(rect: box, screens: screens)
        guard current.parts.count == parts.count,
            parts.allSatisfy({ saved in
                current.parts.contains {
                    $0.screen.identity == saved.screen.identity
                        && abs($0.local.minX - saved.local.minX) <= epsilon
                        && abs($0.local.maxX - saved.local.maxX) <= epsilon
                        && abs($0.local.minY - saved.local.minY) <= epsilon
                        && abs($0.local.maxY - saved.local.maxY) <= epsilon
                }
            })
        else {
            return nil
        }
        return box
    }
}

// Changing the primary display translates global coordinates by thousands
// of points. Resolve half-pixel ties consistently despite subtraction noise.
private func roundedPixel(_ value: CGFloat) -> CGFloat {
    let lower = floor(value)
    return abs(value - lower - 0.5) <= 1e-8 ? lower + 1 : value.rounded()
}

struct FrozenDisplay {
    let screen: CaptureScreen
    let image: CGImage
    var withPins: CGImage? = nil
    // Bottom-up native pixels, matching Tile.native. A precomposited frame
    // without layer geometry must conservatively be treated as fully changed.
    fileprivate(set) var pinPixels: [CGRect]? = nil
    var scale: CGFloat { CGFloat(image.width) / screen.frame.width }
    fileprivate var verticalScale: CGFloat { CGFloat(image.height) / screen.frame.height }
    func frame(_ pins: Bool) -> CGImage { pins ? (withPins ?? image) : image }
    func localRect(_ global: CGRect) -> CGRect {
        global.offsetBy(dx: -screen.frame.minX, dy: -screen.frame.minY)
    }
    func pixel(_ point: CGPoint) -> CGPoint {
        guard screen.frame.contains(point) else { return CGPoint(x: -1, y: -1) }
        // Subtraction across a negative origin can round an interior point
        // to the far edge. Clamp only after verifying it belongs to this screen.
        let x = min(CGFloat(image.width - 1), floor((point.x - screen.frame.minX) * scale))
        let y = min(CGFloat(image.height - 1), floor((point.y - screen.frame.minY) * verticalScale))
        return CGPoint(x: x, y: CGFloat(image.height - 1) - y)
    }

    // ScreenCaptureKit returns an already oriented frame. Its actual raster
    // dimensions, including independent rounding on each axis, are authoritative.
    fileprivate func sourcePixels(_ box: CGRect, output: CGSize = .zero, outputScale: CGFloat = 0) -> CGRect {
        // Native resolution pieces must contain exactly as many samples as
        // the shared destination edges assigned. Resample only scaled axes.
        let w = scale == outputScale ? output.width : roundedPixel(box.width * scale)
        let h = verticalScale == outputScale ? output.height : roundedPixel(box.height * verticalScale)
        let width = min(CGFloat(image.width), max(1, w))
        let height = min(CGFloat(image.height), max(1, h))
        // Center the integer extent in the approved rectangle. Rounding
        // origin and length independently can include an entire outside pixel.
        let x = roundedPixel((box.midX - screen.frame.minX) * scale - width / 2)
        let y = roundedPixel((screen.frame.maxY - box.midY) * verticalScale - height / 2)
        return CGRect(
            x: min(CGFloat(image.width) - width, max(0, x)),
            y: min(CGFloat(image.height) - height, max(0, y)),
            width: width, height: height)
    }

    struct PinLayer {
        let rect: CGRect
        let alpha: CGFloat
        let image: CGImage
    }

    func addingPins(_ layers: [PinLayer]) throws -> FrozenDisplay {
        let local = layers.filter { $0.alpha > 0 && !$0.rect.intersection(screen.frame).isEmpty }
        guard !local.isEmpty else { return self }
        let ctx = try CaptureBitmap.context(image.captureSize, space: image.colorSpace)
        ctx.draw(image, in: CGRect(origin: .zero, size: image.captureSize))
        ctx.scaleBy(x: scale, y: verticalScale)
        ctx.translateBy(x: -screen.frame.minX, y: -screen.frame.minY)
        for layer in local {
            ctx.setAlpha(layer.alpha)
            ctx.drawRaster(layer.image, in: layer.rect)
        }
        guard let composite = ctx.makeImage() else { throw CaptureError.invalidImage }
        let toPixels = CGAffineTransform(scaleX: scale, y: verticalScale)
        let coverage = local.map { localRect($0.rect).applying(toPixels).integral }
        return FrozenDisplay(screen: screen, image: image, withPins: composite, pinPixels: coverage)
    }
}

struct FrozenDesktop {
    var displays: [FrozenDisplay]
    var windows: [CaptureWindow]
    var pinsAvailable = true
    var screens: [CaptureScreen] { displays.map(\.screen) }
    func window(at point: CGPoint, includingPins: Bool) -> CGRect? {
        windowTarget(at: point, includingPins: includingPins)?.frame
    }
    func windowTarget(at point: CGPoint, includingPins: Bool) -> CaptureWindow? {
        guard screens.contains(where: { $0.frame.contains(point) }) else { return nil }
        return windows.first { (includingPins || !$0.isPin) && $0.frame.contains(point) }
    }
    func scale(_ rect: CGRect) -> CGFloat {
        displays.filter { !$0.screen.frame.intersection(rect).isEmpty }.map(\.scale).max() ?? 1
    }
    /// Two native crops of the same frame share one pixel grid. Use the
    /// actual crop edges, not a scale estimate that could shift a redaction.
    func markupOffset(from old: CGRect, to new: CGRect, outputScale: CGFloat) -> CGPoint {
        let region = old.union(new)
        let parts = displays.filter { !$0.screen.frame.intersection(region).isEmpty }
        if parts.count == 1, let display = parts.first, display.screen.frame.contains(region) {
            let before = display.sourcePixels(old)
            let after = display.sourcePixels(new)
            // Image crops count from the top, markup from the bottom.
            return CGPoint(x: before.minX - after.minX, y: after.maxY - before.maxY)
        }
        return CGPoint(x: (old.minX - new.minX) * outputScale, y: (old.minY - new.minY) * outputScale)
    }

    func outputSize(_ rect: CGRect) -> CGSize {
        let parts = displays.filter { !$0.screen.frame.intersection(rect).isEmpty }
        if parts.count == 1, let only = parts.first, only.screen.frame.contains(rect) {
            return only.sourcePixels(rect).size
        }
        let multiplier = parts.map(\.scale).max() ?? 1
        return CGSize(
            width: roundedPixel(rect.width * multiplier), height: roundedPixel(rect.height * multiplier))
    }

    private struct Tile {
        let display: FrozenDisplay
        let source: CGRect   // CGImage, top-down
        let target: CGRect   // output canvas, bottom-up

        var native: CGRect {
            CGRect(x: source.minX, y: CGFloat(display.image.height) - source.maxY,
                   width: source.width, height: source.height)
        }

        static func project(_ area: CGRect, from src: CGRect, to dst: CGRect) -> CGRect {
            let part = area.intersection(src)
            guard !part.isEmpty else { return .null }
            // Include entire touched pixels. A fraction of one native pixel
            // can become several pixels when the adjacent display joins.
            let x = floor((part.minX - src.minX) * dst.width / src.width)
            let y = floor((part.minY - src.minY) * dst.height / src.height)
            let right = ceil((part.maxX - src.minX) * dst.width / src.width)
            let top = ceil((part.maxY - src.minY) * dst.height / src.height)
            return CGRect(x: dst.minX + x, y: dst.minY + y, width: right - x, height: top - y)
        }
    }

    // Rendering and redactions must agree about every rounded edge, including
    // the final row on displays whose horizontal and vertical scales differ.
    private func tiles(_ rect: CGRect) -> [Tile] {
        let parts = displays.filter { !$0.screen.frame.intersection(rect).isEmpty }
        if parts.count == 1, let only = parts.first, only.screen.frame.contains(rect) {
            let source = only.sourcePixels(rect)
            return [Tile(display: only, source: source, target: CGRect(origin: .zero, size: source.size))]
        }
        let size = outputSize(rect)
        let scale = scale(rect)
        return parts.compactMap { part in
            let box = part.screen.frame.intersection(rect)
            // Quantize shared edges in the same coordinate space. Rounding
            // each piece's width independently can produce gaps or overlaps.
            let x = roundedPixel((box.minX - rect.minX) * scale)
            let y = roundedPixel((box.minY - rect.minY) * scale)
            // Reuse the measured canvas edge instead of subtracting a
            // fractional origin again and potentially losing a pixel.
            let right = part.screen.frame.maxX >= rect.maxX
                ? size.width : roundedPixel((box.maxX - rect.minX) * scale)
            let top = part.screen.frame.maxY >= rect.maxY
                ? size.height : roundedPixel((box.maxY - rect.minY) * scale)
            guard right > x, top > y else { return nil }
            // Clip the source first. Interpolating a full screen into a
            // clipped output can blend pixels outside the approved region.
            let target = CGRect(x: x, y: y, width: right - x, height: top - y)
            let source = part.sourcePixels(box, output: target.size, outputScale: scale)
            return Tile(display: part, source: source, target: target)
        }
    }

    // A selection can cross displays with different scales. Map each integer
    // crop tile back to its own screen, using the same edges as the PNG.
    struct PreviewTile {
        let screen: CGRect
        let pixels: CGRect       // bottom-up portion of the composite
        let destination: CGRect  // global points, snapped to this screen's pixels

        func canvasFrame(size: CGSize) -> CGRect {
            let sx = destination.width / pixels.width
            let sy = destination.height / pixels.height
            return CGRect(x: destination.minX - pixels.minX * sx, y: destination.minY - pixels.minY * sy,
                          width: size.width * sx, height: size.height * sy)
        }
    }

    func previewTiles(_ rect: CGRect) -> [CGDirectDisplayID: PreviewTile] {
        var result: [CGDirectDisplayID: PreviewTile] = [:]
        for tile in tiles(rect) {
            let display = tile.display, screen = display.screen
            let local = tile.native.applying(CGAffineTransform(scaleX: 1 / display.scale, y: 1 / display.verticalScale))
            let destination = local.alignedToPixels(scale: screen.scale)
                .offsetBy(dx: screen.frame.minX, dy: screen.frame.minY)
            result[screen.id] = PreviewTile(screen: screen.frame, pixels: tile.target, destination: destination)
        }
        return result
    }

    func pinsAffectCrop(_ rect: CGRect) -> Bool {
        tiles(rect).contains { tile in
            guard tile.display.withPins != nil else { return false }
            guard let coverage = tile.display.pinPixels else { return true }
            return coverage.contains { !$0.intersection(tile.native).isEmpty }
        }
    }

    /// Project from the last user edit, never from the safety margin added
    /// during a previous resize. Otherwise repeated resizing grows the mask.
    func maskReframer(from old: CGRect, to new: CGRect) -> (CaptureMark, inout CaptureMark) -> Void {
        let destination = tiles(new)
        let outputScale = scale(new)
        // Undo states often share the same geometry. Cache only for this
        // resize, checking the original handles as a mask can move between edits.
        var mapped = [UUID: (origin: CaptureMark.MaskOrigin, start: CGPoint, end: CGPoint)]()
        return { mark, result in
            let origin = mark.maskOrigin ?? CaptureMark.MaskOrigin(selection: old, start: mark.start, end: mark.end)
            if origin.selection == new {
                result.start = origin.start
                result.end = origin.end
                result.maskOrigin = nil
                return
            }
            result.maskOrigin = origin
            if let previous = mapped[mark.id], previous.origin == origin {
                result.start = previous.start
                result.end = previous.end
                return
            }
            let ratio = outputScale / scale(origin.selection)
            let shift = markupOffset(from: origin.selection, to: new, outputScale: outputScale)
            let area = CGRect(x: origin.start.x, y: origin.start.y, width: origin.end.x - origin.start.x,
                              height: origin.end.y - origin.start.y).standardized
            var bounds = area.applying(CGAffineTransform(scaleX: ratio, y: ratio))
                .offsetBy(dx: shift.x, dy: shift.y)
            for before in tiles(origin.selection) {
                guard let after = destination.first(where: { $0.display.screen.id == before.display.screen.id })
                else { continue }
                let pixels = Tile.project(area.integral, from: before.target, to: before.native)
                let required = Tile.project(pixels, from: after.native, to: after.target)
                if !required.isEmpty && !bounds.integral.contains(required) { bounds = bounds.union(required) }
            }
            let forwardX = origin.start.x <= origin.end.x, forwardY = origin.start.y <= origin.end.y
            result.start = CGPoint(x: forwardX ? bounds.minX : bounds.maxX, y: forwardY ? bounds.minY : bounds.maxY)
            result.end = CGPoint(x: forwardX ? bounds.maxX : bounds.minX, y: forwardY ? bounds.maxY : bounds.minY)
            mapped[mark.id] = (origin, result.start, result.end)
        }
    }

    func crop(_ rect: CGRect, includingPins: Bool) throws -> CGImage {
        guard !rect.isEmpty else { throw CaptureError.invalidSelection }
        let pieces = tiles(rect)
        guard let first = pieces.first else { throw CaptureError.invalidSelection }
        if pieces.count == 1, first.display.screen.frame.contains(rect) {
            guard let image = first.display.frame(includingPins).cropping(to: first.source) else {
                throw CaptureError.invalidSelection
            }
            return image
        }
        // Transparent margins do not warrant discarding the original profile.
        let space = first.display.frame(includingPins).colorSpace
        let shared = pieces.dropFirst().allSatisfy { $0.display.frame(includingPins).colorSpace == space }
        let context = try CaptureBitmap.context(outputSize(rect), space: shared ? space : CaptureBitmap.sRGB)
        // Keep each enlarged desktop pixel discrete. Blending neighbouring
        // pixels here can move redacted colours outside a later solid mask.
        context.interpolationQuality = .none
        for piece in pieces {
            guard let crop = piece.display.frame(includingPins).cropping(to: piece.source) else {
                throw CaptureError.invalidSelection
            }
            context.draw(crop, in: piece.target)
        }
        guard let image = context.makeImage() else { throw CaptureError.invalidImage }
        return image
    }
}

@MainActor protocol DesktopFreezing {
    func freeze(pinWindowIDs: [CGWindowID], includingPins: Bool) async throws -> FrozenDesktop
}

@MainActor protocol WindowCapturing {
    func capture(_ target: CaptureWindow) async throws -> CGImage
}

struct ScreenKitWindowCapture: WindowCapturing {
    func capture(_ target: CaptureWindow) async throws -> CGImage {
        guard let pid = target.ownerPID else { throw CaptureError.windowUnavailable }
        let content = try await pid == getpid()
            ? SCShareableContent.currentProcess
            : SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        try Task.checkCancellation()
        // Never pick a replacement by title, geometry, or current stacking order.
        guard let window = content.windows.first(where: {
            $0.windowID == target.id && $0.owningApplication?.processID == pid && $0.isOnScreen
        }) else { throw CaptureError.windowUnavailable }
        let filter = SCContentFilter(desktopIndependentWindow: window)
        let scale = CGFloat(filter.pointPixelScale)
        let size = CGSize(width: (filter.contentRect.width * scale).rounded(),
                          height: (filter.contentRect.height * scale).rounded())
        try CaptureBitmap.validateSize(size)
        // Leave the destination unspecified. WindowServer expands the native
        // pixel bounds for the actual shadow, including its transparent edges.
        let config = SCScreenshotConfiguration()
        config.showsCursor = false
        config.ignoreShadows = false
        config.includeChildWindows = false
        let output = try await SCScreenshotManager.captureScreenshot(contentFilter: filter, configuration: config)
        guard let image = output.sdrImage else { throw CaptureError.invalidImage }
        try CaptureBitmap.validateSize(image.captureSize)
        return image
    }
}

@MainActor struct ScreenKitFreezer: DesktopFreezing {
    var excludedAccessories: @MainActor () -> Set<CGWindowID> = { [] }

    // An ID may have been recycled while awaiting SCShareableContent. Only
    // exclude or redraw windows whose current owner is this application.
    struct Layers {
        let accessories: Set<CGWindowID>
        let requested: Set<CGWindowID>
        let pins: Set<CGWindowID>

        init(visible: Set<CGWindowID>, temporary: Set<CGWindowID>, owners: [CGWindowID: pid_t]) {
            let pid = ProcessInfo.processInfo.processIdentifier
            accessories = temporary.filter { owners[$0] == pid }
            requested = visible.subtracting(accessories)
            pins = requested.filter { owners[$0] == pid }
        }

        func exclusions(available: Bool, includingPins: Bool) -> Set<CGWindowID> {
            !available && includingPins ? accessories : accessories.union(pins)
        }

        func requireExcludedAccessories(_ visible: Set<CGWindowID>) throws {
            // An inspector can open while obtaining the SCWindow list or
            // while awaiting the frames. It cannot be added to an old filter.
            guard visible.isSubset(of: accessories) else { throw CaptureError.pinsUnavailable }
        }

        func selectable(_ id: CGWindowID, normalLayer: Bool) -> Bool {
            !accessories.contains(id) && (normalLayer || pins.contains(id))
        }
    }

    static func canTogglePins(
        visible: Set<CGWindowID>, excluded: Set<CGWindowID>, layerCount: Int, includingPins: Bool
    ) throws -> Bool {
        // A missing SCWindow cannot be excluded by its ID. Do not return a supposedly
        // pin-free image unless every visible pin was included in the filter.
        if visible != excluded && !includingPins { throw CaptureError.pinsUnavailable }
        return visible == excluded && excluded.count == layerCount
    }

    // Cache the application's own visible pin layers once. Both versions share one and the same capture below them.
    private func snapshot(_ id: CGWindowID) -> FrozenDisplay.PinLayer? {
        guard let window = NSApp.window(withWindowNumber: Int(id)), window.isVisible, !window.isMiniaturized,
            let view = window.contentView, !view.isHidden,
            let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds)
        else { return nil }
        view.cacheDisplay(in: view.bounds, to: rep)
        guard let image = rep.cgImage else { return nil }
        return FrozenDisplay.PinLayer(
            rect: window.convertToScreen(view.convert(view.bounds, to: nil)), alpha: window.alphaValue,
            image: image)
    }

    private func visibleAccessories(_ ids: Set<CGWindowID>, on screens: [CaptureScreen]) -> Set<CGWindowID> {
        ids.filter { id in
            guard let window = NSApp.window(withWindowNumber: Int(id)), window.isVisible,
                window.isOnActiveSpace, !window.isMiniaturized, window.alphaValue > 0
            else { return false }
            return screens.contains { !$0.frame.intersection(window.frame).isEmpty }
        }
    }

    func freeze(pinWindowIDs: [CGWindowID], includingPins: Bool) async throws -> FrozenDesktop {
        let screens = CaptureScreen.current
        guard let primary = screens.first else { throw CaptureError.screenUnavailable }
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        try Task.checkCancellation()
        let temporary = excludedAccessories()
        let pinIDs = Set(
            pinWindowIDs.filter { id in
                guard let window = NSApp.window(withWindowNumber: Int(id)) else { return true }
                return window.isVisible && window.isOnActiveSpace && !window.isMiniaturized
                    && window.alphaValue > 0
            })
        var owners: [CGWindowID: pid_t] = [:]
        for window in content.windows
        where pinIDs.contains(window.windowID) || temporary.contains(window.windowID) {
            owners[window.windowID] = window.owningApplication?.processID
        }
        let policy = Layers(visible: pinIDs, temporary: temporary, owners: owners)
        try policy.requireExcludedAccessories(visibleAccessories(temporary, on: screens))
        let order =
            (CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
            as? [[String: Any]])?.compactMap { ($0[kCGWindowNumber as String] as? NSNumber)?.uint32Value }
            ?? []
        let positions = Dictionary(order.enumerated().map { ($1, $0) }, uniquingKeysWith: min)
        var snapshots: [CGWindowID: FrozenDisplay.PinLayer] = [:]
        // Without a stacking order, two overlapping pins cannot be reconstructed faithfully.
        if policy.pins.count < 2 || policy.pins.allSatisfy({ positions[$0] != nil }) {
            for id in policy.pins { snapshots[id] = snapshot(id) }
        }
        let available = try Self.canTogglePins(
            visible: policy.requested, excluded: policy.pins, layerCount: snapshots.count,
            includingPins: includingPins)
        let layers = snapshots.keys.sorted {
            (positions[$0] ?? Int.max) > (positions[$1] ?? Int.max)
        }.compactMap { snapshots[$0] }
        let exclusions = policy.exclusions(available: available, includingPins: includingPins)
        let excluded = content.windows.filter { exclusions.contains($0.windowID) }
        let sorted = content.windows.filter {
            $0.isOnScreen && $0.frame.width >= 12 && $0.frame.height >= 12
                && policy.selectable($0.windowID, normalLayer: $0.windowLayer == 0)
        }.sorted { (positions[$0.windowID] ?? Int.max) < (positions[$1.windowID] ?? Int.max) }
        let windows = sorted.map { window in
            let rect = window.frame
            let pin = available ? snapshots[window.windowID] : nil
            return CaptureWindow(
                id: window.windowID,
                frame: pin?.rect
                    ?? CGRect(
                        x: rect.minX, y: primary.frame.maxY - rect.maxY, width: rect.width,
                        height: rect.height),
                isPin: policy.pins.contains(window.windowID), ownerPID: window.owningApplication?.processID,
                ownerName: window.owningApplication?.applicationName)
        }
        let images = try await withThrowingTaskGroup(of: (CGDirectDisplayID, CGImage).self) { group in
            for screen in screens {
                guard let display = content.displays.first(where: { $0.displayID == screen.id }) else {
                    throw CaptureError.screenUnavailable
                }
                // If a local pin layer cannot be snapshotted, still honor the requested
                // version in a single pass. Do not take a second frame at a later time.
                let filter = SCContentFilter(display: display, excludingWindows: excluded)
                let config = SCStreamConfiguration()
                config.showsCursor = false
                config.width = Int((screen.frame.width * screen.scale).rounded())
                config.height = Int((screen.frame.height * screen.scale).rounded())
                config.captureResolution = .best
                group.addTask {
                    (
                        screen.id,
                        try await SCScreenshotManager.captureImage(
                            contentFilter: filter, configuration: config)
                    )
                }
            }
            var result: [CGDirectDisplayID: CGImage] = [:]
            for try await (id, image) in group { result[id] = image }
            return result
        }
        guard CaptureScreen.sameLayout(screens, CaptureScreen.current) else {
            throw CaptureError.screenUnavailable
        }
        try policy.requireExcludedAccessories(visibleAccessories(excludedAccessories(), on: screens))
        let frames = try screens.map { screen -> FrozenDisplay in
            guard let image = images[screen.id] else { throw CaptureError.screenUnavailable }
            let frame = FrozenDisplay(screen: screen, image: image)
            return available ? try frame.addingPins(layers) : frame
        }
        return FrozenDesktop(displays: frames, windows: windows, pinsAvailable: available)
    }
}
