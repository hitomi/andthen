import AppKit
import AVFoundation
import ScreenCaptureKit
import Synchronization

/// A stream ending and its movie being finalized are independent events.
enum RecordingEvent: Sendable {
    case streamStopped(String)
    case writerFailed(String)
    case writerFinished
}

typealias RecordingEventHandler = @MainActor @Sendable (RecordingEvent) -> Void

@MainActor protocol RecordingStream: AnyObject {
    var elapsed: TimeInterval { get }
    var currentBounds: CGRect? { get }
    func start() async throws
    func stop() async throws
    func snapshot() async throws -> CGImage
    func validateTarget() throws
    var needsPinUpdate: Bool { get }
    func updatePins() async throws
}

extension RecordingStream { var currentBounds: CGRect? { nil } }

typealias RecordingStreamFactory = @MainActor (
    _ target: RecordingPlan, _ destination: RecordingDestination, _ control: CGWindowID?,
    _ pins: @escaping () -> [CGWindowID], _ receive: @escaping RecordingEventHandler
) async throws -> any RecordingStream

/// Keep a separate receiver per capture. A delayed callback retains the original
/// session's closure, never the identity of a potentially recycled SCStream.
private final class RecordingReceiver: NSObject, SCStreamDelegate, SCRecordingOutputDelegate {
    let receive: RecordingEventHandler

    private let destination: RecordingDestination

    init(_ receive: @escaping RecordingEventHandler, destination: RecordingDestination) {
        self.receive = receive
        self.destination = destination
    }

    func recordingOutputDidStartRecording(_ recordingOutput: SCRecordingOutput) {
        destination.observeWriterStart()
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        let message = error.localizedDescription
        Task { @MainActor [receive] in receive(.streamStopped(message)) }
    }

    func recordingOutput(_ recordingOutput: SCRecordingOutput, didFailWithError error: Error) {
        destination.endCreationWatch()
        let message = error.localizedDescription
        Task { @MainActor [receive] in receive(.writerFailed(message)) }
    }

    func recordingOutputDidFinishRecording(_ recordingOutput: SCRecordingOutput) {
        destination.endCreationWatch()
        Task { @MainActor [receive] in receive(.writerFinished) }
    }
}

/// ScreenCaptureKit discovers its targets asynchronously. Do not start writing
/// to another disk mounted at the selected path, or reuse an occupied name.
final class RecordingDestination: Sendable {
    // An output is still growing at the first writer callback. Match the
    // underlying file, not its length or modification date, until review.
    private struct Identity: Equatable {
        let device: dev_t
        let inode: ino_t

        init?(_ file: URL) {
            var info = stat()
            guard lstat(file.path, &info) == 0 else { return nil }
            self.init(info)
        }

        init?(_ info: stat) {
            guard (info.st_mode & S_IFMT) == S_IFREG else { return nil }
            device = info.st_dev
            inode = info.st_ino
        }
    }

    private struct Writer {
        var started = false
        var identity: Identity?
        var checked: StorageSelection?
        var changed = false
        var ended = false
    }
    private let writer = Mutex(Writer())
    var hasStarted: Bool { writer.withLock { $0.started } }
    var outputChanged: Bool { writer.withLock { $0.changed } }

    let file: URL
    private let directory: StorageSelection

    init(_ file: URL, checkedDirectory: StorageSelection? = nil) throws {
        guard file.isFileURL, file.host?.isEmpty != false, !file.path(percentEncoded: false).utf8.contains(0),
              file.query == nil, file.fragment == nil, !file.hasDirectoryPath else { throw RecordingIssue.folder }
        self.file = file
        let parent = file.deletingLastPathComponent()
        try RecordingLocation.validate(parent)
        if let checkedDirectory {
            guard checkedDirectory.url.path.utf8.elementsEqual(parent.standardizedFileURL.path.utf8) else { throw RecordingIssue.folder }
            try checkedDirectory.check()
            directory = checkedDirectory
        } else {
            directory = try StorageSelection(parent, directory: true)
        }
    }

