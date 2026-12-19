import AVFoundation
import Combine
import SwiftUI

struct PinVideoReference: Codable {
    let path: String
    let stamp: StorageSelection.FileStamp
    var seconds: Double
    var muted = false
    var looping: Bool?  // Absent on older pins.

    var url: URL { URL(fileURLWithPath: path, isDirectory: false) }
    var isValid: Bool {
        path.hasPrefix("/") && !path.utf8.contains(0) && seconds.isFinite && seconds >= 0
    }
}

extension AVPlayer {
    @MainActor func rewindLoopIfNeeded(_ item: AVPlayerItem) {
        // Keep the existing rate. A late notification must never undo a pause.
        guard actionAtItemEnd == .none, currentItem === item, rate > 0 else { return }
        seek(to: .zero, toleranceBefore: .zero, toleranceAfter: .zero)
    }
}

/// Each window has its own playhead. Progress updates never write to the library.
@MainActor final class VideoPlayback: ObservableObject {
    let player = AVPlayer()
    @Published private(set) var issue: String?
    @Published private(set) var duration = 0.0
    @Published private(set) var seconds = 0.0
    @Published private(set) var playing = false
    @Published private(set) var muted = false
    @Published var looping = false {
        didSet { player.actionAtItemEnd = looping ? .none : .pause }
    }
    private var observer: Any?
    private var subscriptions = Set<AnyCancellable>()
    private var loading: Task<Void, Never>?

    func restore(_ reference: PinVideoReference) {
        guard player.currentItem == nil, loading == nil else { return }
        issue = nil
        loading = Task { [weak self] in
            defer { self?.loading = nil }
            do {
                let movie = try await LibraryMedia.recording(reference.url)
                try Task.checkCancellation()
                guard movie.file.fileStamp == reference.stamp else { throw LibraryMediaError.recordingChanged }
                self?.open(movie.asset, reference: reference)
            } catch {
                if !Task.isCancelled { self?.issue = error.localizedDescription }
            }
        }
    }

    func open(_ asset: AVAsset, reference: PinVideoReference? = nil) {
        let item = AVPlayerItem(asset: asset)
        player.replaceCurrentItem(with: item)
        looping = reference?.looping ?? false
        muted = reference?.muted ?? false
        player.isMuted = muted
        seconds = reference?.seconds ?? 0
        player.publisher(for: \.timeControlStatus).receive(on: DispatchQueue.main)
            .sink { [weak self] status in self?.playing = status != .paused }.store(in: &subscriptions)
        item.publisher(for: \.status).receive(on: DispatchQueue.main)
            .sink { [weak self, weak item] status in
                guard let self, let item, player.currentItem === item else { return }
                if status == .failed { failed(); return }
                guard status == .readyToPlay, observer == nil else { return }
                let total = item.duration.seconds
                guard total.isFinite, total > 0 else { failed(); return }
                duration = total
                if let reference, reference.seconds > 0 { seek(reference.seconds) }
                observer = player.addPeriodicTimeObserver(forInterval: CMTime(value: 1, timescale: 4),
                                                           queue: .main) { [weak self] time in
                    MainActor.assumeIsolated {
                        if time.seconds.isFinite { self?.seconds = max(0, time.seconds) }
                    }
                }
            }.store(in: &subscriptions)
        NotificationCenter.default.publisher(for: AVPlayerItem.didPlayToEndTimeNotification, object: item)
            .receive(on: DispatchQueue.main).sink { [weak self, weak item] _ in
                if let item { self?.player.rewindLoopIfNeeded(item) }
            }.store(in: &subscriptions)
        NotificationCenter.default.publisher(for: AVPlayerItem.failedToPlayToEndTimeNotification, object: item)
            .receive(on: DispatchQueue.main).sink { [weak self] _ in self?.failed() }.store(in: &subscriptions)
    }

    func toggle() {
        guard duration > 0 else { return }
        if player.timeControlStatus != .paused { player.pause(); return }
        if player.currentTime().seconds >= duration - 0.01 { seek(0) }
        player.play()
    }

