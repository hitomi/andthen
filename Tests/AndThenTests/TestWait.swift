import Foundation

/// Poll on the caller's actor and stop as soon as the observable state changes.
/// The deadline bounds retries, including time spent waiting for the main run loop.
func waitUntil(
    timeout: Duration = .seconds(5),
    isolation: isolated (any Actor)? = #isolation,
    file: StaticString = #fileID, line: UInt = #line,
    _ ready: () async throws -> Bool
) async throws {
    let deadline = ContinuousClock.now.advanced(by: timeout)
    while try await !ready() {
        try Task.checkCancellation()
        guard ContinuousClock.now < deadline else {
            throw WaitTimeout(file: file, line: line, timeout: timeout)
        }
        try await Task.sleep(for: .milliseconds(5))
    }
}

private struct WaitTimeout: Error, CustomStringConvertible {
    let file: StaticString
    let line: UInt
    let timeout: Duration
    var description: String { "\(file):\(line) 等待测试条件超时（\(timeout)）" }
}
