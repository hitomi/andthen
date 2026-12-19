import Foundation

/// The trial library and its private preferences travel together only during
/// an explicit app restart. Never derive a preferences domain from an arbitrary path.
enum TrialSettings {
    private static func domain(_ root: URL) -> String? {
        let prefix = "AndThen-Trial-"
        let name = root.lastPathComponent
        guard root.isFileURL, name.hasPrefix(prefix),
              let id = UUID(uuidString: String(name.dropFirst(prefix.count))) else { return nil }
        return "AndThen.Trial." + id.uuidString
    }

    static func library(resuming resume: URL?) throws -> LibraryStore {
        let parent = FileManager.default.temporaryDirectory.resolvingSymlinksInPath()
        let root = resume ?? parent.appendingPathComponent("AndThen-Trial-" + UUID().uuidString)
        // Validate the relaunch hint before SQLite can touch the destination.
        guard domain(root) != nil,
              root.deletingLastPathComponent().resolvingSymlinksInPath().path == parent.path,
              root.resolvingSymlinksInPath().path == parent.appendingPathComponent(root.lastPathComponent).path
        else { throw LibraryError.invalid(String(localized: "临时资料库位置无效。请重新打开 AndThen。")) }
        return try LibraryStore(
            root: root, mergeMasks: { try ImageProtection.merge($0, $1) }, requireExisting: resume != nil)
    }

    static func open(root: URL) -> UserDefaults? {
        guard let name = domain(root) else { return nil }
        return UserDefaults(suiteName: name)
    }

    static func finish(root: URL, resuming: URL?) {
        guard let name = domain(root), resuming?.standardizedFileURL.path != root.standardizedFileURL.path else { return }
        UserDefaults(suiteName: name)?.removePersistentDomain(forName: name)
    }
}
