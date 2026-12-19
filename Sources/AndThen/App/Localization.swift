import Foundation

/// Legacy Chinese strings are the fallback and the lookup keys for static
/// labels. Never feed user content, command identifiers or stored titles back
/// through this function.
enum L10n {
    static func text(_ key: String, in bundle: Bundle = .main) -> String {
        bundle.localizedString(forKey: key, value: key, table: nil)
    }
}

/// Set only the app's preference. Bundle chooses its localization on launch.
/// A separate key distinguishes our choice from the inherited system array.
enum InterfaceLanguage: String, CaseIterable {
    case system, simplifiedChinese = "zh-Hans", english = "en"
    private static let key = "interfaceLanguage"

    static func current(in defaults: UserDefaults) -> Self {
        defaults.string(forKey: key).flatMap(Self.init(rawValue:)) ?? .system
    }

    func save(in defaults: UserDefaults) {
        if self == .system {
            defaults.removeObject(forKey: "AppleLanguages")
            defaults.removeObject(forKey: Self.key)
        } else {
            defaults.set([rawValue], forKey: "AppleLanguages")
            defaults.set(rawValue, forKey: Self.key)
        }
    }
}
