import AppKit
import SwiftUI
import XCTest

@testable import AndThen

private struct WorkspaceTestTransport: AITransport {
    func complete(
        _ request: AIRequest, credentials: any AICredentials, receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        await receive("已回答")
    }
}

@MainActor final class WorkspaceTests: XCTestCase {
    func withWorkspace(_ run: (Workspace, NSPasteboard) async throws -> Void) async throws {
        _ = NSApplication.shared
        let name = "AndThenTest-" + UUID().uuidString
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(name)
        let defaults = UserDefaults(suiteName: name)!
        let board = NSPasteboard.withUniqueName()
        defer {
            board.releaseGlobally()
            defaults.removePersistentDomain(forName: name)
            try? FileManager.default.removeItem(at: url)
        }
        let store = try LibraryStore(root: url, mergeMasks: { try ImageProtection.merge($0, $1) })
        let w = Workspace(
            store: store, prefs: Preferences(defaults), board: SystemPasteboard(board), aiTransport: WorkspaceTestTransport())
        defer { w.shutdown() }
        try await run(w, board)
    }

    func testLocalHistoryEditsTheOriginalServiceFields() async throws {
        try await withWorkspace { w, _ in
            let panel = ToolPanel(key: true)
            let service = AIService(name: "OpenRouter", address: "https://example.invalid/v1",
                                    models: [AIModel(name: "placeholder-model")])
            let sheet = NSWindow(contentViewController: NSHostingController(
                rootView: AIServiceEditor(controller: w.ai, service: service)))
            sheet.isReleasedWhenClosed = false
            defer { sheet.close(); panel.close() }
            sheet.contentView?.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(120))
            @MainActor func fields(_ view: NSView) -> [NSTextField] {
                if let field = view as? NSTextField, field.isEditable { return [field] }
                return view.subviews.flatMap(fields)
            }
            let views = fields(try XCTUnwrap(sheet.contentView))
            let address = try XCTUnwrap(views.first { $0.stringValue == service.address })
            let model = try XCTUnwrap(views.first { $0.stringValue == service.models[0].name })
            let key = try XCTUnwrap(views.first { $0 is NSSecureTextField })
            for (field, text) in [(address, "https://test.invalid/v1"), (model, "test-model"), (key, "dummy-value")] {
                XCTAssertTrue(sheet.makeFirstResponder(field))
                field.selectText(nil)
                let target = try XCTUnwrap(LocalPasteTarget(window: sheet, panel: panel))
                let value = PasteContent(text: text)
                XCTAssertThrowsError(try target.insert(value) { false })
                try target.insert(value) { true }
                XCTAssertEqual(field.stringValue, text)
                try await Task.sleep(for: .milliseconds(50))
            }
            XCTAssertFalse(sheet.isVisible)
            XCTAssertTrue(w.ai.settings.services.isEmpty)
        }
    }

    func testLocalPasteRejectsAnotherFieldOrMovedCaret() async throws {
        _ = NSApplication.shared
        let panel = ToolPanel(key: true)
        let first = NSTextField(string: "abcdef")
        let second = NSTextField(string: "123456")
        let host = NSWindow(contentRect: CGRect(x: 0, y: 0, width: 320, height: 110),
                            styleMask: [.titled], backing: .buffered, defer: false)
        host.isReleasedWhenClosed = false
        host.contentView = NSStackView(views: [first, second])
        defer { host.close(); panel.close() }
        XCTAssertTrue(host.makeFirstResponder(first))
        first.selectText(nil)
        let target = try XCTUnwrap(LocalPasteTarget(window: host, panel: panel))
        XCTAssertTrue(target.matchesEditor)
        let value = PasteContent(text: "replacement")
        XCTAssertThrowsError(try target.insert(value) { false })
        first.currentEditor()?.selectedRange = NSRange(location: 1, length: 0)
        XCTAssertThrowsError(try target.insert(value) { true })
        XCTAssertTrue(host.makeFirstResponder(second))
        second.selectText(nil)
        XCTAssertThrowsError(try target.insert(value) { true })
        var next = target
        next.ranges = nil
        XCTAssertThrowsError(try next.insert(value) { true })
        XCTAssertEqual(first.stringValue, "abcdef")
        XCTAssertEqual(second.stringValue, "123456")
    }

    func testLibraryPresenceTracksOpenCloseAndReopen() async throws {
        guard ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" else { return }
        try await withWorkspace { w, _ in
            var states = [Bool]()
            w.libraryOpenChanged = { states.append($0) }
            w.openLibrary()
            let first = try XCTUnwrap(w.libraryHost.window)
            w.openLibrary(.conversations)
            XCTAssertTrue(first === w.libraryHost.window)
            XCTAssertEqual(states, [true])
            w.libraryHost.close()
            XCTAssertEqual(states, [true, false])
            w.openLibrary()
            w.libraryHost.close()
            XCTAssertEqual(states, [true, false, true, false])
        }
    }

    func testRecordingChooserClosesBackToCaptureWithoutSaving() async throws {
        guard ProcessInfo.processInfo.environment["ANDTHEN_TEST_VISIBLE_PANELS"] == "1" else { return }
        try await withWorkspace { w, board in
            let count = board.changeCount
            let screen = CaptureScreen(id: 1, frame: CGRect(x: 0, y: 0, width: 500, height: 350), scale: 1)
            let image = try XCTUnwrap(CaptureBitmap.context(screen.frame.size).makeImage())
            let scene = FrozenDesktop(displays: [FrozenDisplay(screen: screen, image: image)], windows: [])
            let point = CGPoint(x: 60, y: 50)
            defer { w.capture.cancel() }
            try w.capture.prepareSelection(scene, repeatLast: false, pointer: point, includingPins: true)
            w.capture.begin(at: point)
            w.capture.end(at: CGPoint(x: 410, y: 280))
            let canvas = try XCTUnwrap(w.capture.canvas)
            w.capture.chooseRecording()
            XCTAssertTrue(w.recorder.isActive)
            XCTAssertFalse(w.recorder.isRecording)
            XCTAssertFalse(NSApp.windows.contains { $0.isVisible && $0.contentView is NSHostingView<RecordingChooser> })
            let bar = try XCTUnwrap(NSApp.keyWindow as? ToolPanel)
            XCTAssertLessThan(bar.frame.height, 64)
            XCTAssertLessThan(bar.frame.width, 500)
            try await Task.sleep(for: .milliseconds(180))
            XCTAssertTrue(bar.isVisible)
            bar.close()
            XCTAssertFalse(w.recorder.isActive)
            XCTAssertTrue(w.capture.canvas === canvas)
            XCTAssertEqual(board.changeCount, count)
        }
    }

    func testWorkspaceRestoresSettingsRouteFromItsOwnSuite() async throws {
        try await withWorkspace { w, board in
            let route = SettingsRoute(defaults: w.prefs.defaults)
            // Pick a different tab without touching the running workspace.
            route.tab = w.settings.tab == .capture ? .advanced : .capture
            let reopened = Workspace(store: w.store, prefs: Preferences(w.prefs.defaults),
                                     board: SystemPasteboard(board))
            defer { reopened.shutdown() }
            XCTAssertEqual(reopened.settings.tab, route.tab)
        }
    }

    func testTrialRelaunchUsesPrivateShortcutsAndRestoresTemporaryCatalogOnly() throws {
        _ = NSApplication.shared
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        let trial = try TrialSettings.library(resuming: nil)
        let root = trial.root
        defer {
            TrialSettings.finish(root: root, resuming: nil)
            try? FileManager.default.removeItem(at: root)
        }
        func session(_ store: LibraryStore) throws -> Workspace {
            let prefs = Preferences(try XCTUnwrap(TrialSettings.open(root: store.root)))
            return Workspace(store: store, prefs: prefs, board: SystemPasteboard(board),
                             trial: true, acquireShortcut: { _, _ in {} })
        }
        let w = try session(trial)
        XCTAssertFalse(w.prefs.record)
        w.keys.start()
        let action = GlobalAction.capture.rawValue
        XCTAssertEqual(w.keys.bindings[action], GlobalAction.defaults[action])
        w.keys.assign(action, nil)
        w.settings.tab = .advanced
        w.prefs.bubble = true
        w.shutdown()
        TrialSettings.finish(root: root, resuming: root)
        let reopened = try session(TrialSettings.library(resuming: root))
        defer { reopened.shutdown() }
        reopened.keys.start()
        XCTAssertNil(reopened.keys.bindings[action])
        XCTAssertEqual(reopened.settings.tab, .advanced)
        XCTAssertTrue(reopened.prefs.bubble)
        let clean = try TrialSettings.library(resuming: nil)
        defer {
            TrialSettings.finish(root: clean.root, resuming: nil)
            try? FileManager.default.removeItem(at: clean.root)
        }
        let fresh = try session(clean)
        defer { fresh.shutdown() }
        fresh.keys.start()
        XCTAssertEqual(fresh.keys.bindings[action], GlobalAction.defaults[action])
        XCTAssertEqual(fresh.settings.tab, .general)
        XCTAssertFalse(fresh.prefs.bubble)
    }

    func testTrialResumeRejectsMissingAndRedirectedLibraries() throws {
        let fm = FileManager.default
        let parent = fm.temporaryDirectory
        let missing = parent.appendingPathComponent("AndThen-Trial-" + UUID().uuidString)
        XCTAssertThrowsError(try TrialSettings.library(resuming: missing))
        XCTAssertFalse(fm.fileExists(atPath: missing.path))
        let other = try LibraryStore(root: parent.appendingPathComponent(UUID().uuidString))
        defer { try? fm.removeItem(at: other.root) }
        XCTAssertThrowsError(try TrialSettings.library(resuming: other.root))
        let nested = try LibraryStore(root: other.root.appendingPathComponent(missing.lastPathComponent))
        XCTAssertThrowsError(try TrialSettings.library(resuming: nested.root))
        try fm.createSymbolicLink(at: missing, withDestinationURL: other.root)
        defer { try? fm.removeItem(at: missing) }
        XCTAssertThrowsError(try TrialSettings.library(resuming: missing))
    }

    func testClipboardPolicyNeverInterruptsAIHistory() async throws {
        try await withWorkspace { w, _ in
            let ai = w.ai
            ai.onOpen = nil
            ai.onCompleted = nil
            let service = AIService(name: "测试", address: "https://mock.invalid/v1", models: [AIModel(name: "test")])
            try ai.saveService(service, key: nil)
            let template = try XCTUnwrap(ai.templates.first { $0.name == "翻译" })
            let app = "org.example.private"
            w.prefs.record = true
            let session = ai.makeSession(AIInput(text: "测试", app: app), templateID: template.id)
            ai.request(session)
            XCTAssertEqual(session.review?.reason, "首次使用此地址")
            w.prefs.record = false
            ai.confirm(session)
            @MainActor func check(_ s: AISession, count: Int) async throws {
                XCTAssertNil(s.review?.reason)
                for _ in 0..<200 where s.busy { try await Task.sleep(for: .milliseconds(10)) }
                XCTAssertFalse(s.busy)
                XCTAssertNil(s.review?.reason)
                XCTAssertNil(s.error)
                let stored = try AIConversation.decode(XCTUnwrap(w.store.item(id: s.id)))
                XCTAssertEqual(stored.turns.count, count)
                XCTAssertEqual(stored.turns.last?.answer, "已回答")
            }
            try await check(session, count: 1)
            session.question = "追问"
            ai.request(session)
            try await check(session, count: 2)
            w.prefs.record = true
            w.prefs.ignoredCopies = [app]
            var input = AIInput(text: "来自排除应用", app: app)
            input.beforeSend = { w.prefs.record = false }
            let excluded = ai.makeSession(input, templateID: template.id)
            ai.request(excluded)
            try await check(excluded, count: 1)
            ai.request(excluded, retry: try XCTUnwrap(excluded.history.first))
            XCTAssertEqual(excluded.review?.reason, "确认重试")
            ai.confirm(excluded)
            try await check(excluded, count: 2)
            XCTAssertTrue(try w.store.items(kind: .clipboard).isEmpty)
        }
    }

    func testClipboardPrivateAndRichRoundTrip() async throws {
        try await withWorkspace { w, b in
            let system = SystemPasteboard(b)
            XCTAssertFalse(w.prefs.record)
            try w.clipboard.copyText("不采集")
            w.clipboard.stop()
            XCTAssertTrue(try w.store.items().isEmpty)
            w.prefs.record = true
            let html = Data("<b>apple</b>".utf8)
            let value = PasteContent(text: "apple", formats: [NSPasteboard.PasteboardType.html.rawValue: html])
            try w.clipboard.copy(value)
            w.clipboard.stop()
            let entry = try XCTUnwrap(w.store.items().first)
            XCTAssertEqual(try PasteContent(entry, store: w.store).formats, value.formats)
            XCTAssertTrue(try PasteContent(entry, store: w.store, plain: true).formats.isEmpty)
            try w.clipboard.send(PasteContent(text: "apple"), from: entry, to: nil)
            w.clipboard.stop()
            let updated = try XCTUnwrap(w.store.items().first)
            XCTAssertEqual(updated.created, entry.created)
            XCTAssertEqual(updated.events.count, 2)
            XCTAssertTrue(try PasteContent(updated, store: w.store).formats.isEmpty)
            XCTAssertEqual(
                try PasteContent(updated, store: w.store, event: entry.recentCopy).formats, value.formats)
            b.clearContents()
            b.setString("sensitive", forType: .string)
            b.setString("", forType: .init("org.nspasteboard.ConcealedType"))
            XCTAssertThrowsError(try system.read())
            XCTAssertThrowsError(
                try system.write(PasteContent(files: [w.store.root.appendingPathComponent("missing").path])))
            XCTAssertThrowsError(try system.read())
            try w.store.delete(id: entry.id)
            XCTAssertThrowsError(try w.clipboard.send(value, from: entry, to: nil))
        }
    }
    func testEventFilterAndRanking() async throws {
        try await withWorkspace { w, _ in
            let a = Date(timeIntervalSince1970: 1_700_000_000)
            let b = a.addingTimeInterval(365 * 86400)
            let text = "相同内容"
            let first = try w.store.addClipboard(
                LibraryItem(
                    kind: .clipboard, text: text, created: a, lastUsed: a, source: "浏览器",
                    url: "https://example.org/"))
            let second = try w.store.addClipboard(
                LibraryItem(kind: .clipboard, text: "另一条", created: b, lastUsed: b, source: "访达"))
            let reused = try w.store.addClipboard(
                LibraryItem(
                    kind: .clipboard, text: text, created: b, lastUsed: b.addingTimeInterval(1), source: "编辑器"),
                event: UsageEvent(action: .copy, date: b.addingTimeInterval(1), app: "编辑器"))
            XCTAssertEqual(first.id, reused.id)
            XCTAssertEqual(try w.store.items(kind: .clipboard).first?.id, first.id)
            var filter = LibraryFilter()
            XCTAssertEqual(
                try filter.read(w.store, section: .clipboard, count: 10, through: nil).items.first?.id, second.id)
            filter.byDate = true
            filter.start = a
            filter.end = a
            filter.source = "编辑器"
            XCTAssertTrue(try filter.read(w.store, section: .clipboard, count: 10, through: nil).items.isEmpty)
            filter.source = "浏览器"
            let hit = try XCTUnwrap(filter.read(w.store, section: .clipboard, count: 10, through: nil).items.first)
            XCTAssertEqual(filter.matchEvent(hit)?.url, "https://example.org/")
            XCTAssertNil(w.library.event(reused)?.url)
            w.library.state.selectedCopies[first.id] = first.recentCopy
            XCTAssertEqual(w.library.event(reused)?.app, "浏览器")
        }
    }
    func testGalleryOCRAndBatchUseSameCopyWithoutMixingSources() async throws {
        try await withWorkspace { w, _ in
            let first = UsageEvent(action: .copy, app: "浏览器", url: "https://example.org/")
            let original = try w.store.saveWithImages(
                LibraryItem(kind: .clipboard, source: first.app, url: first.url, ocr: "测试"),
                image: QRArtwork(text: "测试", side: 256).png, event: first)
            let unknown = UsageEvent(action: .copy, date: first.date, payload: Data([1]))
            try w.store.appendUsage(id: original.id, event: unknown)
            try w.store.appendUsage(id: original.id, event: UsageEvent(action: .paste, app: "编辑器"))
            let model = w.library
            model.navigate(.clipboard, id: original.id)
            try await loaded(model)
            let row = try XCTUnwrap(model.active)
            XCTAssertEqual(row.events.map(\.id), [unknown.id])
            XCTAssertNil(row.recentCopy?.payload)
            let input = model.ocrInput(row, text: "测试")
            XCTAssertNil(input.app)
            XCTAssertNil(input.url)
            XCTAssertEqual(input.sourceRecordID, original.id)
            XCTAssertEqual(input.sourceVersion, original.version)
            XCTAssertTrue(BatchSelection(model.batchItems()).sources.isEmpty)
            model.state.selectedCopies[row.id] = first
            let older = model.ocrInput(row, text: "测试")
            XCTAssertEqual(older.app, first.app)
            XCTAssertEqual(older.url, first.url)
            XCTAssertEqual(BatchSelection(model.batchItems()).sources, ["浏览器"])
        }
    }
    func testQRUnicodeAndCapacity() async throws {
        let text = "你好 🧭\nhttps://example.org/?a=1&b=2"
        for side in [256, 512, 1024] {
            let qr = try QRArtwork(text: text, side: side)
            let codes = try await VisionImageReader(fast: false).detectQR(qr.document)
            XCTAssertEqual(codes.map(\.payload), [text])
            XCTAssertEqual(try CaptureBitmap.image(qr.png).width, side)
        }
        XCTAssertThrowsError(try QRArtwork(text: " \n ", side: 256))
        XCTAssertThrowsError(try QRArtwork(text: String(repeating: "长", count: 900), side: 512))
    }
    func testKeyboardAndQueue() {
        XCTAssertEqual(
            GlobalAction.defaults.mapValues(\.description), ["截图": "⌥⇧A", "专用复制": "⌥⌘C", "快速粘贴": "⌥⌘V"])
        XCTAssertFalse(Shortcut(9, 256).valid)
        let items = (0..<3).map { LibraryItem(kind: .clipboard, text: String($0)) }
        var sequence = PasteSequence(entries: items.map { PastePlan($0) })
        XCTAssertEqual(sequence.current?.id, items.first?.id)
        sequence.advance()
        XCTAssertFalse(sequence.contains([items[0].id]))
        XCTAssertTrue(sequence.contains([items[1].id]))
        sequence.advance()
        XCTAssertEqual(sequence.current?.id, items[2].id)
        sequence.advance()
        XCTAssertNil(sequence.current)
        XCTAssertNil(SafeLink.url("javascript:alert(0)"))
        XCTAssertNil(SafeLink.url("file:///Users"))
        XCTAssertNil(SafeLink.url("https://user:pass@example.org"))
        XCTAssertNotNil(SafeLink.url("https://example.org?a=1&test=2"))
    }
    func testOffscreenConversationDuringResize() async throws {
        try await withWorkspace { w, _ in
            let ai = w.ai
            try ai.saveService(AIService(name: "Ollama", address: "http://127.0.0.1:11434/v1",
                models: [AIModel(name: "qwen3.5:0.8b")]), key: nil)
            let target = try XCTUnwrap(ai.settings.targets.first)
            let first = AITurn(target: target, prompt: AIPrompt(before: "翻译 first light，结合海边的语境。"),
                context: [], status: .complete, answer: "**晨曦**。也可以译成「海上的第一缕光」。")
            let last = AITurn(target: target, prompt: AIPrompt(before: "如果是照片的标题呢？"),
                context: [first.id], status: .complete, answer: "可以用 **海上破晓**。如果船是画面主体，用「迎着晨光」会更贴切。")
            let conversation = AIConversation(id: UUID(), origin: "划词", template: AITemplate.defaults[0],
                turns: [first, last])
            let record = try w.store.save(conversation.record(merging: nil))
            let session = try XCTUnwrap(ai.session(item: record, draftID: nil))
            let host = WindowHost()
            host.show(AISessionView(controller: ai, session: session, embedded: true), title: "会话",
                size: CGSize(width: 630, height: 590), present: false)
            let window = try XCTUnwrap(host.window)
            defer { window.contentViewController = nil; window.close() }
            let view = try XCTUnwrap(window.contentViewController?.view)
            for width in [630, 320, 475, 300, 630] {
                window.setContentSize(NSSize(width: width, height: 590))
                for _ in 0..<4 {
                    view.layoutSubtreeIfNeeded()
                    try await Task.sleep(for: .milliseconds(20))
                }
                XCTAssertFalse(window.isVisible)
                XCTAssertEqual(view.bounds.width, CGFloat(width), accuracy: 1)
                XCTAssertEqual(session.history, [first, last])
                try saveSnapshot(view, name: "会话-\(width)")
                @MainActor func answers(in node: NSView) -> [NSTextView] {
                    if let text = node as? NSTextView, !text.isEditable, !text.string.isEmpty { return [text] }
                    return node.subviews.flatMap(answers)
                }
                let replies = answers(in: view)
                XCTAssertEqual(replies.count, 2)
                for text in replies {
                    let layout = try XCTUnwrap(text.layoutManager)
                    let container = try XCTUnwrap(text.textContainer)
                    layout.ensureLayout(for: container)
                    let used = layout.usedRect(for: container)
                    XCTAssertEqual(container.size.width, text.bounds.width, accuracy: 1)
                    XCTAssertGreaterThanOrEqual(text.bounds.height, ceil(used.height), "width \(width), text \(text.frame), container \(container.size)")
                    XCTAssertGreaterThanOrEqual(text.bounds.width, used.width - 1)
                }
            }
        }
    }

    func testOffscreenLibrary() async throws {
        try await withWorkspace { w, _ in
            let store = w.store
            let entry = try store.save(LibraryItem(kind: .note, title: "参考资料", text: "屏幕上的一组素材，可以独立保存、查找和继续创作。"))
            try store.addClipboard(LibraryItem(kind: .clipboard, text: "#5CA89B", source: "预览"))
            try store.addClipboard(
                LibraryItem(kind: .clipboard, text: "let color = NSColor.systemBlue", source: "Xcode"))
            let qr = try QRArtwork(text: "https://example.org", side: 256)
            try store.saveWithImages(
                LibraryItem(kind: .capture, title: "参考图", thumbnail: qr.png), image: qr.png, original: qr.png)
            let model = w.library
            let host = WindowHost()
            host.show(
                LibraryRoot(model: model, ai: w.ai), title: "资料库", size: CGSize(width: 1110, height: 740),
                min: CGSize(width: 690, height: 470), present: false)
            let window = try XCTUnwrap(host.window)
            let controller = try XCTUnwrap(window.contentViewController)
            defer {
                window.contentViewController = nil
                window.close()
            }
            for section in [LibrarySection.all, .notes, .clipboard, .conversations, .storage, .all] {
                model.navigate(section)
                for _ in 0..<120 where model.loading { try await Task.sleep(for: .milliseconds(10)) }
                XCTAssertFalse(model.loading)
                if section == .notes {
                    XCTAssertEqual(model.active?.id, entry.id)
                    model.edit(entry.id, text: "修改后的记录")
                }
                if section == .all { XCTAssertEqual(model.page.items.count, 4) }
                let view = controller.view
                view.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(60))
                view.layoutSubtreeIfNeeded()
                XCTAssertGreaterThan(view.bounds.width, 680)
                if section != .storage {
                    XCTAssertGreaterThan(window.toolbar?.items.count ?? 0, 1)
                }
                try saveSnapshot(view, name: section.rawValue)
            }
            XCTAssertEqual(try store.item(id: entry.id)?.text, "修改后的记录")
        }
    }
}

