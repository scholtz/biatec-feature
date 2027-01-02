import Foundation
#if canImport(FoundationNetworking)
    import FoundationNetworking
#endif

/// A flag with a running experiment was evaluated.
public struct Exposure: Sendable {
    public var flag: String
    public var variant: String
    public var targetingKey: String
    public var metadata: [String: JSONValue]
    /// The context, as a JSON object.
    public var context: JSONValue
}

/// Something that an experiment measures.
public struct TrackedEvent: Sendable {
    public var name: String
    public var targetingKey: String
    public var value: Double
    /// Custom fields of the event. They can hold personal data, and are not hashed.
    public var fields: [String: JSONValue]
}

/// Where exposures and tracked events go. The default sends them to `/v1/events` of the edge.
public protocol EventCollector: Sendable {
    func record(_ exposure: Exposure)
    func record(_ event: TrackedEvent)
    /// Delivers what is queued.
    func flush() async
    /// Delivers what is left and stops.
    func close() async
}

/// The limits of section 8 of docs/PROVIDERS.md, the same as those of the edge.
private enum Limit {
    static let batch = 1000
    static let queue = 10_000
    static let value = 1e15
    static let context = 8_192
    static let name = 100
    static let fields = 20
    static let depth = 5
    static let fieldBytes = 2_048
    static let request = 200_000
    /// The edge checks each event with a context, and a request has a limit for that.
    static let checked = 50
    static let contexts = 1_000
    static let tries = 3
}

/// Collects experiment data in the background. Errors never reach the application; undelivered
/// events are kept up to a limit.
public final class EdgeEventCollector: EventCollector, @unchecked Sendable {
    private struct Item {
        /// The order in which events were recorded.
        var order: Int
        var json: String
        var checked: Bool
    }

    private let url: URL
    private let key: String
    private let timeout: Int
    private let transport: HTTPTransport
    private let clock: ProviderClock

    private let lock = NSLock()
    private var exposures: [Item] = []
    private var metrics: [Item] = []
    private var seen: Set<String> = []
    private var tries: [String: Int] = [:]
    private var queuedContexts = 0
    private var order = 0
    private var timer: Task<Void, Never>?
    /// Deliveries one after the other: a metric must not overtake the exposure before it.
    private var delivery: Task<Void, Never>?
    private var delivering = 0
    private var dropped = 0
    private var droppedFields = 0

    /// Events whose context was too large, so that no exposure was sent.
    public var droppedExposures: Int { locked { dropped } }
    /// Tracked events that were sent without their custom fields, because those were beyond the limits.
    public var droppedFieldSets: Int { locked { droppedFields } }

    public init(
        baseURL: URL, key: String, flushInterval: Int = 5000, timeout: Int = 10_000,
        transport: HTTPTransport = URLSessionTransport(), clock: ProviderClock = SystemClock()
    ) {
        url = baseURL.appendingPathComponent("v1/events")
        self.key = trimmedKey(key)
        self.timeout = timeout
        self.transport = transport
        self.clock = clock
        timer = Task { [weak self] in
            while !Task.isCancelled {
                do { try await clock.sleep(milliseconds: flushInterval) } catch { return }
                guard let self else { return }
                // A tick does nothing while a delivery is on its way.
                if self.locked({ self.delivering == 0 }) { await self.flush() }
            }
        }
    }

    deinit { timer?.cancel() }

    private func locked<T>(_ run: () -> T) -> T {
        lock.lock()
        defer { lock.unlock() }
        return run()
    }

    public func record(_ exposure: Exposure) {
        guard !exposure.targetingKey.isEmpty, !exposure.variant.isEmpty else { return }
        // The edge has decided if the answer says so. Otherwise it decides on the context.
        let experiment = exposure.metadata["experiment"].flatMap { $0 == .null || $0 == .bool(false) || $0 == .string("") ? nil : $0 }
        guard experiment != nil || exposure.metadata["biatecExposure"] == .bool(true) else { return }
        // Reported once for each thing that is measured.
        let measured = experiment ?? exposure.metadata["biatecMeasurement"] ?? .null
        guard let base = JSONValue.array([
            .string(exposure.flag), .string(exposure.variant), .string(exposure.targetingKey), measured,
        ]).compact() else { return }
        var members: [String: JSONValue] = [
            "flag": .string(exposure.flag), "variant": .string(exposure.variant), "targetingKey": .string(exposure.targetingKey),
        ]
        locked {
            var id = base
            if experiment == nil {
                if tries[base, default: 0] >= Limit.tries || queuedContexts >= Limit.contexts { return }
                guard let text = exposure.context.compact(), text.utf8.count <= Limit.context else {
                    dropped += 1
                    return
                }
                members["context"] = exposure.context
                id += text
            }
            // A full queue takes nothing, and the exposure is not remembered as reported.
            guard !seen.contains(id), exposures.count < Limit.queue, let json = JSONValue.object(members).compact() else { return }
            if experiment == nil {
                if tries.count >= Limit.queue { tries = [:] }
                tries[base, default: 0] += 1
                queuedContexts += 1
            }
            if seen.count >= Limit.queue { seen = [] }
            seen.insert(id)
            exposures.append(Item(order: order, json: json, checked: experiment == nil))
            order += 1
        }
    }

