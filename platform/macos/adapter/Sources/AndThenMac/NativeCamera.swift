import AppKit
import CAndThenDesktop
import ScreenCaptureKit

/// ScreenCaptureKit's async image APIs. The caller supplies the exact display
/// sizes and window IDs. No stage, selection or document lives in this adapter.
@MainActor enum NativeCamera {
    private static var active: (ticket: UInt64, task: Task<Void, Never>)?

    private enum Failure: LocalizedError {
        case window, display, image, expired

        var errorDescription: String? {
            switch self {
            case .expired: return String(localized: "无法及时截取当前屏幕，请重试。")
            case .window: return String(localized: "原窗口已关闭或不可用，请重新选择。")
            case .display: return String(localized: "显示器暂不可用或布局已改变，请重新取景。")
            case .image: return String(localized: "无法读取或生成图像，请检查原件。")
            }
        }
    }

    static func install() {
        andthen_capture_install(ATCameraDevice(
            desktop: { ticket, screens, count, layers, n, exclusions, m, remaining in
                let deadline: ContinuousClock.Instant? = remaining == .max ? nil :
                    .now.advanced(by: .nanoseconds(Int64(clamping: remaining)))
                MainActor.assumeIsolated {
                    let targets = Array(UnsafeBufferPointer(start: screens, count: count))
                    let isolated = Array(UnsafeBufferPointer(start: layers, count: n))
                    let excluded = Array(UnsafeBufferPointer(start: exclusions, count: m))
                    NativeCamera.start(ticket) {
                        do {
                            let images = try await NativeCamera.desktop(targets, isolated, excluded, deadline)
                            try Task.checkCancellation()
                            let pointers: [UnsafeRawPointer?] = images.map {
                                UnsafeRawPointer(Unmanaged.passUnretained($0).toOpaque())
                            }
                            withExtendedLifetime(images) {
                                pointers.withUnsafeBufferPointer {
                                    andthen_capture_frozen(ticket, $0.baseAddress, $0.count, false, nil)
                                }
                            }
                        } catch {
                            let failure = error as NSError
                            let declined = failure.domain == SCStreamErrorDomain
                                && failure.code == SCStreamError.Code.userDeclined.rawValue
                            andthen_capture_frozen(ticket, nil, 0, declined, failure.localizedDescription)
                        }
                    }
                }
            },
            window: { ticket, id, pid in
                MainActor.assumeIsolated {
                    NativeCamera.start(ticket) {
                        do {
                            let content = try await pid == getpid()
                                ? SCShareableContent.currentProcess
                                : SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
                            try Task.checkCancellation()
                            let window = try NativeCamera.source(content, id, pid)
                            let image = try await NativeCamera.capture(window, shadows: true)
                            try Task.checkCancellation()
                            withExtendedLifetime(image) {
                                andthen_capture_pixels(ticket, Unmanaged.passUnretained(image).toOpaque(), nil)
                            }
                        } catch {
                            andthen_capture_pixels(ticket, nil, error.localizedDescription)
                        }
                    }
                }
            },
            cancel: { ticket in
                MainActor.assumeIsolated {
                    if NativeCamera.active?.ticket == ticket { NativeCamera.active?.task.cancel() }
                }
            }
        ))
    }

    private static func start(_ ticket: UInt64, operation: @escaping @MainActor () async -> Void) {
        active?.task.cancel()
        active = (ticket, Task {
            await operation()
            if active?.ticket == ticket { active = nil }
        })
    }

    private static func source(_ content: SCShareableContent, _ id: CGWindowID, _ owner: pid_t) throws -> SCWindow {
        guard let window = content.windows.first(where: {
            $0.windowID == id && $0.owningApplication?.processID == owner && $0.isOnScreen
        }) else { throw Failure.window }
        return window
    }

    private nonisolated static func check(_ deadline: ContinuousClock.Instant?) throws {
        try Task.checkCancellation()
        if let deadline, ContinuousClock.now >= deadline { throw Failure.expired }
    }

    private static func capture(_ window: SCWindow, shadows: Bool, deadline: ContinuousClock.Instant? = nil) async throws -> CGImage {
        let filter = SCContentFilter(desktopIndependentWindow: window)
        let config = SCScreenshotConfiguration()
        config.showsCursor = false
        config.ignoreShadows = !shadows
        config.includeChildWindows = false
        try check(deadline)
        let result = try await SCScreenshotManager.captureScreenshot(contentFilter: filter, configuration: config)
        guard let image = result.sdrImage else { throw Failure.image }
        return image
    }

    private static func desktop(
        _ targets: [ATCameraDisplay], _ isolated: [CGWindowID], _ excluded: [CGWindowID],
        _ deadline: ContinuousClock.Instant?
    ) async throws -> [CGImage] {
        try check(deadline)
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        try Task.checkCancellation()
        // Never guess an exclusion by title or fall back to unfiltered content.
        let layers = try isolated.map { try source(content, $0, getpid()) }
        let hidden = try layers + excluded.map { try source(content, $0, getpid()) }
        return try await withThrowingTaskGroup(of: (Int, CGImage).self) { group in
            for (index, target) in targets.enumerated() {
                guard let display = content.displays.first(where: { $0.displayID == target.id }) else {
                    throw Failure.display
                }
                let filter = SCContentFilter(display: display, excludingWindows: hidden)
                let config = SCStreamConfiguration()
                config.width = Int(target.width)
                config.height = Int(target.height)
                config.captureResolution = .best
                config.showsCursor = false
                // captureImage also consults the single-window flag when
                // compositing windows into a filtered display screenshot.
                config.ignoreShadowsDisplay = false
                config.ignoreShadowsSingleWindow = false
                group.addTask {
                    try check(deadline)
                    return (index, try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config))
                }
            }
            for (index, window) in layers.enumerated() {
                group.addTask {
                    (targets.count + index, try await capture(window, shadows: false, deadline: deadline))
                }
            }
            var images = [CGImage?](repeating: nil, count: targets.count + layers.count)
            for try await (index, frame) in group { images[index] = frame }
            return images.compactMap { $0 }
        }
    }
}
