import Foundation
import OpenFeature
import XCTest

@testable import BiatecFeatureProvider

let clientKey = "client-key"

struct EdgeFlag {
    var variants: [String: JSONValue]
    var defaultVariant: String?
    var disabled = false
    var metadata: [String: JSONValue] = [:]
    /// Names a variant for a context, or nothing.
    var targeting: (([String: JSONValue]) -> String?)?
}

/// A server that answers the provider as the edge of Biatec Feature does (OFREP bulk evaluation
/// with a client key, ETag, the change stream and /v1/events), and that can refuse, disappear and
/// change. It is not the edge of the product; `RealEdgeTests` runs against that one.
final class FakeEdge: @unchecked Sendable {
    struct Failing {
        var status: Int
        var retryAfter: String?
        var body = "{}"
    }

    struct Received {
        var at: Date
        var context: [String: JSONValue]
        var headers: [String: String]
        var query: [String: String]
    }

    let server = Server()
    private let lock = NSRecursiveLock()
    private var streams: [Connection] = []
    private var _flags: [String: EdgeFlag]
    private var _requests: [Received] = []
    private var _connections: [[String: String]] = []
    private var _events: [JSONValue] = []
    private var _revision: Int64 = 1
    var fail: Failing?
    var streamFail: Failing?
    var streamPage = false
    var eventsStatus = 202
    var advertise = true
    var streamDescription: JSONValue?
    /// Holds bulk requests while it is set.
    var gate: DispatchSemaphore?

    init(_ flags: [String: EdgeFlag] = FakeEdge.sample()) {
        _flags = flags
        server.handler = { [weak self] in self?.handle($0) ?? ServerResponse(status: 500) }
        server.start()
    }

    private func locked<T>(_ run: () -> T) -> T {
        lock.lock()
        defer { lock.unlock() }
        return run()
    }

    var flags: [String: EdgeFlag] {
        get { locked { _flags } }
        set { locked { _flags = newValue } }
    }
    var requests: [Received] { locked { _requests } }
    var connections: [[String: String]] { locked { _connections } }
    var events: [JSONValue] { locked { _events } }
    var openStreams: Int { locked { streams.count } }
    var url: URL { server.url }

    func start() { server.start() }

    func stop() {
        locked { streams = [] }
        server.stop()
    }

    /// Replaces flags and tells the streams.
    func change(_ flags: [String: EdgeFlag]) {
        let (open, text) = locked { () -> ([Connection], String) in
            _flags = flags
            _revision += 1
            return (streams, announcement())
        }
        open.forEach { $0.write(text) }
    }

    func write(_ text: String) {
        locked { streams }.forEach { $0.write(text) }
    }

    func dropStreams() {
        let open = locked { () -> [Connection] in
            defer { streams = [] }
            return streams
        }
        open.forEach { $0.close() }
    }

    private func announcement() -> String {
        "id: \(_revision)\ndata: {\"type\":\"refetchEvaluation\",\"etag\":\"\(_revision)\"}\n\n"
    }

    private func evaluate(_ context: [String: JSONValue]) -> [JSONValue] {
        _flags.keys.sorted().map { key in
            let flag = _flags[key]!
            var metadata = flag.metadata
            metadata["revision"] = .int(_revision)
            var answer: [String: JSONValue] = ["key": .string(key)]
            var reason = "STATIC"
            var variant = flag.defaultVariant
            if flag.disabled {
                answer["reason"] = .string("DISABLED")
                answer["metadata"] = .object(metadata)
                return .object(answer)
            }
            if let targeting = flag.targeting {
                if let matched = targeting(context) {
                    variant = matched
                    reason = "TARGETING_MATCH"
                } else {
                    reason = "UNKNOWN"
                    metadata["reason"] = .string("DEFAULT")
                }
            }
            if let variant {
                answer["value"] = flag.variants[variant]
                answer["variant"] = .string(variant)
            } else {
                // A flag without a default variant has no value.
                reason = "UNKNOWN"
                metadata["reason"] = .string("DEFAULT")
            }
            answer["reason"] = .string(reason)
            answer["metadata"] = .object(metadata)
            return .object(answer)
        }
    }

    private func refuse(_ failing: Failing) -> ServerResponse {
        var headers = ["Content-Type": "application/json"]
        headers["Retry-After"] = failing.retryAfter
        return ServerResponse(status: failing.status, headers: headers, body: Data(failing.body.utf8))
    }

