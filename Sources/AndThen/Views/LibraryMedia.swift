import AVKit
import SwiftUI
import UniformTypeIdentifiers

extension LibraryModel {
    func importImages() {
        let panel = NSOpenPanel()
        panel.title = String(localized: "导入图片")
        panel.prompt = String(localized: "导入")
        panel.allowedContentTypes = [.image]
        panel.allowsMultipleSelection = true
        panel.canChooseDirectories = false
        panel.begin { [weak self] response in
            if response == .OK { self?.importImages(panel.urls) }
        }
    }

    func importImages(_ urls: [URL]) {
        guard !urls.isEmpty else { return }
        let start = section
        let catalog = workspace.catalog
        workspace.imports += 1
        Task {
            defer { workspace.imports -= 1 }
            var first: UUID?
            var failures: [String] = []
            for url in urls {
                do {
                    let doc = try await Task.detached(priority: .userInitiated) {
                        try LibraryMedia.readImage(url)
                    }.value
                    let item = try await catalog.save(doc, source: String(localized: "图片导入"), title: url.lastPathComponent)
                    if first == nil { first = item.id }
                } catch {
                    failures.append("\(url.lastPathComponent) · \(error.localizedDescription)")
                }
            }
            if let first, start == section { navigate(.images, id: first) }
            let count = urls.count - failures.count
            if failures.isEmpty {
                workspace.notice.show(String(localized: "已导入 \(count) 张图片"))
            } else {
                error = ([String(localized: "已导入 \(count) 张，\(failures.count) 张未能导入。")] + failures).joined(separator: "\n")
            }
        }
    }
}

struct RecordingDetail: View {
    @ObservedObject var model: LibraryModel
    let item: LibraryItem
    @State private var looping = false
    @State private var player: AVPlayer?
    @State private var verifiedFile: StorageSelection?
    @State private var pendingPin: LibraryItem?
    @State private var issue: String?
    @State private var fileTask: Task<Void, Never>?
    @State private var chooser: NSOpenPanel?
    @State private var retry = 0

    private var busy: Bool { fileTask != nil || chooser != nil }
    private struct PlaybackRequest: Equatable {
        var path: Data
        var created: Date
        var version: Int
        var retry: Int
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text(item.title).font(.headline).lineLimit(1).truncationMode(.middle)
                Spacer()
                if fileTask != nil { ProgressView().controlSize(.small).accessibilityLabel("正在检查录屏文件") }
            }
            ZStack {
                if let player, let current = player.currentItem {
                    VideoPlayer(player: player)
                        .onReceive(NotificationCenter.default.publisher(
                            for: AVPlayerItem.didPlayToEndTimeNotification, object: current
                        ).receive(on: DispatchQueue.main)) { _ in player.rewindLoopIfNeeded(current) }
                        .onReceive(current.publisher(for: \.status).receive(on: DispatchQueue.main)) { state in
                            if state == .failed { failed(current) }
                        }
                        .onReceive(NotificationCenter.default.publisher(
                            for: AVPlayerItem.failedToPlayToEndTimeNotification, object: current
                        ).receive(on: DispatchQueue.main)) { _ in failed(current) }
                } else if let issue {
                    VStack(spacing: 12) {
                        if let data = item.thumbnail {
                            LibraryThumbnail(bytes: data, maxPixels: 760).frame(maxHeight: 210)
                                .clipShape(RoundedRectangle(cornerRadius: 8))
                        }
                        Label("视频暂不可用", systemImage: "video.slash").font(.headline)
                        Text(issue).foregroundStyle(.secondary).multilineTextAlignment(.center)
                        Button("重试") { retry += 1 }.disabled(busy)
                    }
                } else {
                    ProgressView()
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            // Changing the link must also cancel a pending manual retry.
            .task(id: PlaybackRequest(path: Data(item.text.utf8), created: item.created,
                                      version: item.version, retry: retry)) { await load() }
            .onReceive(model.pinDisplayedRecording) { requested in
                guard LibraryMedia.matches(item, requested), !busy else { return }
                if verifiedFile != nil { pin() }
                else if issue == nil { pendingPin = requested }
            }
            .onDisappear {
                pendingPin = nil
                player?.pause()
                cancelFileAction()
            }
            Text(item.text).lineLimit(2).truncationMode(.middle).foregroundStyle(.secondary)
                .textSelection(.enabled).help(item.text)
            ViewThatFits(in: .horizontal) {
                HStack { actions }
                VStack(alignment: .leading) { actions }
            }.disabled(busy)
        }
        .padding(18)
    }

