import AVFoundation
import CoreGraphics
import Foundation
import Observation

/// The frozen image has already been rotated by the display server. Convert only
/// between the flipped preview and AppKit points, leaving the backing scale to the encoder.
struct RecordingPreview {
    let frame: CGRect
    private let screenLength: CGFloat
    private let previewLength: CGFloat
    var size: CGSize { CGSize(width: project(frame.width), height: project(frame.height)) }

    init(frame: CGRect, available: CGSize) {
        self.frame = frame
        let fitWidth = available.width * frame.height <= available.height * frame.width
        screenLength = fitWidth ? frame.width : frame.height
        previewLength = max(0, fitWidth ? available.width : available.height)
    }

    // Retain the ratio until after multiplication. On a 3840 pt portrait
    // display, 248 / 3840 * 960 overshoots the exact click boundary at 62.
    private func project(_ distance: CGFloat) -> CGFloat {
        screenLength > 0 ? distance * previewLength / screenLength : 0
    }
    private func x(_ edge: CGFloat) -> CGFloat { project(edge - frame.minX) }
    private func y(_ edge: CGFloat) -> CGFloat { project(frame.maxY - edge) }

    func local(_ box: CGRect) -> CGRect {
        let left = x(box.minX), top = y(box.maxY)
        return CGRect(x: left, y: top, width: x(box.maxX) - left, height: y(box.minY) - top)
    }

    static func initialDisplay(at cursor: CGPoint, in screens: [CaptureScreen]) -> Int {
        if let index = screens.firstIndex(where: { $0.frame.contains(cursor) }) { return index }
        // The menu bar at the outer top edge can report exactly maxY,
        // which is outside CGRect's half-open containment test.
        return screens.firstIndex {
            ($0.frame.minX...$0.frame.maxX).contains(cursor.x)
                && ($0.frame.minY...$0.frame.maxY).contains(cursor.y)
        } ?? 0
    }

    func region(from a: CGPoint, to b: CGPoint) -> CGRect? {
        guard previewLength > 0, screenLength > 0 else { return nil }
        func unproject(_ distance: CGFloat) -> CGFloat { distance * screenLength / previewLength }
        // Stabilize round-off before integral expansion. Never clamp a
        // real out-of-preview drag to the display: it must be rejected at confirmation.
        func integralEdge(_ value: CGFloat) -> CGFloat {
            abs(value - value.rounded()) < 1e-8 ? value.rounded() : value
        }
        let left = floor(integralEdge(frame.minX + unproject(min(a.x, b.x))))
        let right = ceil(integralEdge(frame.minX + unproject(max(a.x, b.x))))
        let bottom = floor(integralEdge(frame.maxY - unproject(max(a.y, b.y))))
        let top = ceil(integralEdge(frame.maxY - unproject(min(a.y, b.y))))
        return CGRect(x: left, y: bottom, width: right - left, height: top - bottom)
    }

    func target(at point: CGPoint, windows: [CaptureWindow], owners: [CGWindowID: pid_t])
        -> CaptureWindow?
    {
        guard CGRect(origin: .zero, size: size).contains(point) else { return nil }
        // A window spanning displays can have a negative preview origin.
        // Compare shared edges directly, without reconstructing maxX/Y from the width and height.
        return windows.first { window in
            let box = window.frame
            return !window.isPin && owners[window.id] != nil
                && point.x >= x(box.minX) && point.x < x(box.maxX)
                && point.y >= y(box.maxY) && point.y < y(box.minY)
        }
    }

