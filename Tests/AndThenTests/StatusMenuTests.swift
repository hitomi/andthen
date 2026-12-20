import AppKit
import XCTest

@testable import AndThen

extension WorkspaceTests {
    private func titles(_ menu: NSMenu) -> [String] {
        menu.items.filter { !$0.isSeparatorItem }.map(\.title)
    }

    private func waitForMenuCommand() async {
        await withCheckedContinuation { completion in
            DispatchQueue.main.async { completion.resume() }
        }
    }

    func testStatusMenuKeepsCommonCommandsAndGroupsRemainingActions() async throws {
        try await withWorkspace { w, board in
            let count = board.changeCount
            let launcher = Launcher()
            let menu = NSMenu()
            w.prefs.record = true
            launcher.populateStatusMenu(menu, workspace: w, recording: .idle, warning: false)
            menu.update()
            XCTAssertEqual(self.titles(menu), [
                "资料库", "截图", "录屏", "剪贴板历史", "贴窗", "更多工具", "暂停剪贴板记录", "设置…", "退出 AndThen",
            ])
            let pins = try XCTUnwrap(menu.item(withTitle: "贴窗")?.submenu)
            let more = try XCTUnwrap(menu.item(withTitle: "更多工具")?.submenu)
            XCTAssertEqual(self.titles(pins), ["贴出当前剪贴板", "贴视频…", "显示或隐藏全部贴窗", "管理贴窗"])
            XCTAssertEqual(self.titles(more), [
                "截取上次区域", "专用复制", "剪贴板快览", "快速粘贴", "生成二维码…", "后续操作", "AI 调用历史", "权限与访问…",
            ])
            for group in [menu, pins, more] {
                group.update()
                for item in group.items where !item.isSeparatorItem {
                    XCTAssertTrue(item.isEnabled, item.title)
                    if item.submenu == nil {
                        XCTAssertTrue(item.target === launcher, item.title)
                        XCTAssertNotNil(item.action, item.title)
                    }
                }
            }
            menu.performActionForItem(at: menu.indexOfItem(withTitle: "暂停剪贴板记录"))
            await self.waitForMenuCommand()
            XCTAssertFalse(w.prefs.record)
            launcher.populateStatusMenu(menu, workspace: w, recording: .idle, warning: false)
            XCTAssertNotNil(menu.item(withTitle: "开启剪贴板记录"))
            XCTAssertNil(menu.item(withTitle: "暂停剪贴板记录"))
            XCTAssertEqual(board.changeCount, count)
        }
    }

    func testStatusMenuStopStaysWithItsRecordingAndSavingCannotRestart() async throws {
        try await withWorkspace { w, _ in
            let launcher = Launcher()
            let menu = NSMenu()
            var stopped = [Int]()
            launcher.populateStatusMenu(menu, workspace: w, recording: .recording { stopped.append(1) }, warning: true)
            XCTAssertEqual(menu.items.first?.title, "停止录制")
            XCTAssertNotNil(menu.item(withTitle: "查看录屏提示"))
            XCTAssertNil(menu.item(withTitle: "录屏"))
            menu.performActionForItem(at: 0)
            launcher.populateStatusMenu(menu, workspace: w, recording: .recording { stopped.append(2) }, warning: false)
            await self.waitForMenuCommand()
            XCTAssertEqual(stopped, [1])
            XCTAssertNil(menu.item(withTitle: "查看录屏提示"))
            launcher.populateStatusMenu(menu, workspace: w, recording: .saving, warning: false)
            menu.update()
            let saving = try XCTUnwrap(menu.items.first)
            XCTAssertEqual(saving.title, "正在保存录屏…")
            XCTAssertFalse(saving.isEnabled)
            XCTAssertNil(menu.item(withTitle: "停止录制"))
            XCTAssertNil(menu.item(withTitle: "录屏"))
        }
    }

    func testStatusMenuTrialAndShortcutHintsFollowCurrentSettings() async throws {
        try await withWorkspace { w, board in
            let trial = Workspace(store: w.store, prefs: w.prefs, board: SystemPasteboard(board),
                                  trial: true, acquireShortcut: { _, _ in {} })
            defer { trial.shutdown() }
            trial.keys.start()
            let launcher = Launcher()
            let menu = NSMenu()
            launcher.populateStatusMenu(menu, workspace: trial, recording: .idle, warning: false)
            XCTAssertEqual(self.titles(menu).count, 9)
            XCTAssertEqual(menu.items.first?.title, "临时资料库")
            XCTAssertTrue(self.titles(menu).contains { $0.hasPrefix("截图") && $0.hasSuffix("⌥⇧A") })
            let more = try XCTUnwrap(menu.item(withTitle: "更多工具")?.submenu)
            XCTAssertNotNil(more.item(withTitle: "在访达中查看临时资料库"))
            XCTAssertTrue(self.titles(more).contains { $0.hasPrefix("剪贴板快览") && $0.hasSuffix("⌥⇧V") })
            XCTAssertTrue(self.titles(more).contains { $0.hasPrefix("快速粘贴") && $0.hasSuffix("⌥⌘V") })
            trial.keys.assign(GlobalAction.paste.rawValue, nil)
            launcher.populateStatusMenu(menu, workspace: trial, recording: .idle, warning: false)
            XCTAssertNotNil(menu.item(withTitle: "更多工具")?.submenu?.item(withTitle: "快速粘贴"))
        }
    }
}
