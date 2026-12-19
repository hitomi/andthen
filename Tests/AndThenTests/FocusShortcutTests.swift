import AppKit
import Carbon.HIToolbox
import Combine
import XCTest

@testable import AndThen

final class FocusShortcutTests: XCTestCase {
    func testReservedPasteVariantsAndMalformedMasksCannotBeRegistered() {
        for modifiers in [shiftKey | cmdKey, optionKey | shiftKey | cmdKey] {
            XCTAssertFalse(Shortcut(kVK_ANSI_V, modifiers).valid)
        }
        XCTAssertFalse(Shortcut(kVK_ANSI_J, 0x100000 | optionKey).valid)
        XCTAssertTrue(Shortcut(kVK_ANSI_V, cmdKey | optionKey).valid)
        XCTAssertTrue(Shortcut(kVK_ANSI_V, optionKey).valid)
    }

    func testCaretCannotAnchorInDisplayGapOrOutsideOriginalWindow() {
        let upper = CGRect(x: 0, y: 0, width: 3840, height: 2160)
        let lower = CGRect(x: 0, y: -1600, width: 2560, height: 1600)
        let frames = [upper, lower]
        let window = CGRect(x: 1600, y: -1120, width: 1670, height: 870)
        let pointer = CGPoint(x: 3100, y: 510)
        let acrossEnd = CGRect(x: 2190, y: -970, width: 1100, height: 26)
        let preferred = Placement.anchor(
            caret: acrossEnd, window: window, mouse: pointer, frames: frames, visible: frames)
        XCTAssertEqual(preferred, acrossEnd.intersection(window).intersection(lower))
        let invalid = CGRect(x: 3100, y: -700, width: 8, height: 1200)
        let fallback = Placement.anchor(
            caret: invalid, window: window, mouse: pointer, frames: frames, visible: frames)
        let visible = window.intersection(lower)
        XCTAssertEqual(fallback.origin, CGPoint(x: visible.midX, y: visible.midY))
    }

    func testKnownDocumentRequiresByteIdenticalIdentifierAndValidRanges() {
        let reference = InputPosition(
            document: "https://example.invalid/é", range: NSRange(location: 2, length: 0))
        let changed = InputPosition(document: "https://example.invalid/e\u{301}", range: reference.range)
        XCTAssertFalse(reference.matches(changed))
        XCTAssertFalse(reference.afterPaste.matches(changed))
        let invalid = InputPosition(document: nil, range: NSRange(location: NSNotFound, length: 0))
        XCTAssertFalse(invalid.matches(invalid))
    }
}

private final class RegistrationDouble {
    var rejected = Set<Shortcut>()
    var registered = [Shortcut: UInt32]()
    var released = [UInt32]()
    func acquire(_ key: Shortcut, _ index: UInt32) -> (() -> Void)? {
        guard !rejected.contains(key), registered[key] == nil else { return nil }
        registered[key] = index
        return { [self] in
            XCTAssertEqual(registered.removeValue(forKey: key), index)
            released.append(index)
        }
    }
}

extension FocusShortcutTests {
    @MainActor private func isolated(_ body: (ShortcutRegistry, RegistrationDouble) throws -> Void) throws {
        let suite = "andthen.shortcut.tests." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let system = RegistrationDouble()
        let registry = ShortcutRegistry(defaults: defaults, acquire: system.acquire)
        registry.start()
        defer {
            registry.stop()
            XCTAssertTrue(system.registered.isEmpty)
        }
        try body(registry, system)
    }

    @MainActor func testRecordingToggleRequiresReleaseAcrossBarChangeAndSurvivesCameraConflict() throws {
        try isolated { registry, system in
            let id = GlobalAction.toggleRecording.rawValue
            let cameraID = GlobalAction.recordingSnapshot.rawValue
            let toggle = Shortcut(kVK_ANSI_R, optionKey | shiftKey)
            let camera = Shortcut(kVK_ANSI_S, optionKey | shiftKey)
            registry.assign(id, toggle)
            registry.assign(cameraID, camera)
            XCTAssertNil(system.registered[toggle])
            system.rejected.insert(camera)
            XCTAssertNotNil(registry.setRecordingMode(true))
            XCTAssertNil(registry.bindings[cameraID])
            let index = try XCTUnwrap(system.registered[toggle])
            var actions = [String]()
            registry.trigger = { action, _ in actions.append(action) }
            registry.receive(index, down: true)
            XCTAssertNil(registry.setRecordingMode(true))
            registry.receive(index, down: true)
            XCTAssertEqual(actions, [id])
            registry.receive(index, down: false)
            registry.receive(index, down: true)
            XCTAssertEqual(actions, [id, id])
            XCTAssertNil(registry.setRecordingMode(false))
            XCTAssertNil(system.registered[toggle])
            XCTAssertEqual(registry.buttonTitle(id), toggle.description)
        }
    }

