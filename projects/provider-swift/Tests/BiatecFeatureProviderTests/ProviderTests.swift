import Foundation
import OpenFeature
import XCTest

#if canImport(Combine)
    import Combine
#endif
@testable import BiatecFeatureProvider

/// A source of flags that a test decides about.
private final class FakeSource: FlagSource, @unchecked Sendable {
    private let lock = NSLock()
    private var _answers: [Result<FlagAnswer, FlagFailure>] = []
    private var _asked: [(context: JSONValue, etag: String?, query: [String: String])] = []

    var asked: [(context: JSONValue, etag: String?, query: [String: String])] { locked { _asked } }

    private func locked<T>(_ run: () -> T) -> T {
        lock.lock()
        defer { lock.unlock() }
        return run()
    }

    func answer(_ answers: Result<FlagAnswer, FlagFailure>...) { locked { _answers += answers } }

    static func flags(_ text: String, etag: String = "1") -> Result<FlagAnswer, FlagFailure> {
        .success(.changed(FlagSet(flags: [Flag(key: "text", value: .string(text), variant: "v", reason: "STATIC")], etag: etag)))
    }

    func fetch(context: JSONValue, etag: String?, query: [String: String]) async throws -> FlagAnswer {
        let next: Result<FlagAnswer, FlagFailure>? = locked {
            _asked.append((context, etag, query))
            return _answers.isEmpty ? nil : _answers.removeFirst()
        }
        guard let next else { throw FlagFailure("no answer", retryAfter: 60_000) }
        return try next.get()
    }
}

final class ProviderTests: XCTestCase {
    private var edges: [FakeEdge] = []
    private var apis: [OpenFeatureAPI] = []
    private var observers: [AnyCancellable] = []

    override func tearDown() async throws {
        observers = []
        for api in apis { await api.shutdownAndWait() }
        edges.forEach {
            $0.gate?.signal()
            $0.stop()
        }
        apis = []
        edges = []
    }

    private func edge(_ flags: [String: EdgeFlag] = FakeEdge.sample()) -> FakeEdge {
        let edge = FakeEdge(flags)
        edges.append(edge)
        return edge
    }

    private func start(
        _ options: BiatecFeatureOptions, _ initial: EvaluationContext? = context("u"), api: OpenFeatureAPI? = nil
    ) async -> (provider: BiatecFeatureProvider, api: OpenFeatureAPI, client: Client, events: Events) {
        let api = api ?? OpenFeatureAPI()
        apis.append(api)
        let provider = BiatecFeatureProvider(options: options)
        let events = Events()
        observers.append(provider.observe().sink { events.add($0) })
        await api.setProviderAndWait(provider: provider, initialContext: initial)
        return (provider, api, api.getClient(), events)
    }

    final class Events: @unchecked Sendable {
        private let lock = NSLock()
        private var list: [ProviderEvent] = []
        func add(_ event: ProviderEvent) {
            lock.lock()
            list.append(event)
            lock.unlock()
        }
        var all: [ProviderEvent] {
            lock.lock()
            defer { lock.unlock() }
            return list
        }
        var names: [String] { all.map(eventName) }
    }

    func testTypedEvaluationKeepsIntegersAndFloatsApart() async throws {
        let server = edge()
        let (_, _, client, _) = await start(testOptions(server))

        XCTAssertEqual(client.getValue(key: "bool", defaultValue: false), true)
        XCTAssertEqual(client.getValue(key: "text", defaultValue: "z"), "A")
        XCTAssertEqual(client.getValue(key: "num", defaultValue: Int64(0)), 42)
        XCTAssertEqual(client.getValue(key: "num", defaultValue: 0.0), 42.0)
        XCTAssertEqual(client.getValue(key: "frac", defaultValue: 0.0), 0.5)
        let cut = client.getDetails(key: "frac", defaultValue: Int64(7))
        XCTAssertEqual(cut.value, 7)
        XCTAssertEqual(cut.errorCode, .typeMismatch)
        XCTAssertEqual(cut.reason, "ERROR")
        XCTAssertEqual(
            client.getValue(key: "obj", defaultValue: Value.null), .structure(["deep": .list([.integer(1)])]))
        XCTAssertEqual(client.getDetails(key: "text", defaultValue: Value.null).errorCode, .typeMismatch)
        XCTAssertEqual(client.getDetails(key: "off", defaultValue: false).reason, "DISABLED")
        XCTAssertEqual(client.getDetails(key: "missing", defaultValue: "z").errorCode, .flagNotFound)
        XCTAssertEqual(Convert.integer(.double(10)), 10)
        XCTAssertNil(Convert.integer(.string("1")))
        XCTAssertNil(Convert.double(.bool(true)))
        XCTAssertNil(Convert.boolean(.int(1)))
        XCTAssertEqual(server.requests.first?.headers["authorization"], "Bearer client-key")
        XCTAssertEqual(server.requests.first?.context, ["targetingKey": .string("u")])
    }

