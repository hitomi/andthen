import XCTest
@testable import AndThen

extension WorkspaceTests {
    func testReplyPinsUseStoredConversationAcrossTipAndHistory() async throws {
        try await withWorkspace { w, board in
            let initial = board.changeCount
            let ai = w.ai
            ai.onCompleted = nil
            var settings = ai.settings
            settings.services = [
                AIService(name: "本机", address: "http://localhost:11434/v1", models: [AIModel(name: "默认")]),
                AIService(name: "远程", address: "https://demo.invalid/v1", models: [AIModel(name: "翻译专用")])
            ]
            settings.defaultModelID = settings.targets[0].id
            settings.templates[0].modelID = settings.targets[1].id
            try ai.saveSettings(settings)
            XCTAssertEqual(w.input.templateDestination(ai.templates[0].id), "远程 · 翻译专用")
            XCTAssertEqual(w.input.templateDestination(ai.templates[1].id), "本机 · 默认")
            let session = ai.makeSession(AIInput(text: "海岸"), templateID: ai.templates[0].id)
            XCTAssertNil(ai.pinAction(for: session))
            let panel = ai.makeTextPanel(for: session, near: .zero)
            defer { panel.close() }
            ai.confirm(session)
            for _ in 0..<150 where session.busy { try await Task.sleep(for: .milliseconds(10)) }
            let row = try XCTUnwrap(w.store.item(id: session.id))
            let answer = try XCTUnwrap(session.history.last?.answer)
            w.pins.onMessage = { _ in }
            defer {
                for pin in w.pins.sessions { w.pins.close(pin) }
                w.pins.flush()
            }
            try XCTUnwrap(ai.pinAction(for: session))(answer)
            let first = try XCTUnwrap(w.pins.sessions.first)
            first.hide(true)
            panel.close()
            let reopened = try XCTUnwrap(ai.session(item: row, draftID: nil))
            let action = try XCTUnwrap(ai.pinAction(for: reopened))
            try w.store.db.run("""
                CREATE TEMP TRIGGER fail_pin BEFORE INSERT ON preferences
                WHEN NEW.namespace='pin-state'
                BEGIN SELECT RAISE(ABORT, '测试贴窗写入失败'); END
                """)
            action("回答")
            let second = try XCTUnwrap(w.pins.sessions.last)
            second.hide(true)
            w.library.requestDelete([row])
            XCTAssertTrue(w.library.removal?.description.contains("2 个关联贴窗") == true)
            w.library.delete([row.id])
            XCTAssertTrue(w.library.error?.contains("已取消删除") == true)
            XCTAssertNotNil(try w.store.item(id: row.id))
            try w.store.db.run("DROP TRIGGER fail_pin")
            w.library.requestDelete([row])
            w.library.delete([row.id])
            XCTAssertNil(try w.store.item(id: row.id))
            action("过期操作")
            XCTAssertEqual(w.pins.sessions.count, 2)
            let recovered = try PinRecovery(store: w.store).restore { XCTFail($0.localizedDescription) }
            XCTAssertEqual(Set(recovered.map { $0.0.id }), [first.id, second.id])
            XCTAssertEqual(Set(recovered.compactMap { $0.0.text }), [answer, "回答"])
            XCTAssertTrue(recovered.allSatisfy { $0.0.hidden && $0.0.sourceID == row.id })
            XCTAssertEqual(board.changeCount, initial)
        }
    }
}
