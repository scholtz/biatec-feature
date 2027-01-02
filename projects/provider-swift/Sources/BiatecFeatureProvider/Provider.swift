import Foundation
import OpenFeature

#if canImport(Combine)
    import Combine
#endif
#if os(iOS) || os(tvOS)
    import UIKit
#endif

/// The settings of `BiatecFeatureProvider`. Durations are in milliseconds.
public struct BiatecFeatureOptions: Sendable {
    /// Address of the HTTP port of the edge, usually 8080.
    public var baseURL: URL
    /// A client SDK key. It is public; never put a server key into an application.
    public var clientKey: String
    /// Where the values are kept, so that the application starts without the edge. `nil` keeps nothing.
    public var cache: CacheStore? = UserDefaultsStore()
    /// Older values of the cache are not used. 30 days.
    public var maxAge: Int64 = 30 * 86_400_000
    /// What one request may take.
    public var timeout = 10_000
    /// `false` does not open the change stream.
    public var stream = true
    /// The time without the stream after which the provider is `STALE`.
    public var staleAfter = 5000
    /// Between requests when there is no change stream. 0 does not poll.
    public var pollInterval = 60_000
    /// `false` sends no exposures and no tracked events.
    public var sendEvents = true
    /// Between deliveries of events.
    public var flushInterval = 5000
    /// Longest wait for the last events on shutdown.
    public var closeTimeout = 2000
    /// Where the provider logs; nothing is logged without one.
    public var logger: (any OpenFeatureLogger)?
    public var transport: HTTPTransport = URLSessionTransport()
    public var clock: ProviderClock = SystemClock()
    /// Where the values come from, instead of the edge.
    public var source: FlagSource?
    /// Where exposures and tracked events go, instead of the edge. Called at each `initialize`.
    public var collector: (@Sendable () -> EventCollector)?

    // Shorter in the tests.
    var firstRetry = 1000
    var maxRetry = 60_000
    var streamIdle = 45_000
    var adoptAfter = 100

    public init(baseURL: URL, clientKey: String) {
        self.baseURL = baseURL
        self.clientKey = clientKey
    }
}

private struct BiatecMetadata: ProviderMetadata {
    let name: String? = "Biatec Feature"
}

/// The values in use.
private struct Held {
    var who: String
    var flags: [String: Flag]
    var etag: String?
    var metadata: [String: JSONValue]
    var stream: URL?
    /// The edge has confirmed them since the start.
    var confirmed: Bool

    init(who: String, set: FlagSet, confirmed: Bool) {
        self.who = who
        flags = Dictionary(set.flags.map { ($0.key, $0) }) { _, last in last }
        etag = set.etag
        metadata = set.metadata
        stream = set.stream
        self.confirmed = confirmed
    }
}

private enum Phase {
    case idle, starting, ready, stale, error, fatal
}

/// What of a flag an application can see change. The revision changes with every publication.
private func seen(_ flag: Flag) -> Flag {
    var copy = flag
    copy.metadata?["revision"] = nil
    return copy
}

private func changedKeys(_ before: [String: Flag], _ after: [String: Flag]) -> [String] {
    Set(before.keys).union(after.keys).filter { before[$0].map(seen) != after[$0].map(seen) }.sorted()
}

/// The OpenFeature provider of Biatec Feature for applications on a device: all values of the
/// context are fetched from the edge at once over OFREP, and evaluations read them without the
/// network.
public final class BiatecFeatureProvider: FeatureProvider, @unchecked Sendable {
    public let metadata: ProviderMetadata = BiatecMetadata()

    public var hooks: [any Hook] {
        // The exposure of experiments: the edge does not count bulk evaluations.
        [ExposureHook(provider: self)]
    }

    private let options: BiatecFeatureOptions
    private let key: String
    private let source: FlagSource
    private let tracker = ProviderStatusTracker()
    /// Guards everything below. Recursive, so that a collaborator may call back.
    private let lock = NSRecursiveLock()

