import Foundation
import XCTest
@testable import AndThen

final class LocalizationTests: XCTestCase {
    private var resources: URL {
        URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent("Resources")
    }

    private func table(_ name: String, _ language: String) throws -> [String: String] {
        let file = resources.appendingPathComponent(language + ".lproj/" + name + ".strings")
        let data = try Data(contentsOf: file)
        return try XCTUnwrap(PropertyListSerialization.propertyList(from: data, format: nil) as? [String: String])
    }

    func testResourceKeysAndFormattingArgumentsMatch() throws {
        for name in ["InfoPlist", "Localizable", "Library"] {
            let english = try table(name, "en"), chinese = try table(name, "zh-Hans")
            XCTAssertEqual(Set(english.keys), Set(chinese.keys))
            for (key, source) in chinese {
                let target = try XCTUnwrap(english[key])
                XCTAssertFalse(target.isEmpty, key)
                if name == "InfoPlist" { continue }
                XCTAssertEqual(key, source)
                let tokens = #/%(?:lld|@|d)|\{\{[a-z]+\}\}/#
                XCTAssertEqual(source.matches(of: tokens).map(\.output), target.matches(of: tokens).map(\.output), key)
            }
        }
    }

    func testOldIdentifiersResolveInEnglishWithoutRewritingStoredValues() throws {
        let bundle = try XCTUnwrap(Bundle(url: resources.appendingPathComponent("en.lproj")))
        let keys = GlobalAction.allCases.map(\.rawValue) + CaptureTool.allCases.map(\.rawValue)
            + SettingsTab.allCases.map(\.rawValue) + PinMotionMode.allCases.map(\.rawValue)
            + AITurn.Status.allCases.map(\.rawValue) + LibrarySection.allCases.map(\.rawValue)
        for key in keys { XCTAssertNotEqual(L10n.text(key, in: bundle), key) }
        let legacy = try JSONDecoder().decode(CaptureTool.self, from: Data("\"序号\"".utf8))
        XCTAssertEqual(legacy, .number)
        XCTAssertEqual(L10n.text(legacy.rawValue, in: bundle), "Number")
        XCTAssertEqual(String(decoding: try JSONEncoder().encode(legacy), as: UTF8.self), "\"序号\"")
        XCTAssertEqual(L10n.text("missing-key", in: bundle), "missing-key")
        XCTAssertEqual(String(localized: "删除「\("{{text}} %d")」？", bundle: bundle), "Delete “{{text}} %d”?")
    }

    func testLanguagePreferenceOnlyChangesTheAppDomain() throws {
        let suite = "andthen.language.tests." + UUID().uuidString
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        defaults.set(["序号", "未来工具"], forKey: "capture.tools")
        for language in [InterfaceLanguage.english, .simplifiedChinese, .system] {
            language.save(in: defaults)
            XCTAssertEqual(InterfaceLanguage.current(in: defaults), language)
            let preferred = defaults.persistentDomain(forName: suite)?["AppleLanguages"] as? [String]
            XCTAssertEqual(preferred, language == .system ? nil : [language.rawValue])
            XCTAssertEqual(defaults.stringArray(forKey: "capture.tools"), ["序号", "未来工具"])
        }
    }
}
