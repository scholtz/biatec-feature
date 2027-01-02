import Foundation
import OpenFeature
import XCTest

#if canImport(FoundationNetworking)
    import FoundationNetworking
#endif
@testable import BiatecFeatureProvider

/// A transport that a test decides about.
private final class FakeTransport: HTTPTransport, @unchecked Sendable {
    private let lock = NSLock()
    private var _statuses: [Int] = []
    private var _bodies: [JSONValue] = []

    var bodies: [JSONValue] {
        lock.lock()
        defer { lock.unlock() }
        return _bodies
    }

    func answer(_ statuses: Int...) {
        lock.lock()
        _statuses += statuses
        lock.unlock()
    }

    private func next(_ body: Data?) -> Int {
        lock.lock()
        defer { lock.unlock() }
        _bodies.append((try? JSONDecoder().decode(JSONValue.self, from: body ?? Data())) ?? .null)
        return _statuses.isEmpty ? 202 : _statuses.removeFirst()
    }

    func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        let status = next(request.httpBody)
        if status == 0 { throw URLError(.cannotConnectToHost) }
        return (Data(), HTTPURLResponse(url: request.url!, statusCode: status, httpVersion: nil, headerFields: nil)!)
    }

    func stream(_ request: URLRequest) -> AsyncThrowingStream<StreamPart, Error> {
        AsyncThrowingStream { $0.finish() }
    }
}

private func list(_ body: JSONValue, _ name: String) -> [[String: JSONValue]] {
    guard case .array(let items) = body.object?[name] else { return [] }
    return items.compactMap(\.object)
}

final class UnitTests: XCTestCase {
    private func collector(_ transport: FakeTransport, flushInterval: Int = 600_000) -> EdgeEventCollector {
        EdgeEventCollector(
            baseURL: URL(string: "http://edge.example.com/flags")!, key: " key\n", flushInterval: flushInterval,
            transport: transport)
    }

    private func exposure(
        _ flag: String, _ user: String = "u", _ metadata: [String: JSONValue] = ["experiment": .string("e")],
        _ context: JSONValue = .object(["targetingKey": .string("u")])
    ) -> Exposure {
        Exposure(flag: flag, variant: "on", targetingKey: user, metadata: metadata, context: context)
    }

    func testExposuresAreReportedOnce() async {
        let transport = FakeTransport()
        let events = collector(transport)
        events.record(exposure("a"))
        events.record(exposure("a"))
        events.record(exposure("a", "v"))
        events.record(exposure("a", "u", ["experiment": .string("next")]))
        events.record(exposure("none", "u", [:]))
        events.record(exposure("off", "u", ["experiment": .bool(false)]))
        events.record(exposure("nobody", ""))
        await events.close()
        XCTAssertEqual(list(transport.bodies[0], "exposures").count, 3)
        XCTAssertNil(list(transport.bodies[0], "exposures")[0]["context"])
    }

    func testTheContextIsSentWhereTheEdgeDecidesAtMostThreeTimes() async {
        let transport = FakeTransport()
        let events = collector(transport)
        let metadata: [String: JSONValue] = ["biatecExposure": .bool(true), "biatecMeasurement": .string("m")]
        for plan in 0..<5 {
            events.record(exposure("a", "u", metadata, .object(["plan": .int(Int64(plan))])))
            events.record(exposure("a", "u", metadata, .object(["plan": .int(Int64(plan))])))
        }
        events.record(exposure("big", "u", metadata, .object(["text": .string(String(repeating: "x", count: 9000))])))
        await events.flush()
        XCTAssertEqual(list(transport.bodies[0], "exposures").count, 3)
        XCTAssertEqual(list(transport.bodies[0], "exposures")[0]["context"], .object(["plan": .int(0)]))
        XCTAssertEqual(events.droppedExposures, 1)
        await events.close()
    }

    func testLimitsOfTrackedEvents() async {
        let transport = FakeTransport()
        let events = collector(transport)
        let event = { (name: String, value: Double, fields: [String: JSONValue]) in
            TrackedEvent(name: name, targetingKey: "u", value: value, fields: fields)
        }
        events.record(event("", 1, [:]))
        events.record(event("a\0", 1, [:]))
        events.record(event(String(repeating: "n", count: 101), 1, [:]))
        events.record(event("infinite", .infinity, [:]))
        events.record(event("huge", 2e15, [:]))
        events.record(TrackedEvent(name: "nobody", targetingKey: "", value: 1, fields: [:]))

        var many: [String: JSONValue] = [:]
        for index in 0..<21 { many["f\(index)"] = .int(1) }
        let deep: JSONValue = .object(["a": .object(["b": .array([.object(["c": .object(["d": .null])])])])])
        events.record(event("many", 1, many))
        events.record(event("deep", 1, ["deep": deep]))
        events.record(event("long", 1, ["text": .string(String(repeating: "x", count: 2100))]))
        events.record(event("nul", 1, ["text": .string("a\0")]))
        events.record(event("name", 1, [String(repeating: "n", count: 101): .null]))
        events.record(event("number", 1, ["x": .double(.nan)]))
        events.record(event("fine", 1, ["a": .array([.object(["b": .bool(true)])]), "c": .null]))
        await events.close()
        let sent = list(transport.bodies[0], "metrics")
        XCTAssertEqual(sent.map { $0["name"]?.string }, ["many", "deep", "long", "nul", "name", "number", "fine"])
        XCTAssertEqual(sent.filter { $0["fields"] != nil }.count, 1)
        XCTAssertEqual(events.droppedFieldSets, 6)
    }