    private var phase = Phase.idle
    private var context = ContextSnapshot(nil)
    private var held: Held?
    private var cache: Cache?
    private var collector: EventCollector?
    /// Numbers the context changes, so that only the last one is applied.
    private var generation = 0
    /// Numbers the starts, so that a start which was shut down does not go on.
    private var session = 0
    private var reconciling = false
    private var fetching = false
    private var again: Change?
    private var notBefore = Date.distantPast
    private var failures = 0
    private var waiters: [() -> Void] = []
    private var request: Task<Void, Never>?
    private var retryTimer: Task<Void, Never>?
    private var staleTimer: Task<Void, Never>?
    private var pollTimer: Task<Void, Never>?
    private var adoption: (identity: String, task: Task<Void, Never>)?
    private var changeStream: ChangeStream?
    /// The stream is lost, and has not answered since.
    private var streamDown = false
    /// What the change events said that wait to be fetched.
    private var deferred: Change?
    private var observers: [NSObjectProtocol] = []

    public init(options: BiatecFeatureOptions) {
        self.options = options
        key = trimmedKey(options.clientKey)
        source = options.source ?? OFREPSource(
            baseURL: options.baseURL, key: key, timeout: options.timeout, transport: options.transport, clock: options.clock)
    }

    public convenience init(baseURL: URL, clientKey: String) {
        self.init(options: BiatecFeatureOptions(baseURL: baseURL, clientKey: clientKey))
    }

    public var status: ProviderStatus { tracker.status }

    public func observe() -> AnyPublisher<ProviderEvent, Never> { tracker.observe() }

    private func locked<T>(_ run: () throws -> T) rethrows -> T {
        lock.lock()
        defer { lock.unlock() }
        return try run()
    }

    // MARK: - Lifecycle

    public func initialize(initialContext: EvaluationContext?) -> Future<Void, Never> {
        Future { promise in
            self.begin(ContextSnapshot(initialContext)) { promise(.success(())) }
        }
    }

    public func onContextSet(oldContext: EvaluationContext?, newContext: EvaluationContext) -> Future<Void, Never> {
        Future { promise in
            self.change(ContextSnapshot(newContext)) { promise(.success(())) }
        }
    }

    public func shutdown() -> Future<Void, Never> {
        Future { promise in
            let collector: EventCollector? = self.locked {
                self.session += 1
                let collector = self.stop()
                self.held = nil
                self.cache = nil
                self.context = ContextSnapshot(nil)
                self.phase = .idle
                self.tracker.reset()
                return collector
            }
            let clock = self.options.clock
            let limit = self.options.closeTimeout
            // An edge that does not answer must not keep the application from stopping.
            let done = Once { promise(.success(())) }
            Task {
                await bounded(limit, clock) { await collector?.close() }
                done()
            }
        }
    }

    /// Asks the edge at once when the values are not current. Call it when the network is back; on
    /// iOS and tvOS the provider does so itself when the application becomes active.
    public func resume() {
        let stale = locked { phase == .stale || phase == .error }
        if stale { refresh() }
    }

    /// Delivers the queued exposures and tracked events, for example before the application is
    /// suspended. On iOS and tvOS the provider does so itself.
    public func flush() async {
        await locked { collector }?.flush()
    }

    private func begin(_ initial: ContextSnapshot, _ done: @escaping () -> Void) {
        lock.lock()
        defer { lock.unlock() }
        let previous = stop()
        if let previous { Task { await previous.close() } }
        session += 1
        phase = .starting
        context = initial
        held = nil
        cache = options.cache.map {
            Cache(
                store: $0, edge: options.baseURL.absoluteString, key: key, maxAge: options.maxAge, clock: options.clock,
                warn: { [weak self] in self?.warn($0) })
        }
        if options.sendEvents {
            collector = options.collector?() ?? EdgeEventCollector(
                baseURL: options.baseURL, key: key, flushInterval: options.flushInterval, timeout: options.timeout,
                transport: options.transport, clock: options.clock)
        }
        listen()
        if let saved = cache?.read(initial.identity) {
            held = heldFrom(saved, initial.identity)
            phase = .stale
            tracker.send(.ready(ProviderEventDetails(message: "the values are from the cache")))
            tracker.send(.stale(ProviderEventDetails(message: "the values are from the cache")))
            done()
            connect()
            refresh()
            return
        }
        waiters.append(done)
        start(change: false)
    }