@MainActor final class TestDestination: PasteDestination {
    var name: String? = "模拟编辑器"
    var bundle: String? = "app.test.editor"
    var isCurrent = true
    var documentURL: String? = "https://example.org/a"
    var sendKey: (Int) throws -> Void = { _ in }
    func validate() throws { if !isCurrent { throw InputFailure.noTarget } }
    func send(_ key: Int) throws {
        try validate()
        try sendKey(key)
    }
}

extension WorkspaceTests {
    func testExplicitCopyAndPasteUsage() async throws {
        try await withWorkspace { w, b in
            let target = TestDestination()
            w.prefs.record = true
            target.sendKey = { _ in try SystemPasteboard(b).write(PasteContent(text: "AA")) }
            for _ in 0..<2 {
                let payload = try await w.clipboard.special(from: target)
                XCTAssertEqual(payload.value.text, "AA")
                w.clipboard.stop()
            }
            let a = try XCTUnwrap(w.store.items().first)
            XCTAssertEqual(a.events.count, 2)
            XCTAssertEqual(a.recentCopy?.url, target.documentURL)
            var sent = 0
            target.sendKey = { _ in sent += 1 }
            try w.clipboard.send(PasteContent(text: "AA"), from: a, to: target)
            XCTAssertEqual(sent, 1)
            target.isCurrent = false
            let count = b.changeCount
            XCTAssertThrowsError(try w.clipboard.send(PasteContent(text: "AA"), from: a, to: target))
            XCTAssertEqual(b.changeCount, count)
            target.isCurrent = true
            target.sendKey = { _ in throw InputFailure.noTarget }
            w.clipboard.onMessage = { _ in }
            XCTAssertThrowsError(try w.clipboard.send(PasteContent(text: "AA"), from: a, to: target))
            let latest = try XCTUnwrap(w.store.item(id: a.id))
            XCTAssertEqual(latest.events.map(\.action), [.copy, .paste, .copy, .copy])
            target.sendKey = { _ in sent += 1 }
            w.prefs.ignoredCopies = ["app.test.editor"]
            try w.clipboard.send(PasteContent(text: "AA"), from: a, to: target)
            XCTAssertEqual(sent, 2)
            XCTAssertEqual(try w.store.item(id: a.id)?.events.count, 4)
        }
    }

