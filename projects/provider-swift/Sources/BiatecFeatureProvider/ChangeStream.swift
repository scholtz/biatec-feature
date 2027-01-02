import Foundation
#if canImport(FoundationNetworking)
    import FoundationNetworking
#endif

/// One event of `/ofrep/v1/stream`: fetch the values again.
struct Change: Equatable {
    var query: [String: String] = [:]

    func merged(_ other: Change?) -> Change {
        Change(query: query.merging(other?.query ?? [:]) { _, new in new })
    }
}

struct StreamListener: Sendable {
    /// The first event of a connection has arrived.
    var open: @Sendable () -> Void
    /// The stream is lost. It connects again by itself.
    var down: @Sendable () -> Void
    /// The edge refuses the key of the stream.
    var refused: @Sendable () -> Void
    var change: @Sendable (Change) -> Void
}

/// Server-sent events of the edge.
final class ChangeStream: @unchecked Sendable {
    private static let maxDelay = 60_000
    /// A connection that stayed this long has worked, also without an event.
    private static let lasting = 30.0

    let url: URL
    private var task: Task<Void, Never>?

    init(
        url: URL, transport: HTTPTransport, clock: ProviderClock, idle: Int, delay: Int,
        lastEventId: String?, listener: StreamListener
    ) {
        self.url = url
        task = Task {
            var reader = Reader(lastEventId: lastEventId)
            var attempt = 0
            while !Task.isCancelled {
                var request = URLRequest(url: url, timeoutInterval: Double(idle) / 1000)
                request.setValue("text/event-stream", forHTTPHeaderField: "Accept")
                if let id = reader.lastEventId { request.setValue(id, forHTTPHeaderField: "Last-Event-ID") }
                var asked = 0
                var since: Date?
                var opened = false
                reader.reset()
                do {
                    for try await part in transport.stream(request) {
                        if Task.isCancelled { return }
                        switch part {
                        case .response(let response):
                            // Anything else, such as the page of a proxy, is no stream.
                            if response.statusCode != 200
                                || response.value(forHTTPHeaderField: "Content-Type")?.hasPrefix("text/event-stream") != true
                            {
                                if response.statusCode == 401 || response.statusCode == 403 { listener.refused() }
                                asked = retryAfter(response, now: clock.now) ?? 0
                            } else {
                                since = clock.now
                            }
                        case .data(let data):
                            guard since != nil else { continue }
                            for event in reader.read(data) {
                                attempt = 0
                                if !opened { listener.open() }
                                opened = true
                                // Other types are for later versions of the protocol.
                                if event["type"]?.string == "refetchEvaluation" { listener.change(Self.change(event)) }
                            }
                        }
                        if since == nil { break }
                    }
                } catch {
                    // The connection is lost, handled below.
                }
                if Task.isCancelled { return }
                if let since, clock.now.timeIntervalSince(since) >= Self.lasting { attempt = 0 }
                listener.down()
                let backoff = min(Self.maxDelay, delay << min(attempt, 16))
                attempt += 1
                // All devices lose the edge at the same moment, so they do not come back together.
                // Never sooner than that, also when the edge says 0.
                let pause = max(asked, Int(Double(backoff) * Double.random(in: 0.5...1)))
                do { try await clock.sleep(milliseconds: pause) } catch { return }
            }
        }
    }

    func close() {
        task?.cancel()
    }

    private static func change(_ event: [String: JSONValue]) -> Change {
        var change = Change()
        for (from, to) in [("etag", "flagConfigEtag"), ("lastModified", "flagConfigLastModified")] {
            switch event[from] {
            case .string(let text): change.query[to] = text
            case .int(let number): change.query[to] = String(number)
            default: break
            }
        }
        return change
    }

    /// Lines to events. Lines end with CR, LF or both.
    struct Reader {
        var lastEventId: String?
        private var line: [UInt8] = []
        private var data: [String] = []
        private var afterReturn = false

        init(lastEventId: String? = nil) { self.lastEventId = lastEventId }

        mutating func reset() {
            line = []
            data = []
            afterReturn = false
        }

        mutating func read(_ bytes: Data) -> [[String: JSONValue]] {
            var events: [[String: JSONValue]] = []
            for byte in bytes {
                if byte == 10, afterReturn {
                    afterReturn = false
                    continue
                }
                afterReturn = byte == 13
                guard byte == 10 || byte == 13 else {
                    line.append(byte)
                    continue
                }
                let text = String(decoding: line, as: UTF8.self)
                line = []
                if text.isEmpty {
                    if !data.isEmpty,
                        let event = try? JSONDecoder().decode(
                            [String: JSONValue].self, from: Data(data.joined(separator: "\n").utf8))
                    {
                        events.append(event)
                    }
                    data = []
                    continue
                }
                let colon = text.firstIndex(of: ":")
                let field = colon.map { String(text[..<$0]) } ?? text
                var value = colon.map { String(text[text.index(after: $0)...]) } ?? ""
                if value.hasPrefix(" ") { value.removeFirst() }
                if field == "data" { data.append(value) } else if field == "id" { lastEventId = value }
            }
            return events
        }
    }
}