    private func change(_ next: ContextSnapshot, _ done: @escaping () -> Void) {
        lock.lock()
        defer { lock.unlock() }
        adoption?.task.cancel()
        adoption = nil
        // Nothing is asked again after a refusal.
        if phase == .idle || phase == .fatal {
            context = next
            done()
            return
        }
        context = next
        // Before anything else: nobody gets the values of another user.
        if held?.who != next.identity { held = nil }
        tracker.send(.reconciling(nil))
        waiters.append(done)
        start(change: true)
    }

    private func heldFrom(_ entry: CacheEntry, _ who: String) -> Held {
        Held(who: who, set: FlagSet(flags: entry.flags, etag: entry.etag, metadata: entry.metadata, stream: entry.stream), confirmed: false)
    }

    /// Starts to fetch for the current context. An older fetch is given up.
    private func start(change: Bool) {
        generation += 1
        request?.cancel()
        reconciling = true
        fetching = false
        let run = generation
        if held?.who != context.identity { held = cache?.read(context.identity).map { heldFrom($0, context.identity) } }
        if options.clock.now < notBefore {
            let failure = waiting()
            request = Task { [weak self] in self?.reconciled(run, change, .failure(failure)) }
            return
        }
        let source = self.source
        let json = context.json
        let etag = held?.etag
        request = Task { [weak self] in
            let outcome: Result<FlagAnswer, FlagFailure>
            do {
                outcome = .success(try await source.fetch(context: json, etag: etag, query: [:]))
            } catch {
                outcome = .failure(error as? FlagFailure ?? FlagFailure(error.localizedDescription))
            }
            self?.reconciled(run, change, outcome)
        }
    }

    /// The outcome of `initialize` or of a context change.
    private func reconciled(_ run: Int, _ change: Bool, _ outcome: Result<FlagAnswer, FlagFailure>) {
        lock.lock()
        defer { lock.unlock() }
        guard run == generation else { return }
        do {
            try apply(outcome.get())
            phase = .ready
            watch()
            tracker.send(change ? .contextChanged(nil) : .ready(nil))
        } catch {
            let failure = error as? FlagFailure ?? FlagFailure(error.localizedDescription)
            if failure.fatal { refuse() } else if failure.retryable { retry(failure) }
            // Values for this user are better than none: the change is done, and the provider is stale.
            if failure.retryable, held != nil {
                held?.confirmed = false
                phase = .stale
                let details = ProviderEventDetails(message: failure.message)
                tracker.send(change ? .contextChanged(details) : .ready(details))
                tracker.send(.stale(details))
            } else {
                held = nil
                if !failure.fatal { phase = .error }
                tracker.send(.error(ProviderEventDetails(message: failure.message, errorCode: failure.code)))
            }
        }
        reconciling = false
        let done = waiters
        waiters = []
        done.forEach { $0() }
        if let pending = again {
            again = nil
            refresh(pending)
        }
    }

    /// Fetches again for the same context: after a change event, a pause or a lost stream.
    private func refresh(_ change: Change? = nil) {
        lock.lock()
        defer { lock.unlock() }
        if phase == .idle || phase == .fatal { return }
        // The answer on its way may be from before the change.
        if reconciling || fetching {
            again = (again ?? Change()).merged(change)
            return
        }
        if options.clock.now < notBefore {
            retry(waiting(), change)
            return
        }
        fetching = true
        let run = generation
        let source = self.source
        let json = context.json
        let etag = held?.etag
        let query = change?.query ?? [:]
        request = Task { [weak self] in
            let outcome: Result<FlagAnswer, FlagFailure>
            do {
                outcome = .success(try await source.fetch(context: json, etag: etag, query: query))
            } catch {
                outcome = .failure(error as? FlagFailure ?? FlagFailure(error.localizedDescription))
            }
            self?.refreshed(run, change, outcome)
        }
    }