    // Use the same front-to-back hit order as a click. Even an ineligible
    // foreground window obscures the windows behind it. Reference pins are
    // transparent to target selection, independently of the inclusion switch.
    static func windowChoices(on frame: CGRect, windows: [CaptureWindow], owners: [CGWindowID: pid_t])
        -> [CaptureWindow]
    {
        var free = [frame]
        var result: [CaptureWindow] = []
        for window in windows where !window.isPin && owners[window.id] != nil {
            if free.isEmpty { break }
            let box = window.frame
            guard free.contains(where: { !$0.intersection(box).isEmpty }) else { continue }
            if frame.contains(box), box.width >= 16, box.height >= 16 { result.append(window) }
            var remainder: [CGRect] = []
            for rect in free {
                let overlap = rect.intersection(box)
                guard !overlap.isEmpty else { remainder.append(rect); continue }
                let rows = rect.divided(atDistance: overlap.minY - rect.minY, from: .minYEdge)
                let band = rows.remainder.divided(atDistance: overlap.height, from: .minYEdge)
                let sides = band.slice.divided(atDistance: overlap.minX - rect.minX, from: .minXEdge)
                let right = sides.remainder.divided(atDistance: overlap.width, from: .minXEdge).remainder
                for piece in [rows.slice, band.remainder, sides.slice, right] where !piece.isEmpty {
                    remainder.append(piece)
                }
            }
            free = remainder
        }
        return result
    }
}

@MainActor @Observable final class RecordingDraft {
    private(set) var screen: CaptureScreen?
    var kind: RecordingKind = .display { didSet { if kind != oldValue { cancelCheck() } } }
    var window: CaptureWindow? {
        didSet {
            if window?.id != oldValue?.id || window?.frame != oldValue?.frame || window?.isPin != oldValue?.isPin {
                cancelCheck()
            }
        }
    }
    var region: CGRect? { didSet { if region != oldValue { cancelCheck() } } }
    var include = true { didSet { if include != oldValue { cancelCheck() } } }
    var showsCursor = true { didSet { if showsCursor != oldValue { cancelCheck() } } }
    var system = false { didSet { if system != oldValue { cancelCheck() } } }
    private(set) var mic = false
    private(set) var denied = false
    private(set) var requesting: Task<Void, Never>?
    private(set) var checking: Task<Void, Never>?
    private(set) var folderError: String?
    var destination: URL {
        didSet {
            if destination != oldValue { cancelCheck() }
            folderError = nil
        }
    }

    private let location: RecordingLocation

    convenience init(folder: URL, screen: CaptureScreen? = nil) {
        self.init(location: RecordingLocation(existing: folder), screen: screen)
    }

    init(location: RecordingLocation, screen: CaptureScreen? = nil) {
        self.location = location
        destination = location.folder
        self.screen = screen
    }

    func selectDisplay(_ next: CaptureScreen) {
        guard screen != next else { return }
        cancelCheck()
        screen = next
        window = nil
        region = nil
    }

    func useCapture(_ rect: CGRect, window target: CaptureWindow?, in desktop: FrozenDesktop,
                    owners: [CGWindowID: pid_t]) throws {
        guard let screen, screen.frame.contains(rect), rect.width >= 16, rect.height >= 16 else {
            throw RecordingIssue.area
        }
        if let target {
            guard !target.isPin else { throw RecordingIssue.reference }
            guard target.frame == rect, let pid = target.ownerPID, owners[target.id] == pid,
                  RecordingPreview.windowChoices(on: screen.frame, windows: desktop.windows, owners: owners)
                    .contains(where: { $0.id == target.id && $0.ownerPID == pid && $0.frame == rect })
            else { throw RecordingIssue.target }
            kind = .window
            window = target
        } else {
            kind = .region
            region = rect
        }
    }

    func bounds(on screen: CaptureScreen) -> CGRect? {
        switch kind {
        case .display: return screen.frame
        case .window: return window?.frame
        case .region: return region
        }
    }

    func plan(for screen: CaptureScreen, bounds: CGRect?, owners: [CGWindowID: pid_t]) -> RecordingPlan? {
        guard let bounds, self.screen == nil || self.screen == screen else { return nil }
        let target = kind == .window ? window : nil
        let owner = target.flatMap { owners[$0.id] }
        if kind == .window {
            guard let target, !target.isPin, owner != nil, target.frame == bounds else { return nil }
        }
        let plan = RecordingPlan(
            screen: screen, kind: kind, bounds: bounds, windowID: target?.id,
            audio: RecordingAudio(system: system, mic: mic), includePins: include,
            showsCursor: showsCursor, windowOwner: owner)
        guard (try? plan.validate(screens: [screen])) != nil else { return nil }
        return plan
    }

