import Foundation
import OpenFeature
import XCTest

#if canImport(FoundationNetworking)
    import FoundationNetworking
#endif
import BiatecFeatureProvider

/// Notes the status of every request.
private final class Watching: HTTPTransport, @unchecked Sendable {
    private let inner = URLSessionTransport()
    private let lock = NSLock()
    private var _seen: [(path: String, status: Int)] = []

    var seen: [(path: String, status: Int)] {
        lock.lock()
        defer { lock.unlock() }
        return _seen
    }

    private func note(_ request: URLRequest, _ status: Int) {
        lock.lock()
        _seen.append((request.url?.path ?? "", status))
        lock.unlock()
    }

    func send(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        let (data, response) = try await inner.send(request)
        note(request, response.statusCode)
        return (data, response)
    }

    func stream(_ request: URLRequest) -> AsyncThrowingStream<StreamPart, Error> {
        let parts = inner.stream(request)
        return AsyncThrowingStream { continuation in
            let task = Task {
                do {
                    for try await part in parts {
                        if case .response(let response) = part { self.note(request, response.statusCode) }
                        continuation.yield(part)
                    }
                    continuation.finish()
                } catch {
                    continuation.finish(throwing: error)
                }
            }
            continuation.onTermination = { _ in task.cancel() }
        }
    }
}

/// A session of the administrator on the control plane.
private struct Admin {
    let base: String
    var cookie = ""
    let transport = URLSessionTransport(configuration: {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.httpShouldSetCookies = false
        return configuration
    }())

    @discardableResult
    func call(_ method: String, _ path: String, _ body: String? = nil) async throws -> (Data, HTTPURLResponse) {
        var request = URLRequest(url: URL(string: base + "/api/v1" + path)!)
        request.httpMethod = method
        request.httpBody = body.map { Data($0.utf8) }
        request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        request.setValue("e2e", forHTTPHeaderField: "X-Biatec-Client")
        if !cookie.isEmpty { request.setValue(cookie, forHTTPHeaderField: "Cookie") }
        let (data, response) = try await transport.send(request)
        XCTAssertLessThan(response.statusCode, 300, "\(method) \(path): \(String(decoding: data, as: UTF8.self))")
        return (data, response)
    }

    func configure(_ project: String, _ flag: String, _ config: String) async throws {
        let (data, _) = try await call("GET", "/projects/\(project)/flags/\(flag)")
        let answer = try JSONSerialization.jsonObject(with: data) as! [String: Any]
        let environments = answer["environments"] as! [String: Any]
        let version = (environments["development"] as! [String: Any])["version"] as! Int
        try await call("PUT", "/projects/\(project)/flags/\(flag)/environments/development?version=\(version)", config)
    }
}