    private func refreshed(_ run: Int, _ change: Change?, _ outcome: Result<FlagAnswer, FlagFailure>) {
        lock.lock()
        defer { lock.unlock() }
        guard run == generation else { return }
        do {
            let before = phase
            let had = held?.flags ?? [:]
            try apply(outcome.get())
            phase = .ready
            watch()
            if before == .stale || before == .error {
                tracker.send(.ready(ProviderEventDetails(message: "the edge can be reached again")))
            }
            let changed = changedKeys(had, held?.flags ?? [:])
            if !changed.isEmpty { tracker.send(.configurationChanged(ProviderEventDetails(flagsChanged: changed))) }
        } catch {
            let failure = error as? FlagFailure ?? FlagFailure(error.localizedDescription)
            if failure.fatal {
                refuse()
                tracker.send(.error(ProviderEventDetails(message: failure.message, errorCode: failure.code)))
                return
            }
            if failure.retryable { retry(failure, change) } else { warn(failure.message) }
            if phase == .ready { becomeStale(failure.message) }
        }
        fetching = false
        if let pending = again {
            again = nil
            refresh(pending)
        }
    }

    private func apply(_ answer: FlagAnswer) throws {
        let who = context.identity
        switch answer {
        case .changed(let set):
            held = Held(who: who, set: set, confirmed: true)
        case .unchanged:
            guard held != nil else { throw FlagFailure("the edge says that nothing changed, and there is nothing") }
            // The same values, for this user too.
            held?.who = who
            held?.confirmed = true
        }
        failures = 0
        notBefore = .distantPast
        deferred = nil
        retryTimer?.cancel()
        retryTimer = nil
        if let held {
            // Also when nothing changed: the age of the values is the time since the edge confirmed them.
            cache?.write(who, CacheEntry(
                savedAt: 0, etag: held.etag, metadata: held.metadata, stream: held.stream,
                flags: held.flags.values.sorted { $0.key < $1.key }))
        }
        connect()
    }

    /// Opens the change stream, and polls while there is none.
    private func connect() {
        guard let held else { return }
        let url = options.stream ? held.stream : nil
        if url != changeStream?.url {
            changeStream?.close()
            streamDown = false
            changeStream = url.map { open($0) }
        }
        poll(url == nil || streamDown)
    }

    private func open(_ url: URL) -> ChangeStream {
        let run = session
        // A change between the values and the start of the stream is announced, as after a lost stream.
        var last: String?
        if case .int(let revision) = held?.metadata["revision"] { last = String(revision) }
        // Only what belongs to this stream counts.
        let current: @Sendable (@escaping () -> Void) -> Void = { [weak self] body in
            guard let self else { return }
            self.locked {
                if run == self.session, self.changeStream?.url == url { body() }
            }
        }
        return ChangeStream(
            url: url, transport: options.transport, clock: options.clock, idle: options.streamIdle,
            delay: options.firstRetry, lastEventId: last,
            listener: StreamListener(
                open: { [weak self] in
                    current {
                        guard let self else { return }
                        self.streamDown = false
                        self.poll(false)
                        self.staleTimer?.cancel()
                        self.staleTimer = nil
                        if self.phase == .stale { self.refresh() }
                    }
                },
                down: { [weak self] in
                    current {
                        // Only when it is lost, not at each attempt: values that a poll has
                        // confirmed since are not stale.
                        guard let self, !self.streamDown else { return }
                        self.streamDown = true
                        self.poll(true)
                        if self.staleTimer == nil { self.staleTimer = self.expectStream() }
                    }
                },
                refused: { [weak self] in current { self?.refresh() } },
                change: { [weak self] change in current { self?.refresh(change) } }))
    }

    private func poll(_ on: Bool) {
        guard on, options.pollInterval > 0 else {
            pollTimer?.cancel()
            pollTimer = nil
            return
        }
        guard pollTimer == nil else { return }
        let run = session
        // A new random pause each time: devices that lost the edge together do not ask together.
        let pause = Int(Double(options.pollInterval) * Double.random(in: 0.75...1.25))
        pollTimer = later(pause, options.clock) { [weak self] in
            guard let self else { return }
            self.locked {
                guard run == self.session else { return }
                self.pollTimer = nil
                self.poll(true)
                self.refresh()
            }
        }
    }

    /// The provider is `STALE` when the stream stays lost.
    private func expectStream() -> Task<Void, Never> {
        let run = session
        return later(options.staleAfter, options.clock) { [weak self] in
            guard let self else { return }
            self.locked {
                // A fetch of a context change has its own outcome.
                if run == self.session, self.phase == .ready, !self.reconciling {
                    self.becomeStale("the change stream is lost")
                }
            }
        }
    }

