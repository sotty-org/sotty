#if os(macOS)
import XCTest
import Network
import Security
import CryptoKit
@testable import KelpClientCore

/// Real TLS over loopback: a listener on 127.0.0.1 presents a test certificate, and the client
/// connects through the same transport the app uses. No traffic leaves the machine.
@MainActor final class TLSLoopbackTests: XCTestCase {
    private let fast = DialTiming(attempt: 0.3, deadline: 2)

    func testTheRightCertificateConnectsAndSendsHello() async throws {
        let server = try await TLSServer.start(identity: try TestIdentity.right())
        defer { server.stop() }
        let backend = DirectBackend { [fast] in TLSTransport(pairing: $0, reached: ReachedAddresses(), timing: fast, callback: $1) }
        backend.connect(try pairing(host: "127.0.0.1", port: server.port, fingerprint: try TestIdentity.right().fingerprint))
        defer { backend.disconnect() }
        try await until { server.frameTypes.contains("hello") }
        XCTAssertTrue(server.handshakeCompleted, "the control proves the test sees a completed handshake")
    }

    /// The token must never reach a server whose certificate is not the paired one, and the
    /// handshake itself must be refused rather than completed and then dropped.
    func testAWrongCertificateIsRefusedBeforeAnythingIsSent() async throws {
        let server = try await TLSServer.start(identity: try TestIdentity.wrong())
        defer { server.stop() }
        let backend = DirectBackend { [fast] in TLSTransport(pairing: $0, reached: ReachedAddresses(), timing: fast, callback: $1) }
        backend.connect(try pairing(host: "127.0.0.1", port: server.port, fingerprint: try TestIdentity.right().fingerprint))
        defer { backend.disconnect() }
        try await until { backend.error != nil }
        XCTAssertEqual(backend.error, ClientError.tlsRejected.localizedDescription)
        try await Task.sleep(nanoseconds: 300_000_000)
        XCTAssertGreaterThan(server.connections, 0, "the client did reach the server")
        XCTAssertEqual(server.receivedBytes, 0, "no hello, no token")
        XCTAssertFalse(server.handshakeCompleted, "the client rejects the certificate during the handshake")
    }

    /// The Mac makes this device wait longer after each refused handshake, and that wait would also
    /// hold back the connection from a new pairing code, so a mismatch is never retried on its own.
    func testAMismatchIsNotRetriedUntilTheUserConnectsAgain() async throws {
        let server = try await TLSServer.start(identity: try TestIdentity.wrong())
        defer { server.stop() }
        let backend = DirectBackend { [fast] in TLSTransport(pairing: $0, reached: ReachedAddresses(), timing: fast, callback: $1) }
        let stale = try pairing(host: "127.0.0.1", port: server.port, fingerprint: try TestIdentity.right().fingerprint)
        backend.connect(stale)
        defer { backend.disconnect() }
        try await until { backend.failure != nil }
        XCTAssertEqual(backend.failure, .tlsRejected)
        XCTAssertEqual(server.connections, 1)
        backend.clearError()
        try await Task.sleep(nanoseconds: 1_500_000_000)
        XCTAssertEqual(server.connections, 1, "nothing connects again on its own")
        XCTAssertEqual(backend.phase, .disconnected)
        XCTAssertEqual(backend.failure, .tlsRejected, "dismissing the message keeps the reason for the tab screen")

        backend.connect(stale) // Reconnect
        XCTAssertNil(backend.failure)
        try await until { backend.failure != nil }
        XCTAssertEqual(server.connections, 2)
        backend.disconnect()
        XCTAssertNil(backend.failure, "a disconnect the user chose has no failure to report")
    }

    func testAFallbackAddressIsUsedAndRemembered() async throws {
        let identity = try TestIdentity.right()
        let server = try await TLSServer.start(identity: identity)
        defer { server.stop() }
        let reached = ReachedAddresses()
        let backend = DirectBackend { [fast] in TLSTransport(pairing: $0, reached: reached, timing: fast, callback: $1) }
        // The listener is on IPv4 loopback only, so the IPv6 host is refused and the address is used.
        backend.connect(try pairing(host: "::1", port: server.port, fingerprint: identity.fingerprint, addresses: ["127.0.0.1"]))
        defer { backend.disconnect() }
        try await until { server.frameTypes.contains("hello") }
        XCTAssertEqual(reached.address(for: identity.fingerprint), "127.0.0.1")
    }