    @MainActor func testRecordingSnapshotReservesKeyOnlyDuringRecordingMode() throws {
        try isolated { registry, system in
            let id = GlobalAction.recordingSnapshot.rawValue
            let camera = Shortcut(kVK_ANSI_S, optionKey | shiftKey)
            registry.assign(id, camera)
            XCTAssertNil(system.registered[camera])
            registry.stop()
            registry.start()
            XCTAssertEqual(registry.buttonTitle(id), camera.description)
            XCTAssertNil(system.registered[camera])

            system.rejected.insert(camera)
            XCTAssertNotNil(registry.setRecordingMode(true))
            XCTAssertNil(registry.bindings[id])
            XCTAssertNil(registry.setRecordingMode(false))
            system.rejected.remove(camera)
            XCTAssertNil(registry.setRecordingMode(true))
            let index = try XCTUnwrap(system.registered[camera])
            var actions = [String]()
            registry.trigger = { action, _ in actions.append(action) }
            registry.receive(index, down: true)
            registry.receive(index, down: true)
            XCTAssertNil(registry.setRecordingMode(false))
            XCTAssertNil(system.registered[camera])
            registry.receive(index, down: true)
            XCTAssertEqual(actions, [id])

            XCTAssertNil(registry.setRecordingMode(true))
            registry.assign(id, nil)
            XCTAssertNil(system.registered[camera])
            XCTAssertEqual(registry.buttonTitle(id), "未设置")
        }
    }

    @MainActor func testFollowUpShortcutReleasesOnlyRemovedTypeWithSharedUUID() throws {
        try isolated { registry, system in
            let id = UUID()
            let template = GlobalAction.template(id)
            let script = GlobalAction.script(id)
            let aiKey = Shortcut(kVK_ANSI_M, optionKey | controlKey)
            let scriptKey = Shortcut(kVK_ANSI_K, optionKey | controlKey)
            registry.pruneFollowUpBindings(keeping: [template, script])
            registry.assign(template, aiKey)
            registry.assign(script, scriptKey)
            XCTAssertNotNil(system.registered[scriptKey])
            registry.pruneFollowUpBindings(keeping: [template])
            XCTAssertNil(system.registered[scriptKey])
            XCTAssertEqual(registry.bindings[template], aiKey)
            XCTAssertNotNil(system.registered[aiKey])
        }
    }

    @MainActor func testFailedDefaultResetNeverReleasesExistingKeysOrCycle() throws {
        try isolated { registry, system in
            let cycle = GlobalAction.cycle.rawValue
            let capture = GlobalAction.capture.rawValue
            let special = GlobalAction.special.rawValue
            let key = Shortcut(kVK_ANSI_K, optionKey | controlKey)
            registry.assign(cycle, key)
            registry.assign(capture, Shortcut(kVK_ANSI_Y, cmdKey | optionKey))
            registry.assign(special, Shortcut(kVK_ANSI_R, controlKey | optionKey))
            let active = registry.bindings
            let prior = system.registered
            var cancellations = 0
            registry.cycleCancelled = { cancellations += 1 }
            system.rejected.insert(try XCTUnwrap(GlobalAction.defaults[special]))
            registry.reset()
            XCTAssertEqual(system.registered, prior)
            XCTAssertEqual(registry.bindings, active)
            XCTAssertEqual(registry.cyclePreference, key)
            XCTAssertNotNil(registry.issues[special])
            XCTAssertEqual(cancellations, 0)
            system.rejected.removeAll()
            registry.reset()
            XCTAssertEqual(registry.bindings, GlobalAction.defaults)
            XCTAssertNil(registry.cyclePreference)
            XCTAssertTrue(registry.issues.isEmpty)
            XCTAssertEqual(cancellations, 1)
        }
    }