    func testTheContextIsSentWithDatesAsText() async throws {
        let server = edge()
        let date = Date(timeIntervalSince1970: 1_798_900_000.25)
        _ = await start(testOptions(server), context("", ["when": .date(date), "list": .list([.double(1.5), .null])]))
        XCTAssertEqual(server.requests.first?.context["when"], .string("2027-01-02T14:26:40.250Z"))
        XCTAssertEqual(server.requests.first?.context["list"], .array([.double(1.5), .null]))
        XCTAssertNil(server.requests.first?.context["targetingKey"])
    }

    func testAContextThatCannotBeWrittenIsInvalid() async throws {
        let server = edge()
        let (_, _, client, events) = await start(testOptions(server), context("u", ["x": .double(.infinity)]))
        guard case .error(let details) = events.all.first else { return XCTFail("\(events.names)") }
        XCTAssertEqual(details?.errorCode, .invalidContext)
        XCTAssertEqual(client.getDetails(key: "bool", defaultValue: false).errorCode, .providerNotReady)
    }

    func testProviderAnswersByItselfBeforeInitializeAndAfterShutdown() async throws {
        let provider = BiatecFeatureProvider(baseURL: URL(string: "http://127.0.0.1:1")!, clientKey: "k")
        XCTAssertThrowsError(try provider.getBooleanEvaluation(key: "bool", defaultValue: false, context: nil)) {
            XCTAssertEqual($0 as? OpenFeatureError, .providerNotReadyError)
        }
        XCTAssertEqual(provider.status, .notReady)
        await value(of: provider.onContextSet(oldContext: nil, newContext: context("x")))
        await value(of: provider.shutdown())
        XCTAssertEqual(provider.status, .notReady)
        try provider.track(key: "nothing", context: context("u"), details: nil)
        await provider.flush()
        provider.resume()
    }

    func testTheCacheStartsWithoutTheEdgeForItsUserOnly() async throws {
        let server = edge()
        let store = MemoryStore()
        var options = testOptions(server)
        options.cache = store
        let first = await start(options, context("u", ["plan": .string("pro")]))
        XCTAssertEqual(first.client.getValue(key: "text", defaultValue: "z"), "B")
        await first.api.shutdownAndWait()
        let saved = store.items.values.joined()
        XCTAssertFalse(saved.contains("key:u"), "the identity is kept as a hash only")

        server.fail = .init(status: 503)
        let second = await start(options, context("u"))
        let details = second.client.getDetails(key: "text", defaultValue: "z")
        XCTAssertEqual(details.value, "B")
        XCTAssertEqual(details.reason, "CACHED")
        XCTAssertEqual(second.provider.status, .stale)
        try await until { second.events.names.prefix(2) == ["ready", "stale"] }

        // Another user of the same device gets nothing of it.
        await second.api.setEvaluationContextAndWait(evaluationContext: context("other"))
        XCTAssertEqual(second.client.getDetails(key: "text", defaultValue: "z").errorCode, .providerNotReady)
        XCTAssertEqual(second.provider.status, .error)
        // And the first one its values again.
        await second.api.setEvaluationContextAndWait(evaluationContext: context("u"))
        XCTAssertEqual(second.client.getDetails(key: "text", defaultValue: "z").reason, "CACHED")
        XCTAssertEqual(second.provider.status, .stale)

        // When the edge answers again, they are current.
        server.fail = nil
        second.provider.resume()
        try await until { second.provider.status == .ready }
        XCTAssertEqual(second.client.getDetails(key: "text", defaultValue: "z").reason, "TARGETING_MATCH")
    }

