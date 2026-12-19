import Foundation

/// One browse operation can encounter hundreds of originals on the same disk.
/// Inspect each referenced volume once per operation. Never use this cache for
/// reading original pixels, which requires a fresh identity and integrity check.
struct BrowseAvailability {
    private var volumes: [UUID: LibraryVolume] = [:]

    mutating func missingVolumes(for images: Set<String>, in store: LibraryStore) throws -> [Int]? {
        guard !images.isEmpty else { return nil }
        var missing: Set<Int>?
        for digest in images {
            try Task.checkCancellation()
            let locations = try store.locked {
                try store.db.rows("SELECT volume FROM locations WHERE digest=?", [.text(digest)]) { try $0.uuid(0) }
            }
            var numbers = Set<Int>()
            var online = false
            for id in locations {
                if volumes[id] == nil {
                    volumes[id] = try store.locked { try store.catalogVolume(id) }
                }
                guard let volume = volumes[id] else { continue }
                if volume.online { online = true; break }
                numbers.insert(volume.number)
            }
            if !online { missing = (missing ?? []).union(numbers) }
        }
        return missing?.sorted()
    }
}