    func testClosingStopsTheRemainingAddresses() async throws {
        let stall = try await StallServer.start()
        defer { stall.stop() }
        var events: [TLSTransport.Event] = []
        let transport = TLSTransport(pairing: try pairing(host: "127.0.0.1", port: stall.port, fingerprint: String(repeating: "a", count: 64),
                                                          addresses: ["localhost"]),
                                     reached: ReachedAddresses(), timing: fast) { event in DispatchQueue.main.async { events.append(event) } }
        transport.start()
        try await until { stall.connections == 1 }
        transport.close()
        try await until { stall.ended == 1 }
        try await Task.sleep(nanoseconds: 800_000_000)
        XCTAssertEqual(stall.connections, 1, "no address is tried after close")
        XCTAssertEqual(events.count, 1)
    }

    private func pairing(host: String, port: UInt16, fingerprint: String, addresses: [String]? = nil) throws -> Pairing {
        var json: [String: Any] = ["version": 2, "host": host, "port": Int(port), "fingerprint": fingerprint, "token": String(repeating: "b", count: 64)]
        if let addresses { json["addresses"] = addresses }
        return try Pairing(data: JSONSerialization.data(withJSONObject: json))
    }

    private func until(timeout: TimeInterval = 5, _ condition: () -> Bool, file: StaticString = #filePath, line: UInt = #line) async throws {
        let end = Date().addingTimeInterval(timeout)
        while !condition() {
            guard Date() < end else { XCTFail("timed out", file: file, line: line); return }
            try await Task.sleep(nanoseconds: 10_000_000)
        }
    }
}

final class NetworkAttemptTrustTests: XCTestCase {
    func testTheTrustCheckAcceptsOnlyThePairedCertificate() throws {
        let right = try TestIdentity.right(), wrong = try TestIdentity.wrong()
        XCTAssertTrue(NetworkAttempt.trusts(try right.trust(), fingerprint: right.fingerprint))
        XCTAssertFalse(NetworkAttempt.trusts(try wrong.trust(), fingerprint: right.fingerprint))
        XCTAssertFalse(NetworkAttempt.trusts(try right.trust(), fingerprint: String(repeating: "0", count: 64)))
    }
}

