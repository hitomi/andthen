import AVFoundation
import SwiftUI
import XCTest
@testable import AndThen

final class LibraryMediaTests: XCTestCase {
    private func temp() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        addTeardownBlock { try? FileManager.default.removeItem(at: url) }
        return url
    }

    func testImageImportKeepsOriginalBytesAndRejectsInvalidData() throws {
        let folder = try temp()
        let url = folder.appendingPathComponent("取景.png")
        let context = try CaptureBitmap.context(CGSize(width: 12, height: 24))
        let image = try XCTUnwrap(context.makeImage())
        let bytes = try CaptureBitmap.png(image)
        try bytes.write(to: url)
        let doc = try LibraryMedia.readImage(url)
        XCTAssertEqual(doc.original, bytes)
        XCTAssertEqual(doc.composite, bytes)
        XCTAssertThrowsError(try LibraryMedia.readImage(folder))
        try Data("不是图片".utf8).write(to: url)
        XCTAssertThrowsError(try LibraryMedia.readImage(url))
        XCTAssertThrowsError(try LibraryMedia.readImage(XCTUnwrap(URL(string: "https://example.invalid/a.png"))))
    }

    fileprivate static func writeMovie(_ url: URL) async throws {
        let writer = try AVAssetWriter(url: url, fileType: .mov)
        let input = AVAssetWriterInput(mediaType: .video, outputSettings: [
            AVVideoCodecKey: AVVideoCodecType.jpeg, AVVideoWidthKey: 64, AVVideoHeightKey: 64
        ])
        let adaptor = AVAssetWriterInputPixelBufferAdaptor(assetWriterInput: input)
        writer.add(input)
        XCTAssertTrue(writer.startWriting())
        writer.startSession(atSourceTime: .zero)
        var buffer: CVPixelBuffer?
        CVPixelBufferCreate(nil, 64, 64, kCVPixelFormatType_32BGRA, nil, &buffer)
        let frame = try XCTUnwrap(buffer)
        CVPixelBufferLockBaseAddress(frame, [])
        if let base = CVPixelBufferGetBaseAddress(frame) {
            memset(base, 190, CVPixelBufferGetBytesPerRow(frame) * CVPixelBufferGetHeight(frame))
        }
        CVPixelBufferUnlockBaseAddress(frame, [])
        XCTAssertTrue(adaptor.append(frame, withPresentationTime: .zero))
        writer.endSession(atSourceTime: CMTime(value: 1, timescale: 1))
        input.markAsFinished()
        await writer.finishWriting()
        XCTAssertEqual(writer.status, .completed)
    }

    @MainActor func testSavedRecordingLoadsInlinePlayer() async throws {
        _ = NSApplication.shared
        // The SwiftUI VideoPlayer overlay resolves its AppKit superclass at runtime.
        // Referring to the class directly here would mask a missing framework link.
        let playerClass: AnyClass = try XCTUnwrap(NSClassFromString("AVPlayerView"))
        let directory = try temp()
        let url: URL
        if let clip = ProcessInfo.processInfo.environment["ANDTHEN_TEST_MOVIE"] {
            url = URL(fileURLWithPath: clip)
        } else {
            url = directory.appendingPathComponent("test.mov")
            try await Self.writeMovie(url)
        }
        let store = try LibraryStore(root: directory.appendingPathComponent("library"))
        let name = "AndThenTest-" + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        let board = NSPasteboard.withUniqueName()
        defer {
            board.releaseGlobally()
            defaults.removePersistentDomain(forName: name)
        }
        let workspace = Workspace(
            store: store, prefs: Preferences(defaults), board: SystemPasteboard(board))
        defer { workspace.shutdown() }
        let result = await RecordingArtifact.read(url)
        let movie = try XCTUnwrap(result)
        let output = try RecordingDestination(url)
        output.writerStarted()
        try output.validateOutput(url)
        try await workspace.recorder.onFinish?(output, movie.thumbnail, movie.duration)
        let item = try XCTUnwrap(store.items(kind: .recording).first)
        XCTAssertNotNil(item.thumbnail)
        XCTAssertNil(item.metadata)
        XCTAssertEqual(item.text, url.path)
        let model = workspace.library
        model.navigate(.recordings, id: item.id)
        for _ in 0..<120 where model.loading { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertFalse(model.loading)
        XCTAssertTrue(LibraryMedia.matches(item, model.active))
        let host = WindowHost()
        host.show(LibraryRoot(model: model, ai: workspace.ai), title: "资料库",
                  size: CGSize(width: 1050, height: 720), present: false)
        defer { host.close() }
        let view = try XCTUnwrap(host.window?.contentView)
        func containsPlayer(_ view: NSView) -> Bool {
            view.isKind(of: playerClass) || view.subviews.contains(where: containsPlayer)
        }
        for _ in 0..<100 where !containsPlayer(view) {
            view.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertTrue(containsPlayer(view))
        XCTAssertFalse(try XCTUnwrap(host.window).isVisible)
        model.navigate(.notes)
        for _ in 0..<100 where containsPlayer(view) {
            view.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertFalse(containsPlayer(view))
    }

    func testReconnectAndRemovePreservesMovedVideoAndMetadata() async throws {
        let directory = try temp()
        let store = try LibraryStore(root: directory.appendingPathComponent("library"))
        let old = directory.appendingPathComponent("before.mov")
        let new = directory.appendingPathComponent("after.mov")
        try await Self.writeMovie(old)
        let item = try store.save(LibraryItem(kind: .recording, title: old.lastPathComponent,
                                               text: old.path, tags: ["现场"], favorite: true))
        try FileManager.default.moveItem(at: old, to: new)
        do {
            try await LibraryMedia.relink(item, to: old, store: store)
            XCTFail("Missing file should not be linked")
        } catch {}
        XCTAssertEqual(try store.item(id: item.id)?.text, old.path)
        try await LibraryMedia.relink(item, to: new, store: store)
        let updated = try XCTUnwrap(store.item(id: item.id))
        XCTAssertEqual(updated.title, new.lastPathComponent)
        XCTAssertEqual(updated.text, new.path)
        XCTAssertTrue(updated.favorite)
        XCTAssertEqual(updated.tags, item.tags)
        XCTAssertNotNil(updated.thumbnail)
        XCTAssertNil(updated.metadata)
        let linkedVideo = try await LibraryMedia.recording(URL(fileURLWithPath: updated.text))
        XCTAssertEqual(linkedVideo.duration, 1, accuracy: 0.02)
        XCTAssertTrue(try store.volumes().isEmpty)
        try store.delete(id: item.id)
        XCTAssertTrue(FileManager.default.fileExists(atPath: new.path))
    }
}

extension WorkspaceTests {
    @MainActor func testPinVideoFromFileClipboardLeavesOtherFilesAndTextAlone() async throws {
        try await withWorkspace { w, board in
            let url = w.store.root.appendingPathComponent("参考.mov")
            try await LibraryMediaTests.writeMovie(url)
            XCTAssertNil(PinController.singleVideo(in: [url.path, url.path]))
            XCTAssertNil(PinController.singleVideo(in: [url.deletingPathExtension().appendingPathExtension("txt").path]))
            defer { for pin in w.pins.sessions { w.pins.close(pin) } }
            try w.clipboard.copy(PasteContent(text: url.path, files: [url.path]))
            let before = board.changeCount
            w.fire(GlobalAction.pin.rawValue)
            for _ in 0..<160 where w.pins.sessions.isEmpty { try await Task.sleep(for: .milliseconds(15)) }
            let pin = try XCTUnwrap(w.pins.sessions.first)
            XCTAssertEqual(pin.state.video?.path, url.path)
            XCTAssertNotNil(pin.playback)
            XCTAssertEqual(board.changeCount, before)
            w.process(.pin, source: ContentSource(value: PasteContent(text: url.path), origin: "剪贴板"))
            XCTAssertEqual(w.pins.sessions.last?.state.text, url.path)
        }
    }

}

extension LibraryMediaTests {
    @MainActor func testPinVideoPlaybackAndRestoreWithoutCatalogOrMovieCopy() async throws {
        _ = NSApplication.shared
        let folder = try temp()
        let url = folder.appendingPathComponent("演示.mov")
        try await Self.writeMovie(url)
        let data = try Data(contentsOf: url)
        let store = try LibraryStore(root: folder.appendingPathComponent("library"))
        let pins = PinController(store: store)
        try await pins.pinVideo(at: url)
        let session = try XCTUnwrap(pins.sessions.first)
        defer { session.shutdown() }
        XCTAssertEqual(session.title, url.lastPathComponent)
        let playback = try XCTUnwrap(session.playback)
        for _ in 0..<160 where playback.duration == 0 { try await Task.sleep(for: .milliseconds(15)) }
        XCTAssertEqual(playback.duration, 1, accuracy: 0.05)
        XCTAssertEqual(playback.player.rate, 0)
        playback.toggleMute()
        XCTAssertFalse(playback.looping)
        playback.looping = true
        playback.toggle()
        for _ in 0..<100 where playback.player.currentTime().seconds < 0.1 {
            try await Task.sleep(for: .milliseconds(10))
        }
        XCTAssertGreaterThan(playback.player.currentTime().seconds, 0)
        session.fold()
        XCTAssertEqual(playback.player.rate, 0)
        session.fold()
        playback.seek(0.5)
        try await Task.sleep(for: .milliseconds(150))
        session.hover(true)
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertTrue(session.tools.isVisible)
        if ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1",
           let dir = ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"] {
            for (panel, name) in [(session.panel, "pin-video"), (session.tools, "pin-video-controls")] {
                let window = CaptureWindow(id: CGWindowID(panel.windowNumber), frame: panel.frame,
                                           isPin: false, ownerPID: getpid())
                let frame = try await ScreenKitWindowCapture().capture(window)
                try CaptureBitmap.png(frame).write(to: URL(fileURLWithPath: dir).appendingPathComponent(name + ".png"))
            }
        }
        session.hide(true)
        XCTAssertEqual(playback.player.rate, 0)
        session.hide(false)
        try pins.flushSafely()
        session.shutdown()
        XCTAssertNil(playback.player.currentItem)
        XCTAssertTrue(try store.values(namespace: "pin-document").isEmpty)
        XCTAssertTrue(try store.items(kind: .recording).isEmpty)
        let restored = PinController(store: store)
        restored.restore()
        let pin = try XCTUnwrap(restored.sessions.first)
        let movie = try XCTUnwrap(pin.playback)
        for _ in 0..<180 where movie.duration == 0 || movie.player.currentTime().seconds < 0.48 {
            try await Task.sleep(for: .milliseconds(15))
        }
        XCTAssertNil(movie.issue)
        XCTAssertEqual(movie.player.currentTime().seconds, 0.5, accuracy: 0.03)
        XCTAssertEqual(movie.player.rate, 0)
        XCTAssertTrue(movie.player.isMuted)
        XCTAssertTrue(movie.looping)
        XCTAssertEqual(movie.player.actionAtItemEnd, .none)
        XCTAssertEqual(pin.state.id, session.id)
        XCTAssertEqual(pin.panel.frame, session.panel.frame)
        restored.close(pin)
        try restored.flushSafely()
        XCTAssertTrue(try store.values(namespace: "pin-state").isEmpty)
        XCTAssertEqual(try Data(contentsOf: url), data)
    }

    @MainActor func testPinVideoRejectsSubstitutedMovieAndRetriesOriginal() async throws {
        _ = NSApplication.shared
        let folder = try temp()
        let url = folder.appendingPathComponent("a.mov")
        let away = folder.appendingPathComponent("original.mov")
        try await Self.writeMovie(url)
        let store = try LibraryStore(root: folder.appendingPathComponent("library"))
        let pins = PinController(store: store)
        let item = try store.save(LibraryItem(kind: .recording, text: url.path))
        let video = try await LibraryMedia.recording(item, store: store)
        let destination = LibraryMedia.Destination.pin(video.file)
        let verified = try await LibraryMedia.actionLocation(for: item, destination: destination, store: store)
        XCTAssertEqual(verified.path, url.path)
        pins.pinVideo(video.file, asset: video.asset, size: CGSize(width: 64, height: 64),
                      position: 0.25, sourceID: item.id)
        let pin = try XCTUnwrap(pins.sessions.first)
        let reference = try XCTUnwrap(pin.state.video)
        try pins.flushSafely(forSources: [item.id])
        try store.delete(id: item.id)
        XCTAssertEqual(pins.sessions.count, 1)
        pin.shutdown()
        try FileManager.default.moveItem(at: url, to: away)
        try await Self.writeMovie(url)
        let restored = PinController(store: store)
        restored.restore()
        let window = try XCTUnwrap(restored.sessions.first)
        defer { restored.close(window) }
        let player = try XCTUnwrap(window.playback)
        for _ in 0..<160 where player.issue == nil { try await Task.sleep(for: .milliseconds(15)) }
        XCTAssertEqual(player.issue, LibraryMediaError.recordingChanged.localizedDescription)
        XCTAssertNil(player.player.currentItem)
        try FileManager.default.removeItem(at: url)
        player.restore(reference)
        for _ in 0..<160 where player.issue == nil { try await Task.sleep(for: .milliseconds(15)) }
        XCTAssertEqual(player.issue, LibraryMediaError.missingRecording.localizedDescription)
        try FileManager.default.moveItem(at: away, to: url)
        player.restore(reference)
        for _ in 0..<160 where player.duration == 0 { try await Task.sleep(for: .milliseconds(15)) }
        XCTAssertNil(player.issue)
        XCTAssertEqual(player.duration, 1, accuracy: 0.05)
        XCTAssertEqual(player.player.rate, 0)
    }
}

extension WorkspaceTests {
    func testRecordingRowPinUsesOnlyItsOwnDetailPlayerAndCheckedFile() async throws {
        try await withWorkspace { workspace, board in
            let url = workspace.store.root.appendingPathComponent("录屏.mov")
            try await LibraryMediaTests.writeMovie(url)
            let row = try workspace.store.save(LibraryItem(kind: .recording, title: "录屏", text: url.path))
            let other = try workspace.store.save(LibraryItem(kind: .recording, title: "同路径", text: url.path))
            let model = workspace.library
            model.navigate(.recordings, id: row.id)
            try await loaded(model)
            let host = WindowHost()
            host.show(LibraryRoot(model: model, ai: workspace.ai), title: "资料库",
                      size: CGSize(width: 1050, height: 720), present: false)
            defer {
                host.close()
                for pin in workspace.pins.sessions { workspace.pins.close(pin) }
            }
            let before = board.changeCount
            let view = try XCTUnwrap(host.window?.contentView)
            let playerClass: AnyClass = try XCTUnwrap(NSClassFromString("AVPlayerView"))
            @MainActor func findPlayer(_ node: NSView) -> AVPlayer? {
                if node.isKind(of: playerClass) { return node.value(forKey: "player") as? AVPlayer }
                for child in node.subviews {
                    if let player = findPlayer(child) { return player }
                }
                return nil
            }
            for _ in 0..<150 where findPlayer(view)?.currentItem?.status != .readyToPlay {
                view.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(15))
            }
            let player = try XCTUnwrap(findPlayer(view))
            XCTAssertEqual(player.currentItem?.status, .readyToPlay)
            player.isMuted = true
            player.actionAtItemEnd = .none
            await player.seek(to: CMTime(value: 1, timescale: 3), toleranceBefore: .zero, toleranceAfter: .zero)

            // Right-clicking another row, even one pointing at the same URL,
            // must not borrow the selected item's progress or audio settings.
            model.perform(.pin, other)
            for _ in 0..<150 where workspace.pins.sessions.isEmpty { try await Task.sleep(for: .milliseconds(15)) }
            let independent = try XCTUnwrap(workspace.pins.sessions.first)
            XCTAssertEqual(independent.state.sourceID, other.id)
            XCTAssertEqual(independent.state.video?.seconds, 0)
            XCTAssertEqual(independent.state.video?.muted, false)
            XCTAssertEqual(independent.state.video?.looping, false)
            workspace.pins.close(independent)

            player.play()
            XCTAssertGreaterThan(player.rate, 0)
            model.perform(.pin, row)
            for _ in 0..<150 where workspace.pins.sessions.isEmpty { try await Task.sleep(for: .milliseconds(15)) }
            let pin = try XCTUnwrap(workspace.pins.sessions.first)
            let movie = try XCTUnwrap(pin.state.video)
            XCTAssertEqual(pin.state.sourceID, row.id)
            XCTAssertEqual(player.rate, 0)
            XCTAssertGreaterThan(movie.seconds, 0.25)
            XCTAssertEqual(movie.seconds, player.currentTime().seconds, accuracy: 0.04)
            XCTAssertTrue(movie.muted)
            XCTAssertEqual(movie.looping, true)
            workspace.pins.close(pin)

            try FileManager.default.moveItem(at: url, to: url.appendingPathExtension("previous"))
            try await LibraryMediaTests.writeMovie(url)
            model.perform(.pin, row)
            for _ in 0..<150 where findPlayer(view) != nil && workspace.pins.sessions.isEmpty {
                view.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(15))
            }
            XCTAssertNil(findPlayer(view))
            XCTAssertTrue(workspace.pins.sessions.isEmpty)
            XCTAssertEqual(board.changeCount, before)
        }
    }

    func testClipboardVideoFilenamesInGalleryAndList() async throws {
        try await withWorkspace { w, _ in
            let names = ["工作室.mov", "落日.mov", "海岸参考视频剪辑的超长文件名称.mp4"]
            for name in names {
                let url = w.store.root.appendingPathComponent(name)
                try w.store.save(LibraryItem(kind: .clipboard, text: url.path, source: "访达", filePaths: [url.path]))
            }
            let model = w.library
            model.navigate(.all)
            try await loaded(model)
            XCTAssertEqual(Set(model.page.items.compactMap { $0.videoFile?.lastPathComponent }), Set(names))
            let panel = ToolPanel()
            defer { panel.contentView = nil; panel.close() }
            for gallery in [true, false] {
                let view = NSHostingView(rootView: LibraryBrowser(model: model, gallery: gallery))
                panel.contentView = view
                panel.setContentSize(CGSize(width: 640, height: 350))
                view.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(200))
                XCTAssertFalse(panel.isVisible)
                try saveSnapshot(view, name: gallery ? "clipboard-video-gallery" : "clipboard-video-list")
            }
        }
    }

    func testQuickVideoLoopPinAndSelectionChange() async throws {
        try await withWorkspace { w, board in
            let url = w.store.root.appendingPathComponent("短片.mov")
            try await LibraryMediaTests.writeMovie(url)
            let row = try w.store.save(LibraryItem(kind: .recording, title: "短片", text: url.path))
            let file = try w.store.addClipboard(LibraryItem(kind: .clipboard, filePaths: [url.path]))
            let model = w.library
            defer { for pin in w.pins.sessions { w.pins.close(pin) } }
            model.navigate(.all)
            try await loaded(model)
            let before = board.changeCount
            model.perform(.pin, row)
            for _ in 0..<150 where w.pins.sessions.isEmpty { try await Task.sleep(for: .milliseconds(15)) }
            let first = try XCTUnwrap(w.pins.sessions.first)
            XCTAssertEqual(first.state.sourceID, row.id)
            XCTAssertEqual(first.state.video?.path, url.path)
            XCTAssertNil(first.state.text)
            w.pins.close(first)
            model.playVideo(row)
            let playback = try XCTUnwrap(model.quickVideo?.playback)
            for _ in 0..<150 where playback.duration == 0 { try await Task.sleep(for: .milliseconds(15)) }
            XCTAssertEqual(playback.duration, 1, accuracy: 0.05)
            XCTAssertGreaterThan(playback.player.rate, 0)
            playback.looping = true
            playback.toggleMute()
            playback.seek(0.85)
            try await Task.sleep(for: .milliseconds(420))
            XCTAssertGreaterThan(playback.player.rate, 0)
            XCTAssertLessThan(playback.player.currentTime().seconds, 0.8)
            XCTAssertGreaterThan(playback.player.currentTime().seconds, 0)
            model.perform(.pin, row)
            for _ in 0..<150 where w.pins.sessions.isEmpty { try await Task.sleep(for: .milliseconds(15)) }
            let pinned = try XCTUnwrap(w.pins.sessions.first?.state.video)
            XCTAssertTrue(pinned.muted)
            XCTAssertEqual(pinned.looping, true)
            XCTAssertEqual(playback.player.rate, 0)
            XCTAssertEqual(pinned.seconds, playback.player.currentTime().seconds, accuracy: 0.04)
            playback.looping = false
            playback.seek(0.85)
            playback.toggle()
            try await Task.sleep(for: .milliseconds(420))
            XCTAssertEqual(playback.player.rate, 0)
            XCTAssertEqual(playback.player.currentTime().seconds, 1, accuracy: 0.05)
            model.playVideo(file)
            XCTAssertNil(playback.player.currentItem)
            let next = try XCTUnwrap(model.quickVideo?.playback)
            for _ in 0..<150 where next.duration == 0 { try await Task.sleep(for: .milliseconds(15)) }
            XCTAssertGreaterThan(next.player.rate, 0)
            model.select(nil)
            XCTAssertEqual(next.player.rate, 0)
            XCTAssertNil(next.player.currentItem)
            XCTAssertNil(model.quickVideo)
            XCTAssertEqual(board.changeCount, before)
            model.playVideo(row)
            model.navigate(.recordings)
            try await loaded(model)
            XCTAssertNil(model.quickVideo)
        }
    }

    func testQuickVideoPlayFromListAndGallery() async throws {
        guard ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" else { return }
        try await withWorkspace { w, _ in
            let url = w.store.root.appendingPathComponent("演示.mov")
            try await LibraryMediaTests.writeMovie(url)
            let row = try w.store.save(LibraryItem(kind: .recording, title: "演示.mov", text: url.path))
            let model = w.library
            model.navigate(.all)
            try await loaded(model)
            for gallery in [false, true] {
                model.select(nil)
                let panel = ToolPanel(key: true)
                defer { panel.contentView = nil; panel.close() }
                let view = NSHostingView(rootView: LibraryBrowser(model: model, gallery: gallery).background(.background))
                panel.contentView = view
                panel.setContentSize(CGSize(width: 570, height: 460))
                panel.center()
                panel.makeKeyAndOrderFront(nil)
                try await Task.sleep(for: .milliseconds(180))
                let name = gallery ? "video-gallery" : "video-list"
                try saveSnapshot(view, name: name)
                @MainActor func click(_ point: CGPoint) throws {
                    for type in [NSEvent.EventType.leftMouseDown, .leftMouseUp] {
                        let event = try XCTUnwrap(NSEvent.mouseEvent(with: type, location: point,
                            modifierFlags: [], timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: panel.windowNumber,
                            context: nil, eventNumber: 1, clickCount: 1, pressure: 1))
                        NSApp.sendEvent(event)
                    }
                }
                try click(gallery ? CGPoint(x: 149, y: 345) : CGPoint(x: 36, y: 395))
                try await Task.sleep(for: .milliseconds(260))
                if let dir = ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"] {
                    let window = CaptureWindow(id: CGWindowID(panel.windowNumber), frame: panel.frame,
                                               isPin: false, ownerPID: getpid())
                    let frame = try await ScreenKitWindowCapture().capture(window)
                    try CaptureBitmap.png(frame).write(to: URL(fileURLWithPath: dir).appendingPathComponent(name + "-playing.png"))
                }
                XCTAssertEqual(model.section, .all)
                XCTAssertEqual(model.active?.id, row.id)
                let video = try XCTUnwrap(model.quickVideo)
                XCTAssertGreaterThan(video.playback.player.rate, 0)
                try click(gallery ? CGPoint(x: 149, y: 345) : CGPoint(x: 200, y: 260))
                try await Task.sleep(for: .milliseconds(80))
                XCTAssertEqual(video.playback.player.rate, 0)
                XCTAssertEqual(model.section, .all)
                XCTAssertTrue(model.quickVideo === video)
                try click(CGPoint(x: 367, y: 35))
                try await Task.sleep(for: .milliseconds(60))
                XCTAssertTrue(video.playback.looping)
                try click(CGPoint(x: 407, y: 35))
                for _ in 0..<150 where w.pins.sessions.isEmpty { try await Task.sleep(for: .milliseconds(15)) }
                let pin = try XCTUnwrap(w.pins.sessions.first)
                XCTAssertEqual(pin.state.video?.looping, true)
                XCTAssertEqual(pin.state.sourceID, row.id)
                w.pins.close(pin)
                model.select(nil)
            }
        }
    }
}
