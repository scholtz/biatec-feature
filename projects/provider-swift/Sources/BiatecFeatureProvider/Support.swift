import Foundation

/// The time, so that a test can replace it.
public protocol ProviderClock: Sendable {
    var now: Date { get }
    func sleep(milliseconds: Int) async throws
}

public struct SystemClock: ProviderClock {
    public init() {}
    public var now: Date { Date() }
    public func sleep(milliseconds: Int) async throws {
        try await Task.sleep(nanoseconds: UInt64(max(0, milliseconds)) * 1_000_000)
    }
}

/// Runs something once, later, unless it is cancelled first.
func later(_ milliseconds: Int, _ clock: ProviderClock, _ run: @escaping @Sendable () -> Void) -> Task<Void, Never> {
    Task {
        do { try await clock.sleep(milliseconds: milliseconds) } catch { return }
        if !Task.isCancelled { run() }
    }
}

/// Resumes once, whoever comes first.
final class Once: @unchecked Sendable {
    private let lock = NSLock()
    private var done = false
    private let run: () -> Void

    init(_ run: @escaping () -> Void) { self.run = run }

    func callAsFunction() {
        lock.lock()
        let first = !done
        done = true
        lock.unlock()
        if first { run() }
    }
}

/// Waits for the work, but not longer than the limit. The work goes on.
func bounded(_ milliseconds: Int, _ clock: ProviderClock, _ work: @escaping @Sendable () async -> Void) async {
    await withCheckedContinuation { (continuation: CheckedContinuation<Void, Never>) in
        let resume = Once { continuation.resume() }
        let limit = later(milliseconds, clock) { resume() }
        Task {
            await work()
            limit.cancel()
            resume()
        }
    }
}

/// The key with the characters removed that ECMAScript `trim` removes: other ports do the same.
func trimmedKey(_ key: String) -> String {
    let space: Set<UInt32> = Set([0x9, 0xA, 0xB, 0xC, 0xD, 0x20, 0xA0, 0x1680, 0x2028, 0x2029, 0x202F, 0x205F, 0x3000, 0xFEFF])
        .union(0x2000...0x200A)
    var scalars = Array(key.unicodeScalars)[...]
    while let first = scalars.first, space.contains(first.value) { scalars.removeFirst() }
    while let last = scalars.last, space.contains(last.value) { scalars.removeLast() }
    var text = ""
    text.unicodeScalars.append(contentsOf: scalars)
    return text
}
