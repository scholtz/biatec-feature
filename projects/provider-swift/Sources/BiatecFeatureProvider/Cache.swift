import Foundation

/// Where the values are kept, so that an application starts without the edge.
public protocol CacheStore: Sendable {
    func string(forKey key: String) throws -> String?
    func set(_ value: String, forKey key: String) throws
    func removeValue(forKey key: String) throws
}

/// `UserDefaults`.
public final class UserDefaultsStore: CacheStore, @unchecked Sendable {
    private let defaults: UserDefaults

    public init(_ defaults: UserDefaults = .standard) { self.defaults = defaults }

    public func string(forKey key: String) -> String? { defaults.string(forKey: key) }
    public func set(_ value: String, forKey key: String) { defaults.set(value, forKey: key) }
    public func removeValue(forKey key: String) { defaults.removeObject(forKey: key) }
}

/// The values of one user.
struct CacheEntry: Codable {
    /// SHA-256 of whose values these are.
    var who = ""
    /// There is no targeting key. All such contexts share one place.
    var keyless = false
    var savedAt: Int64
    var etag: String?
    var metadata: [String: JSONValue]
    var stream: URL?
    var flags: [Flag]
}

/// The entries of one edge and key, as one item of the store. Errors of the store never reach the application.
struct Cache {
    /// A device that several people use keeps the values of a few of them.
    private static let maxEntries = 5
    private static let futureTolerance: Int64 = 60_000

    let store: CacheStore
    let name: String
    let maxAge: Int64
    let clock: ProviderClock
    let warn: (String) -> Void

    init(store: CacheStore, edge: String, key: String, maxAge: Int64, clock: ProviderClock, warn: @escaping (String) -> Void) {
        self.store = store
        self.maxAge = maxAge
        self.clock = clock
        self.warn = warn
        name = "biatec-feature:v1:" + SHA256.hex(JSONValue.array([.string(edge), .string(key)]).compact() ?? "").prefix(32)
    }

    private var now: Int64 { Int64(clock.now.timeIntervalSince1970 * 1000) }

    func read(_ identity: String) -> CacheEntry? {
        let who = SHA256.hex(identity)
        guard let entry = entries().first(where: { $0.who == who }) else { return nil }
        // A time in the future is a clock that went wrong.
        guard entry.savedAt >= 0, entry.savedAt <= now + Self.futureTolerance, now - entry.savedAt <= maxAge else { return nil }
        return entry
    }

    func write(_ identity: String, _ values: CacheEntry) {
        var entry = values
        entry.who = SHA256.hex(identity)
        entry.keyless = !identity.hasPrefix("key:")
        entry.savedAt = now
        // A context without a key may be another at each start, and must not push the users out.
        let others = entries().filter { $0.who != entry.who && !(entry.keyless && $0.keyless) }
        do {
            let text = try JSONEncoder().encode(Array(([entry] + others).prefix(Self.maxEntries)))
            try store.set(String(decoding: text, as: UTF8.self), forKey: name)
        } catch {
            warn("the values were not saved: \(error.localizedDescription)")
        }
    }

    /// Forgets all users: the key is not valid.
    func clear() {
        do { try store.removeValue(forKey: name) } catch { warn("the saved values were not deleted: \(error.localizedDescription)") }
    }

    private func entries() -> [CacheEntry] {
        guard let text = try? store.string(forKey: name) else { return [] }
        return (try? JSONDecoder().decode([CacheEntry].self, from: Data(text.utf8))) ?? []
    }
}
