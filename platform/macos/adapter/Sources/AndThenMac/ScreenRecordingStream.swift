import AVFoundation
import AppKit
import CAndThenDesktop
import ScreenCaptureKit
import Synchronization

/// A stream ending and its movie being finalized are independent events.
enum RecordingEvent: Sendable {
    case streamStopped(String)
    case writerFailed(String)
    case writerFinished
}

typealias RecordingEventHandler = @MainActor @Sendable (RecordingEvent) -> Void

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

/// Bound to one ScreenCaptureKit receiver, including its late callbacks.
/// The Rust watch synchronizes access across delegate and task threads.
final class RecordingDestination: @unchecked Sendable {
    let file: URL
    private let watch: OpaquePointer

    init(_ file: URL, owning watch: OpaquePointer) {
        self.file = file
        self.watch = watch
    }

    deinit { andthen_movie_unbind(watch) }
    func observeWriterStart() { andthen_movie_started(watch) }
    func endCreationWatch() { andthen_movie_ended(watch) }
    func check() throws {
        guard andthen_movie_vacant(watch) else { throw RecordingIssue.folder }
    }
}

@MainActor final class ScreenRecordingStream {
    private let stream: SCStream
    private var activeFilter: SCContentFilter
    private let output: SCRecordingOutput
    private let receiver: RecordingReceiver
    private let target: ScreenFeed
    init(_ target: ScreenFeed, _ destination: RecordingDestination,
         _ receive: @escaping RecordingEventHandler) async throws {
        try Task.checkCancellation()
        guard let filter = try await target.filter(start: true) else { throw RecordingIssue.target }
        self.target = target
        receiver = RecordingReceiver(receive, destination: destination)
        activeFilter = filter
        stream = SCStream(filter: filter, configuration: target.configuration(), delegate: receiver)
        try await Task.detached(priority: .userInitiated) { try destination.check() }.value
        try Task.checkCancellation()
        let config = try target.recordingOutput(at: destination.file)
        output = SCRecordingOutput(configuration: config, delegate: receiver)
        try stream.addRecordingOutput(output)
    }

    func start() async throws {
        try target.inspect(start: true)
        try await stream.startCapture()
    }

    func stop() async throws { try await stream.stopCapture() }

    func observe(_ session: OpaquePointer, poll: Bool) {
        target.observe(session, poll: poll, seconds: poll ? output.recordedDuration.seconds : 0)
    }

    func updatePins() async throws {
        guard let filter = try await target.filter() else { return }
        try await stream.updateContentFilter(filter)
        activeFilter = filter
    }

    static func snapshot(_ target: ScreenFeed, using stream: ScreenRecordingStream?,
                         active: () -> Bool) async throws -> CGImage {
        let source: ScreenFeed
        let filter: SCContentFilter
        if let stream {
            source = stream.target
            filter = stream.activeFilter
        } else {
            source = target
            guard let fresh = try await source.filter() else { throw RecordingIssue.target }
            filter = fresh
        }
        guard active() else { throw CancellationError() }
        let before = try source.inspect()
        let frame = try await SCScreenshotManager.captureImage(
            contentFilter: filter, configuration: source.configuration(still: before))
        try source.inspect(prior: before)
        return frame
    }
}