    func testTheEtagConfirmsTheCache() async throws {
        let server = edge()
        let store = MemoryStore()
        var options = testOptions(server)
        options.cache = store
        options.stream = false
        let first = await start(options)
        await first.api.shutdownAndWait()
        let second = await start(options)
        try await until { second.provider.status == .ready && server.requests.count == 2 }
        XCTAssertNotNil(server.requests.last?.headers["if-none-match"])
        try await until { second.client.getDetails(key: "bool", defaultValue: false).reason == "STATIC" }
    }

    func testValuesOfAnotherUserAreDroppedBeforeTheProviderIsTold() async throws {
        let server = edge()
        var options = testOptions(server)
        let collector = RecordingCollector()
        options.collector = { collector }
        options.adoptAfter = 60_000
        let (provider, _, client, _) = await start(options)
        XCTAssertEqual(client.getValue(key: "test", defaultValue: false), true)
        XCTAssertEqual(collector.exposures.map(\.targetingKey), ["u"])

        // The SDK holds the new context already, and has not called `onContextSet` yet.
        XCTAssertThrowsError(
            try provider.getBooleanEvaluation(key: "test", defaultValue: false, context: context("v"))
        ) { XCTAssertEqual($0 as? OpenFeatureError, .providerNotReadyError) }
        XCTAssertEqual(collector.exposures.map(\.targetingKey), ["u"], "no exposure of another user")

        let gate = DispatchSemaphore(value: 0)
        server.gate = gate
        let change = provider.onContextSet(oldContext: context("u"), newContext: context("v"))
        XCTAssertThrowsError(try provider.getBooleanEvaluation(key: "test", defaultValue: false, context: context("v")))
        XCTAssertEqual(provider.status, .reconciling)
        gate.signal()
        await value(of: change)
        XCTAssertEqual(provider.status, .ready)
    }

    func testAContextThatWasSetBeforeTheProviderIsTakenOver() async throws {
        let server = edge()
        let api = OpenFeatureAPI()
        await api.setEvaluationContextAndWait(evaluationContext: context("early", ["plan": .string("pro")]))
        let (_, _, client, _) = await start(testOptions(server), nil, api: api)
        // The SDK gave `initialize` no context.
        try await until { client.getValue(key: "text", defaultValue: "z") == "B" }
        XCTAssertEqual(server.requests.last?.context["targetingKey"], .string("early"))
    }

    func testOfSeveralContextChangesTheLastOneCounts() async throws {
        let server = edge()
        let (provider, _, client, events) = await start(testOptions(server))
        let gate = DispatchSemaphore(value: 0)
        server.gate = gate
        let first = provider.onContextSet(oldContext: nil, newContext: context("one"))
        let second = provider.onContextSet(oldContext: nil, newContext: context("two", ["plan": .string("pro")]))
        gate.signal()
        await value(of: first)
        await value(of: second)
        server.gate = nil
        XCTAssertEqual(provider.status, .ready)
        XCTAssertEqual(try provider.getStringEvaluation(key: "text", defaultValue: "z", context: nil).value, "B")
        XCTAssertEqual(client.getDetails(key: "text", defaultValue: "z").errorCode, .providerNotReady, "the API still has u")
        try await until { events.names.contains("contextChanged") }
        XCTAssertEqual(events.names.filter { $0 == "contextChanged" }.count, 1)
    }

    func testChangesArriveByTheStream() async throws {
        let server = edge()
        let (_, _, client, events) = await start(testOptions(server))
        try await until { server.openStreams == 1 }
        // A change of the revision only is no change of the flags.
        server.change(FakeEdge.sample())
        try await until { server.requests.count == 2 }
        var flags = FakeEdge.sample()
        flags["num"]!.variants["n"] = .int(43)
        server.change(flags)
        try await until { client.getValue(key: "num", defaultValue: Int64(0)) == 43 }
        try await until { events.names.contains("changed") }
        XCTAssertEqual(events.all.filter { eventName($0) == "changed" }.count, 1)
        guard case .configurationChanged(let details) = events.all.last else { return XCTFail("\(events.names)") }
        XCTAssertEqual(details?.flagsChanged, ["num"])
        XCTAssertNotNil(server.requests.last?.query["flagConfigEtag"])
        // Other events and text that is no JSON are left alone.
        server.write("data: {\"type\":\"later\"}\n\n: comment\ndata: nonsense\n\n")
        try await pause(50)
        XCTAssertEqual(server.requests.count, 3)
    }

