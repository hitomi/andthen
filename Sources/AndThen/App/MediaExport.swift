import AppKit
import UniformTypeIdentifiers

enum MediaFilename {
    /// Generate a fresh suggestion for each save, including repeated exports
    /// of the same image. The user's final choice remains untouched.
    static func make(_ prefix: String, extension ext: String, at date: Date = .now) -> String {
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.dateFormat = "yyyy-MM-dd HH.mm.ss"
        let number = Int.random(in: 100_000...999_999)
        return "\(prefix) \(formatter.string(from: date)) \(number).\(ext)"
    }

    static func imagePrefix(for item: LibraryItem) -> String {
        guard item.kind == .capture else { return String(localized: "图片") }
        // Imported images retain the source basename. Generated capture titles
        // can already contain a localized date, time and path separators.
        let title = item.title as NSString
        if !title.pathExtension.isEmpty,
           let type = UTType(filenameExtension: title.pathExtension), type.conforms(to: .image) {
            let stem = (title.lastPathComponent as NSString).deletingPathExtension
                .replacingOccurrences(of: ":", with: "-")
            if !stem.isEmpty && stem.utf8.count <= 220 { return stem }
        }
        return String(localized: "截图")
    }
}

@MainActor enum ImageExport {
    static func destination(name: String) throws -> URL {
        let dialog = NSSavePanel()
        dialog.allowedContentTypes = [.png]
        dialog.nameFieldStringValue = MediaFilename.make(name, extension: "png")
        dialog.canCreateDirectories = true
        guard dialog.runModal() == .OK, let url = dialog.url else { throw CancellationError() }
        return url
    }

    static func png(_ bytes: Data, name: String) throws {
        try bytes.write(to: destination(name: name), options: .atomic)
    }

    @concurrent static func writePNG(_ bytes: Data, to url: URL) async throws {
        try bytes.write(to: url, options: .atomic)
    }
}