    func toggleMute() {
        muted.toggle()
        player.isMuted = muted
    }

    func seek(_ time: Double) {
        guard time.isFinite, duration > 0 else { return }
        seconds = min(duration, max(0, time))
        player.seek(to: CMTime(seconds: seconds, preferredTimescale: 600),
                    toleranceBefore: .zero, toleranceAfter: .zero)
    }

    private func failed() {
        close()
        issue = String(localized: "播放中断，请检查视频文件及所在磁盘。")
    }

    func close() {
        loading?.cancel()
        subscriptions.removeAll()
        if let observer { player.removeTimeObserver(observer); self.observer = nil }
        player.pause()
        player.replaceCurrentItem(with: nil)
        duration = 0
        playing = false
    }
}

private final class VideoSurface: NSView {
    override func makeBackingLayer() -> CALayer { AVPlayerLayer() }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
}

struct VideoLayer: NSViewRepresentable {
    let player: AVPlayer
    func makeNSView(context: Context) -> NSView {
        let view = VideoSurface()
        view.wantsLayer = true
        (view.layer as? AVPlayerLayer)?.player = player
        return view
    }
    func updateNSView(_ nsView: NSView, context: Context) {
        if let layer = nsView.layer as? AVPlayerLayer, layer.player !== player { layer.player = player }
    }
    static func dismantleNSView(_ view: NSView, coordinator: ()) {
        (view.layer as? AVPlayerLayer)?.player = nil
    }
}

struct PinVideoSurface: View {
    @ObservedObject var playback: VideoPlayback
    let retry: () -> Void

    var body: some View {
        ZStack {
            Color.black
            if let issue = playback.issue {
                VStack(spacing: 8) {
                    Text(issue).font(.callout).multilineTextAlignment(.center).lineLimit(3).help(issue)
                    Button("重试", action: retry)
                }.padding(12).environment(\.colorScheme, .dark)
            } else {
                VideoLayer(player: playback.player)
                if playback.duration == 0 { ProgressView().controlSize(.small) }
            }
        }
        .clipShape(.rect(cornerRadius: 10))
    }
}

struct VideoControls: View {
    @ObservedObject var playback: VideoPlayback
    let compact: Bool
    var showsProgress = true
    @State private var scrub: Double?

    private func time(_ seconds: Double) -> String {
        let s = Int(min(seconds, 999_999_999).rounded(.down))
        return String(format: "%d:%02d", s / 60, s % 60)
    }

    var body: some View {
        HStack(spacing: 4) {
            ToolbarIconButton(playback.playing ? String(localized: "暂停") : String(localized: "播放"), playback.playing ? "pause.fill" : "play.fill") {
                playback.toggle()
            }
            if showsProgress {
                Slider(value: Binding(get: { min(playback.duration, scrub ?? playback.seconds) }, set: { scrub = $0 }),
                       in: 0...max(0.001, playback.duration)) { editing in
                    if !editing, let target = scrub { playback.seek(target); scrub = nil }
                }
                .controlSize(.small).frame(width: compact ? 82 : 140).accessibilityLabel("播放进度")
                .accessibilityAdjustableAction { direction in
                    playback.seek(playback.seconds + (direction == .increment ? 5 : -5))
                }
            }
            if !compact {
                Text(time(scrub ?? playback.seconds)).font(.callout.monospacedDigit())
                    .frame(width: 60).help(String(localized: "总时长 ") + time(playback.duration))
            }
            ToolbarIconButton(playback.muted ? String(localized: "取消静音") : String(localized: "静音"), playback.muted ? "speaker.slash.fill" : "speaker.wave.2.fill") {
                playback.toggleMute()
            }
            ToolbarIconButton(String(localized: "循环播放"), "repeat", selected: playback.looping) {
                playback.looping.toggle()
            }
        }.disabled(playback.duration == 0)
    }
}
