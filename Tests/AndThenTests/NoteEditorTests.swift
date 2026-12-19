import SwiftUI
import XCTest

@testable import AndThen
@testable import struct AndThen.LibraryItem

@MainActor final class NoteEditorTests: XCTestCase {
    @MainActor private final class Board: PasteboardAccess {
        let count = 0
        let denied = true
        let sourceMarker: String? = nil
        func read() throws -> PasteContent { XCTFail(); throw InputFailure.clipboard }
        func write(_ content: PasteContent) throws { XCTFail() }
    }

    private func isolated(_ work: (LibraryModel) async throws -> Void) async throws {
        _ = NSApplication.shared
        let suite = UUID().uuidString
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(suite)
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer {
            defaults.removePersistentDomain(forName: suite)
            try? FileManager.default.removeItem(at: root)
        }
        let workspace = Workspace(store: try LibraryStore(root: root), prefs: Preferences(defaults),
                                  board: Board(), trial: true)
        defer { workspace.shutdown() }
        try await work(workspace.library)
    }

    private func loaded(_ model: LibraryModel) async throws {
        for _ in 0..<150 where model.loading { try await Task.sleep(for: .milliseconds(10)) }
        XCTAssertFalse(model.loading)
    }

    func testSwitchNeverOverwritesNewerNoteOrDropsLocalDraft() async throws {
        try await isolated { model in
            let note = try model.store.save(LibraryItem(kind: .note, text: "方向\n海边"))
            model.navigate(.notes, id: note.id)
            try await loaded(model)
            model.edit(note.id, text: "本地\n草稿")
            var newer = note
            newer.text = "已在别处更新"
            try model.store.save(newer)
            model.navigate(.all)
            try await loaded(model)
            XCTAssertEqual(try model.store.item(id: note.id)?.text, newer.text)
            XCTAssertEqual(model.draftNotes[note.id], "本地\n草稿")
            XCTAssertNotNil(model.noteErrors[note.id])
            model.saveNoteCopy(note.id)
            try await loaded(model)
            XCTAssertEqual(model.active?.text, "本地\n草稿")
            XCTAssertNotEqual(model.active?.id, note.id)
            XCTAssertEqual(try model.store.item(id: note.id)?.text, newer.text)
            XCTAssertNil(model.noteErrors[note.id])
            XCTAssertNil(model.draftNotes[note.id])
        }
    }

    func testDraftCanBeRescuedWhenSourceDisappearsBeforeSaving() async throws {
        try await isolated { model in
            let item = try model.store.save(LibraryItem(kind: .note, text: "源笔记"))
            model.navigate(.notes, id: item.id)
            try await loaded(model)
            model.edit(item.id, text: "尚未保存的修改", base: item.text)
            try model.store.delete(id: item.id)
            model.navigate(.notes, id: item.id)
            try await loaded(model)
            let draft = try XCTUnwrap(model.detachedNoteDraft)
            XCTAssertEqual(draft.id, item.id)
            XCTAssertEqual(draft.text, "尚未保存的修改")
            model.saveNoteCopy(draft.id)
            try await loaded(model)
            XCTAssertNil(model.detachedNoteDraft)
            XCTAssertEqual(model.active?.text, draft.text)
            XCTAssertNotEqual(model.active?.id, item.id)
            XCTAssertNil(try model.store.item(id: item.id))
        }
    }

    func testDelayedEditorCallbackNeverConvertsAnotherRecord() async throws {
        try await isolated { model in
            let other = try model.store.save(LibraryItem(kind: .clipboard, text: "保持原文"))
            model.edit(other.id, text: "旧笔记", base: other.text)
            model.flush()
            XCTAssertEqual(try model.store.item(id: other.id)?.text, "保持原文")
            XCTAssertNil(model.draftNotes[other.id])
            let missing = UUID()
            model.edit(missing, text: "已删除", base: other.text)
            XCTAssertNil(model.draftNotes[missing])
        }
    }

