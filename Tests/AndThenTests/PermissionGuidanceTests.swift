import AppKit
import SwiftUI
import XCTest

@testable import AndThen

@MainActor private final class GuidanceProbe: AccessChecking {
    let supportsTargets = true
    var global: AccessStatus = .scoped
    var paste: AccessStatus = .system
    var screen: AccessStatus = .unavailable
    var allowed = Set<String>()
    var requests: [(AccessKind, String?)] = []
    var opened: [AccessKind] = []
    var opens = true

    func status(_ kind: AccessKind, target: String?) -> AccessStatus {
        switch kind {
        case .screen: return screen
        case .microphone: return .optional
        case .paste: return paste
        case .accessibility:
            guard let target else { return global }
            return allowed.contains(target) ? .allowed : .unavailable
        }
    }

    func request(_ kind: AccessKind, target: String?) { requests.append((kind, target)) }
    func open(_ kind: AccessKind) -> Bool { opened.append(kind); return opens }
}

@MainActor final class PermissionGuidanceTests: XCTestCase {
    func testUnnamedAndUnidentifiedAppsNeverMasqueradeAsGlobalControl() {
        let probe = GuidanceProbe()
        probe.global = .allowed
        let guide = Permissions(probe)
        guide.selectTarget("app.editor")
        guide.selectTarget("app.editor", name: "文本编辑器")
        XCTAssertEqual(guide.targetName, "文本编辑器")
        guide.selectTarget(nil, name: "无标识项目")
        XCTAssertNil(guide.targetID)
        XCTAssertNil(guide.targetName)
        XCTAssertEqual(guide.state[.accessibility], .allowed)
        probe.global = .scoped
        guide.selectTarget("   ", name: "未知应用")
        guide.refresh()
        XCTAssertNil(guide.targetID)
        XCTAssertNil(guide.targetName)
        XCTAssertEqual(guide.label(.accessibility), "管理控制权限…")
        guide.command(for: .accessibility)()
        XCTAssertTrue(probe.requests.isEmpty)
        XCTAssertEqual(probe.opened, [.accessibility])
    }

    func testGrantThenRevocationDoesNotSuggestRestartBeforeNextRequest() {
        let probe = GuidanceProbe()
        let guide = Permissions(probe)
        guide.refresh()
        guide.command(for: .screen)()
        XCTAssertTrue(guide.needsRestartOption)
        probe.screen = .allowed
        guide.refresh()
        XCTAssertFalse(guide.needsRestartOption)
        probe.screen = .unavailable
        guide.refresh()
        XCTAssertFalse(guide.needsRestartOption)
        XCTAssertEqual(guide.label(.screen), "申请权限…")
    }

    func testExplicitPasteTestLeavesFeedbackWithoutClaimingPermanentPermission() {
        let probe = GuidanceProbe()
        let guide = Permissions(probe)
        guide.refresh()
        XCTAssertTrue(probe.requests.isEmpty)
        guide.command(for: .paste)()
        XCTAssertEqual(guide.state[.paste], .system)
        XCTAssertNotNil(guide.message)
        XCTAssertEqual(probe.requests.map(\.0), [.paste])
        XCTAssertTrue(probe.opened.isEmpty)
        probe.paste = .allowed
        guide.refresh()
        XCTAssertNil(guide.message)
    }