    func testPagingAndOldClipSelection() async throws {
        try await withWorkspace { w, _ in
            let old = try w.store.addClipboard(
                LibraryItem(kind: .clipboard, text: "用户登录超时 100%_", favorite: true, pinned: Date()))
            for i in 0..<68 { try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "事件 \(i)")) }
            XCTAssertEqual(try w.store.clipboardIDs(query: "  录超  "), [old.id])
            XCTAssertEqual(try w.store.clipboardIDs(query: "  %_  ", category: "文本"), [old.id])
            XCTAssertEqual(try w.store.clipboardIDs(category: "收藏"), [old.id])
            XCTAssertEqual(try w.store.clipboardIDs(category: "图片"), [])
            XCTAssertEqual(try w.store.clipboardIDs(history: true).first, old.id)
            XCTAssertEqual(try w.store.clipboardIDs().last, old.id)
            w.input.mode = .history
            w.input.refresh()
            XCTAssertEqual(w.input.active?.id, old.id)
            XCTAssertTrue(w.input.more)
            w.input.nextPage()
            XCTAssertEqual(w.input.snapshot.count, 69)
            let chosen = w.input.snapshot[6]
            w.input.pick(chosen, modifiers: [])
            try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "新复制"))
            w.input.reload()
            XCTAssertEqual(w.input.active?.id, chosen.id)
            w.input.query = "  录超 "
            w.input.refresh()
            XCTAssertEqual(w.input.active?.id, old.id)
            XCTAssertFalse(w.input.canPaste)
            let awaiting = w.input.plan(old)
            try w.store.delete(id: old.id)
            try w.store.addClipboard(LibraryItem(kind: .clipboard, text: old.text))
            XCTAssertThrowsError(try w.input.content(awaiting))
        }
    }
    func testDeletionScopeAndFileReferences() async throws {
        try await withWorkspace { w, b in
            let url = w.store.root.appendingPathComponent("订单.txt")
            try Data("样本".utf8).write(to: url)
            w.prefs.record = true
            try w.clipboard.copy(PasteContent(text: url.path, files: [url.path]))
            w.clipboard.stop()
            let copy = try XCTUnwrap(w.store.items(kind: .clipboard).first)
            XCTAssertEqual(try SystemPasteboard(b).read().files, [url.path])
            let meta = try JSONDecoder().decode([FileSummary].self, from: XCTUnwrap(copy.metadata))
            XCTAssertEqual(meta.first?.size, 6)
            let note = try w.store.save(LibraryItem(kind: .note, text: "另存的内容"))
            w.library.requestClear(.clipboard)
            let ids = try XCTUnwrap(w.library.removal?.records)
            XCTAssertEqual(ids, [copy.id])
            w.library.delete(ids)
            XCTAssertNil(try w.store.item(id: copy.id))
            XCTAssertNotNil(try w.store.item(id: note.id))
            XCTAssertTrue(FileManager.default.fileExists(atPath: url.path))
        }
    }
    func testSuggestionsAndSafePlacement() {
        XCTAssertEqual(ContentSuggestion.detect("#ff0088"), .rgb("rgb(255, 0, 136)"))
        XCTAssertEqual(ContentSuggestion.detect("{\"a\":true}"), .script("整理 JSON"))
        XCTAssertEqual(ContentSuggestion.detect("SGVsbG8="), .script("Base64 解码"))
        XCTAssertEqual(ContentSuggestion.detect("1700000000"), .time(Date(timeIntervalSince1970: 1_700_000_000)))
        XCTAssertNotNil(ContentSuggestion.detect("hi@example.org"))
        XCTAssertNotNil(ContentSuggestion.detect("https://example.org"))
        let vertical = CGRect(x: -1080, y: -900, width: 1080, height: 1920)
        let clipped = Placement.fit(CGRect(x: -202, y: -1050, width: 330, height: 380), in: vertical)
        XCTAssertTrue(vertical.contains(clipped))
    }
}