    private func handle(_ request: ServerRequest) -> ServerResponse {
        // As behind a proxy that serves the edge under a path.
        let path = request.path.hasPrefix("/flags/") ? String(request.path.dropFirst(6)) : request.path
        if path == "/ofrep/v1/stream" {
            return locked {
                _connections.append(request.headers)
                if let streamFail { return refuse(streamFail) }
                if streamPage {
                    return ServerResponse(status: 200, headers: ["Content-Type": "text/html"], body: Data("<html>".utf8))
                }
                if request.query["key"] != clientKey { return refuse(Failing(status: 401)) }
                let known = request.headers["last-event-id"].flatMap { Int64($0) }
                let first = known.map { $0 < _revision } == true
                    ? announcement() : "id: \(_revision)\ndata: {\"type\":\"connected\"}\n\n"
                return ServerResponse(
                    status: 200, headers: ["Content-Type": "text/event-stream"],
                    stream: { connection in
                        self.locked { self.streams.append(connection) }
                        connection.write(first)
                    })
            }
        }
        let body = (try? JSONDecoder().decode(JSONValue.self, from: request.body)) ?? .null
        if path == "/v1/events" {
            return locked {
                _events.append(body)
                return ServerResponse(status: eventsStatus)
            }
        }
        let context = body.object?["context"]?.object ?? [:]
        locked { _requests.append(Received(at: Date(), context: context, headers: request.headers, query: request.query)) }
        if let gate = locked({ self.gate }) {
            gate.wait()
            gate.signal()
        }
        return locked {
            if let fail { return refuse(fail) }
            if request.headers["authorization"] != "Bearer \(clientKey)" { return refuse(Failing(status: 401)) }
            var answer: [String: JSONValue] = [
                "flags": .array(evaluate(context)),
                "metadata": .object(["flagSetId": .string("test"), "revision": .int(_revision)]),
            ]
            if advertise {
                answer["eventStreams"] = .array([
                    streamDescription
                        ?? .object([
                            "type": .string("sse"),
                            "endpoint": .object(["requestUri": .string("/ofrep/v1/stream?key=\(clientKey)")]),
                        ])
                ])
            }
            let text = JSONValue.object(answer).compact()!
            let etag = "\"\(SHA256.hex(text).prefix(32))\""
            if request.headers["if-none-match"] == etag {
                return ServerResponse(status: 304, headers: ["ETag": etag])
            }
            return ServerResponse(
                status: 200, headers: ["Content-Type": "application/json", "ETag": etag], body: Data(text.utf8))
        }
    }

    static func sample() -> [String: EdgeFlag] {
        [
            "bool": EdgeFlag(variants: ["on": .bool(true)], defaultVariant: "on"),
            "text": EdgeFlag(
                variants: ["a": .string("A"), "b": .string("B")], defaultVariant: "a",
                targeting: { $0["plan"] == .string("pro") ? "b" : "a" }),
            "num": EdgeFlag(variants: ["n": .int(42)], defaultVariant: "n"),
            "frac": EdgeFlag(variants: ["n": .double(0.5)], defaultVariant: "n"),
            "obj": EdgeFlag(variants: ["o": .object(["deep": .array([.int(1)])])], defaultVariant: "o"),
            "off": EdgeFlag(variants: ["on": .bool(true)], defaultVariant: "on", disabled: true),
            "test": EdgeFlag(
                variants: ["on": .bool(true)], defaultVariant: "on", metadata: ["experiment": .string("exp-1")]),
        ]
    }
}

/// A store in memory.
final class MemoryStore: CacheStore, @unchecked Sendable {
    private let lock = NSLock()
    var items: [String: String] = [:]
    var broken = false

    struct Broken: Error {}

    private func locked<T>(_ run: () throws -> T) throws -> T {
        lock.lock()
        defer { lock.unlock() }
        if broken { throw Broken() }
        return try run()
    }

    func string(forKey key: String) throws -> String? { try locked { items[key] } }
    func set(_ value: String, forKey key: String) throws { try locked { items[key] = value } }
    func removeValue(forKey key: String) throws { try locked { items[key] = nil } }
}

final class RecordingCollector: EventCollector, @unchecked Sendable {
    private let lock = NSLock()
    private(set) var exposures: [Exposure] = []
    private(set) var events: [TrackedEvent] = []
    private(set) var closed = 0
    var hang = false

    func record(_ exposure: Exposure) {
        lock.lock()
        exposures.append(exposure)
        lock.unlock()
    }
    func record(_ event: TrackedEvent) {
        lock.lock()
        events.append(event)
        lock.unlock()
    }
    func flush() async {}
    func close() async {
        if hang { try? await Task.sleep(nanoseconds: 60_000_000_000) }
        closed += 1
    }
}

func until(
    _ what: String = "the condition", _ seconds: Double = 10, file: StaticString = #filePath, line: UInt = #line,
    _ condition: () -> Bool
) async throws {
    let end = Date().addingTimeInterval(seconds)
    while !condition() {
        if Date() > end {
            XCTFail("\(what) not within \(seconds) s", file: file, line: line)
            throw CancellationError()
        }
        try await Task.sleep(nanoseconds: 5_000_000)
    }
}

func pause(_ milliseconds: UInt64) async throws {
    try await Task.sleep(nanoseconds: milliseconds * 1_000_000)
}

func context(_ targetingKey: String = "", _ attributes: [String: Value] = [:]) -> ImmutableContext {
    ImmutableContext(targetingKey: targetingKey, structure: ImmutableStructure(attributes: attributes))
}

/// Options for the fake edge: nothing is kept, and the pauses are short.
func testOptions(_ edge: FakeEdge) -> BiatecFeatureOptions {
    var options = BiatecFeatureOptions(baseURL: edge.url, clientKey: clientKey)
    options.cache = nil
    options.staleAfter = 20
    options.flushInterval = 20
    options.firstRetry = 20
    options.maxRetry = 200
    options.adoptAfter = 10
    return options
}

func eventName(_ event: ProviderEvent) -> String {
    switch event {
    case .ready: return "ready"
    case .error: return "error"
    case .configurationChanged: return "changed"
    case .stale: return "stale"
    case .reconciling: return "reconciling"
    case .contextChanged: return "contextChanged"
    }
}

/// The repository, where the downloaded suites are.
func repositoryRoot() -> URL {
    if let root = ProcessInfo.processInfo.environment["BIATEC_ROOT"] { return URL(fileURLWithPath: root) }
    var url = URL(fileURLWithPath: #filePath)
    for _ in 0..<5 { url.deleteLastPathComponent() }
    return url
}