/// Two throwaway self-signed identities for kelp.local, made for these tests only and imported into
/// memory, never into a keychain. They have the shape of the certificate the Mac generates: a P-256
/// key, only the kelp.local name as an extension, valid from 1975-01-01 to 4096-01-01. Pairings last
/// for years on that shape, and it passes the client's TLS check only because of its early start
/// date: a certificate starting today is refused if it spans more than 825 days or lacks the server
/// extended key usage. If a later OS applies those rules to older certificates too, these tests fail
/// first. To make new ones, for each of right and wrong:
///   openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout k.pem -out c.pem \
///     -subj "/CN=kelp.local" -not_before 19750101000000Z -not_after 40960101000000Z \
///     -config <(printf '[req]\ndistinguished_name=dn\nx509_extensions=ext\n[dn]\n[ext]\nsubjectAltName=DNS:kelp.local\n')
///   openssl pkcs12 -export -inkey k.pem -in c.pem -out c.p12 -passout pass:kelp-test
/// and paste `base64 -i c.p12` below.
struct TestIdentity {
    let identity: SecIdentity
    let certificate: SecCertificate
    var fingerprint: String {
        SHA256.hash(data: SecCertificateCopyData(certificate) as Data).map { String(format: "%02x", $0) }.joined()
    }
    func trust() throws -> SecTrust {
        var trust: SecTrust?
        guard SecTrustCreateWithCertificates(certificate, SecPolicyCreateBasicX509(), &trust) == errSecSuccess, let trust else { throw ClientError.tlsRejected }
        return trust
    }
    static func right() throws -> TestIdentity { try load(rightP12) }
    static func wrong() throws -> TestIdentity { try load(wrongP12) }
    private static func load(_ base64: String) throws -> TestIdentity {
        guard #available(macOS 15, *) else { throw XCTSkip("in-memory PKCS#12 import needs macOS 15") }
        var items: CFArray?
        let options = [kSecImportExportPassphrase: "kelp-test", kSecImportToMemoryOnly: kCFBooleanTrue!] as CFDictionary
        guard SecPKCS12Import(Data(base64Encoded: base64)! as CFData, options, &items) == errSecSuccess,
              let first = (items as? [[String: Any]])?.first, let value = first[kSecImportItemIdentity as String] else { throw ClientError.invalidPairing }
        let identity = value as! SecIdentity
        var certificate: SecCertificate?
        guard SecIdentityCopyCertificate(identity, &certificate) == errSecSuccess, let certificate else { throw ClientError.invalidPairing }
        return TestIdentity(identity: identity, certificate: certificate)
    }
    private static let rightP12 =
        "MIID9AIBAzCCA6IGCSqGSIb3DQEHAaCCA5MEggOPMIIDizCCAjoGCSqGSIb3DQEHBqCCAiswggInAgEAMIICIAYJKoZIhvcNAQcBMF8GCSqGSIb3" +
        "DQEFDTBSMDEGCSqGSIb3DQEFDDAkBBD1l0JkuKdy4z+MaZjfPB/8AgIIADAMBggqhkiG9w0CCQUAMB0GCWCGSAFlAwQBKgQQ8foGSn+nc3AmKSNY" +
        "AzpeY4CCAbBBp0xhwjLEpG6iWBV/ySrDEcv6+V4uVsE7WlmvqF0cQgv+NdUhXkVBU4lLzTTHy3f+G7uCxKWs5u5+rWvF9IEFF/0IQaCem7CMFpLr" +
        "l3pcqhEmD2ptX0StW/V3paNuhmXujcfvjFJY2G45y9mpQ8joaCamlfaiDUSC6AgEQR+JSs9gdIDNmEBxT0ckG7BDj4YAEuWu6xHoxjc36n4H/50v" +
        "ztIp1kwNp0yxjGg7c+8o3VWjZ+gXa+4Ym2bX3WVqVfmByidDjIz2f5xXBJozY+AQAHuB1dYqmY5fBIQemfRSOHUHJPS17nX25tNCGMszbeLjo+uO" +
        "ltwfpChgM0qSGm6PHflHCU6Var0Jp2ZaJbrQBliJIWgcORPSaLKH0ScOxEwseK3g+rFscsGU4H7aZO7CT/kEChjFS19roLHdRTyPnBVMcRyCc54K" +
        "7s+49hakyfhAofRoMl7gqu+5xu4N8ZHYPydkMiBQmw6kd5rgFk3SEuPswTJ/9mnpCyM25tzAl4NsLvzDyjIzzdRMvSq1uOwL7bJeqfJwNYn5LRju" +
        "lmWzu3xnbd9TcNPb3JcpNNRw8PIwggFJBgkqhkiG9w0BBwGgggE6BIIBNjCCATIwggEuBgsqhkiG9w0BDAoBAqCB9zCB9DBfBgkqhkiG9w0BBQ0w" +
        "UjAxBgkqhkiG9w0BBQwwJAQQ4DC15PjR3wNI1blQiuZNCgICCAAwDAYIKoZIhvcNAgkFADAdBglghkgBZQMEASoEEGdQLb/6uxJUPti6ctj7G84E" +
        "gZAn4EzBtTUoU7abYXufpsZvK8UzLRjWdxOcbIiyNm77+trS1j/g32M6JVKUL3/ooyFL2T+SA3inAt5dGxRhpctihlS4zVKpmKD4qMUXrTJIpjAQ" +
        "QrYQVmzXU1DY0NR50+duFYrJtXxBs6+AyHyAPfBu1ZmFMAbmUdKu51FO3qGlkTFQzrfZw5lVCG+lm+5R8UIxJTAjBgkqhkiG9w0BCRUxFgQUdWnN" +
        "C17zmoBjTdA7qgFoMo3gOpQwSTAxMA0GCWCGSAFlAwQCAQUABCBIb/6pFOXQFbWiZYONMfVBVVm95OgtkGmArMdZv7vCswQQfQlnIj8SGBXlb7xC" +
        "4PfUEgICCAA="
    private static let wrongP12 =
        "MIID9AIBAzCCA6IGCSqGSIb3DQEHAaCCA5MEggOPMIIDizCCAjoGCSqGSIb3DQEHBqCCAiswggInAgEAMIICIAYJKoZIhvcNAQcBMF8GCSqGSIb3" +
        "DQEFDTBSMDEGCSqGSIb3DQEFDDAkBBD9kONRQZS3d+EHXgZrZsgOAgIIADAMBggqhkiG9w0CCQUAMB0GCWCGSAFlAwQBKgQQ/aAX7tq7r0iZhKyR" +
        "dOsc8YCCAbBB8z034hZIcVsJ2ZWkU3FNsHsZfP9+aNI6F0RJZ/dGHG67QifGa/LIzZ6gwO+aAeD8614Rc+6eAAqwcKEGv4R2YUq4LNpxtcDRGnUt" +
        "ejKD0013wDMyhybDemZhF0Bth443+fk0+0Z7A3pfIsXtraNCJvHxZxP2RjL4ndKjHZzp3FeHvlkrQqkCf4mJ7Fd7phuIKISbYh4nTMiZA6XPPG6f" +
        "hV7q8dsCVsIuLMMyviECkArLyskz2g3yrb+Tn1RUp6JamA1XG/HrI7AQnnwjd1fE7SSgU3JxceBD3MzniTBSX7o0FrpdsOgwVYk6f17lwL5yiKwD" +
        "A9/p7NG6ZMM2EHqAZFSI+4ajnffi5tPXcs3Ay1c68kpxvpdpMnJVpVkXsESGDH0cJcEzgmWSa40VkPngcT4AfC1uT7e2mbyUQKNyYaDxZ8KW2VqH" +
        "QTnRK6I/keQxcu62cXpBr9zTcbuKOeB8MKfozCBLBhg5tyKXsk/9NNnA2wGQz5vSxAXKsIeAhmF2R4PukhKsnf0d07UvIEHaKy5Dd/J07X8+J1IC" +
        "Jsl8xsYAMxlwwGNyDgFZiy3VdiwwggFJBgkqhkiG9w0BBwGgggE6BIIBNjCCATIwggEuBgsqhkiG9w0BDAoBAqCB9zCB9DBfBgkqhkiG9w0BBQ0w" +
        "UjAxBgkqhkiG9w0BBQwwJAQQ0xiInQT5t9Jj8ZKwJOZySAICCAAwDAYIKoZIhvcNAgkFADAdBglghkgBZQMEASoEEPtOcScYwCQ5vBfmRPnLm4EE" +
        "gZC5LI399xgTKFOsiNkRBMEByo9anSI5zGxxwW2w++2YmdR+LMvwg5Rv585eZg2Aeq+IHVJ8EBRLMkfkGcKS7GY8blf0kyHPF6RtMbr5JomQVxm/" +
        "z026RGlAFZOU66D/9yvNu5awhkGtpRHL07pOa7g3vDsvIuxn+V0ynu4XgfsH8JjDDA2iGuDYThcsdGKYizkxJTAjBgkqhkiG9w0BCRUxFgQUhXYn" +
        "vEk7JRJB0OegNWP5IIqgdckwSTAxMA0GCWCGSAFlAwQCAQUABCBCHeRZKqUQbvQVAND/YFzyuMA80G1ryYjCK2nUpVXuEgQQhYFLSGvz/ubyuYi7" +
        "/t6NKwICCAA="
}