    func testStaleWithoutTheStreamAndPollsMeanwhile() async throws {
        let server = edge()
        server.streamFail = .init(status: 503, retryAfter: "0")
        var options = testOptions(server)
        options.pollInterval = 100
        options.firstRetry = 10_000
        options.maxRetry = 10_000
        let (provider, _, client, events) = await start(options)
        try await until { events.names.contains("stale") }
        try await until { provider.status == .ready && server.requests.count > 2 }
        XCTAssertEqual(client.getValue(key: "bool", defaultValue: false), true)
    }

    func testStaleAgainWithoutStreamAndPolls() async throws {
        let server = edge()
        server.streamPage = true
        var options = testOptions(server)
        options.pollInterval = 0
        options.firstRetry = 60_000
        options.maxRetry = 60_000
        let (provider, _, _, _) = await start(options)
        try await until { provider.status == .stale }
        XCTAssertEqual(server.connections.count, 1)
        // Confirmed by a change of the context, they are current for a while only.
        await value(of: provider.onContextSet(oldContext: nil, newContext: context("u", ["a": .integer(1)])))
        XCTAssertEqual(provider.status, .ready)
        try await until { provider.status == .stale }
    }

    func testAStreamThatRefusesTheKeyAsksTheEdge() async throws {
        let server = edge()
        server.streamFail = .init(status: 401)
        var options = testOptions(server)
        options.firstRetry = 60_000
        _ = await start(options)
        try await until { server.requests.count >= 2 }
    }

    func testRetryAfterIsKept() async throws {
        let server = edge()
        server.fail = .init(status: 429, retryAfter: "1")
        var options = testOptions(server)
        options.maxRetry = 20
        let begun = Date()
        let (provider, _, client, _) = await start(options)
        XCTAssertEqual(provider.status, .error)
        XCTAssertEqual(server.requests.count, 1)
        server.fail = nil
        // A context change within the time asks nothing.
        await value(of: provider.onContextSet(oldContext: nil, newContext: context("v")))
        XCTAssertEqual(server.requests.count, 1)
        XCTAssertEqual(provider.status, .error)
        provider.resume()
        try await until { provider.status == .ready }
        XCTAssertGreaterThanOrEqual(Date().timeIntervalSince(begun), 0.99)
        XCTAssertEqual(server.requests.count, 2)
        XCTAssertEqual(server.requests.last?.context["targetingKey"], .string("v"))
        _ = client
    }

    func testARefusedKeyIsFatalAndForgotten() async throws {
        let server = edge()
        let store = MemoryStore()
        var options = testOptions(server)
        options.cache = store
        let first = await start(options)
        await first.api.shutdownAndWait()
        XCTAssertEqual(store.items.count, 1)

        server.fail = .init(status: 403)
        let second = await start(options)
        try await until { second.provider.status == .fatal }
        XCTAssertEqual(store.items.count, 0)
        XCTAssertEqual(second.client.getDetails(key: "bool", defaultValue: false).errorCode, .providerFatal)
        let asked = server.requests.count
        await second.api.setEvaluationContextAndWait(evaluationContext: context("v"))
        second.provider.resume()
        try await pause(60)
        XCTAssertEqual(server.requests.count, asked, "nothing is asked again")
        XCTAssertEqual(second.provider.status, .fatal)
    }

    func testARefusalWhileRunning() async throws {
        let server = edge()
        let (provider, _, client, events) = await start(testOptions(server))
        try await until { server.openStreams == 1 }
        server.fail = .init(status: 401)
        server.change(FakeEdge.sample())
        try await until { provider.status == .fatal }
        try await until { events.names.last == "error" }
        XCTAssertEqual(client.getDetails(key: "bool", defaultValue: false).errorCode, .providerFatal)
    }

    func testAnOutageOnRefreshMakesItStale() async throws {
        let server = edge()
        let (provider, _, client, _) = await start(testOptions(server))
        try await until { server.openStreams == 1 }
        server.fail = .init(status: 500)
        server.change(FakeEdge.sample())
        try await until { provider.status == .stale }
        XCTAssertEqual(client.getDetails(key: "bool", defaultValue: false).reason, "CACHED")
        server.fail = .init(status: 400, body: "{\"errorCode\":\"INVALID_CONTEXT\"}")
        provider.resume()
        try await pause(50)
        server.fail = nil
        provider.resume()
        try await until { provider.status == .ready }
    }

