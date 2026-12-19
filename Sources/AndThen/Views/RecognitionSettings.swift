import Combine
import Foundation
import Vision

/// Startup is the only time an OCR adapter can become active. The advanced
/// pane may check a candidate again, but never replaces the running reader.
@MainActor final class RecognitionSettings: ObservableObject {
    typealias Probe = @MainActor (Bool) throws -> [String]

    struct Check: Equatable {
        let fast: Bool
        let languages: [String]
        let issue: String?
        var name: String { fast ? "Vision 快速" : "Vision 精确" }
        var available: Bool { issue == nil }
    }

    private static let desiredKey = "fastRecognition"
    private static let workingKey = "lastFastRecognition"
    private let defaults: UserDefaults
    private let probe: Probe
    let startup: Check
    let current: Check?
    let previous: Check?
    @Published private(set) var next: Check
    @Published private(set) var rejected: Check?

    init(defaults: UserDefaults, probe: Probe? = nil) {
        self.defaults = defaults
        let inspect = probe ?? { fast in try Self.supportedLanguages(fast: fast) }
        self.probe = inspect
        let desired = Self.inspect(defaults.bool(forKey: Self.desiredKey), with: inspect)
        startup = desired
        next = desired
        if desired.available {
            current = desired
            previous = nil
            defaults.set(desired.fast, forKey: Self.workingKey)
        } else if let last = defaults.object(forKey: Self.workingKey) as? Bool, last != desired.fast {
            let fallback = Self.inspect(last, with: inspect)
            previous = fallback
            current = fallback.available ? fallback : nil
        } else {
            current = nil
            previous = nil
        }
    }

    static func supportedLanguages(fast: Bool) throws -> [String] {
        let request = VNRecognizeTextRequest()
        request.recognitionLevel = fast ? .fast : .accurate
        request.usesLanguageCorrection = true
        return try request.supportedRecognitionLanguages()
    }

    private static func inspect(_ fast: Bool, with probe: Probe) -> Check {
        do {
            let languages = try probe(fast)
            let supported = VisionImageReader(fast: fast).availableLanguages(in: languages)
            return Check(fast: fast, languages: supported,
                         issue: supported.isEmpty ? "系统未提供此模式所需的中文或英文识别语言。" : nil)
        } catch {
            return Check(fast: fast, languages: [], issue: error.localizedDescription)
        }
    }

    var reader: any CaptureImageReading {
        guard let current else { return UnavailableTextReader() }
        return VisionImageReader(fast: current.fast, languages: current.languages)
    }

    var startupMessage: String? {
        guard !startup.available else { return nil }
        let outcome = current.map { "已沿用「" + $0.name + "」。" } ?? "本次 OCR 不可用。"
        return "「" + startup.name + "」启动失败。" + outcome + "请查看「设置 → 高级」。"
    }

    var warnAboutChinese: Bool {
        let chinese = VisionImageReader(languages: ["zh-Hans"])
        return [current, next].compactMap { $0 }.contains {
            $0.fast && $0.available && chinese.availableLanguages(in: $0.languages).isEmpty
        }
    }

    var needsRestart: Bool { next.fast != current?.fast }
    var canUndo: Bool { next.fast != (current ?? startup).fast }

    func canRestart(busy: Bool) -> Bool {
        needsRestart && next.available && !busy
    }

    func choose(_ fast: Bool) {
        if let current, fast == current.fast {
            save(current)
            return
        }
        let result = Self.inspect(fast, with: probe)
        guard result.available else {
            rejected = result
            return
        }
        save(result)
    }

    func undo() {
        save(current ?? startup)
    }

    func recheck() {
        rejected = nil
        next = Self.inspect(next.fast, with: probe)
    }

    func restartIfReady(busy: Bool, restart: () -> Void) {
        guard canRestart(busy: busy) else { return }
        recheck()
        guard canRestart(busy: busy) else { return }
        restart()
    }

    func savePreference(_ fast: Bool) {
        // Programmatic preference changes follow the same validation and
        // rollback rules as the advanced pane.
        choose(fast)
    }

    private func save(_ value: Check) {
        defaults.set(value.fast, forKey: Self.desiredKey)
        rejected = nil
        next = value
    }
}

/// QR uses a separate Vision request and must remain available when text
/// recognition cannot initialize. Never substitute an empty OCR result.
struct UnavailableTextReader: CaptureImageReading {
    let issue = Unavailable()

    func recognizeText(_ prepared: RecognitionInput) async throws -> String {
        try Task.checkCancellation()
        throw issue
    }

    func detectQR(_ prepared: RecognitionInput) async throws -> [CaptureQR] {
        try await VisionImageReader().detectQR(prepared)
    }

    struct Unavailable: LocalizedError {
        var errorDescription: String? { "本地 OCR 不可用，请在「设置」的「高级」面板检查识别模式。" }
    }
}