/// A TLS 1.3 listener on 127.0.0.1 that records what the client did.
final class TLSServer: @unchecked Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "kelp.test.tls-server")
    private let lock = NSLock()
    private var _connections = 0, _bytes = 0, _ready = false, _types: [String] = [], buffer = Data()
    private var accepted: [NWConnection] = []
    var connections: Int { lock.withLock { _connections } }
    var receivedBytes: Int { lock.withLock { _bytes } }
    var handshakeCompleted: Bool { lock.withLock { _ready } }
    var frameTypes: [String] { lock.withLock { _types } }
    var port: UInt16 { listener.port?.rawValue ?? 0 }

    private init(identity: TestIdentity) throws {
        let tls = NWProtocolTLS.Options()
        sec_protocol_options_set_min_tls_protocol_version(tls.securityProtocolOptions, .TLSv13)
        sec_protocol_options_set_local_identity(tls.securityProtocolOptions, sec_identity_create(identity.identity)!)
        let parameters = NWParameters(tls: tls)
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        listener = try NWListener(using: parameters)
    }

    static func start(identity: TestIdentity) async throws -> TLSServer {
        let server = try TLSServer(identity: identity)
        try await server.run()
        return server
    }

    private func run() async throws {
        listener.newConnectionHandler = { [weak self] connection in self?.accept(connection) }
        try await listener.ready(on: queue)
    }

    private func accept(_ connection: NWConnection) {
        lock.withLock { _connections += 1; accepted.append(connection) }
        connection.stateUpdateHandler = { [weak self] state in
            if case .ready = state { self?.lock.withLock { self?._ready = true } }
        }
        connection.start(queue: queue)
        receive(on: connection)
    }

    private func receive(on connection: NWConnection) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] data, _, complete, error in
            guard let self else { return }
            if let data { self.lock.withLock { self._bytes += data.count; self.buffer.append(data); self.parseFrames() } }
            if !complete && error == nil { self.receive(on: connection) }
        }
    }

    /// Keeps only each frame's request type; the frames carry the test token.
    private func parseFrames() {
        while buffer.count >= 4 {
            let length = Int(buffer.prefix(4).reduce(0) { $0 << 8 | UInt32($1) })
            guard buffer.count >= 4 + length else { return }
            let body = buffer.dropFirst(4).prefix(length)
            buffer = Data(buffer.dropFirst(4 + length))
            if let object = try? JSONSerialization.jsonObject(with: body) as? [String: Any], let type = object["type"] as? String { _types.append(type) }
        }
    }

    func stop() {
        listener.cancel()
        lock.withLock { accepted.forEach { $0.cancel() } }
    }
}

