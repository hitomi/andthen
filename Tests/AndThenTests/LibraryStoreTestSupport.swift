import Foundation

@testable import AndThen

extension LibraryStore {
    func delete(id: UUID) throws { try delete(ids: [id]) }

    @discardableResult
    func sealVolume() throws -> LibraryVolume? {
        guard let volume = try volumes().last(where: {
            $0.online && !$0.sealed && !$0.externalSource && $0.count > 0
        }) else { return nil }
        return try sealVolume(id: volume.id, confirmed: volume)
    }

    @discardableResult
    func copyVolume(id: UUID, to directory: URL, existingDirectory: Bool = false) throws -> URL {
        if !existingDirectory {
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        }
        let folder = try StorageSelection(directory, directory: true)
        let volume = try locked { try catalogVolume(id, checkFile: false) }
        return try prepareVolumeMove(volume, to: folder).destination.url
    }

    @discardableResult
    func attachVolume(at file: URL, copyToLibrary: Bool = false) throws -> LibraryVolume {
        try attachVolume(StorageSelection(file, directory: false), copyToLibrary: copyToLibrary, confirmed: nil)
    }

    static func restore(from snapshot: URL, to root: URL, existingParent: Bool = false,
                        report: ((LibraryVolume, String) -> Void)? = nil) throws -> LibraryStore {
        try restoreWithReport(from: snapshot, to: root, existingParent: existingParent, report: report).store
    }
}
