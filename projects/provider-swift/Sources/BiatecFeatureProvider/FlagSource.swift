import Foundation
import OpenFeature
#if canImport(FoundationNetworking)
    import FoundationNetworking
#endif

/// One flag in the answer of a bulk evaluation.
public struct Flag: Codable, Equatable, Sendable {
    public var key: String
    public var value: JSONValue?
    public var variant: String?
    public var reason: String?
    public var metadata: [String: JSONValue]?
    public var errorCode: String?
    public var errorDetails: String?

    public init(
        key: String, value: JSONValue? = nil, variant: String? = nil, reason: String? = nil,
        metadata: [String: JSONValue]? = nil, errorCode: String? = nil, errorDetails: String? = nil
    ) {
        self.key = key
        self.value = value
        self.variant = variant
        self.reason = reason
        self.metadata = metadata
        self.errorCode = errorCode
        self.errorDetails = errorDetails
    }
}

/// All values of one context.
public struct FlagSet: Equatable, Sendable {
    public var flags: [Flag]
    public var etag: String?
    public var metadata: [String: JSONValue]
    /// Address of the change stream.
    public var stream: URL?

    public init(flags: [Flag], etag: String? = nil, metadata: [String: JSONValue] = [:], stream: URL? = nil) {
        self.flags = flags
        self.etag = etag
        self.metadata = metadata
        self.stream = stream
    }
}

/// What the source of the flags answers, or nothing new.
public enum FlagAnswer: Equatable, Sendable {
    case unchanged
    case changed(FlagSet)
}

/// A request that did not give flags, and what to do about it.
public struct FlagFailure: Error, Equatable {
    public var message: String
    public var code: ErrorCode
    /// Whether the same request may succeed later.
    public var retryable: Bool
    /// Milliseconds that the edge asks to wait.
    public var retryAfter: Int?
    /// Nothing was sent, because the time that the edge asked for has not passed.
    var deferred = false

    public init(_ message: String, code: ErrorCode = .general, retryable: Bool = true, retryAfter: Int? = nil) {
        self.message = message
        self.code = code
        self.retryable = retryable
        self.retryAfter = retryAfter
    }

    /// The key is not valid: nothing will help.
    var fatal: Bool { code == .providerFatal }
}

/// Where the values come from. The default is the edge, over OFREP.
public protocol FlagSource: Sendable {
    /// All values of a context. Throws a `FlagFailure`.
    ///
    /// - Parameters:
    ///   - context: The context, as a JSON object.
    ///   - etag: Of the values that are held.
    ///   - query: What a change event said, for a replica of the edge that is behind.
    func fetch(context: JSONValue, etag: String?, query: [String: String]) async throws -> FlagAnswer
}

private let maxRetryAfter = 3_600_000

/// `Retry-After` in seconds or as a date, in milliseconds.
func retryAfter(_ response: HTTPURLResponse, now: Date) -> Int? {
    guard let text = response.value(forHTTPHeaderField: "Retry-After")?.trimmingCharacters(in: .whitespaces), !text.isEmpty
    else { return nil }
    if text.allSatisfy(\.isASCII), text.allSatisfy(\.isNumber) {
        return Int(min(Double(text)! * 1000, Double(maxRetryAfter)))
    }
    let format = DateFormatter()
    format.locale = Locale(identifier: "en_US_POSIX")
    format.timeZone = TimeZone(secondsFromGMT: 0)
    format.dateFormat = "EEE, dd MMM yyyy HH:mm:ss zzz"
    guard let date = format.date(from: text) else { return nil }
    return Int(min(Double(maxRetryAfter), max(0, date.timeIntervalSince(now) * 1000)))
}

/// A bulk evaluation over OFREP.
struct OFREPSource: FlagSource {
    let baseURL: URL
    let key: String
    let timeout: Int
    let transport: HTTPTransport
    let clock: ProviderClock