    // A link to a moved directory still resolves to the original device and
    // inode. Check the selected path itself as well as the object behind it.
    // After writing, a read-only disk can still supply a valid movie.
    private func checkOutputDirectory() throws {
        try RecordingLocation.requireDirectDirectory(file.deletingLastPathComponent())
        try directory.check()
    }

    // ScreenCaptureKit can announce the writer before creating its file.
    // Only the live writer gets a short creation window. Never adopt a path
    // discovered by the review or registration pass.
    func observeWriterStart() {
        writerStarted()
        guard awaitingCreation else { return }
        Task.detached(priority: .userInitiated) { [weak self] in
            for delay in [2, 4, 8, 16, 32, 64, 125, 250, 500] {
                do { try await Task.sleep(for: .milliseconds(delay)) } catch { return }
                guard let self, self.awaitingCreation else { return }
                self.bindNewFile()
            }
        }
    }

    private var awaitingCreation: Bool {
        writer.withLock { $0.started && !$0.changed && !$0.ended && $0.identity == nil }
    }

    private func bindNewFile() {
        var info = stat()
        let valid = (try? checkOutputDirectory()) != nil
        let exists = valid && lstat(file.path, &info) == 0
        if valid && !exists && errno == ENOENT { return }
        let identity = exists ? Identity(info) : nil
        writer.withLock { state in
            guard !state.ended, !state.changed, state.identity == nil else { return }
            state.identity = identity
            state.changed = identity == nil
        }
    }

    func endCreationWatch() {
        writer.withLock { $0.ended = true }
    }

    func writerStarted() {
        let initial = writer.withLock { state in
            guard !state.started, !state.ended else { return false }
            state.started = true
            return true
        }
        if initial { bindNewFile() }
    }

    func validateOutput(_ url: URL) throws {
        do {
            try checkOutputDirectory()
            let snapshot = try StorageSelection(url, directory: false)
            guard url == file, let current = Identity(file),
                  writer.withLock({ !$0.changed && $0.identity == current }) else {
                throw LibraryError.conflict(String(localized: "录屏文件已被替换或无法确认。"))
            }
            writer.withLock { $0.checked = snapshot }
        } catch {
            writer.withLock { $0.changed = true }
            throw error
        }
    }

    // A library operation can make registration wait well beyond decoding.
    // Use the exact generation checked by the reviewer, not a new snapshot.
    func checkBeforeRegistration() throws {
        guard let checked = writer.withLock({ $0.checked }) else { throw LibraryMediaError.invalidRecording }
        do {
            try checkOutputDirectory()
            guard let current = Identity(file), writer.withLock({ !$0.changed && $0.identity == current })
            else { throw LibraryMediaError.recordingChanged }
            try checked.check()
        } catch {
            throw LibraryMediaError.recordingChanged
        }
    }

    func check() throws {
        try RecordingLocation.validate(file.deletingLastPathComponent())
        try directory.check()
        var status = stat()
        guard lstat(file.path, &status) != 0, errno == ENOENT else {
            throw LibraryError.conflict(String(localized: "录屏文件名已被占用或目录不可写。请重新选择位置。"))
        }
    }
}

@MainActor final class ScreenRecordingStream: RecordingStream {
    private let stream: SCStream
    private var activeFilter: SCContentFilter
    private let output: SCRecordingOutput
    private let receiver: RecordingReceiver
    private let target: RecordingPlan
    private let control: CGWindowID?
    private let pins: () -> [CGWindowID]
    private var knownPins: Set<CGWindowID>
    private var normalWindows: Set<CGWindowID>

    private static func visibleWindows(for target: RecordingPlan, control: CGWindowID?) -> Set<CGWindowID> {
        guard target.kind != .window else { return [] }
        return Set(NSApp.windows.compactMap { window in
            guard window.level == .normal, window.isVisible, !window.isMiniaturized,
                  window.isOnActiveSpace, window.windowNumber > 0 else { return nil }
            let id = CGWindowID(window.windowNumber)
            return id == control ? nil : id
        })
    }
    var elapsed: TimeInterval { output.recordedDuration.seconds }

