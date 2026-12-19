import Foundation

enum RecordingDeadline {
    /// Race a read-only probe against one continuous deadline. A task group
    /// would wait for a stalled disk read even after cancellation. Keep UI
    /// actions and writes outside this closure so a late result is harmless.
    static func run<Value: Sendable>(
        until expires: ContinuousClock.Instant, _ operation: @escaping @Sendable () async -> Value
    ) async -> Value? {
        guard !Task.isCancelled, ContinuousClock.now < expires else { return nil }
        let (results, continuation) = AsyncStream<Value>.makeStream()
        let probe = Task {
            defer { continuation.finish() }
            guard !Task.isCancelled else { return }
            let result = await operation()
            if !Task.isCancelled { continuation.yield(result) }
        }
        let watchdog = Task {
            try? await Task.sleep(until: expires, clock: .continuous)
            continuation.finish()
        }
        defer {
            watchdog.cancel()
            probe.cancel()
        }
        var iterator = results.makeAsyncIterator()
        guard let value = await iterator.next(), !Task.isCancelled, ContinuousClock.now < expires
        else { return nil }
        return value
    }
}