extension WorkspaceTests {
    func loaded(_ model: LibraryModel) async throws {
        for _ in 0..<220 where model.loading { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertFalse(model.loading)
        XCTAssertNil(model.error)
    }
    func testLatestFilterSelectionAndSectionMemory() async throws {
        try await withWorkspace { w, _ in
            let old = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "灯塔"))
            let station = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "杭州东站"))
            let model = w.library
            model.navigate(.clipboard, id: old.id)
            try await loaded(model)
            XCTAssertEqual(model.active?.id, old.id)
            model.state.filter.query = "旧查询"
            model.filterChanged()
            model.state.filter.query = "东站"
            model.filterChanged()
            try await loaded(model)
            XCTAssertEqual(model.active?.id, station.id)
            model.state.top = station.id
            model.navigate(.storage)
            model.navigate(.clipboard)
            try await loaded(model)
            XCTAssertEqual(model.state.top, station.id)
            XCTAssertEqual(model.state.filter.query, "东站")
            XCTAssertEqual(model.active?.id, station.id)
            model.state.filter.query = "不存在"
            model.filterChanged()
            try await loaded(model)
            XCTAssertNil(model.active)
            XCTAssertTrue(model.selected.isEmpty)
        }
    }
    func testFilterPreservesOlderMatchAndDropsMissingDestinationWithoutOpeningAllPages() async throws {
        try await withWorkspace { w, _ in
            let oldest = try w.store.save(LibraryItem(kind: .note, text: "杭州 · 第一条"))
            for index in 0..<218 {
                try w.store.save(LibraryItem(kind: .note, text: "杭州 · 西湖 \(index)"))
            }
            let model = w.library
            model.navigate(.notes, id: oldest.id)
            try await loaded(model)
            XCTAssertEqual(model.active?.id, oldest.id)
            model.state.filter.query = "杭州"
            model.filterChanged()
            try await loaded(model)
            XCTAssertEqual(model.active?.id, oldest.id)
            model.state.filter.query = "西湖"
            model.filterChanged()
            try await loaded(model)
            XCTAssertEqual(model.page.items.count, 100)
            XCTAssertTrue(model.page.more)
            XCTAssertEqual(model.active?.id, model.page.items.first?.id)
            model.navigate(.clipboard)
            model.navigate(.all, id: UUID())
            try await loaded(model)
            XCTAssertEqual(model.page.items.count, 100)
            XCTAssertTrue(model.page.more)
            XCTAssertNil(model.scrollTo)
        }
    }

    func testGalleryPreviewMovesAcrossPagesAndFiltersOutText() async throws {
        try await withWorkspace { w, _ in
            let bytes = try QRArtwork(text: "海边", side: 256).png
            let oldest = try w.store.saveWithImages(LibraryItem(kind: .capture, title: "海边 1"), image: bytes)
            for i in 0..<208 { try w.store.save(LibraryItem(kind: .note, text: "海边 \(i)")) }
            let second = try w.store.saveWithImages(LibraryItem(kind: .clipboard, title: "海边 2"), image: bytes)
            let newest = try w.store.saveWithImages(LibraryItem(kind: .capture, title: "海边 3"), image: bytes)
            let model = w.library
            model.navigate(.all)
            try await loaded(model)
            XCTAssertTrue(model.page.more)
            model.open(second)
            model.stepPreview(1)
            try await loaded(model)
            XCTAssertEqual(model.preview, oldest.id)
            XCTAssertEqual(model.active?.id, oldest.id)
            XCTAssertTrue(model.page.hasNewer)
            XCTAssertEqual(model.page.items.count, 100)
            model.stepPreview(1)
            try await loaded(model)
            XCTAssertEqual(model.preview, newest.id)
            model.stepPreview(-1)
            try await loaded(model)
            XCTAssertEqual(model.preview, oldest.id)
            model.preview = nil
            model.newer()
            try await loaded(model)
            XCTAssertEqual(model.active?.id, oldest.id)
            XCTAssertEqual(model.page.items.count, 200)
            model.newer()
            try await loaded(model)
            XCTAssertFalse(model.page.hasNewer)
            XCTAssertEqual(model.page.items.count, 211)
            XCTAssertEqual(model.page.items.first?.id, newest.id)
            XCTAssertEqual(Set(model.page.items.map(\.id)).count, model.page.items.count)
        }
    }
    func testClipboardDetailChangesPreservePayloadAndFollowNewFilter() async throws {
        try await withWorkspace { w, _ in
            let earlier = UsageEvent(action: .copy, date: Date(timeIntervalSince1970: 123),
                app: "浏览器", url: "https://example.org", payload: Data([1, 2]))
            let later = UsageEvent(action: .copy, date: Date(timeIntervalSince1970: 789),
                app: "编辑器", payload: Data([3, 4]))
            let item = try w.store.addClipboard(
                LibraryItem(kind: .clipboard, text: "两次复制", created: earlier.date, lastUsed: earlier.date),
                event: earlier)
            let model = w.library
            model.navigate(.clipboard, id: item.id)
            try await loaded(model)
            model.state.selectedCopies[item.id] = earlier
            try w.store.appendUsage(id: item.id, event: later)
            try w.store.updateDetails(id: item.id) { current in
                XCTAssertTrue(current.events.isEmpty)
                current.tags = ["重要"]
            }
            w.input.mark(item, star: true)
            model.mutate(item.id) { $0.comment = "两个来源" }
            let fresh = try XCTUnwrap(w.store.item(id: item.id))
            XCTAssertEqual(fresh.events.map(\.payload), [later.payload, earlier.payload])
            XCTAssertEqual(fresh.lastUsed, later.date)
            XCTAssertTrue(fresh.favorite)
            XCTAssertEqual(fresh.tags, ["重要"])
            XCTAssertEqual(fresh.comment, "两个来源")
            model.state.filter.source = "编辑器"
            model.filterChanged()
            try await loaded(model)
            let row = try XCTUnwrap(model.active)
            XCTAssertEqual(row.events.map(\.id), [later.id])
            XCTAssertNil(model.event(row)?.url)
            XCTAssertEqual(model.event(row)?.app, "编辑器")
            XCTAssertEqual(BatchSelection(model.batchItems()).sources, ["编辑器"])
        }
    }

    func testContinuedPageRechecksWritesWithoutLosingSelection() async throws {
        try await withWorkspace { w, _ in
            for index in 0..<208 { try w.store.save(LibraryItem(kind: .note, text: "选集 \(index)")) }
            let model = w.library
            model.navigate(.notes)
            try await loaded(model)
            let row = model.page.items[62]
            model.select(row.id)
            let removed = model.page.items[13]
            try w.store.delete(id: removed.id)
            let inserted = try w.store.save(LibraryItem(kind: .note, text: "选集 · 新增"))
            model.more()
            try await loaded(model)
            XCTAssertEqual(model.active?.id, row.id)
            XCTAssertEqual(model.page.items.count, 200)
            XCTAssertEqual(model.page.items.first?.id, inserted.id)
            XCTAssertFalse(model.page.items.contains { $0.id == removed.id })
            model.more()
            try await loaded(model)
            XCTAssertEqual(Set(model.page.items.map(\.id)).count, 208)
            XCTAssertFalse(model.page.more)
        }
    }

    func testPreviewIsImageOnlyAndBatchOrderIsStable() async throws {
        try await withWorkspace { w, _ in
            let store = w.store
            let bytes = try QRArtwork(text: "合成图", side: 256).png
            let one = try store.saveWithImages(
                LibraryItem(kind: .capture, title: "第一张"), image: bytes, original: bytes)
            let note = try store.save(LibraryItem(kind: .note, text: "跳过我"))
            let two = try store.saveWithImages(LibraryItem(kind: .clipboard), image: bytes)
            let model = w.library
            model.navigate(.all)
            try await loaded(model)
            model.open(two)
            model.stepPreview(1)
            XCTAssertEqual(model.active?.id, one.id)
            model.stepPreview(-1)
            XCTAssertEqual(model.active?.id, two.id)
            model.preview = nil
            model.pick(one.id, modifiers: .shift)
            XCTAssertEqual(model.selected.map(\.id), [two.id, note.id, one.id])
            model.pick(note.id, modifiers: .command)
            let batch = FrozenBatch(items: model.selected, mode: .export)
            try store.addClipboard(LibraryItem(kind: .clipboard, text: "新内容"))
            model.reload()
            try await loaded(model)
            XCTAssertEqual(batch.items.map(\.id), [two.id, one.id])
            XCTAssertEqual(model.selected.map(\.id), batch.items.map(\.id))
        }
    }
    func testTwoQRCodesAndCoverSurvivesClipboard() async throws {
        let bitmap = try CaptureBitmap.context(CGSize(width: 900, height: 440))
        bitmap.setFillColor(CGColor(gray: 1, alpha: 1))
        bitmap.fill(CGRect(x: 0, y: 0, width: 900, height: 440))
        bitmap.interpolationQuality = .none
        for (index, value) in ["first", "second"].enumerated() {
            let qr = try QRArtwork(text: value, side: 360)
            bitmap.draw(
                try CaptureBitmap.image(qr.png), in: CGRect(x: 40 + 460 * index, y: 40, width: 360, height: 360))
        }
        let bytes = try CaptureBitmap.png(XCTUnwrap(bitmap.makeImage()))
        var doc = CaptureDocument(original: bytes, composite: bytes)
        let reader = VisionImageReader(fast: false)
        let found = try await reader.detectQR(doc)
        XCTAssertEqual(found.sorted { $0.bounds.midX < $1.bounds.midX }.map(\.payload), ["first", "second"])
        doc.markup = try CaptureMarkup(marks: [
            CaptureMark(tool: .mask, start: CGPoint(x: 195, y: 195), end: CGPoint(x: 217, y: 217))
        ]).encoded()
        try await withWorkspace { w, _ in
            w.prefs.record = true
            w.clipboard.onImage = { _ in }
            try w.clipboard.copyImage(doc)
            try w.clipboard.copyImage(doc)
            w.clipboard.stop()
            let entries = try w.store.items(kind: .clipboard)
            XCTAssertEqual(entries.count, 1)
            let stored = try XCTUnwrap(entries.first)
            XCTAssertEqual(stored.events.count, 2)
            let safe = try stored.document(in: w.store)
            let results = try await reader.detectQR(safe)
            XCTAssertEqual(results.map(\.payload), ["second"])
        }
    }
}