    /// After the edge has confirmed the values. With the stream lost and no polls, nothing would
    /// tell of a later change, so they are current only for a while.
    private func watch() {
        staleTimer?.cancel()
        staleTimer = streamDown && pollTimer == nil ? expectStream() : nil
    }

    private func waiting() -> FlagFailure {
        var failure = FlagFailure(
            "the edge asked to wait", retryAfter: max(0, Int(notBefore.timeIntervalSince(options.clock.now) * 1000)))
        failure.deferred = true
        return failure
    }

    /// Tries again later: when the edge says, or after a pause that grows.
    private func retry(_ failure: FlagFailure, _ change: Change? = nil) {
        if let change { deferred = (deferred ?? Change()).merged(change) }
        var delay: Int
        if failure.deferred {
            // Nothing was asked, so the pause does not grow.
            if retryTimer != nil { return }
            delay = failure.retryAfter ?? 0
        } else {
            warn(failure.message)
            if let asked = failure.retryAfter { notBefore = options.clock.now.addingTimeInterval(Double(asked) / 1000) }
            let backoff = min(options.maxRetry, options.firstRetry << min(failures, 16))
            failures += 1
            // Never sooner than the pause that grows, also when the edge says 0 or a date in the past.
            delay = max(failure.retryAfter ?? 0, Int(Double(backoff) * Double.random(in: 0.5...1)))
        }
        retryTimer?.cancel()
        let run = session
        retryTimer = later(delay, options.clock) { [weak self] in
            guard let self else { return }
            self.locked {
                guard run == self.session else { return }
                self.retryTimer = nil
                self.notBefore = .distantPast
                let pending = self.deferred
                self.deferred = nil
                self.refresh(pending)
            }
        }
    }

    /// The key is not valid: the values are not trusted, and nothing is asked again.
    private func refuse() {
        phase = .fatal
        held = nil
        cache?.clear()
        changeStream?.close()
        changeStream = nil
        retryTimer?.cancel()
        staleTimer?.cancel()
        pollTimer?.cancel()
        retryTimer = nil
        staleTimer = nil
        pollTimer = nil
    }

    private func becomeStale(_ message: String) {
        phase = .stale
        held?.confirmed = false
        tracker.send(.stale(ProviderEventDetails(message: message)))
    }

    /// Releases connections and timers. Returns the collector, which still has to be closed.
    private func stop() -> EventCollector? {
        generation += 1
        request?.cancel()
        adoption?.task.cancel()
        adoption = nil
        reconciling = false
        fetching = false
        again = nil
        deferred = nil
        streamDown = false
        notBefore = .distantPast
        failures = 0
        changeStream?.close()
        changeStream = nil
        retryTimer?.cancel()
        staleTimer?.cancel()
        pollTimer?.cancel()
        retryTimer = nil
        staleTimer = nil
        pollTimer = nil
        observers.forEach { NotificationCenter.default.removeObserver($0) }
        observers = []
        // Who waits for a run that is given up is not kept waiting.
        let done = waiters
        waiters = []
        done.forEach { $0() }
        let previous = collector
        collector = nil
        return previous
    }

    /// An application that is seen again asks at once; one that is left sends its events.
    private func listen() {
        #if os(iOS) || os(tvOS)
            let center = NotificationCenter.default
            observers = [
                center.addObserver(forName: UIApplication.didBecomeActiveNotification, object: nil, queue: nil) {
                    [weak self] _ in self?.resume()
                },
                center.addObserver(forName: UIApplication.didEnterBackgroundNotification, object: nil, queue: nil) {
                    [weak self] _ in Task { [weak self] in await self?.flush() }
                },
            ]
        #endif
    }

    private func warn(_ message: String) {
        options.logger?.warning("Biatec Feature: \(message)")
    }

    // MARK: - Evaluation

