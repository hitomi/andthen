import Foundation
import XCTest
@testable import AndThen

final class RecognitionSettingsTests: XCTestCase {
    private struct MissingSupport: LocalizedError {
        var errorDescription: String? { "测试语言资源暂不可用。" }
    }

    private func isolated() throws -> UserDefaults {
        let name = "andthen.tests.recognition." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: name))
        addTeardownBlock { defaults.removePersistentDomain(forName: name) }
        return defaults
    }

    private func temporaryDirectory() throws -> URL {
        let file = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        try FileManager.default.createDirectory(at: file, withIntermediateDirectories: false)
        addTeardownBlock { try? FileManager.default.removeItem(at: file) }
        return file
    }

    @MainActor func testFailedActivationRechecksLastWorkingModeAndCanBeUndone() throws {
        let defaults = try isolated()
        let first = Preferences(defaults) { _ in ["zh-Hans", "en-US"] }
        first.recognition.choose(true)
        XCTAssertEqual(first.recognition.current?.fast, false)
        XCTAssertEqual(first.recognition.next.fast, true)
        XCTAssertEqual(defaults.object(forKey: "lastFastRecognition") as? Bool, false)

        var tested = [Bool]()
        let next = Preferences(defaults) { fast in
            tested.append(fast)
            if fast { throw MissingSupport() }
            return ["zh-Hans"]
        }
        XCTAssertEqual(tested, [true, false])
        XCTAssertTrue(next.recognitionStartupMessage?.contains("Vision 快速") == true)
        XCTAssertTrue(next.recognitionStartupMessage?.contains("Vision 精确") == true)
        XCTAssertEqual(next.recognition.next.issue, MissingSupport().localizedDescription)
        XCTAssertFalse(next.recognition.canRestart(busy: false))
        let reader = try XCTUnwrap(next.recognitionReader as? VisionImageReader)
        XCTAssertFalse(reader.fast)
        XCTAssertEqual(reader.languages, ["zh-Hans"])
        next.recognition.undo()
        XCTAssertFalse(next.recognition.needsRestart)
        XCTAssertFalse(next.recognition.canUndo)
        XCTAssertFalse(defaults.bool(forKey: "fastRecognition"))
        XCTAssertNil(next.recognition.next.issue)
        let reopened = Preferences(defaults) { _ in ["zh-Hans"] }
        XCTAssertNil(reopened.recognitionStartupMessage)
    }

    @MainActor func testAvailabilityChangesAndBusyGuardAreCheckedAtRestartConfirmation() throws {
        let defaults = try isolated()
        var fastAvailable = true
        let prefs = Preferences(defaults) { fast in
            if fast && !fastAvailable { throw MissingSupport() }
            return ["en-US"]
        }
        let setup = prefs.recognition
        var attempts = 0
        setup.choose(true)
        XCTAssertTrue(setup.canRestart(busy: false))
        setup.restartIfReady(busy: true) { attempts += 1 }
        XCTAssertEqual(attempts, 0)
        XCTAssertTrue(setup.next.available)
        fastAvailable = false
        setup.restartIfReady(busy: false) { attempts += 1 }
        XCTAssertFalse(setup.next.available)
        XCTAssertEqual(attempts, 0)
        XCTAssertTrue(prefs.recognition.next.fast)
        XCTAssertEqual(prefs.recognition.current?.fast, false)
        prefs.bubble = true
        prefs.record = true
        XCTAssertTrue(defaults.bool(forKey: "record") && defaults.bool(forKey: "bubble"))
        XCTAssertFalse(try XCTUnwrap(prefs.recognitionReader as? VisionImageReader).fast)

        fastAvailable = true
        setup.recheck()
        setup.restartIfReady(busy: false) { attempts += 1 }
        XCTAssertEqual(attempts, 1)
        XCTAssertEqual(prefs.recognition.current?.fast, false, "重启回调并不代表新进程已运行")
        XCTAssertFalse(defaults.bool(forKey: "lastFastRecognition"))
        let next = Preferences(defaults) { _ in ["en-US"] }
        XCTAssertTrue(try XCTUnwrap(next.recognitionReader as? VisionImageReader).fast)
        XCTAssertTrue(defaults.bool(forKey: "lastFastRecognition"))
        XCTAssertFalse(next.recognition.needsRestart)
    }

    @MainActor func testFailedChoiceDoesNotReplaceASavedPreferenceOrBlockCancellation() throws {
        let prefs = try Preferences(isolated()) { fast in fast ? ["fr-FR"] : ["zh-Hans"] }
        prefs.recognition.choose(true)
        XCTAssertFalse(prefs.recognition.next.fast)
        XCTAssertFalse(prefs.recognition.needsRestart)
        XCTAssertEqual(prefs.recognition.rejected?.fast, true)
        XCTAssertFalse(prefs.recognition.rejected?.available ?? true)
        prefs.recognition.choose(false)
        XCTAssertNil(prefs.recognition.rejected)
        XCTAssertEqual(prefs.recognition.current?.fast, false)
    }

    @MainActor func testNoWorkingModePreservesLastSuccessAndCanRecoverWithoutReplacingLiveReader() throws {
        let defaults = try isolated()
        let cold = Preferences(defaults) { _ in [] }
        XCTAssertNil(cold.recognition.current)
        XCTAssertNil(defaults.object(forKey: "lastFastRecognition"))
        XCTAssertNotNil(cold.recognitionStartupMessage)
        defaults.set(false, forKey: "lastFastRecognition")
        defaults.set(true, forKey: "fastRecognition")
        var repaired = false
        let prefs = Preferences(defaults) { _ in repaired ? ["zh-Hant", "en-US"] : [] }
        XCTAssertNil(prefs.recognition.current)
        XCTAssertEqual(prefs.recognition.previous?.fast, false)
        XCTAssertEqual(defaults.object(forKey: "lastFastRecognition") as? Bool, false)
        XCTAssertNotNil(prefs.recognitionStartupMessage)
        repaired = true
        prefs.recognition.recheck()
        XCTAssertTrue(prefs.recognition.canRestart(busy: false))
        XCTAssertNil(prefs.recognition.current)
        XCTAssertFalse(prefs.recognitionReader is VisionImageReader)
        let resumed = Preferences(defaults) { _ in ["en-US"] }
        XCTAssertEqual(resumed.recognition.current?.fast, true)
        XCTAssertNil(resumed.recognitionStartupMessage)
        XCTAssertTrue(defaults.bool(forKey: "lastFastRecognition"))
    }

    @MainActor func testDisabledOCRStillAllowsLocalQRStorageAndSearchWithoutClearingPreviousText() async throws {
        let defaults = try isolated()
        let prefs = Preferences(defaults) { _ in throw MissingSupport() }
        let reader = prefs.recognitionReader
        let store = try LibraryStore(root: temporaryDirectory())
        let code = try QRArtwork(text: "海岸与松树", side: 512)
        let saved = try store.saveWithImages(LibraryItem(kind: .capture, ocr: "当天海岸步道"), image: code.png)
        let catalog = ImageCatalog(store: store, reader: reader)
        let qr = try await reader.detectQR(code.document)
        XCTAssertEqual(qr.map(\.payload), ["海岸与松树"])
        let result = await withCheckedContinuation { continuation in
            catalog.recognize(saved, force: true) { continuation.resume(returning: $0) }
        }
        guard case .failure(let error) = result else { return XCTFail("OCR 不可用不能被当作空结果") }
        XCTAssertTrue(error.localizedDescription.contains("OCR"))
        XCTAssertEqual(try store.item(id: saved.id)?.ocr, "当天海岸步道")
        XCTAssertEqual(try store.items(query: "海岸步道").map(\.id), [saved.id])

        let second = try QRArtwork(text: "新图片", side: 256)
        let added = try await catalog.save(second.document)
        for _ in 0..<200 where catalog.recognitionStatus(for: added) == .recognizing {
            try await Task.sleep(for: .milliseconds(5))
        }
        guard case .failed = catalog.recognitionStatus(for: added) else { return XCTFail("未保留失败状态") }
        XCTAssertNotNil(try store.item(id: added.id))
        XCTAssertNil(try store.item(id: added.id)?.ocr)
        let repaired = Preferences(defaults) { _ in ["zh-Hans"] }
        let newCatalog = ImageCatalog(store: store, reader: repaired.recognitionReader)
        XCTAssertEqual(newCatalog.recognitionStatus(for: saved), .recognized)
        XCTAssertEqual(newCatalog.recognitionStatus(for: added), .pending)
        XCTAssertEqual(try store.items(query: "海岸步道").map(\.id), [saved.id])
    }

    @MainActor func testTrialRelaunchKeepsOnlyItsOwnSuiteUntilFinalExit() throws {
        let daily = try isolated()
        daily.set(false, forKey: "fastRecognition")
        let directory = try temporaryDirectory()
        let root = directory.appendingPathComponent("AndThen-Trial-" + UUID().uuidString)
        let other = directory.appendingPathComponent("AndThen-Trial-" + UUID().uuidString)
        let first = try XCTUnwrap(TrialSettings.open(root: root))
        let another = try XCTUnwrap(TrialSettings.open(root: other))
        defer { TrialSettings.finish(root: root, resuming: nil); TrialSettings.finish(root: other, resuming: nil) }
        another.set("其他试用库", forKey: "marker")
        let prefs = Preferences(first) { _ in ["en-US"] }
        prefs.recognition.choose(true)
        TrialSettings.finish(root: root, resuming: root)
        let reloaded = Preferences(try XCTUnwrap(TrialSettings.open(root: root))) { _ in ["en-US"] }
        XCTAssertEqual(reloaded.recognition.current?.fast, true)
        TrialSettings.finish(root: root, resuming: nil)
        XCTAssertNil(TrialSettings.open(root: root)?.object(forKey: "fastRecognition"))
        XCTAssertEqual(another.string(forKey: "marker"), "其他试用库")
        XCTAssertEqual(daily.object(forKey: "fastRecognition") as? Bool, false)
        XCTAssertNil(TrialSettings.open(root: directory))
    }

    @MainActor func testVisionRejectsUnavailableConfiguredLanguageButAllowsPartialMatches() async throws {
        for fast in [true, false] {
            let defaults = try isolated()
            defaults.set(fast, forKey: "fastRecognition")
            let languages = try RecognitionSettings.supportedLanguages(fast: fast)
            let expected = VisionImageReader(fast: fast).availableLanguages(in: languages)
            let startup = RecognitionSettings(defaults: defaults).startup
            XCTAssertEqual(startup.fast, fast)
            XCTAssertEqual(startup.languages, expected)
            XCTAssertEqual(startup.available, !expected.isEmpty)
        }
        let reader = VisionImageReader(languages: ["zh-Hans", "en_US"])
        XCTAssertEqual(reader.availableLanguages(in: ["en-US", "fr-FR"]), ["en-US"])
        XCTAssertEqual(reader.availableLanguages(in: ["en-US", "zh-Hans"]), ["zh-Hans", "en-US"])
        let code = try QRArtwork(text: "海岸", side: 256)
        do {
            _ = try await VisionImageReader(languages: ["zz-INVALID"]).recognizeText(code.document)
            XCTFail("已指定的语言全部失效时，不应回退到默认语言")
        } catch {
            XCTAssertTrue(error.localizedDescription.contains("不再支持所选语言"))
        }
    }

    @MainActor func testAdvancedPaneDisplaysFailedAndPendingModesWithoutRestart() async throws {
        let defaults = try isolated()
        defaults.set(true, forKey: "fastRecognition")
        defaults.set(false, forKey: "lastFastRecognition")
        var available = false
        let preferences = Preferences(defaults) { fast in
            if fast && !available { throw MissingSupport() }
            return fast ? ["en-US"] : ["zh-Hans", "en-US"]
        }
        let view = AdapterSettings(recognition: preferences.recognition, busy: { true },
                                   later: { XCTFail("不应主动关闭") }, restart: { XCTFail("不应自动重启") })
        try await checkSettingsLayout(view, "ocr-failed", width: 630, height: 500)
        available = true
        preferences.recognition.recheck()
        try await checkSettingsLayout(view, "ocr-pending", width: 550, height: 430, dark: true)
        XCTAssertEqual(preferences.recognition.current?.fast, false)
        XCTAssertTrue(preferences.recognition.warnAboutChinese)
        XCTAssertTrue(preferences.recognition.canUndo)
        preferences.recognition.choose(false)
        XCTAssertFalse(preferences.recognition.needsRestart)
        XCTAssertFalse(preferences.recognition.warnAboutChinese)
        XCTAssertFalse(defaults.bool(forKey: "fastRecognition"))
        try await checkSettingsLayout(view, "ocr-restored", width: 630, height: 500)
    }
}