/// The provider against the real edge. It runs when `BIATEC_CONTROL_URL`, `BIATEC_EDGE_URL` and
/// `BIATEC_ADMIN_PASSWORD` are set, for example for the all-in-one image (see the README).
final class RealEdgeTests: XCTestCase {
    func testAgainstTheRealEdge() async throws {
        let environment = ProcessInfo.processInfo.environment
        guard let control = environment["BIATEC_CONTROL_URL"], !control.isEmpty,
            let edge = environment["BIATEC_EDGE_URL"], let password = environment["BIATEC_ADMIN_PASSWORD"]
        else { throw XCTSkip("no real edge: BIATEC_CONTROL_URL is not set") }

        var admin = Admin(base: control)
        let (_, login) = try await admin.call(
            "POST", "/auth/login", "{\"username\":\"admin\",\"password\":\"\(password)\",\"method\":\"local\"}")
        admin.cookie = String(login.value(forHTTPHeaderField: "Set-Cookie")!.split(separator: ";")[0])

        let project = "swift-\(Int(Date().timeIntervalSince1970))"
        try await admin.call("POST", "/projects", "{\"key\":\"\(project)\",\"name\":\"\(project)\"}")
        for flag in [
            "{\"key\":\"text\",\"type\":\"string\",\"variants\":{\"a\":\"A\",\"b\":\"B\"},\"client_visible\":true}",
            "{\"key\":\"off\",\"type\":\"boolean\",\"client_visible\":true}",
            "{\"key\":\"hidden\",\"type\":\"boolean\"}",
        ] {
            try await admin.call("POST", "/projects/\(project)/flags", flag)
        }
        let (data, _) = try await admin.call(
            "POST", "/projects/\(project)/sdk-keys", "{\"environment\":\"development\",\"kind\":\"client\",\"name\":\"swift\"}")
        let key = (try JSONSerialization.jsonObject(with: data) as! [String: Any])["key"] as! String
        try await admin.configure(
            project, "text",
            "{\"enabled\":true,\"fallthrough\":{\"variant\":\"a\"},\"rules\":[{\"conditions\":[{\"attribute\":\"plan\",\"operator\":\"one_of\",\"values\":[\"pro\"]}],\"serve\":{\"variant\":\"b\"}}]}")

        let transport = Watching()
        var options = BiatecFeatureOptions(baseURL: URL(string: edge)!, clientKey: key)
        options.cache = nil
        options.transport = transport
        let provider = BiatecFeatureProvider(options: options)
        let api = OpenFeatureAPI()
        let client = api.getClient()
        // The edge may need a moment until it knows the key.
        var tries = 0
        repeat {
            await api.setProviderAndWait(provider: provider, initialContext: ImmutableContext(targetingKey: "u"))
            if api.getProviderStatus() == .ready, client.getValue(key: "text", defaultValue: "z") == "A" { break }
            tries += 1
            await api.clearProviderAndWait()
            try await Task.sleep(nanoseconds: 500_000_000)
        } while tries < 40

        let text = client.getDetails(key: "text", defaultValue: "z")
        XCTAssertEqual(text.value, "A")
        XCTAssertEqual(text.variant, "a")
        XCTAssertNil(text.errorCode)
        let off = client.getDetails(key: "off", defaultValue: true)
        XCTAssertEqual(off.value, true)
        XCTAssertEqual(off.reason, "DISABLED")
        XCTAssertEqual(client.getDetails(key: "hidden", defaultValue: true).errorCode, .flagNotFound)

        await api.setEvaluationContextAndWait(
            evaluationContext: ImmutableContext(
                targetingKey: "u", structure: ImmutableStructure(attributes: ["plan": .string("pro")])))
        XCTAssertEqual(client.getValue(key: "text", defaultValue: "z"), "B")
        XCTAssertEqual(client.getDetails(key: "text", defaultValue: "z").reason, "TARGETING_MATCH")

        // A live change arrives by the stream.
        try await until("the stream") { transport.seen.contains { $0.path.hasSuffix("/ofrep/v1/stream") && $0.status == 200 } }
        try await admin.configure(project, "off", "{\"enabled\":true,\"fallthrough\":{\"variant\":\"on\"}}")
        try await until("the change", 30) { client.getValue(key: "off", defaultValue: false) == true }
        XCTAssertEqual(api.getProviderStatus(), .ready)

        client.track(
            key: "purchase",
            details: ImmutableTrackingEventDetails(
                value: 49.9, structure: ImmutableStructure(attributes: ["currency": .string("EUR")])))
        await provider.flush()
        XCTAssertEqual(transport.seen.last { $0.path.hasSuffix("/v1/events") }?.status, 202)

        // The same values are confirmed with the ETag.
        await api.setEvaluationContextAndWait(
            evaluationContext: ImmutableContext(
                targetingKey: "u", structure: ImmutableStructure(attributes: ["plan": .string("pro")])))
        XCTAssertTrue(transport.seen.contains { $0.status == 304 })
        await api.shutdownAndWait()
    }
}