    private func inspect(_ guide: Permissions, name: String, dark: Bool = false) async throws {
        _ = NSApplication.shared
        let size = CGSize(width: 524, height: 430)
        let view = AccessGuide(permissions: guide, historyEnabled: false,
            enableHistory: { XCTFail() }, close: { XCTFail() }, resume: { _ in XCTFail() }, restart: { XCTFail() })
        let panel = NSPanel(contentRect: CGRect(origin: .zero, size: size), styleMask: [.borderless],
            backing: .buffered, defer: false)
        panel.isReleasedWhenClosed = false
        defer {
            panel.contentView = nil
            panel.close()
        }
        panel.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
        let host = NSHostingView(rootView: view.background(Color(nsColor: .windowBackgroundColor)))
        panel.contentView = host
        for _ in 0..<5 {
            host.layoutSubtreeIfNeeded()
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertFalse(panel.isVisible || panel.isKeyWindow)
        XCTAssertEqual(host.bounds.size, size)
        try saveSnapshot(host, name: "settings-access-" + name)
    }

    func testFocusedTargetAndFailedSettingsAtMinimumSize() async throws {
        let probe = GuidanceProbe()
        let guide = Permissions(probe)
        guide.selectTarget("app.notes", name: "海岸旅行手记 · Coastal Notes for Mac 外勤资料整理版")
        guide.focus = .accessibility
        guide.refresh()
        guide.command(for: .accessibility)()
        XCTAssertEqual(probe.requests.first?.1, "app.notes")
        try await inspect(guide, name: "target")
        probe.opens = false
        guide.command(for: .accessibility)()
        try await inspect(guide, name: "failed", dark: true)
        probe.allowed.insert("app.notes")
        guide.refresh()
        try await inspect(guide, name: "granted")
        XCTAssertEqual(probe.requests.count, 1)
        XCTAssertEqual(probe.opened, [.accessibility])
    }

    func testLateButtonsCannotPromptForADifferentTargetOrReplaceSettingsWithReading() {
        let probe = GuidanceProbe()
        probe.paste = .denied
        let guide = Permissions(probe)
        guide.selectTarget("app.client")
        guide.refresh()
        let oldRequest = guide.command(for: .accessibility)
        let pasteSettings = guide.command(for: .paste)
        guide.selectTarget("app.notes")
        oldRequest()
        probe.paste = .system
        pasteSettings()
        XCTAssertTrue(probe.requests.isEmpty)
        XCTAssertTrue(probe.opened.isEmpty)
        XCTAssertEqual(guide.state[.paste], .system)
        let ask = guide.command(for: .accessibility)
        ask()
        ask()
        XCTAssertEqual(probe.requests.count, 1)
        XCTAssertEqual(probe.requests.first?.1, "app.notes")
        XCTAssertTrue(probe.opened.isEmpty)
    }

    func testScreenContinuationIsSingleUseRevalidatedAndOnlyForScreenActions() {
        let probe = GuidanceProbe()
        let guide = Permissions(probe)
        probe.screen = .allowed
        guide.refresh()
        for action in [GlobalAction.special, .paste, .cycle, .pin] {
            guide.pending = action
            XCTAssertNil(guide.screenContinuation)
            XCTAssertFalse(guide.confirmContinuation(action))
        }
        guide.pending = .capture
        XCTAssertFalse(guide.confirmContinuation(.previous))
        probe.screen = .unavailable
        XCTAssertFalse(guide.confirmContinuation(.capture))
        XCTAssertEqual(guide.pending, .capture)
        probe.screen = .allowed
        guide.refresh()
        XCTAssertTrue(guide.confirmContinuation(.capture))
        XCTAssertFalse(guide.confirmContinuation(.capture))
        XCTAssertTrue(probe.requests.isEmpty)
    }

    func testWaitingMonitorRechecksOnlyCurrentTargetAndKeepsClipboardIndependent() async throws {
        let probe = GuidanceProbe()
        let guide = Permissions(probe)
        guide.selectTarget("app.old")
        guide.command(for: .accessibility)()
        guide.selectTarget("app.next", name: "备忘录")
        guide.command(for: .accessibility)()
        probe.allowed.insert("app.old")
        let task = Task { await guide.monitor() }
        defer { task.cancel() }
        try await Task.sleep(for: .milliseconds(100))
        XCTAssertEqual(guide.state[.accessibility], .unavailable)
        XCTAssertNotNil(guide.message)
        probe.allowed.insert("app.next")
        for _ in 0..<60 where guide.state[.accessibility] != .allowed {
            try await Task.sleep(for: .milliseconds(40))
        }
        XCTAssertEqual(guide.state[.accessibility], .allowed)
        XCTAssertNil(guide.message)
        XCTAssertEqual(probe.requests.map(\.0), [.accessibility, .accessibility])
        XCTAssertTrue(probe.opened.isEmpty)
        guide.command(for: .paste)()
        try await inspect(guide, name: "paste")
        XCTAssertEqual(probe.requests.map(\.0), [.accessibility, .accessibility, .paste])
        XCTAssertEqual(guide.state[.paste], .system)
    }
}
