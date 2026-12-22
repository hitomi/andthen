import AVFoundation
import AppKit
import CAndThenDesktop
import Combine

// AVFoundation presents video directly, without a CPU readback or upload per frame.
final class DesktopVideoSurface: NSView {
    override func makeBackingLayer() -> CALayer { AVPlayerLayer() }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }

    func bind(_ player: AVPlayer?) {
        if player != nil { wantsLayer = true }
        guard let video = layer as? AVPlayerLayer else { return }
        video.backgroundColor = NSColor.black.cgColor
        video.videoGravity = .resizeAspect
        video.player = player
    }
}

private func restrictedAsset(_ url: URL) -> AVURLAsset {
    AVURLAsset(url: url, options: [
        AVURLAssetReferenceRestrictionsKey: AVAssetReferenceRestrictions.forbidAll.rawValue
    ])
}

/// One device for both library and floating video. The caller owns lifetime,
/// restore and transport decisions. Only AVFoundation supplies observer facts.
@MainActor private final class VideoOutput {
    let plane = DesktopVideoSurface()
    let player = AVPlayer()
    private var observer: Any?
    private var observations = Set<AnyCancellable>()

    func open(_ url: URL, ticket: UInt64, muted: Bool, looping: Bool, event: @escaping AndThenAVEvent) {
        close()
        player.isMuted = muted
        player.actionAtItemEnd = looping ? .none : .pause
        let item = AVPlayerItem(asset: restrictedAsset(url))
        player.replaceCurrentItem(with: item)
        plane.bind(player)
        let report: @MainActor (Int) -> Void = { [weak self, weak item] code in
            guard let self, let item, self.player.currentItem === item else { return }
            event(ticket, UInt8(code), self.sample())
        }
        item.publisher(for: \.status).receive(on: DispatchQueue.main)
            .sink { _ in report(AT_AV_CHANGED) }.store(in: &observations)
        player.publisher(for: \.timeControlStatus).receive(on: DispatchQueue.main)
            .sink { _ in report(AT_AV_CHANGED) }.store(in: &observations)
        NotificationCenter.default.publisher(for: AVPlayerItem.didPlayToEndTimeNotification, object: item)
            .receive(on: DispatchQueue.main).sink { _ in report(AT_AV_ENDED) }.store(in: &observations)
        NotificationCenter.default.publisher(for: AVPlayerItem.failedToPlayToEndTimeNotification, object: item)
            .receive(on: DispatchQueue.main).sink { _ in report(AT_AV_FAILED) }.store(in: &observations)
        observer = player.addPeriodicTimeObserver(forInterval: CMTime(value: 1, timescale: 4), queue: .main) { _ in
            MainActor.assumeIsolated { report(AT_AV_CHANGED) }
        }
    }

    func close() {
        observations.removeAll()
        if let observer { player.removeTimeObserver(observer); self.observer = nil }
        plane.bind(nil)
        player.pause()
        player.replaceCurrentItem(with: nil)
        player.actionAtItemEnd = .pause
        player.isMuted = false
    }

    func sample() -> AndThenAVFacts {
        let item = player.currentItem
        let ready = item?.status == .readyToPlay
        return AndThenAVFacts(seconds: player.currentTime().seconds,
                              duration: ready ? item?.duration.seconds ?? 0 : 0,
                              ready: ready, failed: item?.status == .failed,
                              playing: player.timeControlStatus != .paused, advancing: player.rate > 0,
                              muted: player.isMuted, looping: player.actionAtItemEnd == .none)
    }

    func apply(_ op: Int, _ value: Double) -> AndThenAVFacts {
        switch op {
        case AT_AV_STOP:
            close()
            return AndThenAVFacts()
        case AT_AV_READ: break
        case AT_AV_PLAY: player.play()
        case AT_AV_PAUSE: player.pause()
        case AT_AV_MUTE: player.isMuted = value != 0
        case AT_AV_LOOP: player.actionAtItemEnd = value != 0 ? .none : .pause
        case AT_AV_SEEK, AT_AV_SEEK_PLAY:
            player.seek(to: CMTime(seconds: value, preferredTimescale: 600),
                        toleranceBefore: .zero, toleranceAfter: .zero)
            if op == AT_AV_SEEK_PLAY { player.play() }
        default: return AndThenAVFacts()
        }
        return sample()
    }
}

enum AVDevice {
    static let ports = AndThenAVDevice(
        create: {
            MainActor.assumeIsolated {
                let output = VideoOutput()
                return AndThenAVOutput(decoder: Unmanaged.passRetained(output).toOpaque(),
                                       plane: Unmanaged.passUnretained(output.plane).toOpaque())
            }
        },
        open: { raw, bytes, ticket, muted, looping, event in
            guard let raw, let event, let base = bytes.bytes,
                  let path = String(bytes: UnsafeBufferPointer(start: base, count: bytes.length), encoding: .utf8)
            else { return false }
            MainActor.assumeIsolated {
                let output = Unmanaged<VideoOutput>.fromOpaque(raw).takeUnretainedValue()
                output.open(URL(fileURLWithPath: path, isDirectory: false), ticket: ticket,
                            muted: muted, looping: looping, event: event)
            }
            return true
        },
        apply: { raw, op, value in
            guard let raw else { return AndThenAVFacts() }
            return MainActor.assumeIsolated {
                Unmanaged<VideoOutput>.fromOpaque(raw).takeUnretainedValue().apply(Int(op), value)
            }
        },
        release: { raw in
            guard let raw else { return }
            MainActor.assumeIsolated {
                Unmanaged<VideoOutput>.fromOpaque(raw).takeRetainedValue().close()
            }
        })
}

// Only immutable AVFoundation facts leave the decode task. The Rust receiver
// owns the deadline and can discard its interest without retaining this task.
final class NativeMovieProbe: @unchecked Sendable {
    nonisolated static func videoSize(_ asset: AVAsset) async throws -> CGSize {
        guard let track = try await asset.loadTracks(withMediaType: .video).first else {
            throw AVError(.noSourceTrack)
        }
        let (size, transform) = try await track.load(.naturalSize, .preferredTransform)
        return CGRect(origin: .zero, size: size).applying(transform).size
    }

    private let job: Task<Void, Never>

    init(_ path: String, cover: Bool, owner: UnsafeMutableRawPointer, complete: @escaping AndThenMovieResult) {
        let token = UInt(bitPattern: owner)
        job = Task.detached(priority: .userInitiated) {
            let url = URL(fileURLWithPath: path, isDirectory: false)
            let movie = await RecordingArtifact.read(url)
            var size = CGSize.zero
            if movie != nil, !cover, !Task.isCancelled {
                size = (try? await Self.videoSize(restrictedAsset(url))) ?? .zero
            }
            withExtendedLifetime(movie) {
                let image = cover && !Task.isCancelled ? movie?.thumbnail : nil
                complete(UnsafeMutableRawPointer(bitPattern: token), movie != nil && !Task.isCancelled, size.width, size.height,
                         image.map { UnsafeRawPointer(Unmanaged.passUnretained($0).toOpaque()) })
            }
        }
    }

    deinit { job.cancel() }
}