    func testSourceAnswersAndFailures() async throws {
        let source = FakeSource()
        let server = edge()
        var options = testOptions(server)
        options.source = source
        // Nothing to confirm.
        source.answer(.success(.unchanged), FakeSource.flags("one"))
        let (provider, _, client, _) = await start(options)
        try await until { client.getValue(key: "text", defaultValue: "z") == "one" }
        XCTAssertEqual(provider.status, .ready)
        source.answer(.failure(FlagFailure("bad", code: .invalidContext, retryable: false)))
        await value(of: provider.onContextSet(oldContext: nil, newContext: context("v")))
        XCTAssertEqual(provider.status, .error)
        XCTAssertEqual(server.requests.count, 0)
    }

    func testAContextChangeWithoutTheEdgeKeepsTheValuesOfTheSameUser() async throws {
        let source = FakeSource()
        var options = testOptions(edge())
        options.source = source
        source.answer(FakeSource.flags("one"), .failure(FlagFailure("gone")))
        let (provider, api, client, events) = await start(options)
        await api.setEvaluationContextAndWait(evaluationContext: context("u", ["a": .integer(1)]))
        XCTAssertEqual(provider.status, .stale)
        XCTAssertEqual(client.getDetails(key: "text", defaultValue: "z").reason, "CACHED")
        try await until { events.names.suffix(3) == ["reconciling", "contextChanged", "stale"] }
    }

    func testFlagErrorsAndMetadata() async throws {
        let source = FakeSource()
        var options = testOptions(edge())
        options.source = source
        let codes = ["FLAG_NOT_FOUND", "PARSE_ERROR", "TYPE_MISMATCH", "TARGETING_KEY_MISSING", "INVALID_CONTEXT", "GENERAL", "OTHER"]
        var flags = codes.map { Flag(key: $0, errorCode: $0, errorDetails: $0 == "OTHER" ? nil : "why") }
        flags.append(Flag(key: "meta", value: .bool(true), reason: "SPLIT", metadata: ["a": .string("b"), "list": .array([])]))
        flags.append(Flag(key: "code", reason: "UNKNOWN", metadata: ["reason": .string("DEFAULT")]))
        source.answer(.success(.changed(FlagSet(flags: flags))))
        let (_, _, client, _) = await start(options)
        let expected: [ErrorCode] = [
            .flagNotFound, .parseError, .typeMismatch, .targetingKeyMissing, .invalidContext, .general, .general,
        ]
        for (code, error) in zip(codes, expected) {
            XCTAssertEqual(client.getDetails(key: code, defaultValue: false).errorCode, error, code)
        }
        XCTAssertEqual(errorCode("PROVIDER_FATAL"), .providerFatal)
        XCTAssertEqual(errorCode("PROVIDER_NOT_READY"), .providerNotReady)
        let meta = client.getDetails(key: "meta", defaultValue: false)
        XCTAssertEqual(meta.flagMetadata, ["a": .string("b")])
        XCTAssertEqual(meta.reason, "SPLIT")
        let code = client.getDetails(key: "code", defaultValue: true)
        XCTAssertEqual(code.value, true)
        XCTAssertEqual(code.reason, "DEFAULT")
        XCTAssertEqual(code.flagMetadata, [:])
    }

    func testExposureAndTracking() async throws {
        let server = edge()
        let (provider, api, client, _) = await start(testOptions(server))
        _ = client.getValue(key: "test", defaultValue: false)
        _ = client.getValue(key: "test", defaultValue: false)
        _ = client.getValue(key: "bool", defaultValue: false)
        client.track(key: "purchase", details: ImmutableTrackingEventDetails(value: 49.9, structure: ImmutableStructure(attributes: ["currency": .string("EUR")])))
        client.track(key: "visit")
        await provider.flush()
        await api.shutdownAndWait()
        let events = server.events.compactMap(\.object)
        var exposures: [JSONValue] = []
        var metrics: [JSONValue] = []
        for batch in events {
            if case .array(let list) = batch["exposures"] { exposures += list }
            if case .array(let list) = batch["metrics"] { metrics += list }
        }
        XCTAssertEqual(exposures, [.object(["flag": .string("test"), "variant": .string("on"), "targetingKey": .string("u")])])
        XCTAssertEqual(metrics.count, 2)
        XCTAssertEqual(metrics[0].object?["value"], .double(49.9))
        XCTAssertEqual(metrics[0].object?["fields"], .object(["currency": .string("EUR")]))
        XCTAssertEqual(metrics[1].object?["value"], .int(1))
        XCTAssertNil(metrics[1].object?["fields"])
    }

