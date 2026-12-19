import XCTest
@testable import AndThen

extension WorkspaceTests {
    func testCopyDuringRangeSelectionKeepsBothEndsAndTheVisibleRecord() async throws {
        try await withWorkspace { w, _ in
            for i in 0..<211 { try w.store.save(LibraryItem(kind: .note, text: "素材 \(i)")) }
            let model = w.library
            model.navigate(.all)
            try await loaded(model)
            let rows = model.page.items.map(\.id)
            let top = rows[86]
            model.state.top = top
            model.pick(rows[0])
            model.pick(rows[99], modifiers: .shift)
            let recent = try w.store.addClipboard(LibraryItem(kind: .clipboard, text: "选中之后复制"))
            model.reload()
            try await loaded(model)
            XCTAssertEqual(model.state.chosen.count, rows.count)
            XCTAssertTrue(model.selected.map(\.id) == rows)
            XCTAssertEqual(model.state.anchor, rows[0])
            XCTAssertEqual(model.active?.id, rows[99])
            XCTAssertTrue(model.page.items.contains { $0.id == top })
            XCTAssertFalse(model.state.chosen.contains(recent.id))
            model.navigate(.storage)
            model.navigate(.all)
            try await loaded(model)
            XCTAssertTrue(model.selected.map(\.id) == rows)
            XCTAssertEqual(model.scrollTo, top)
        }
    }

    func testSparseFavoritesFillAroundDistantRecordAndIgnoreNonmatchingRows() async throws {
        try await withWorkspace { w, _ in
            var favorites = [UUID]()
            for i in 0..<251 {
                let item = try w.store.save(LibraryItem(kind: .note, text: "蓝调 \(i)", favorite: i % 50 == 0))
                if item.favorite { favorites.insert(item.id, at: 0) }
            }
            let model = w.library
            model.navigate(.favorites, id: favorites.last)
            try await loaded(model)
            XCTAssertEqual(model.active?.id, favorites.last)
            XCTAssertEqual(model.page.items.map(\.id), favorites)
            XCTAssertFalse(model.page.hasNewer)
            XCTAssertFalse(model.page.more)
            model.pick(favorites[0])
            model.pick(favorites[5], modifiers: .shift)
            model.reload()
            try await loaded(model)
            XCTAssertEqual(model.selected.map(\.id), favorites)
        }
    }

    func testVisibleBottomRowDoesNotVanishWhileReadingWithEarlierFocus() async throws {
        try await withWorkspace { w, _ in
            for i in 0..<210 { try w.store.save(LibraryItem(kind: .note, text: "周末 \(i)")) }
            let model = w.library
            model.navigate(.notes)
            try await loaded(model)
            let focus = try XCTUnwrap(model.active?.id)
            let top = model.page.items[94].id
            model.state.top = top
            for i in 0..<10 { try w.store.save(LibraryItem(kind: .note, text: "到达 \(i)")) }
            model.reload()
            try await loaded(model)
            XCTAssertTrue(model.page.items.contains { $0.id == top })
            XCTAssertEqual(model.active?.id, focus)
            XCTAssertTrue(model.page.hasNewer)
            model.newer()
            try await loaded(model)
            XCTAssertFalse(model.page.hasNewer)
            XCTAssertTrue(model.page.items.contains { $0.id == top })
            XCTAssertEqual(model.active?.id, focus)
        }
    }
}

extension WorkspaceTests {
    func testInspectorDraftsFollowRecordAndPreserveBatchTagsBeforeSave() async throws {
        try await withWorkspace { w, _ in
            let one = try w.store.save(LibraryItem(kind: .note, text: "第一条", tags: ["旅行", "旧标签"]))
            let other = try w.store.save(LibraryItem(kind: .note, text: "第二条", comment: "保留"))
            let model = w.library
            let drafts = model.inspectorDrafts
            model.navigate(.notes, id: one.id)
            try await loaded(model)
            drafts.tagField(one).wrappedValue = "旅行，海岸, 海岸"
            drafts.commentField(one).wrappedValue = "清晨潮汐"
            model.select(other.id)
            XCTAssertEqual(drafts.commentField(other).wrappedValue, "保留")
            drafts.commentField(other).wrappedValue = "另一条草稿"
            model.navigate(.storage)
            try BatchSelection.add(["本周", "海岸"], to: one.id, store: w.store)
            XCTAssertTrue(try w.store.matchingIDs(query: "清晨潮汐").isEmpty)
            model.navigate(.notes, id: one.id)
            try await loaded(model)
            let active = try XCTUnwrap(model.active)
            XCTAssertEqual(drafts.tagField(active).wrappedValue, "旅行，海岸, 海岸")
            XCTAssertEqual(drafts.commentField(active).wrappedValue, "清晨潮汐")
            try drafts.save(one.id, in: w.store)
            XCTAssertFalse(drafts.contains(one.id))
            XCTAssertEqual(try w.store.item(id: one.id)?.tags, ["旅行", "海岸", "本周"])
            XCTAssertEqual(try w.store.matchingIDs(query: "清晨潮汐"), [one.id])
            XCTAssertTrue(drafts.contains(other.id))
            drafts.discard(other.id)
            XCTAssertEqual(drafts.commentField(other).wrappedValue, "保留")
        }
    }

    func testInspectorConflictNeverPartiallySavesOrErasesDraft() async throws {
        try await withWorkspace { w, _ in
            let row = try w.store.save(LibraryItem(kind: .note, tags: ["初版"], comment: "原文"))
            let drafts = w.library.inspectorDrafts
            drafts.commentField(row).wrappedValue = "临时改动"
            drafts.tagField(row).wrappedValue = "新标签"
            try w.store.updateDetails(id: row.id) { $0.comment = "其他操作已修改" }
            XCTAssertThrowsError(try drafts.save(row.id, in: w.store))
            let latest = try XCTUnwrap(w.store.item(id: row.id))
            XCTAssertEqual(latest.comment, "其他操作已修改")
            XCTAssertEqual(latest.tags, ["初版"])
            XCTAssertEqual(drafts.commentField(latest).wrappedValue, "临时改动")
            drafts.commentField(latest).wrappedValue = latest.comment
            try drafts.save(row.id, in: w.store)
            XCTAssertEqual(try w.store.item(id: row.id)?.tags, ["新标签"])
            XCTAssertEqual(try w.store.item(id: row.id)?.comment, latest.comment)
            drafts.tagField(latest).wrappedValue = "准备删除"
            w.library.delete([row.id])
            try await loaded(w.library)
            XCTAssertFalse(drafts.contains(row.id))
            XCTAssertNil(try w.store.item(id: row.id))
        }
    }
}