    func testDeliveryKeepsTheOrderAndTriesAgain() async {
        let transport = FakeTransport()
        let events = collector(transport)
        events.record(TrackedEvent(name: "first", targetingKey: "u", value: 1, fields: [:]))
        let metadata: [String: JSONValue] = ["biatecExposure": .bool(true)]
        for index in 0..<60 { events.record(exposure("f\(index)", "u", metadata)) }
        events.record(TrackedEvent(name: "after", targetingKey: "u", value: 1, fields: [:]))
        transport.answer(503, 429, 0)
        await events.flush()
        await events.flush()
        await events.flush()
        XCTAssertEqual(transport.bodies.count, 3)
        await events.flush()
        let delivered = transport.bodies.dropFirst(3)
        XCTAssertEqual(delivered.map { list($0, "exposures").count }, [50, 10])
        // The one after the exposures does not go before the last of them.
        XCTAssertEqual(delivered.map { list($0, "metrics").map { $0["name"]?.string } }, [["first"], ["after"]])
        // Any other status drops them.
        events.record(TrackedEvent(name: "refused", targetingKey: "u", value: 1, fields: [:]))
        transport.answer(400)
        await events.flush()
        await events.close()
        XCTAssertEqual(transport.bodies.count, 6)
    }

    func testBatchesAreBounded() async {
        let transport = FakeTransport()
        let events = collector(transport)
        for index in 0..<10_001 {
            events.record(TrackedEvent(name: "m\(index)", targetingKey: "u", value: 1, fields: [:]))
        }
        await events.close()
        let sizes = transport.bodies.map { list($0, "metrics").count }
        XCTAssertEqual(sizes.reduce(0, +), 10_000)
        XCTAssertLessThanOrEqual(sizes.max()!, 1000)
    }

    func testEventsAreDeliveredByTheClock() async throws {
        let transport = FakeTransport()
        let events = collector(transport, flushInterval: 10)
        events.record(exposure("a"))
        try await until { transport.bodies.count == 1 }
        await events.close()
    }

    func testTheTransport() async throws {
        let server = Server()
        server.start()
        defer { server.stop() }
        server.handler = { _ in ServerResponse(status: 200, body: Data("hello".utf8)) }
        let transport = URLSessionTransport()
        let (data, response) = try await transport.send(URLRequest(url: server.url))
        XCTAssertEqual(response.statusCode, 200)
        XCTAssertEqual(String(decoding: data, as: UTF8.self), "hello")

        // A request that is given up ends.
        let held = DispatchSemaphore(value: 0)
        server.handler = { _ in
            held.wait()
            return ServerResponse(status: 200)
        }
        let request = URLRequest(url: server.url)
        let task = Task { try await transport.send(request) }
        try await pause(100)
        task.cancel()
        let outcome = await task.result
        XCTAssertThrowsError(try outcome.get())
        held.signal()
        server.stop()
        do {
            _ = try await transport.send(request)
            XCTFail("nothing listens")
        } catch {}
        do {
            for try await _ in transport.stream(request) {}
            XCTFail("nothing listens")
        } catch {}
    }

    func testTheStreamAddress() async throws {
        let edge = FakeEdge()
        defer { edge.stop() }
        let address = { (description: JSONValue, base: String) async throws -> String? in
            edge.streamDescription = description
            let source = OFREPSource(
                baseURL: URL(string: base)!, key: clientKey, timeout: 5000, transport: URLSessionTransport(),
                clock: SystemClock())
            guard case .changed(let set) = try await source.fetch(context: .object([:]), etag: nil, query: [:]) else {
                return nil
            }
            return set.stream?.absoluteString
        }
        let base = edge.url.absoluteString
        let sse = { (members: [String: JSONValue]) -> JSONValue in
            .object(members.merging(["type": .string("sse")]) { old, _ in old })
        }
        let full = try await address(sse(["url": .string("https://other.example.com/s")]), base)
        XCTAssertEqual(full, "https://other.example.com/s")
        let origin = try await address(
            sse(["endpoint": .object(["origin": .string("https://o.example.com"), "requestUri": .string("/s?key=k")])]), base)
        XCTAssertEqual(origin, "https://o.example.com/s?key=k")
        let proxied = try await address(sse(["endpoint": .object(["requestUri": .string("/s")])]), base + "/flags/")
        XCTAssertEqual(proxied, base + "/flags/s")
        let none = try await address(sse([:]), base)
        XCTAssertNil(none)
        let other = try await address(.object(["type": .string("websocket")]), base)
        XCTAssertNil(other)
    }

