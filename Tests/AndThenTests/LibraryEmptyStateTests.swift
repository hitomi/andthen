import SwiftUI
import XCTest

@testable import AndThen
@testable import struct AndThen.LibraryItem

extension WorkspaceTests {
    func testEmptyClipboardRoutesToRecordingPreferenceOnlyWhenPaused() async throws {
        try await withWorkspace { w, _ in
            let paused = ClipboardEmptyState(denied: false, recording: false)
            XCTAssertEqual(paused.settingsTab, .general)
            w.settings.tab = .privacy
            w.openSettings(paused.settingsTab, present: false)
            defer { w.settingsHost.close() }
            XCTAssertEqual(w.settings.tab, .general)
            XCTAssertEqual(ClipboardEmptyState(denied: false, recording: true), .recording)
            XCTAssertNil(ClipboardEmptyState.recording.settingsTab)
            for enabled in [true, false] {
                let blocked = ClipboardEmptyState(denied: true, recording: enabled)
                XCTAssertEqual(blocked, .denied)
                XCTAssertNil(blocked.settingsTab)
            }
        }
    }

    func testDeselectLastVisibleMatchIsNotEmptyHistory() async throws {
        try await withWorkspace { w, _ in
            let model = w.library
            for kind in [ItemKind.note, .clipboard, .recording] {
                let item = LibraryItem(kind: kind, title: "旅行清单", text: "旅行清单")
                let saved = try kind == .clipboard ? w.store.addClipboard(item) : w.store.save(item)
                model.navigate(.category(saved), id: saved.id)
                try await loaded(model)
                for query in ["", "旅行"] {
                    model.state.filter.query = query
                    model.filterChanged()
                    try await loaded(model)
                    XCTAssertEqual(model.active?.id, saved.id)
                    XCTAssertNil(model.selectionHint)
                    model.pick(saved.id, modifiers: .command)
                    XCTAssertTrue(model.hasListRows)
                    XCTAssertTrue(model.state.chosen.isEmpty)
                    XCTAssertNotNil(model.selectionHint)
                }
                model.state.filter.query = "没有匹配"
                model.filterChanged()
                try await loaded(model)
                XCTAssertFalse(model.hasListRows)
                XCTAssertNil(model.selectionHint)
            }
        }
    }

    func testNarrowListStaysClosedWithoutRecordsAndKeepsConversationDrafts() async throws {
        try await withWorkspace { w, _ in
            let model = w.library
            let host = WindowHost()
            model.navigate(.recordings)
            try await loaded(model)
            host.show(LibraryRoot(model: model, ai: w.ai), title: "资料库",
                      size: CGSize(width: 700, height: 510), present: false)
            let window = try XCTUnwrap(host.window)
            defer { window.contentViewController = nil; host.close() }
            let view = try XCTUnwrap(window.contentView)
            @MainActor func settle(_ name: String) async throws {
                try await loaded(model)
                view.layoutSubtreeIfNeeded()
                try await Task.sleep(for: .milliseconds(350))
                view.layoutSubtreeIfNeeded()
                try saveSnapshot(view, name: "library-" + name)
            }
            try await settle("empty-narrow")
            XCTAssertFalse(model.hasListRows)
            XCTAssertTrue(model.hideList)
            let item = try w.store.save(LibraryItem(kind: .note, title: "旅行清单", text: "旅行清单"))
            model.navigate(.notes, id: item.id)
            try await loaded(model)
            model.pick(item.id, modifiers: .command)
            try await settle("deselected")
            XCTAssertNotNil(model.selectionHint)
            model.hideList = false
            try w.store.delete(id: item.id)
            model.reload()
            try await settle("empty-after-delete")
            XCTAssertTrue(model.hideList)
            model.navigate(.clipboard)
            try await settle("empty-paused")
            w.prefs.record = true
            try await settle("empty-recording")
            w.prefs.record = false
            let session = w.ai.makeSession(AIInput(text: "草稿"))
            w.ai.activateDraft(session.id)
            model.navigate(.conversations, id: session.id)
            try await loaded(model)
            XCTAssertTrue(model.hasListRows)
            XCTAssertEqual(model.draft, session.id)
        }
    }
}