/// Accepts TCP connections on 127.0.0.1 and never answers, like a host whose TLS never completes.
final class StallServer: @unchecked Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "kelp.test.stall-server")
    private let lock = NSLock()
    private var accepted: [NWConnection] = []
    private var _ended = 0
    var connections: Int { lock.withLock { accepted.count } }
    /// Connections the client closed; a connection left open after close() never counts here.
    var ended: Int { lock.withLock { _ended } }
    var port: UInt16 { listener.port?.rawValue ?? 0 }

    private init() throws {
        let parameters = NWParameters.tcp
        parameters.requiredLocalEndpoint = .hostPort(host: "127.0.0.1", port: .any)
        listener = try NWListener(using: parameters)
    }

    static func start() async throws -> StallServer {
        let server = try StallServer()
        server.listener.newConnectionHandler = { [weak server] connection in
            guard let server else { return }
            server.lock.withLock { server.accepted.append(connection) }
            connection.start(queue: server.queue)
            server.waitForEnd(of: connection)
        }
        try await server.listener.ready(on: server.queue)
        return server
    }

    private func waitForEnd(of connection: NWConnection) {
        connection.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] _, _, complete, error in
            guard let self else { return }
            if complete || error != nil { self.lock.withLock { self._ended += 1 } } else { self.waitForEnd(of: connection) }
        }
    }

    func stop() {
        listener.cancel()
        lock.withLock { accepted.forEach { $0.cancel() } }
    }
}

extension NWListener {
    /// Starts the listener and returns once it is listening. Its handler runs on `queue` only.
    func ready(on queue: DispatchQueue) async throws {
        try await withCheckedThrowingContinuation { (done: CheckedContinuation<Void, Error>) in
            stateUpdateHandler = { [weak self] state in
                switch state {
                case .ready: self?.stateUpdateHandler = nil; done.resume()
                case .failed(let error): self?.stateUpdateHandler = nil; done.resume(throwing: error)
                default: break
                }
            }
            start(queue: queue)
        }
    }
}
#endif
