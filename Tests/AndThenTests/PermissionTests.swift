import AppKit
import SwiftUI
import ScreenCaptureKit
import XCTest

@testable import AndThen

@MainActor private final class FixtureAccess: AccessChecking {
    var values: [AccessKind: AccessStatus] = [
        .accessibility: .unavailable, .screen: .unavailable, .paste: .system, .microphone: .optional,
    ]
    var requests: [AccessKind] = []
    var opened: [AccessKind] = []
    var canOpen = true
    var supportsTargets = false
    var permitted = Set<String>()
    var requestedTarget: String?
    func status(_ kind: AccessKind, target: String?) -> AccessStatus {
        if kind == .accessibility, let target { return permitted.contains(target) ? .allowed : .unavailable }
        return values[kind] ?? .unavailable
    }
    func request(_ kind: AccessKind, target: String?) {
        requests.append(kind)
        requestedTarget = target
    }
    func open(_ kind: AccessKind) -> Bool {
        opened.append(kind)
        return canOpen
    }
}
final class PermissionTests: XCTestCase {
    @MainActor func testScopedPermissionDoesNotAuthorizeOtherAppsOrPromptForGlobalControl() {
        let probe = FixtureAccess()
        probe.supportsTargets = true
        probe.values[.accessibility] = .scoped
        probe.permitted.insert("app.one")
        let guide = Permissions(probe)
        guide.refresh()
        guide.command(for: .accessibility)()
        XCTAssertEqual(probe.opened, [.accessibility])
        XCTAssertTrue(probe.requests.isEmpty)
        guide.selectTarget("app.one")
        XCTAssertEqual(guide.state[.accessibility], .allowed)
        guide.selectTarget("app.two")
        XCTAssertEqual(guide.state[.accessibility], .unavailable)
        guide.command(for: .accessibility)()
        XCTAssertEqual(probe.requestedTarget, "app.two")
        XCTAssertEqual(probe.requests, [.accessibility])
        probe.permitted.insert("app.two")
        guide.refresh()
        XCTAssertEqual(guide.state[.accessibility], .allowed)
        guide.selectTarget(nil)
        XCTAssertEqual(guide.state[.accessibility], .scoped)
    }
    @MainActor func testActualCaptureDenialIsActionableEvenWithPositivePreflight() {
        let probe = FixtureAccess()
        let guide = Permissions(probe)
        probe.values[.screen] = .allowed
        let rejection = NSError(domain: SCStreamErrorDomain, code: SCStreamError.Code.userDeclined.rawValue)
        XCTAssertFalse(guide.needsScreenGuidance(after: CaptureError.screenUnavailable))
        XCTAssertTrue(guide.needsScreenGuidance(after: rejection))
        guide.refresh()
        XCTAssertTrue(guide.screenDeclined)
        XCTAssertTrue(guide.needsRestartOption)
        XCTAssertEqual(guide.label(.screen), "打开设置…")
        guide.command(for: .screen)()
        XCTAssertEqual(probe.opened, [.screen])
        XCTAssertTrue(probe.requests.isEmpty)
        guide.willRetryScreenAccess()
        XCTAssertNil(guide.label(.screen))
        XCTAssertFalse(guide.needsRestartOption)
        probe.values[.screen] = .unavailable
        XCTAssertTrue(guide.needsScreenGuidance(after: CaptureError.screenUnavailable))
    }
    @MainActor func testClipboardConsentStillRequiresSeparateHistoryChoice() {
        let probe = FixtureAccess()
        let guide = Permissions(probe)
        XCTAssertFalse(guide.canEnableHistory)
        for status in [AccessStatus.denied, .restricted, .system, .ask, .allowed] {
            probe.values[.paste] = status
            guide.refresh()
            XCTAssertEqual(guide.canEnableHistory, [.system, .ask, .allowed].contains(status))
        }
        XCTAssertTrue(probe.requests.isEmpty)
    }
    @MainActor func testNoImplicitRequestsOrSideEffectsOnRefresh() {
        let probe = FixtureAccess()
        let guide = Permissions(probe)
        guide.refresh()
        XCTAssertTrue(probe.requests.isEmpty)
        XCTAssertTrue(probe.opened.isEmpty)
        XCTAssertEqual(guide.state[.microphone], .optional)
        XCTAssertNil(guide.label(.microphone))
        XCTAssertFalse(guide.needsRestartOption)
        guide.command(for: .microphone)()
        guide.command(for: .accessibility)()
        XCTAssertEqual(probe.requests, [.accessibility])
        XCTAssertEqual(guide.label(.accessibility), "打开设置…")
        guide.command(for: .accessibility)()
        XCTAssertEqual(probe.opened, [.accessibility])
        var changes: [AccessStatus] = []
        guide.onChange = { if $0 == .accessibility { changes.append($1) } }
        probe.values[.accessibility] = .allowed
        guide.refresh()
        guide.refresh()
        XCTAssertNil(guide.message)
        XCTAssertNil(guide.label(.accessibility))
        XCTAssertEqual(changes, [.allowed])
        probe.values[.accessibility] = .unavailable
        guide.refresh()
        XCTAssertEqual(changes, [.allowed, .unavailable])
        XCTAssertFalse(guide.needsRestartOption)
    }
    @MainActor func testOnlyScreenAccessOffersRestartAndClipboardStaysSeparate() {
        let probe = FixtureAccess()
        let guide = Permissions(probe)
        guide.pending = .record
        guide.refresh()
        guide.command(for: .screen)()
        XCTAssertTrue(guide.needsRestartOption)
        XCTAssertEqual(probe.requests, [.screen])
        probe.values[.screen] = .allowed
        probe.values[.paste] = .denied
        guide.refresh()
        XCTAssertEqual(guide.pending, .record)
        XCTAssertFalse(guide.needsRestartOption)
        probe.canOpen = false
        guide.command(for: .paste)()
        XCTAssertEqual(probe.opened, [.paste])
        XCTAssertNotNil(guide.message)
        XCTAssertEqual(probe.requests, [.screen])
    }
}