    func checkMic(status: AVAuthorizationStatus = AVCaptureDevice.authorizationStatus(for: .audio)) {
        // Returning from System Settings must never opt a silent take into audio.
        guard requesting == nil else { return }
        denied = status == .denied || status == .restricted
        if mic && status != .authorized {
            mic = false
            cancelCheck()
        }
    }

    func toggleInlineMic(openSettings: @MainActor () -> Bool = { AccessKind.microphone.settings() },
                         onMessage: (String) -> Void) {
        guard checking == nil, requesting == nil else { return }
        if denied {
            if !openSettings() { onMessage(String(localized: "未能打开麦克风设置，请稍后重试。")) }
        } else {
            setMic(!mic)
        }
    }

    func begin(_ plan: RecordingPlan, onStart: @escaping (RecordingPlan, URL) -> Void) {
        let requested = mic
        checkMic()
        guard requested == mic else { return }
        prepare(plan, onStart: onStart)
    }

    func setMic(
        _ enabled: Bool,
        request: @escaping () async -> Bool = {
            await AVCaptureDevice.requestAccess(for: .audio)
        }
    ) {
        guard checking == nil else { return }
        requesting?.cancel()
        requesting = nil
        denied = false
        mic = false
        guard enabled else { return }
        requesting = Task { [weak self] in
            guard !Task.isCancelled else { return }
            let allowed = await request()
            guard !Task.isCancelled, let self else { return }
            self.requesting = nil
            self.denied = !allowed
            self.mic = allowed
        }
    }

    func cancel() {
        requesting?.cancel()
        requesting = nil
        cancelCheck()
    }

    // Changing a choice and restoring it while disk I/O is pending still
    // requires a fresh confirmation, even if the final values compare equal.
    private func cancelCheck() {
        guard let checking else { return }
        checking.cancel()
        self.checking = nil
    }

    private func matches(_ plan: RecordingPlan) -> Bool {
        guard kind == plan.kind, screen == nil || screen == plan.screen,
            include == plan.includePins, system == plan.audio.system, mic == plan.audio.mic,
            showsCursor == plan.showsCursor, bounds(on: plan.screen) == plan.bounds
        else { return false }
        return kind != .window || (window?.id == plan.windowID && window?.isPin == false)
    }

    func prepare(
        _ plan: RecordingPlan,
        deadline: Duration = .seconds(8),
        resolve: (@Sendable (URL) async throws -> URL)? = nil,
        onStart: @escaping (RecordingPlan, URL) -> Void
    ) {
        guard checking == nil, requesting == nil, matches(plan) else { return }
        folderError = nil
        let expires = ContinuousClock.now.advanced(by: deadline)
        checking = Task { [weak self, destination, location] in
            guard !Task.isCancelled else { return }
            let result = await RecordingDeadline.run(until: expires) { () -> Result<(URL, StorageSelection?), Error> in
                do {
                    if let resolve { return .success((try await resolve(destination), nil)) }
                    let file = try location.prepareFile(in: destination)
                    let checked = try StorageSelection(destination, directory: true)
                    return .success((file, checked))
                } catch { return .failure(error) }
            }
            guard !Task.isCancelled, let self else { return }
            self.checking = nil
            // An old disk check may complete after the selected destination
            // or the visible recording/privacy options have changed.
            guard destination == self.destination, self.matches(plan) else { return }
            switch result {
            case .success(let (url, checked)):
                var confirmed = plan
                if let checked { confirmed.checkedDirectory = checked }
                onStart(confirmed, url)
            case .failure: self.folderError = String(localized: "目录不可写，请接回磁盘或更改本次位置。")
            case nil: self.folderError = String(localized: "目录检查超时，请重试或更改本次位置。")
            }
        }
    }
}