    @ViewBuilder private var actions: some View {
        Toggle("循环播放", systemImage: "repeat", isOn: $looping)
            .toggleStyle(.button).labelStyle(.iconOnly).help("循环播放").disabled(player == nil)
            .onChange(of: looping) { _, enabled in player?.actionAtItemEnd = enabled ? .none : .pause }
        Button("贴屏", systemImage: "pin", action: pin)
            .disabled(player == nil || verifiedFile == nil)
        Button("打开视频") {
            if let verifiedFile { access(.player(verifiedFile)) }
        }.disabled(player == nil || verifiedFile == nil)
        Button("在访达中显示") { access(.finder(verifiedFile)) }
        Button("重新关联…") { reconnect() }
    }

    private func pin() {
        if let verifiedFile { access(.pin(verifiedFile)) }
    }

    private func cancelFileAction() {
        fileTask?.cancel()
        fileTask = nil
        let panel = chooser
        chooser = nil
        panel?.cancel(nil)
    }

    private func access(_ destination: LibraryMedia.Destination) {
        guard !busy, LibraryMedia.matches(item, model.active) else { return }
        let current = player
        fileTask = Task {
            defer { if !Task.isCancelled { fileTask = nil } }
            do {
                let url = try await LibraryMedia.actionLocation(for: item, destination: destination, store: model.store)
                guard !Task.isCancelled, LibraryMedia.matches(item, model.active) else { return }
                switch destination {
                case .pin(let file):
                    guard let current, current === player else { return }
                    model.workspace.pins.pinVideo(file, from: current, sourceID: item.id)
                case .player:
                    guard let current, current === player else { return }
                    if !NSWorkspace.shared.open(url) {
                        model.error = String(localized: "无法用默认播放器打开，请在访达中检查视频。")
                    }
                case .finder:
                    NSWorkspace.shared.activateFileViewerSelecting([url])
                }
            } catch {
                guard !Task.isCancelled, LibraryMedia.matches(item, model.active) else { return }
                // A different file at this path needs an explicit retry. Do not
                // silently load it as a side effect of an external action.
                player?.pause()
                player = nil
                verifiedFile = nil
                issue = error.localizedDescription
            }
        }
    }

    private func failed(_ current: AVPlayerItem) {
        guard player?.currentItem === current else { return }
        player?.pause()
        player = nil
        verifiedFile = nil
        issue = String(localized: "播放中断，请检查视频文件及所在磁盘后重试。")
    }

    private func load() async {
        guard !Task.isCancelled else { return }
        cancelFileAction()
        player?.pause()
        player = nil
        verifiedFile = nil
        issue = nil
        do {
            let movie = try await LibraryMedia.recording(item, store: model.store)
            guard !Task.isCancelled, LibraryMedia.matches(item, model.active) else { return }
            verifiedFile = movie.file
            player = AVPlayer(playerItem: AVPlayerItem(asset: movie.asset))
            player?.actionAtItemEnd = looping ? .none : .pause
            let requested = pendingPin
            pendingPin = nil
            if LibraryMedia.matches(item, requested) { pin() }
        } catch {
            if !Task.isCancelled {
                pendingPin = nil
                issue = error.localizedDescription
            }
        }
    }

    private func reconnect() {
        guard !busy, LibraryMedia.matches(item, model.active) else { return }
        let panel = NSOpenPanel()
        panel.title = String(localized: "重新关联录屏")
        panel.message = String(localized: "选择移动后的视频。确认后将更新位置和封面，保留原来的标签、备注与收藏。")
        panel.prompt = String(localized: "重新关联")
        panel.allowedContentTypes = [.movie]
        chooser = panel
        panel.begin { [weak panel] response in
            guard let panel, chooser === panel else { return }
            chooser = nil
            guard response == .OK, let url = panel.url, LibraryMedia.matches(item, model.active) else { return }
            fileTask = Task {
                defer { if !Task.isCancelled { fileTask = nil } }
                do {
                    try await LibraryMedia.relink(item, to: url, store: model.store)
                } catch is CancellationError {
                    return
                } catch {
                    if !Task.isCancelled, LibraryMedia.matches(item, model.active) {
                        model.error = String(localized: "未能重新关联。\(error.localizedDescription)")
                    }
                }
            }
        }
    }
}
