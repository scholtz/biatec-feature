import Foundation
#if canImport(Glibc)
    import Glibc
#else
    import Darwin
#endif

struct ServerRequest {
    var method: String
    var path: String
    var query: [String: String]
    /// Names in lower case.
    var headers: [String: String]
    var body: Data
}

/// A connection that stays open after its first answer.
final class Connection: @unchecked Sendable {
    let descriptor: Int32
    private let lock = NSLock()
    private var open = true

    init(_ descriptor: Int32) { self.descriptor = descriptor }

    func write(_ text: String) {
        lock.lock()
        defer { lock.unlock() }
        guard open else { return }
        var bytes = Array(text.utf8)
        var sent = 0
        while sent < bytes.count {
            let count = bytes.withUnsafeMutableBytes { buffer in
                #if canImport(Glibc)
                    send(descriptor, buffer.baseAddress! + sent, buffer.count - sent, Int32(MSG_NOSIGNAL))
                #else
                    send(descriptor, buffer.baseAddress! + sent, buffer.count - sent, 0)
                #endif
            }
            if count <= 0 { return }
            sent += count
        }
    }

    func close() {
        lock.lock()
        defer { lock.unlock() }
        guard open else { return }
        open = false
        shutdown(descriptor, Int32(SHUT_RDWR))
        #if canImport(Glibc)
            _ = Glibc.close(descriptor)
        #else
            _ = Darwin.close(descriptor)
        #endif
    }
}

struct ServerResponse {
    var status: Int
    var headers: [String: String] = [:]
    var body = Data()
    /// The connection is kept and handed over.
    var stream: ((Connection) -> Void)?
}

/// Enough of HTTP/1.1 for the tests: one request for each connection.
final class Server: @unchecked Sendable {
    private let lock = NSLock()
    private var listener: Int32 = -1
    private var connections: [Connection] = []
    private(set) var port: UInt16 = 0
    var handler: (ServerRequest) -> ServerResponse = { _ in ServerResponse(status: 404) }

    var url: URL { URL(string: "http://127.0.0.1:\(port)")! }

    func start() {
        #if canImport(Glibc)
            let descriptor = socket(AF_INET, Int32(SOCK_STREAM.rawValue), 0)
        #else
            let descriptor = socket(AF_INET, SOCK_STREAM, 0)
        #endif
        var yes: Int32 = 1
        setsockopt(descriptor, SOL_SOCKET, SO_REUSEADDR, &yes, socklen_t(MemoryLayout<Int32>.size))
        var address = sockaddr_in()
        address.sin_family = sa_family_t(AF_INET)
        address.sin_port = port.bigEndian
        address.sin_addr.s_addr = inet_addr("127.0.0.1")
        var length = socklen_t(MemoryLayout<sockaddr_in>.size)
        let bound = withUnsafeMutablePointer(to: &address) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(descriptor, $0, length) }
        }
        precondition(bound == 0, "cannot bind port \(port)")
        precondition(listen(descriptor, 64) == 0)
        _ = withUnsafeMutablePointer(to: &address) { pointer in
            pointer.withMemoryRebound(to: sockaddr.self, capacity: 1) { getsockname(descriptor, $0, &length) }
        }
        port = UInt16(bigEndian: address.sin_port)
        listener = descriptor
        Thread.detachNewThread { [weak self] in
            while true {
                let client = accept(descriptor, nil, nil)
                if client < 0 { return }
                #if !canImport(Glibc)
                    var on: Int32 = 1
                    setsockopt(client, SOL_SOCKET, SO_NOSIGPIPE, &on, socklen_t(MemoryLayout<Int32>.size))
                #endif
                guard let self else { return }
                let connection = Connection(client)
                self.lock.lock()
                let listening = self.listener == descriptor
                if listening { self.connections.append(connection) }
                self.lock.unlock()
                if !listening {
                    connection.close()
                    continue
                }
                Thread.detachNewThread { self.serve(connection) }
            }
        }
    }

    var isRunning: Bool {
        lock.lock()
        defer { lock.unlock() }
        return listener >= 0
    }

    func stop() {
        lock.lock()
        let descriptor = listener
        listener = -1
        let open = connections
        connections = []
        lock.unlock()
        if descriptor >= 0 {
            shutdown(descriptor, Int32(SHUT_RDWR))
            #if canImport(Glibc)
                _ = Glibc.close(descriptor)
            #else
                _ = Darwin.close(descriptor)
            #endif
        }
        open.forEach { $0.close() }
    }

    private func serve(_ connection: Connection) {
        guard let request = read(connection.descriptor) else { return connection.close() }
        let response = handler(request)
        var head = "HTTP/1.1 \(response.status) Status\r\nConnection: close\r\n"
        for (name, value) in response.headers { head += "\(name): \(value)\r\n" }
        if let stream = response.stream {
            connection.write(head + "\r\n")
            stream(connection)
            return
        }
        head += "Content-Length: \(response.body.count)\r\n\r\n"
        connection.write(head + String(decoding: response.body, as: UTF8.self))
        connection.close()
    }

    private func read(_ descriptor: Int32) -> ServerRequest? {
        var data = Data()
        var buffer = [UInt8](repeating: 0, count: 4096)
        let end = Data("\r\n\r\n".utf8)
        func receive() -> Bool {
            let count = buffer.withUnsafeMutableBytes { recv(descriptor, $0.baseAddress, $0.count, 0) }
            if count <= 0 { return false }
            data.append(contentsOf: buffer[0..<count])
            return true
        }
        while data.range(of: end) == nil { if !receive() { return nil } }
        let split = data.range(of: end)!
        let lines = String(decoding: data[..<split.lowerBound], as: UTF8.self).components(separatedBy: "\r\n")
        let first = lines[0].split(separator: " ").map(String.init)
        var headers: [String: String] = [:]
        for line in lines.dropFirst() {
            let parts = line.split(separator: ":", maxSplits: 1).map(String.init)
            if parts.count == 2 { headers[parts[0].lowercased()] = parts[1].trimmingCharacters(in: .whitespaces) }
        }
        var body = Data(data[split.upperBound...])
        let length = Int(headers["content-length"] ?? "0") ?? 0
        data = Data()
        while body.count < length {
            if !receive() { return nil }
            body.append(data)
            data = Data()
        }
        let url = URLComponents(string: "http://host" + first[1])!
        let query = Dictionary((url.queryItems ?? []).map { ($0.name, $0.value ?? "") }) { _, last in last }
        return ServerRequest(method: first[0], path: url.path, query: query, headers: headers, body: body)
    }
}