    func testNothingIsSentWithoutEventsOrTargetingKey() async throws {
        let server = edge()
        var options = testOptions(server)
        options.sendEvents = false
        let quiet = await start(options)
        _ = quiet.client.getValue(key: "test", defaultValue: false)
        quiet.client.track(key: "purchase")
        await quiet.provider.flush()

        let anonymous = await start(testOptions(server), context("", ["a": .integer(1)]))
        _ = anonymous.client.getValue(key: "test", defaultValue: false)
        anonymous.client.track(key: "purchase")
        await anonymous.provider.flush()
        XCTAssertEqual(server.events.count, 0)
    }

    func testShutdownIsBoundedAndTheProviderStartsAgain() async throws {
        let server = edge()
        var options = testOptions(server)
        let collector = RecordingCollector()
        collector.hang = true
        options.collector = { collector }
        options.closeTimeout = 100
        let provider = BiatecFeatureProvider(options: options)
        await value(of: provider.initialize(initialContext: context("u")))
        let begun = Date()
        await value(of: provider.shutdown())
        XCTAssertLessThan(Date().timeIntervalSince(begun), 5)
        await value(of: provider.shutdown())
        XCTAssertEqual(provider.status, .notReady)
        collector.hang = false
        await value(of: provider.initialize(initialContext: context("u")))
        XCTAssertEqual(try provider.getBooleanEvaluation(key: "bool", defaultValue: false, context: nil).value, true)
        // Initialized again without a shutdown: the run before is closed.
        await value(of: provider.initialize(initialContext: context("u")))
        try await until { collector.closed == 1 }
        await value(of: provider.shutdown())
    }

    func testAStartThatIsShutDownEndsItsFuture() async throws {
        let server = edge()
        let gate = DispatchSemaphore(value: 0)
        server.gate = gate
        let provider = BiatecFeatureProvider(options: testOptions(server))
        let started = provider.initialize(initialContext: context("u"))
        await value(of: provider.shutdown())
        await value(of: started)
        gate.signal()
        try await pause(30)
        XCTAssertEqual(provider.status, .notReady)
    }

    func testAStoreThatFailsNeverFailsTheApplication() async throws {
        let server = edge()
        let store = MemoryStore()
        store.broken = true
        var options = testOptions(server)
        options.cache = store
        let logger = RecordingLogger()
        options.logger = logger
        let (provider, _, client, _) = await start(options)
        XCTAssertEqual(provider.status, .ready)
        XCTAssertEqual(client.getValue(key: "bool", defaultValue: false), true)
        XCTAssertTrue(logger.warnings.contains { $0.contains("were not saved") })
        server.fail = .init(status: 401)
        server.change(FakeEdge.sample())
        try await until { provider.status == .fatal }
        XCTAssertTrue(logger.warnings.contains { $0.contains("were not deleted") })
    }

    #if !os(Linux)
        func testInsideTheMultiProvider() async throws {
            let server = edge()
            let api = OpenFeatureAPI()
            apis.append(api)
            let multi = MultiProvider(providers: [BiatecFeatureProvider(options: testOptions(server))])
            await api.setProviderAndWait(provider: multi, initialContext: context("u"))
            XCTAssertEqual(api.getClient().getValue(key: "num", defaultValue: Int64(0)), 42)
        }
    #endif
}

final class RecordingLogger: OpenFeatureLogger, @unchecked Sendable {
    private let lock = NSLock()
    private var list: [String] = []
    var warnings: [String] {
        lock.lock()
        defer { lock.unlock() }
        return list
    }
    func debug(_ message: @autoclosure () -> String) {}
    func info(_ message: @autoclosure () -> String) {}
    func warning(_ message: @autoclosure () -> String) {
        let text = message()
        lock.lock()
        list.append(text)
        lock.unlock()
    }
    func error(_ message: @autoclosure () -> String) {}
}
