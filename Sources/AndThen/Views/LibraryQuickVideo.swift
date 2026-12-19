import AVFoundation
import SwiftUI

/// Only the explicitly playing row owns a player. Playback ticks update its controls, not the library.
@MainActor final class LibraryQuickVideo {
    let item: LibraryItem
    let playback = VideoPlayback()
    private(set) var file: StorageSelection?
    private(set) var load: Task<Void, Never>?

    init(_ item: LibraryItem, model: LibraryModel) {
        self.item = item
        load = Task { [weak self, weak model, store = model.store] in
            do {
                let movie = try await LibraryMedia.recording(item, store: store)
                guard let self, let model, model.quickVideo === self,
                      LibraryMedia.matches(item, model.active), !Task.isCancelled else { return }
                file = movie.file
                playback.open(movie.asset)
                playback.player.play()
            } catch {
                guard let self, let model, model.quickVideo === self, !Task.isCancelled else { return }
                model.quickVideo = nil
                model.error = error.localizedDescription
            }
        }
    }

    func stop() {
        load?.cancel()
        playback.close()
    }
}

extension LibraryModel {
    func playVideo(_ item: LibraryItem) {
        guard section.gallery, item.isVideo, LibraryMedia.matches(item, page.items.first { $0.id == item.id })
        else { return }
        select(item.id)
        if let quickVideo, LibraryMedia.matches(item, quickVideo.item) {
            quickVideo.playback.toggle()
            return
        }
        quickVideo = LibraryQuickVideo(item, model: self)
        scrollTo = item.id
    }

    func pinVideo(_ item: LibraryItem) {
        // The detail owns the native player and its verified file. Opening the
        // path a second time here would discard playback state and file identity.
        if section == .recordings, state.chosen == [item.id], LibraryMedia.matches(item, active) {
            pinDisplayedRecording.send(item)
            return
        }
        let preview = quickVideo.flatMap { LibraryMedia.matches(item, $0.item) ? $0 : nil }
        Task { [weak self, store, pins = workspace.pins] in
            do {
                if let preview {
                    // A pin requested during loading must use the same verified file.
                    await preview.load?.value
                    guard self?.quickVideo === preview, let file = preview.file else { return }
                    _ = try await LibraryMedia.actionLocation(for: item, destination: .pin(file), store: store)
                    guard self?.quickVideo === preview else { return }
                    pins.pinVideo(file, from: preview.playback.player, sourceID: item.id)
                } else {
                    let movie = try await LibraryMedia.recording(item, store: store)
                    let size = try await PinController.videoSize(movie.asset)
                    _ = try await LibraryMedia.actionLocation(for: item, destination: .pin(movie.file), store: store)
                    pins.pinVideo(movie.file, asset: movie.asset, size: size, sourceID: item.id)
                }
            } catch {
                self?.error = error.localizedDescription
            }
        }
    }
}

struct InlineVideo: View {
    @ObservedObject var playback: VideoPlayback

    var body: some View {
        Button { playback.toggle() } label: {
            ZStack {
                Color.black
                VideoLayer(player: playback.player)
                if playback.duration == 0 {
                    ProgressView().controlSize(.small).environment(\.colorScheme, .dark)
                } else if !playback.playing {
                    VideoPlaySymbol()
                }
            }
            .contentShape(Rectangle())
        }.buttonStyle(.plain).accessibilityLabel(playback.playing ? "暂停" : "播放")
    }
}

struct VideoPlaySymbol: View {
    var body: some View {
        Image(systemName: "play.circle.fill").font(.largeTitle).symbolRenderingMode(.palette)
            .foregroundStyle(.white, .black.opacity(0.56))
    }
}