    public func record(_ event: TrackedEvent) {
        let name = event.name
        guard !event.targetingKey.isEmpty, !name.isEmpty, !name.contains("\0"), name.utf8.count <= Limit.name,
            event.value.isFinite, abs(event.value) <= Limit.value
        else { return }
        var members: [String: JSONValue] = [
            "name": .string(name), "targetingKey": .string(event.targetingKey), "value": .double(event.value),
        ]
        locked {
            if !event.fields.isEmpty {
                let fields = JSONValue.object(event.fields)
                if event.fields.count <= Limit.fields, Self.within(fields, depth: 1), let text = fields.compact(),
                    text.utf8.count <= Limit.fieldBytes
                {
                    members["fields"] = fields
                } else {
                    droppedFields += 1
                }
            }
            guard metrics.count < Limit.queue, let json = JSONValue.object(members).compact() else { return }
            metrics.append(Item(order: order, json: json, checked: false))
            order += 1
        }
    }

    private static func within(_ value: JSONValue, depth: Int) -> Bool {
        switch value {
        case .string(let text): return !text.contains("\0")
        case .array(let list): return depth <= Limit.depth && list.allSatisfy { within($0, depth: depth + 1) }
        case .object(let members):
            return depth <= Limit.depth && members.allSatisfy { name, item in
                !name.contains("\0") && name.utf8.count <= Limit.name && within(item, depth: depth + 1)
            }
        default: return true
        }
    }

    public func flush() async {
        let run: Task<Void, Never> = locked {
            delivering += 1
            let previous = delivery
            let next = Task {
                await previous?.value
                while await self.deliver() {}
                self.locked { self.delivering -= 1 }
            }
            delivery = next
            return next
        }
        await run.value
    }

    public func close() async {
        timer?.cancel()
        await flush()
    }

    /// Takes events from the front of a queue, as many as one request may have, and only those
    /// that were recorded before `limit`.
    private static func take(_ queue: inout [Item], events: inout Int, bytes: inout Int, checked: inout Int, limit: Int) -> [Item] {
        var count = 0
        while count < queue.count, count < events, queue[count].order < limit {
            let size = queue[count].json.utf8.count + 1
            let cost = queue[count].checked ? 1 : 0
            // One event always fits, whatever its size.
            if (bytes < size || checked < cost) && count > 0 { break }
            bytes -= size
            checked -= cost
            count += 1
        }
        events -= count
        let taken = Array(queue.prefix(count))
        queue.removeFirst(count)
        return taken
    }

    /// One request. Tells whether there is more to send right after it.
    private func deliver() async -> Bool {
        let (sent, measured): ([Item], [Item]) = locked {
            var events = Limit.batch, bytes = Limit.request, checked = Limit.checked
            let first = Self.take(&exposures, events: &events, bytes: &bytes, checked: &checked, limit: .max)
            // The edge counts what a person does after the exposure of that person. So a metric
            // waits until all exposures that were recorded before it are sent.
            let second = Self.take(
                &metrics, events: &events, bytes: &bytes, checked: &checked, limit: exposures.first?.order ?? .max)
            queuedContexts -= first.filter(\.checked).count
            return (first, second)
        }
        if sent.isEmpty && measured.isEmpty { return false }
        let body = "{\"exposures\":[\(sent.map(\.json).joined(separator: ","))],\"metrics\":[\(measured.map(\.json).joined(separator: ","))]}"
        var request = URLRequest(url: url, timeoutInterval: Double(timeout) / 1000)
        request.httpMethod = "POST"
        request.httpBody = Data(body.utf8)
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue("Bearer \(key)", forHTTPHeaderField: "Authorization")
        if let (_, response) = try? await transport.send(request), response.statusCode < 500, response.statusCode != 429 {
            return locked { !exposures.isEmpty || !metrics.isEmpty }
        }
        locked {
            queuedContexts += sent.filter(\.checked).count
            exposures.insert(contentsOf: sent, at: 0)
            metrics.insert(contentsOf: measured, at: 0)
        }
        return false
    }
}
