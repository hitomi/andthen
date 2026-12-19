import Foundation
import XCTest

// Some tests detach the directory or replace it with a symlink. Remove the
// original URL itself, including a dangling link, and report other failures.
private func removeTestDirectory(_ url: URL) throws {
    do { try FileManager.default.removeItem(at: url) }
    catch {
        let failure = error as NSError
        guard failure.domain == NSCocoaErrorDomain, failure.code == NSFileNoSuchFileError else { throw error }
    }
}

/// A fresh path per test, created on demand by LibraryStore or the test itself.
class TemporaryRootTestCase: XCTestCase {
    let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)

    override func tearDownWithError() throws {
        try super.tearDownWithError()
        try removeTestDirectory(root)
    }
}

extension XCTestCase {
    func makeTestDirectory() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: false)
        addTeardownBlock { try removeTestDirectory(url) }
        return url
    }
}