    /// The held flags of the context that is asked for.
    private func values(for evaluation: EvaluationContext?) throws -> (flags: [String: Flag], cached: Bool) {
        try locked {
            if phase == .fatal { throw OpenFeatureError.providerFatalError(message: "the edge refuses this key") }
            var identity = context.identity
            if let evaluation, phase != .idle {
                let asked = ContextSnapshot(evaluation)
                // The SDK has the new context before it calls `onContextSet`: nobody gets the
                // values of another user in between.
                if asked.identity != identity { adopt(asked) }
                identity = asked.identity
            }
            guard let held, held.who == identity else { throw OpenFeatureError.providerNotReadyError }
            return (held.flags, !held.confirmed)
        }
    }

    /// The SDK does not give `initialize` a context that was set before the provider. Such a
    /// context is taken from the evaluations, unless `onContextSet` brings it first.
    private func adopt(_ next: ContextSnapshot) {
        if adoption?.identity == next.identity { return }
        adoption?.task.cancel()
        let run = session
        adoption = (next.identity, later(options.adoptAfter, options.clock) { [weak self] in
            guard let self else { return }
            self.locked {
                if run == self.session, self.context.identity != next.identity { self.change(next) {} }
            }
        })
    }

    private func evaluate<T>(
        _ key: String, _ fallback: T, _ context: EvaluationContext?, _ convert: (JSONValue) -> T?
    ) throws -> ProviderEvaluation<T> {
        let values = try values(for: context)
        return try resolve(values.flags, key, fallback, cached: values.cached, convert: convert)
    }

    public func getBooleanEvaluation(key: String, defaultValue: Bool, context: EvaluationContext?) throws
        -> ProviderEvaluation<Bool>
    {
        try evaluate(key, defaultValue, context, Convert.boolean)
    }

    public func getStringEvaluation(key: String, defaultValue: String, context: EvaluationContext?) throws
        -> ProviderEvaluation<String>
    {
        try evaluate(key, defaultValue, context, Convert.string)
    }

    public func getIntegerEvaluation(key: String, defaultValue: Int64, context: EvaluationContext?) throws
        -> ProviderEvaluation<Int64>
    {
        try evaluate(key, defaultValue, context, Convert.integer)
    }

    public func getDoubleEvaluation(key: String, defaultValue: Double, context: EvaluationContext?) throws
        -> ProviderEvaluation<Double>
    {
        try evaluate(key, defaultValue, context, Convert.double)
    }

    public func getObjectEvaluation(key: String, defaultValue: Value, context: EvaluationContext?) throws
        -> ProviderEvaluation<Value>
    {
        try evaluate(key, defaultValue, context, Convert.structure)
    }

    // MARK: - Exposure and tracking

    /// What `client.track()` records, for the user of the targeting key.
    public func track(key: String, context: (any EvaluationContext)?, details: (any TrackingEventDetails)?) throws {
        let targetingKey = context?.getTargetingKey() ?? ""
        guard !targetingKey.isEmpty, let collector = locked({ collector }) else { return }
        collector.record(TrackedEvent(
            name: key, targetingKey: targetingKey, value: details?.getValue() ?? 1,
            fields: (details?.asMap() ?? [:]).mapValues { JSONValue($0) }))
    }

    fileprivate func expose<T>(_ context: HookContext<T>, _ details: FlagEvaluationDetails<T>) {
        let targetingKey = context.ctx?.getTargetingKey() ?? ""
        guard !targetingKey.isEmpty, let variant = details.variant, let collector = locked({ collector }) else { return }
        var values: [String: JSONValue] = [:]
        for (name, value) in details.flagMetadata {
            switch value {
            case .boolean(let flag): values[name] = .bool(flag)
            case .string(let text): values[name] = .string(text)
            case .integer(let number): values[name] = .int(number)
            case .double(let number): values[name] = .double(number)
            }
        }
        collector.record(Exposure(
            flag: details.flagKey, variant: variant, targetingKey: targetingKey, metadata: values,
            context: ContextSnapshot(context.ctx).json))
    }
}

private struct ExposureHook: Hook {
    // One hook for all types of flags.
    typealias HookValue = Bool

    weak var provider: BiatecFeatureProvider?

    func supportsFlagValueType(flagValueType: FlagValueType) -> Bool { true }

    func after<HookValue>(ctx: HookContext<HookValue>, details: FlagEvaluationDetails<HookValue>, hints: [String: Any]) {
        provider?.expose(ctx, details)
    }
}