    @MainActor func testDisabledCycleSurvivesRestartAndCanBeClearedAfterConflict() throws {
        try isolated { registry, system in
            let cycle = GlobalAction.cycle.rawValue
            let record = GlobalAction.record.rawValue
            let key = Shortcut(kVK_ANSI_Y, optionKey | controlKey)
            registry.assign(cycle, key)
            registry.assign(cycle, nil, rememberCycle: true)
            XCTAssertNil(system.registered[key])
            registry.assign(record, key)
            registry.stop()
            registry.start()
            registry.start()
            XCTAssertEqual(registry.cyclePreference, key)
            registry.assign(cycle, registry.cyclePreference)
            XCTAssertNil(registry.bindings[cycle])
            XCTAssertNotNil(registry.issues[cycle])
            XCTAssertEqual(registry.bindings[record], key)
            registry.assign(record, nil)
            registry.assign(cycle, registry.cyclePreference)
            XCTAssertEqual(registry.bindings[cycle], key)
            XCTAssertNil(registry.issues[cycle])
            registry.assign(cycle, nil)
            registry.stop()
            registry.start()
            XCTAssertNil(registry.cyclePreference)
            XCTAssertNil(registry.bindings[cycle])
            XCTAssertEqual(system.registered.count, GlobalAction.defaults.count)
        }
    }

    @MainActor func testFailedStartupRegistrationSurvivesOtherSettingAndRetry() throws {
        try isolated { registry, system in
            let capture = GlobalAction.capture.rawValue
            let key = Shortcut(kVK_ANSI_H, controlKey | optionKey)
            registry.assign(capture, key)
            registry.stop()
            system.rejected.insert(key)
            registry.start()
            XCTAssertNotNil(registry.issues[capture])
            registry.assign(GlobalAction.cycle.rawValue, GlobalAction.defaultCycle)
            registry.stop()
            system.rejected.removeAll()
            registry.start()
            XCTAssertEqual(registry.bindings[capture], key)
            XCTAssertNil(registry.issues[capture])
        }
    }

    @MainActor func testModifierChangesAndStaleCarbonIdentifiersCannotAdvanceCycle() throws {
        try isolated { registry, system in
            let cycle = GlobalAction.cycle.rawValue
            let paste = GlobalAction.paste.rawValue
            let quick = try XCTUnwrap(system.registered[try XCTUnwrap(registry.bindings[paste])])
            registry.assign(cycle, GlobalAction.defaultCycle)
            let repeatKey = try XCTUnwrap(system.registered[GlobalAction.defaultCycle])
            var triggered: [String] = []
            registry.trigger = { action, _ in triggered.append(action) }
            registry.receive(quick, down: true, modifiers: UInt32(cmdKey | optionKey))
            registry.receive(repeatKey, down: true, modifiers: UInt32(optionKey))
            registry.receive(quick, down: false)
            registry.receive(repeatKey, down: false)
            XCTAssertEqual(triggered, [paste])
            registry.receive(repeatKey, down: true, modifiers: UInt32(optionKey | shiftKey))
            registry.receive(repeatKey, down: false)
            XCTAssertEqual(triggered, [paste])
            registry.receive(repeatKey, down: true, modifiers: UInt32(optionKey | alphaLock))
            registry.receive(repeatKey, down: true)
            XCTAssertEqual(triggered, [paste, cycle])
            registry.assign(cycle, nil)
            registry.receive(repeatKey, down: true)
            XCTAssertEqual(triggered, [paste, cycle])
        }
    }

    func testEndpointAndUnavailablePositionFailClosed() {
        let span = NSRange(location: 20, length: 9)
        XCTAssertTrue(InputPosition.endsSelection(NSRange(location: 25, length: 4), in: span))
        XCTAssertFalse(InputPosition.endsSelection(NSRange(location: 19, length: 10), in: span))
        XCTAssertFalse(InputPosition.endsSelection(NSRange(location: 28, length: 2), in: span))
        XCTAssertFalse(InputPosition.valid(NSRange(location: Int.max - 2, length: 3)))
        let timeout = InputPosition(document: nil, range: nil, failed: true)
        let supported = InputPosition(document: nil, range: span)
        XCTAssertFalse(timeout.matches(supported))
        XCTAssertFalse(supported.afterPaste.matches(timeout))
    }

    func testRevocationFocusAndProtectedContextBlockDispatchBeforeBoardCheck() throws {
        var checks = 0
        func verify(_ allowed: Bool, _ secure: Bool, _ frontmost: Bool, _ valid: Bool = true) throws {
            try InputDispatchGate.check(allowed: allowed, secure: secure, frontmost: frontmost) {
                checks += 1
                return valid
            }
        }
        XCTAssertThrowsError(try verify(false, false, true)) {
            XCTAssertEqual($0 as? InputFailure, .accessibility)
        }
        XCTAssertThrowsError(try verify(true, true, true)) { XCTAssertEqual($0 as? InputFailure, .sensitive) }
        XCTAssertThrowsError(try verify(true, false, false)) {
            XCTAssertEqual($0 as? InputFailure, .noTarget)
        }
        XCTAssertEqual(checks, 0)
        XCTAssertThrowsError(try verify(true, false, true, false)) {
            XCTAssertEqual($0 as? InputFailure, .clipboardChanged)
        }
        try verify(true, false, true)
        XCTAssertEqual(checks, 2)
    }
}

