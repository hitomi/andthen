import AVFoundation
import AppKit
import CAndThenDesktop
import ScreenCaptureKit

/// The Rust driver owns admission, focus, deadlines, retries and retirement.
/// Each SCK backend retains its own lease until late callbacks have returned.
@MainActor enum NativeRecording {
    static func install() {
        andthen_recorder_install(ATMoviePorts(
            create: { lease in
                guard let lease else { return nil }
                let take = MainActor.assumeIsolated { Take(lease) }
                return Unmanaged.passRetained(take).toOpaque()
            },
            release: { context in
                guard let context else { return }
                MainActor.assumeIsolated {
                    Unmanaged<Take>.fromOpaque(context).takeRetainedValue().release()
                }
            },
            perform: { context, request in
                MainActor.assumeIsolated {
                    let take = context.map { Unmanaged<Take>.fromOpaque($0).takeUnretainedValue() }
                    // Consume each transferred device lease once. Rejected requests
                    // release it here, including after a display disappears.
                    let plan = request.feed.flatMap { handle -> ScreenFeed? in
                        guard request.displayID != kCGNullDirectDisplay,
                              let screen = take?.screens.first(where: { $0.id == request.displayID })
                        else {
                            andthen_movie_feed_release(handle)
                            return nil
                        }
                        return ScreenFeed(screen: screen, settings: request.settings,
                                             owning: handle)
                    }
                    let output = request.output.flatMap { watch -> RecordingDestination? in
                        guard let path = request.path else {
                            andthen_movie_unbind(watch)
                            return nil
                        }
                        return RecordingDestination(URL(fileURLWithPath: String(cString: path)), owning: watch)
                    }
                    take?.perform(request, plan: plan, destination: output)
                }
            },
            hevc: ScreenFeed.codec == .hevc))
    }

    @MainActor private final class Take: NSObject {
        private let machine: OpaquePointer
        fileprivate let screens = CaptureScreen.current
        private var output: RecordingDestination?
        private var stream: ScreenRecordingStream?
        private var job: Task<Void, Never>?
        private var pins: Task<Void, Never>?
        private var reader: Task<Void, Never>?
        private var active = true

        init(_ lease: OpaquePointer) { self.machine = lease; super.init() }
        isolated deinit { andthen_recording_release(machine) }
        private func failed(_ error: Error) {
            guard active else { return }
            let fault = error as NSError
            let reason: Int
            if case RecordingIssue.mic = error { reason = AT_REC_MIC }
            else if fault.domain == SCStreamErrorDomain && fault.code == SCStreamError.Code.userDeclined.rawValue {
                reason = AT_REC_DECLINED
            } else { reason = AT_REC_OTHER }
            andthen_recorder_failure(machine, UInt8(reason), fault.localizedDescription)
        }

        func release() {
            active = false
            job?.cancel()
            pins?.cancel()
            NotificationCenter.default.removeObserver(self)
            reader?.cancel()
        }
        @objc private func layoutChanged(_ notification: Notification) {
            stream?.observe(machine, poll: false)
        }
        private func event(_ signal: Int, _ detail: String? = nil) {
            andthen_recorder_event(machine, Unmanaged.passUnretained(self).toOpaque(), UInt8(signal), detail)
        }
        func perform(_ request: ATMovieRequest, plan: ScreenFeed?, destination: RecordingDestination?) {
            // Rust can retire the UI before a pending start completes. A stop
            // is still permitted on that exact retained ScreenCaptureKit object.
            if request.action == AT_REC_STOP {
                if let stream { stop(stream) }
                return
            }
            guard active else { return }
            switch Int(request.action) {
            case AT_REC_PREPARE:
                guard let output = destination else { failed(RecordingIssue.folder); return }
                NotificationCenter.default.addObserver(self, selector: #selector(layoutChanged),
                    name: NSApplication.didChangeScreenParametersNotification, object: nil)
                self.output = output
            case AT_REC_CONSTRUCT:
                guard let target = plan else { failed(RecordingIssue.missing); return }
                operation {
                    guard let output = self.output else { throw RecordingIssue.folder }
                    let stream = try await self.makeStream(target, output: output)
                    guard self.active else { return }
                    self.stream = stream
                    self.event(AT_RUN_CONSTRUCTED)
                }
            case AT_REC_START:
                operation {
                    guard let stream = self.stream else { throw RecordingIssue.stream }
                    try await stream.start()
                    self.event(AT_RUN_STARTED)
                }
            case AT_REC_POLL: stream?.observe(machine, poll: true)
            case AT_REC_UPDATE_PINS:
                pins = Task { [weak self] in
                    guard let self, active, let stream else { return }
                    do { try await stream.updatePins(); event(AT_RUN_PINS_READY) }
                    catch { if !Task.isCancelled { event(AT_RUN_TARGET_LOST, error.localizedDescription) } }
                }
            case AT_REC_WRITING: pins?.cancel()
            case AT_REC_REVIEW: review()
            case AT_REC_FRAME:
                guard let source = plan else {
                    andthen_recorder_still(request.ticket, nil,
                                           RecordingIssue.missing.localizedDescription)
                    return
                }
                snapshot(source, ticket: request.ticket)
            default: break
            }
        }
        private func makeStream(_ plan: ScreenFeed, output: RecordingDestination) async throws -> ScreenRecordingStream {
            try await ScreenRecordingStream(plan, output) { [weak self] event in
                switch event {
                case .streamStopped(let message): self?.event(AT_RUN_STREAM_ENDED, message)
                case .writerFailed(let message): self?.event(AT_RUN_WRITER_FAILED, message)
                case .writerFinished: self?.event(AT_RUN_WRITER_FINISHED)
                }
            }
        }
        private func operation(_ work: @escaping @MainActor () async throws -> Void) {
            job = Task { [weak self] in
                guard let self, active, !Task.isCancelled else { return }
                do { try await work() }
                catch { failed(error) }
            }
        }
        private func stop(_ stream: ScreenRecordingStream) {
            Task.immediate {
                do { try await stream.stop() } catch { event(AT_RUN_STOP_FAILED, error.localizedDescription) }
            }
        }
        private func review() {
            pins?.cancel()
            guard let output else { event(AT_RUN_UNVERIFIED); return }
            reader = Task { [weak self] in
                let artifact = await RecordingArtifact.read(output.file)
                guard !Task.isCancelled, let self, active else { return }
                guard let artifact else { event(AT_RUN_UNVERIFIED); return }
                withExtendedLifetime(artifact.thumbnail) {
                    let cover = Unmanaged.passUnretained(artifact.thumbnail).toOpaque()
                    artifact.tracks.withUnsafeBufferPointer { samples in
                        andthen_recording_playable(self.machine, ATReviewedMovie(cover: cover, video: artifact.video,
                            tracks: samples.baseAddress, count: samples.count, loaded: artifact.loaded))
                    }
                }
            }
        }

        private func snapshot(_ plan: ScreenFeed, ticket: UInt64) {
            Task.immediate {
                do {
                    let frame = try await ScreenRecordingStream.snapshot(plan, using: stream) { self.active }
                    withExtendedLifetime(frame) {
                        andthen_recorder_still(ticket, Unmanaged.passUnretained(frame).toOpaque(), nil)
                    }
                } catch {
                    andthen_recorder_still(ticket, nil, error is CancellationError ? nil : error.localizedDescription)
                }
            }
        }
    }
}