    private struct Body: Decodable {
        struct Stream: Decodable {
            struct Endpoint: Decodable {
                var origin: String?
                var requestUri: String?
            }
            var type: String?
            var url: String?
            var endpoint: Endpoint?
        }
        var flags: [Entry]?
        var metadata: [String: JSONValue]?
        var eventStreams: [Stream]?
        var errorCode: String?
        var errorDetails: String?

        /// An entry that cannot be read is left out, not the whole answer.
        struct Entry: Decodable {
            var flag: Flag?
            init(from decoder: Decoder) throws { flag = try? Flag(from: decoder) }
        }
    }

    func fetch(context: JSONValue, etag: String?, query: [String: String]) async throws -> FlagAnswer {
        var address = baseURL.absoluteString
        while address.hasSuffix("/") { address.removeLast() }
        var parts = URLComponents(string: address + "/ofrep/v1/evaluate/flags")!
        if !query.isEmpty { parts.queryItems = query.sorted { $0.key < $1.key }.map { URLQueryItem(name: $0.key, value: $0.value) } }
        guard let body = JSONValue.object(["context": context]).compact() else {
            throw FlagFailure("the context cannot be sent", code: .invalidContext, retryable: false)
        }
        var request = URLRequest(url: parts.url!, timeoutInterval: Double(timeout) / 1000)
        request.httpMethod = "POST"
        request.httpBody = Data(body.utf8)
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue("Bearer \(key)", forHTTPHeaderField: "Authorization")
        if let etag { request.setValue(etag, forHTTPHeaderField: "If-None-Match") }

        let data: Data
        let response: HTTPURLResponse
        do {
            (data, response) = try await transport.send(request)
        } catch {
            throw FlagFailure("the edge cannot be reached: \(error.localizedDescription)")
        }
        if response.statusCode == 304 { return .unchanged }
        let answer = try? JSONDecoder().decode(Body.self, from: data)
        if (200..<300).contains(response.statusCode), let answer, let flags = answer.flags {
            return .changed(FlagSet(
                flags: flags.compactMap(\.flag),
                etag: response.value(forHTTPHeaderField: "ETag"),
                metadata: answer.metadata ?? [:],
                stream: stream(of: answer.eventStreams ?? [])
            ))
        }
        let detail = answer?.errorDetails ?? "the edge answered \(response.statusCode)"
        switch response.statusCode {
        case 401, 403:
            throw FlagFailure("the edge refuses this key: \(detail)", code: .providerFatal, retryable: false)
        case 400:
            throw FlagFailure(detail, code: errorCode(answer?.errorCode), retryable: false)
        default:
            throw FlagFailure(detail, retryAfter: retryAfter(response, now: clock.now))
        }
    }

    /// The address of the change stream that the edge advertises to client keys.
    private func stream(of streams: [Body.Stream]) -> URL? {
        for stream in streams where stream.type == "sse" {
            if let url = stream.url.flatMap({ URL(string: $0) }), url.scheme != nil { return url }
            guard var uri = stream.endpoint?.requestUri else { continue }
            if let origin = stream.endpoint?.origin.flatMap({ URL(string: $0) }) {
                return URL(string: uri, relativeTo: origin)?.absoluteURL
            }
            // A proxy that serves the edge under a path does not tell the edge, so the path is kept.
            var prefix = baseURL.path
            while prefix.hasSuffix("/") { prefix.removeLast() }
            if uri.hasPrefix("/"), !uri.hasPrefix(prefix + "/") { uri = prefix + uri }
            return URL(string: uri, relativeTo: baseURL)?.absoluteURL
        }
        return nil
    }
}

/// The error codes of OFREP and of the SDK.
func errorCode(_ text: String?) -> ErrorCode {
    switch text {
    case "PROVIDER_NOT_READY": return .providerNotReady
    case "FLAG_NOT_FOUND": return .flagNotFound
    case "PARSE_ERROR": return .parseError
    case "TYPE_MISMATCH": return .typeMismatch
    case "TARGETING_KEY_MISSING": return .targetingKeyMissing
    case "INVALID_CONTEXT": return .invalidContext
    case "PROVIDER_FATAL": return .providerFatal
    default: return .general
    }
}