    func testRetryAfterInSecondsAndAsADate() {
        let response = { (value: String?) in
            HTTPURLResponse(
                url: URL(string: "http://x")!, statusCode: 429, httpVersion: nil,
                headerFields: value.map { ["Retry-After": $0] } ?? [:])!
        }
        let now = Date(timeIntervalSince1970: 1_798_900_000)
        XCTAssertEqual(retryAfter(response("2"), now: now), 2000)
        XCTAssertEqual(retryAfter(response("999999"), now: now), 3_600_000)
        XCTAssertEqual(retryAfter(response("Sat, 02 Jan 2027 14:26:45 GMT"), now: now), 5000)
        XCTAssertEqual(retryAfter(response("Sat, 02 Jan 2026 14:26:45 GMT"), now: now), 0)
        XCTAssertNil(retryAfter(response("soon"), now: now))
        XCTAssertNil(retryAfter(response(nil), now: now))
    }

    func testTheStreamReader() {
        var reader = ChangeStream.Reader()
        XCTAssertEqual(reader.read(Data("id: 7\r\ndata: {\"type\":".utf8)), [])
        XCTAssertEqual(reader.read(Data("\r\ndata:\"a\"}\r\r".utf8)), [["type": .string("a")]])
        XCTAssertEqual(reader.lastEventId, "7")
        XCTAssertEqual(reader.read(Data("\n\nretry\n\n".utf8)), [])
    }

    func testTheCacheKeepsFiveUsersAndOnePlaceWithoutKeys() {
        let store = MemoryStore()
        let clock = SystemClock()
        var cache = Cache(store: store, edge: "e", key: "k", maxAge: 60_000, clock: clock) { _ in }
        let entry = CacheEntry(savedAt: 0, metadata: [:], flags: [Flag(key: "a")])
        for user in 0..<6 { cache.write("key:\(user)", entry) }
        XCTAssertNil(cache.read("key:0"))
        XCTAssertNotNil(cache.read("key:1"))
        cache.write("context:{}", entry)
        cache.write("context:{\"a\":1}", entry)
        XCTAssertNil(cache.read("context:{}"))
        XCTAssertNotNil(cache.read("context:{\"a\":1}"))
        XCTAssertNotNil(cache.read("key:3"))
        cache = Cache(store: store, edge: "e", key: "other", maxAge: 60_000, clock: clock) { _ in }
        XCTAssertNil(cache.read("key:3"), "another key has its own entries")
        // Too old, from the future, absurd or not readable counts as nothing.
        for savedAt in ["0", "99999999999999", "-1"] {
            store.items[cache.name] = "[{\"who\":\"\(SHA256.hex("key:1"))\",\"keyless\":false,\"savedAt\":\(savedAt),\"metadata\":{},\"flags\":[]}]"
            XCTAssertNil(cache.read("key:1"), savedAt)
        }
        store.items[cache.name] = "nonsense"
        XCTAssertNil(cache.read("key:1"))
        cache.clear()
        XCTAssertNil(store.items[cache.name])
    }

    func testUserDefaultsKeepTheValues() {
        let name = "biatec-test-\(UUID().uuidString)"
        let store = UserDefaultsStore(UserDefaults(suiteName: name)!)
        store.set("v", forKey: "k")
        XCTAssertEqual(store.string(forKey: "k"), "v")
        store.removeValue(forKey: "k")
        XCTAssertNil(store.string(forKey: "k"))
        UserDefaults.standard.removePersistentDomain(forName: name)
    }

    func testSHA256() {
        XCTAssertEqual(SHA256.hex(""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        XCTAssertEqual(SHA256.hex("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        XCTAssertEqual(
            SHA256.hex(String(repeating: "a", count: 1000)),
            "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3")
    }

    func testCompactJSONAndTheKey() {
        let value = JSONValue.object(["b": .array([.bool(false), .null, .double(2), .double(0.5)]), "a": .string("\u{8}\t\n\u{c}\r\u{1}\"\\/<ž>")])
        XCTAssertEqual(value.compact(), "{\"a\":\"\\b\\t\\n\\f\\r\\u0001\\\"\\\\/<ž>\",\"b\":[false,null,2,0.5]}")
        XCTAssertNil(JSONValue.array([.object(["x": .double(.nan)])]).compact())
        XCTAssertEqual(trimmedKey("\u{FEFF}\t key\u{A0}\r\n"), "key")
        XCTAssertEqual(trimmedKey("\u{85}key"), "\u{85}key")
        XCTAssertEqual(trimmedKey("  "), "")
        XCTAssertEqual(JSONValue(Value.double(1.5)).sdkValue, .double(1.5))
        XCTAssertEqual(ContextSnapshot(nil).identity, "context:{}")
    }

    func testTheVersionIsTheOneOfTheRelease() {
        XCTAssertNotNil(biatecFeatureProviderVersion.range(of: "^\\d+\\.\\d+\\.\\d+$", options: .regularExpression))
    }
}