extension WorkspaceTests {
    func testOfflineOCRTemplateAndReconnect() async throws {
        try await withWorkspace { w, _ in
            let qr = try QRArtwork(text: "本地", side: 256)
            let image = try w.store.saveWithImages(
                LibraryItem(
                    kind: .clipboard, source: "浏览器", thumbnail: qr.png, ocr: "登录超时", tags: ["诊断"], comment: "网页错误",
                    favorite: true), image: qr.png)
            let volume = try XCTUnwrap(w.store.sealVolume())
            let unplugged = w.store.root.appendingPathComponent("offline")
            try FileManager.default.moveItem(at: volume.file, to: unplugged)
            var filter = LibraryFilter(query: "网页错误", tag: "诊断", online: 2, starred: true)
            let page = try filter.read(w.store, section: .images, count: 5, through: nil)
            XCTAssertEqual(page.missing[image.id], [volume.number])
            var material: AIInput?
            w.input.onAction = { _, source in material = try? w.aiMaterial(source) }
            w.input.act(.ai(nil), image)
            let value = try XCTUnwrap(material)
            XCTAssertNil(value.images.first?.data)
            XCTAssertEqual(value.ocr, "登录超时")
            let template = try XCTUnwrap(w.ai.applicable(value).first { $0.fields.contains(.ocr) })
            let session = w.ai.makeSession(value, templateID: template.id)
            let request = try template.expand(values: session.values(language: "简体中文"), images: value.images)
            XCTAssertTrue(request.images.isEmpty)
            XCTAssertTrue(request.text.contains("登录超时"))
            XCTAssertThrowsError(try image.document(in: w.store))
            try FileManager.default.moveItem(at: unplugged, to: volume.file)
            filter.online = 1
            XCTAssertEqual(
                try filter.read(w.store, section: .images, count: 5, through: nil).items.first?.id, image.id)
            XCTAssertEqual(try image.document(in: w.store).composite, qr.png)
        }
    }
}