    func testEditingPreservesMetadataAndDoesNotRewriteAnUndoneDraft() async throws {
        try await isolated { model in
            let original = "封面\r\n\n拍摄地点"
            let note = try model.store.save(LibraryItem(kind: .note, text: original))
            let before = model.store.recordRevision
            model.edit(note.id, text: "未定", base: original)
            model.edit(note.id, text: original, base: original)
            model.flush()
            XCTAssertNil(model.draftNotes[note.id])
            XCTAssertEqual(model.store.recordRevision, before)
            let text = original + " e\u{301} -- \"港口\""
            model.edit(note.id, text: text, base: original)
            try model.store.updateDetails(id: note.id) { $0.tags = ["旅行"] }
            model.flush()
            let saved = try XCTUnwrap(model.store.item(id: note.id))
            XCTAssertEqual(Array(saved.text.utf8), Array(text.utf8))
            XCTAssertEqual(saved.title, "封面")
            XCTAssertEqual(saved.tags, ["旅行"])
        }
    }

    func testNarrowNoteWrapsLongFirstLineAndPreservesLineBreaks() async throws {
        try await isolated { model in
            let content = String(repeating: "潮水退去，礁石上留着白色的泡沫。", count: 15) + "\r\n\n‘原文’ -- 🏖️"
            let item = try model.store.save(LibraryItem(kind: .note, text: content))
            let size = NSSize(width: 304, height: 440)
            let panel = NSPanel(contentRect: NSRect(origin: .zero, size: size), styleMask: .borderless,
                                backing: .buffered, defer: false)
            let host = NSHostingView(rootView: LibraryDetail(model: model, item: item))
            host.frame.size = size
            panel.contentView = host
            defer { panel.contentView = nil }
            host.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(100))
            host.layoutSubtreeIfNeeded()
            XCTAssertFalse(panel.isVisible)
            try saveSnapshot(host, name: "narrow")
            @MainActor func textView(_ view: NSView) -> NSTextView? {
                if let editor = view as? NSTextView, !editor.isFieldEditor { return editor }
                return view.subviews.compactMap(textView).first
            }
            let editor = try XCTUnwrap(textView(host))
            XCTAssertTrue(editor.string.utf8.elementsEqual(content.utf8))
            XCTAssertFalse(editor.isAutomaticQuoteSubstitutionEnabled)
            XCTAssertFalse(editor.isAutomaticDashSubstitutionEnabled)
            XCTAssertEqual(editor.textStorage?.length, content.utf16.count)
            editor.setSelectedRange(NSRange(location: 0, length: content.utf16.count))
            editor.insertText("拍摄笔记", replacementRange: editor.selectedRange())
            editor.insertNewline(nil)
            editor.insertText("等第一束光落在水面上。\n让船停在画面右下角，留一点呼吸。", replacementRange: editor.selectedRange())
            host.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(70))
            host.layoutSubtreeIfNeeded()
            try saveSnapshot(host, name: "title-and-body")
            let text = try XCTUnwrap(model.draftNotes[item.id])
            XCTAssertTrue(text.hasPrefix("拍摄笔记\n等第一束光"))
            let storage = try XCTUnwrap(editor.textStorage)
            let heading = try XCTUnwrap(storage.attribute(.font, at: 0, effectiveRange: nil) as? NSFont)
            let body = try XCTUnwrap(storage.attribute(.font, at: 7, effectiveRange: nil) as? NSFont)
            XCTAssertGreaterThan(heading.pointSize, body.pointSize)
            XCTAssertNotNil(editor.undoManager)
            editor.undoManager?.undo()
            XCTAssertNotEqual(model.draftNotes[item.id], text)
            editor.undoManager?.redo()
            XCTAssertEqual(model.draftNotes[item.id], text)
            var other = item
            other.text = "来自其他窗口"
            try model.store.save(other)
            model.flush(item.id)
            panel.appearance = NSAppearance(named: .darkAqua)
            try await Task.sleep(for: .milliseconds(80))
            host.layoutSubtreeIfNeeded()
            XCTAssertNotNil(model.noteErrors[item.id])
            XCTAssertFalse(panel.isVisible)
            try saveSnapshot(host, name: "conflict-dark")
        }
    }
}