extension PermissionTests {
    @MainActor func testGuideAndPrivacyWithSyntheticAccessAtMinimumSize() async throws {
        let suite = "andthen.permissions.tests." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let probe = FixtureAccess()
        let permissions = Permissions(probe)
        let prefs = Preferences(defaults)
        let privacy = PrivacySettings(
            prefs: prefs, permissions: permissions, openGuide: { XCTFail() }, resumeRecording: { XCTFail() })
        let guide = AccessGuide(
            permissions: permissions, historyEnabled: false, enableHistory: { XCTFail() },
            close: { XCTFail() }, resume: { _ in XCTFail() }, restart: { XCTFail() })
        permissions.refresh()
        try await checkSettingsLayout(guide, "guide", width: 590, height: 568, guide: true)
        probe.supportsTargets = true
        probe.values[.accessibility] = .scoped
        permissions.focus = .accessibility
        permissions.refresh()
        try await checkSettingsLayout(privacy, "privacy", width: 630, height: SettingsTab.privacy.height)
        permissions.selectTarget("app.test", name: "长名称应用程序 · AndThen Test Client 0123456789")
        try await checkSettingsLayout(guide, "guide-dark", width: 524, height: 430, dark: true, guide: true)
        permissions.focus = .paste
        permissions.message = "未能打开系统设置，请稍后重试。"
        try await checkSettingsLayout(
            guide, "guide-paste", width: 524, height: 430, guide: true, verifyScroll: true)
        permissions.selectTarget(nil)
        permissions.message = nil
        permissions.focus = nil
        permissions.pending = .record
        for kind in AccessKind.allCases { probe.values[kind] = .allowed }
        permissions.refresh()
        try await checkSettingsLayout(guide, "guide-allowed", width: 590, height: 568, guide: true)
        try await checkSettingsLayout(privacy, "privacy-dark", width: 550, height: 400, dark: true)
        permissions.focus = .screen
        let denial = NSError(domain: SCStreamErrorDomain, code: SCStreamError.Code.userDeclined.rawValue)
        XCTAssertTrue(permissions.needsScreenGuidance(after: denial))
        try await checkSettingsLayout(guide, "guide-denied", width: 524, height: 430, dark: true, guide: true)
        XCTAssertTrue(permissions.needsRestartOption)
        XCTAssertTrue(probe.requests.isEmpty)
        XCTAssertTrue(probe.opened.isEmpty)
        XCTAssertFalse(prefs.record)
    }
}