extension FocusShortcutTests {
    @MainActor func testResetReusesOwnedCombinationAndDropsExtraActionWithoutReregistering() throws {
        try isolated { registry, system in
            let cycle = GlobalAction.cycle.rawValue
            let paste = GlobalAction.paste.rawValue
            let key = try XCTUnwrap(GlobalAction.defaults[paste])
            registry.assign(paste, nil)
            registry.assign(cycle, key)
            let oldIndex = try XCTUnwrap(system.registered[key])
            system.rejected.insert(key)
            var actions: [String] = []
            registry.trigger = { name, _ in actions.append(name) }
            registry.receive(oldIndex, down: true)
            registry.reset()
            XCTAssertNil(registry.bindings[cycle])
            XCTAssertEqual(registry.bindings[paste], key)
            XCTAssertEqual(system.registered[key], oldIndex)
            registry.receive(oldIndex, down: true)
            XCTAssertEqual(actions, [cycle], "Holding the reassigned key must not invoke its new action")
            registry.receive(oldIndex, down: false)
            registry.receive(oldIndex, down: true)
            XCTAssertEqual(actions, [cycle, paste])
        }
    }
}

private struct ShortcutOfflineService: AICredentials, AITransport {
    func key(serviceID: UUID, endpoint: URL) throws -> String? {
        XCTFail("No credential read is needed for a template edit")
        return nil
    }
    func write(_ key: String?, serviceID: UUID, endpoint: URL) throws {
        XCTFail("No credential write is needed for a template edit")
    }
    func complete(
        _ request: AIRequest, credentials: any AICredentials,
        receive: @escaping @Sendable (String) async -> Void
    ) async throws {
        XCTFail("No service call is needed for a template edit")
    }
}

extension FocusShortcutTests {
    @MainActor func testOnlyCommittedTemplateRemovalsReleaseBindings() throws {
        try isolated { registry, system in
            let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            defer { try? FileManager.default.removeItem(at: directory) }
            let store = try LibraryStore(root: directory)
            let offline = ShortcutOfflineService()
            let model = AIController(store: store, credentials: offline, transport: offline)
            let original = try XCTUnwrap(model.templates.first)
            let draft = AITemplate(name: "还未保存", body: "{{text}}")
            let allocated = Shortcut(kVK_ANSI_L, optionKey | controlKey)
            let pending = Shortcut(kVK_ANSI_M, optionKey | controlKey)
            registry.assign(GlobalAction.template(original.id), allocated)
            registry.assign(GlobalAction.template(draft.id), pending)
            let subscription = model.$templates.map { Set($0.map(\.id)) }.removeDuplicates().sink { ids in
                registry.pruneFollowUpBindings(keeping: Set(ids.map(GlobalAction.template)))
            }
            defer { subscription.cancel() }
            var changed = model.settings
            changed.templates.removeAll { $0.id == original.id }
            var invalid = changed
            invalid.language = ""
            XCTAssertThrowsError(try model.saveSettings(invalid))
            XCTAssertNotNil(system.registered[allocated])
            XCTAssertNotNil(system.registered[pending])
            try model.saveSettings(changed)
            XCTAssertNil(system.registered[allocated])
            XCTAssertNotNil(system.registered[pending])
            registry.stop()
            registry.start()
            XCTAssertNil(registry.bindings[GlobalAction.template(original.id)])
            XCTAssertEqual(registry.bindings[GlobalAction.template(draft.id)], pending)
        }
    }

    @MainActor func testUnreadableTemplateSettingsAreNotEvidenceOfDeletion() throws {
        try isolated { registry, system in
            let directory = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
            defer { try? FileManager.default.removeItem(at: directory) }
            let store = try LibraryStore(root: directory)
            try store.setValue(Data("invalid".utf8), namespace: "ai", key: "settings")
            let offline = ShortcutOfflineService()
            let saved = GlobalAction.template(UUID())
            let shortcut = Shortcut(kVK_ANSI_B, optionKey | controlKey)
            registry.assign(saved, shortcut)
            let model = AIController(store: store, credentials: offline, transport: offline)
            XCTAssertNotNil(model.issue)
            let fallback = Set(model.templates.map(\.id))
            registry.pruneFollowUpBindings(keeping: Set(fallback.map(GlobalAction.template)))
            registry.pruneFollowUpBindings(keeping: Set(fallback.union([UUID()]).map(GlobalAction.template)))
            XCTAssertEqual(registry.bindings[saved], shortcut)
            XCTAssertNotNil(system.registered[shortcut])
        }
    }
}
