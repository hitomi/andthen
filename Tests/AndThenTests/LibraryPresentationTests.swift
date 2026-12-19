import SwiftUI
import XCTest

@testable import AndThen

extension WorkspaceTests {
    func testFilterFieldsFollowCategoryAndGalleryType() async throws {
        try await withWorkspace { w, _ in
            let model = w.library
            let note = try w.store.save(LibraryItem(kind: .note, text: "分镜", tags: ["参考"]))
            let movie = try w.store.save(LibraryItem(kind: .recording, title: "分镜.mov", text: "/tmp/分镜.mov"))
            for section in [LibrarySection.notes, .recordings, .all, .favorites] {
                let gallery = section.gallery
                model.navigate(section)
                try await loaded(model)
                for kind in gallery ? [ItemKind.note, .recording] : [try XCTUnwrap(section.kind)] {
                    var filter = LibraryFilter(query: "分镜", source: "访达", tag: "参考", online: 2)
                    filter.kind = gallery ? kind : nil
                    model.state.filter = filter
                    model.filterChanged()
                    try await loaded(model)
                    XCTAssertFalse(model.state.filter.fields(in: section).imageAvailability)
                    XCTAssertTrue(model.state.filter.source.isEmpty)
                    XCTAssertEqual(model.state.filter.online, 0)
                    XCTAssertEqual(model.state.filter.query, "分镜")
                    XCTAssertEqual(model.state.filter.tag, kind == .note ? "参考" : "")
                    if section != .favorites {
                        XCTAssertEqual(model.page.items.map(\.id), [kind == .note ? note.id : movie.id])
                    }
                    if !gallery, ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"] != nil {
                        let view = NSHostingView(rootView: LibraryFilters(model: model))
                        view.frame.size = view.fittingSize
                        view.layoutSubtreeIfNeeded()
                        try saveSnapshot(view, name: section == .notes ? "filters-notes" : "filters-recordings")
                    }
                }
            }
            for section in [LibrarySection.images, .clipboard, .conversations, .all, .favorites] {
                let filter = LibraryFilter(tag: "参考", online: 2)
                XCTAssertEqual(filter.applicable(to: section), filter)
            }
        }
    }

    func testNoConversationMatchesOnlyAfterLoadingWithNoMatchingDraft() async throws {
        try await withWorkspace { w, _ in
            let model = w.library
            model.navigate(.conversations)
            try await loaded(model)
            XCTAssertFalse(model.noMatchingConversations)
            let session = w.ai.makeSession(AIInput(text: "海岸线"))
            w.ai.activateDraft(session.id)
            model.state.filter.query = "海岸"
            model.filterChanged()
            try await loaded(model)
            XCTAssertFalse(model.noMatchingConversations)
            XCTAssertEqual(model.draft, session.id)
            for filter in [LibraryFilter(query: "没有这个会话"), LibraryFilter(status: "失败")] {
                model.state.filter = filter
                model.filterChanged()
                XCTAssertFalse(model.noMatchingConversations)
                try await loaded(model)
                XCTAssertTrue(model.noMatchingConversations)
                XCTAssertNil(model.draft)
                if !filter.query.isEmpty, ProcessInfo.processInfo.environment["ANDTHEN_SNAPSHOT_DIR"] != nil {
                    let host = WindowHost()
                    host.show(LibraryRoot(model: model, ai: w.ai), title: "资料库",
                              size: NSSize(width: 700, height: 480), present: false)
                    defer { host.close() }
                    let view = try XCTUnwrap(host.window?.contentView)
                    view.layoutSubtreeIfNeeded()
                    try await Task.sleep(for: .milliseconds(300))
                    try saveSnapshot(view, name: "conversations-no-match")
                }
            }
            model.state.filter = LibraryFilter()
            model.filterChanged()
            try await loaded(model)
            XCTAssertFalse(model.noMatchingConversations)
            XCTAssertEqual(model.draft, session.id)
        }
    }
}