extension WorkspaceTests {
    func testScanLifetimeFollowsTheExactPinOrLibraryImage() async throws {
        try await withWorkspace { w, board in
            let doc = try QRArtwork(text: "海岸", side: 256).document
            let placement = PinPlacement(CGRect(x: 0, y: 0, width: 256, height: 256), screens: [])
            let pin = PinSession(controller: w.pins, state: PinState(placement: placement, hidden: true), document: doc)
            defer { w.scanHost.close(); pin.shutdown() }
            var closed = 0
            w.scan(doc, pin: pin, present: false) { closed += 1 }
            XCTAssertFalse(try XCTUnwrap(w.scanHost.window).isVisible)
            let canvas = try MarkupCanvas(document: doc)
            pin.attachEditor(canvas)
            canvas.tool = .mask
            XCTAssertEqual(closed, 0)
            canvas.begin(at: CGPoint(x: 25, y: 25), clicks: 1)
            canvas.end(at: CGPoint(x: 64, y: 64), shift: false)
            XCTAssertNil(w.scanHost.window)
            XCTAssertNil(pin.onScanInvalidated)
            XCTAssertEqual(closed, 1)

            w.scan(try pin.currentImage(), pin: pin, present: false) { closed += 1 }
            var item = try w.store.saveWithImages(LibraryItem(kind: .capture), image: doc.composite)
            w.scan(doc, item: item, present: false) { closed += 1 }
            XCTAssertEqual(closed, 2)
            canvas.undoStep()
            try w.store.save(LibraryItem(kind: .note, text: "其他记录"))
            try await Task.sleep(for: .milliseconds(50))
            XCTAssertNotNil(w.scanHost.window)
            item.markup = try CaptureMarkup(sealedMasks: [CGRect(x: 30, y: 30, width: 80, height: 80)]).encoded()
            _ = try w.store.saveWithImages(item, image: doc.composite)
            for _ in 0..<40 where w.scanHost.window != nil { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertEqual(closed, 3)
            XCTAssertNil(w.scanHost.window)
            XCTAssertNil(board.string(forType: .string))
        }
    }
}

extension WorkspaceTests {
    func testFailedFinalCheckpointSurvivesQuitAttemptThenSavesWithoutResending() async throws {
        try await withWorkspace { w, _ in
            let ai = w.ai
            var opened = [UUID]()
            ai.onOpen = { if let id = $0 { opened.append(id) } }
            ai.onCompleted = nil
            try ai.saveService(AIService(name: "本地替身", address: "https://model.invalid/v1",
                                         models: [AIModel(name: "test")]), key: nil)
            // Allow the initial durable request, then fail only the answer update.
            try w.store.db.run("""
                CREATE TEMP TRIGGER fail_completion BEFORE UPDATE ON records
                BEGIN SELECT RAISE(ABORT, '模拟写满'); END
                """)
            let session = ai.makeSession(AIInput())
            session.quick = true
            session.question = "请概括"
            ai.request(session)
            ai.confirm(session)
            for _ in 0..<200 where session.busy { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertTrue(session.unsaved)
            XCTAssertEqual(session.history.last?.answer, "已回答")
            XCTAssertEqual(session.history.last?.status, .complete)
            ai.panelClosed(session)
            XCTAssertFalse(w.canTerminate())
            XCTAssertEqual(opened, [session.id])
            XCTAssertTrue(session.unsaved)
            try w.store.db.run("DROP TRIGGER fail_completion")
            XCTAssertTrue(w.canTerminate())
            XCTAssertFalse(session.unsaved)
            let saved = try AIConversation.decode(XCTUnwrap(w.store.item(id: session.id)))
            XCTAssertEqual(saved.turns.count, 1)
            XCTAssertEqual(saved.turns.last?.answer, "已回答")
            XCTAssertEqual(saved.turns.last?.status, .complete)
            XCTAssertFalse(w.libraryHost.visible)
        }
    }

    func testFirstDraftCompletionAfterSwitchDoesNotOpenOrNavigateLibrary() async throws {
        try await withWorkspace { w, _ in
            let ai = w.ai
            var opened = [UUID]()
            ai.onOpen = { if let id = $0 { opened.append(id) } }
            ai.onCompleted = nil
            try ai.saveService(AIService(name: "本地替身", address: "https://model.invalid/v1",
                                         models: [AIModel(name: "test")]), key: nil)
            let id = ai.newDraft()
            w.library.navigate(.conversations, id: id)
            let s = try XCTUnwrap(ai.session(item: nil, draftID: id))
            s.question = "先提交"
            ai.request(s)
            ai.confirm(s)
            let next = ai.newDraft()
            w.library.navigate(.conversations, id: next)
            for _ in 0..<200 where s.busy { try await Task.sleep(for: .milliseconds(10)) }
            XCTAssertTrue(opened.isEmpty)
            XCTAssertEqual(w.library.draft, next)
            XCTAssertEqual(ai.activeDraftID, next)
            w.library.navigate(.conversations, id: id)
            for _ in 0..<150 where w.library.loading { try await Task.sleep(for: .milliseconds(10)) }
            let row = try XCTUnwrap(w.library.active)
            XCTAssertEqual(row.id, id)
            XCTAssertEqual(ai.session(item: row, draftID: nil)?.history.last?.answer, "已回答")
            XCTAssertFalse(w.libraryHost.visible)
        }
    }
}