    private static func shareableContent(for target: RecordingPlan) async throws -> SCShareableContent {
        if target.kind == .window, target.windowOwner == getpid(), !target.includePins {
            return try await SCShareableContent.currentProcess
        }
        // The chooser closes before recording starts. Even a menu-bar-only
        // producer must be available for application-level exclusion.
        return try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: target.kind == .window)
    }

    init(_ target: RecordingPlan, _ destination: RecordingDestination, _ control: CGWindowID?,
         _ pins: @escaping () -> [CGWindowID], _ receive: @escaping RecordingEventHandler) async throws {
        try Task.checkCancellation()
        let visible = Self.visibleWindows(for: target, control: control)
        let content = try await Self.shareableContent(for: target)
        try Task.checkCancellation()
        try Self.validate(target, beforeStart: true)
        let requested = Set(pins())
        let filter = try target.filter(content: content, pins: requested, control: control)
        knownPins = Set(target.pinLayers(in: content, pins: requested, control: control).map(\.windowID))
        normalWindows = visible
        self.target = target
        self.pins = pins
        self.control = control
        receiver = RecordingReceiver(receive, destination: destination)
        activeFilter = filter
        stream = SCStream(filter: filter, configuration: target.settings(), delegate: receiver)
        try await Task.detached(priority: .userInitiated) {
            try destination.check()
        }.value
        try Task.checkCancellation()
        let config = try target.recordingOutput(at: destination.file)
        output = SCRecordingOutput(configuration: config, delegate: receiver)
        try stream.addRecordingOutput(output)
    }

    func start() async throws {
        try Self.validate(target, beforeStart: true)
        try await stream.startCapture()
    }

    func stop() async throws { try await stream.stopCapture() }

    func snapshot() async throws -> CGImage {
        // Reuse the recording's exclusions without retaining a second feed of
        // video frames or changing the live stream's configuration.
        try await Self.snapshot(target, filter: activeFilter)
    }

    static func previewSnapshot(_ target: RecordingPlan, control: CGWindowID,
                                pins: () throws -> [CGWindowID]) async throws -> CGImage {
        let content = try await shareableContent(for: target)
        try Task.checkCancellation()
        let filter = try target.filter(content: content, pins: Set(pins()), control: control)
        return try await snapshot(target, filter: filter)
    }

    private static func snapshot(_ target: RecordingPlan, filter: SCContentFilter) async throws -> CGImage {
        let bounds = try validate(target)
        let config = target.snapshotSettings(windowBounds: bounds)
        let image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: config)
        let latest = try validate(target)
        guard latest?.size == bounds?.size else { throw RecordingIssue.moved }
        return image
    }

    private(set) var currentBounds: CGRect?

    @discardableResult private static func validate(_ target: RecordingPlan, beforeStart: Bool = false) throws -> CGRect? {
        let screens = CaptureScreen.current
        try target.validate(screens: screens)
        if beforeStart && target.audio.mic && AVCaptureDevice.authorizationStatus(for: .audio) != .authorized {
            throw RecordingIssue.mic
        }
        guard let id = target.windowID else { return nil }
        let list = CGWindowListCopyWindowInfo(.optionIncludingWindow, id) as? [[String: Any]]
        guard let primary = screens.first else { throw RecordingIssue.missing }
        return try target.validateWindow(list?.first, primaryTop: primary.frame.maxY, beforeStart: beforeStart)
    }

    func validateTarget() throws { currentBounds = try Self.validate(target) }

    var needsPinUpdate: Bool {
        (target.includePins && Set(pins()) != knownPins)
            || Self.visibleWindows(for: target, control: control) != normalWindows
    }

    func updatePins() async throws {
        let visible = Self.visibleWindows(for: target, control: control)
        let content = try await Self.shareableContent(for: target)
        try Task.checkCancellation()
        try validateTarget()
        let latest = Set(pins())
        // macOS can publish a new pin one snapshot late. Retry only unresolved IDs.
        let resolved = Set(target.pinLayers(in: content, pins: latest, control: control).map(\.windowID))
        guard resolved != knownPins || normalWindows != visible else { return }
        let filter = try target.filter(content: content, pins: latest, control: control)
        try await stream.updateContentFilter(filter)
        activeFilter = filter
        try Task.checkCancellation()
        knownPins = resolved
        normalWindows = visible
    }
}
