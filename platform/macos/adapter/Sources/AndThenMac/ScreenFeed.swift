import AVFoundation
import AppKit
import CAndThenDesktop
import ScreenCaptureKit

extension ATRect {
    init(_ frame: CGRect) {
        self.init(x: frame.origin.x, y: frame.origin.y, width: frame.size.width, height: frame.size.height)
    }

    var rect: CGRect { CGRect(x: x, y: y, width: width, height: height) }
}

/// Native display identity and geometry used to bind a ScreenCaptureKit recording.
struct CaptureScreen: Equatable, Sendable {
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

/// A single device binding. Only ScreenCaptureKit objects and screen
/// identity stay here. Rust owns the confirmed target and filter state.
@MainActor final class ScreenFeed {
    private let handle: OpaquePointer
    private let screen: CaptureScreen
    private let settings: ATMovieSettings

    init(screen: CaptureScreen, settings: ATMovieSettings, owning handle: OpaquePointer) {
        self.handle = handle
        self.screen = screen
        self.settings = settings
    }

    isolated deinit { andthen_movie_feed_release(handle) }

    private func check(_ code: UInt8) throws {
        switch Int(code) {
        case AT_RECORDING_OK: return
        case AT_RECORDING_MISSING: throw RecordingIssue.missing
        case AT_RECORDING_AREA: throw RecordingIssue.area
        case AT_MOVIE_MOVED: throw RecordingIssue.moved
        case AT_MOVIE_MICROPHONE: throw RecordingIssue.mic
        case AT_MOVIE_PRIVACY: throw RecordingIssue.privacy
        default: throw RecordingIssue.target
        }
    }

    func configuration(still: ATMovieFrame? = nil) -> SCStreamConfiguration {
        let config = SCStreamConfiguration()
        config.width = Int(still?.width ?? settings.width)
        config.height = Int(still?.height ?? settings.height)
        config.captureResolution = .best
        config.minimumFrameInterval = CMTime(value: 1, timescale: 30)
        config.queueDepth = 5
        config.showsCursor = settings.cursor
        config.capturesAudio = still == nil && settings.system
        config.captureMicrophone = still == nil && settings.mic
        config.excludesCurrentProcessAudio = true
        config.sampleRate = 48000
        config.channelCount = 2
        config.streamName = "AndThen · " + [String(localized: "显示器"), String(localized: "窗口"), String(localized: "区域")][Int(settings.kind)]
        if settings.crop { config.sourceRect = settings.source.rect }
        if settings.window != 0 {
            config.ignoreShadowsSingleWindow = true
            config.ignoreShadowsDisplay = true
            config.includeChildWindows = false
        }
        return config
    }

    private func observation(start: Bool = false) -> ATMovieObservation {
        let screens = CaptureScreen.current
        var sample = ATMovieObservation()
        sample.matches = screens.contains(screen) && screens.filter { $0.id == screen.id }.count == 1
        sample.microphone = start && AVCaptureDevice.authorizationStatus(for: .audio) == .authorized
        guard settings.window != 0, let primary = screens.first,
              let rows = CGWindowListCopyWindowInfo(.optionIncludingWindow, settings.window) as? [[String: Any]],
              let row = rows.first,
              let values = row[kCGWindowBounds as String] as? [String: Any],
              let rect = CGRect(dictionaryRepresentation: values as CFDictionary)
        else { return sample }
        sample.window = (row[kCGWindowNumber as String] as? NSNumber)?.uint32Value ?? 0
        sample.owner = (row[kCGWindowOwnerPID as String] as? NSNumber)?.int32Value ?? 0
        sample.visible = row[kCGWindowIsOnscreen as String] as? Bool == true
        sample.bounds = ATRect(CGRect(x: rect.minX, y: primary.frame.maxY - rect.maxY,
                                     width: rect.width, height: rect.height))
        return sample
    }

    @discardableResult func inspect(start: Bool = false, prior: ATMovieFrame? = nil) throws -> ATMovieFrame {
        let sample = observation(start: start)
        let result: ATMovieFrame
        if var before = prior?.bounds {
            result = andthen_movie_inspect(handle, sample, start, &before)
        } else {
            result = andthen_movie_inspect(handle, sample, start, nil)
        }
        try check(result.issue)
        return result
    }

    private var normalWindows: [CGWindowID] {
        guard settings.window == 0 else { return [] }
        return NSApp.windows.compactMap { window in
            guard window.level == .normal, window.isVisible, !window.isMiniaturized,
                  window.isOnActiveSpace, window.windowNumber > 0 else { return nil }
            return CGWindowID(window.windowNumber)
        }
    }

    func observe(_ session: OpaquePointer, poll: Bool, seconds: TimeInterval) {
        let sample = observation()
        normalWindows.withUnsafeBufferPointer { ids in
            andthen_recorder_observe(session, handle, sample,
                ATMovieVisible(windows: ids.baseAddress, count: ids.count), poll, seconds)
        }
    }

    func filter(start: Bool = false) async throws -> SCContentFilter? {
        let visible = normalWindows
        let content: SCShareableContent
        if settings.processOnly { content = try await SCShareableContent.currentProcess }
        else {
            content = try await SCShareableContent.excludingDesktopWindows(
                false, onScreenWindowsOnly: settings.window != 0)
        }
        try Task.checkCancellation()
        try inspect(start: start)
        guard let display = content.displays.first(where: { $0.displayID == screen.id })
        else { throw RecordingIssue.missing }
        let own = content.applications.first { $0.processID == getpid() }
        let windows = content.windows
        let facts = windows.map {
            ATMovieSurface(id: $0.windowID, owner: $0.owningApplication?.processID ?? 0,
                visible: $0.isOnScreen, normal: Int($0.windowLayer) == NSWindow.Level.normal.rawValue)
        }
        var indices = [Int](repeating: 0, count: facts.count)
        let result = visible.withUnsafeBufferPointer { ids in
            facts.withUnsafeBufferPointer { rows in
                indices.withUnsafeMutableBufferPointer { selected in
                    andthen_movie_filter(handle, ATMovieLayers(windows: rows.baseAddress, count: rows.count,
                        selected: selected.baseAddress, visible: ATMovieVisible(windows: ids.baseAddress, count: ids.count),
                        canExclude: own != nil))
                }
            }
        }
        try check(result.issue)
        guard result.changed else { return nil }
        let included = indices.prefix(result.count).map { windows[$0] }
        let filter: SCContentFilter
        if settings.compose {
            filter = SCContentFilter(display: display, including: included)
        } else if settings.window != 0 {
            guard let first = included.first else { throw RecordingIssue.target }
            filter = SCContentFilter(desktopIndependentWindow: first)
        } else {
            guard let own else { throw RecordingIssue.privacy }
            filter = SCContentFilter(display: display, excludingApplications: [own], exceptingWindows: included)
        }
        filter.includeMenuBar = false
        return filter
    }
}
