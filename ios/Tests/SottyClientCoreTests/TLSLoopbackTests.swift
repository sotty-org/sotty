#if os(macOS)
import XCTest
import Network
import Security
import CryptoKit
@testable import SottyClientCore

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

/// Two throwaway self-signed identities for sotty.local, made for these tests only and imported into
/// memory, never into a keychain. They have the shape of the certificate the Mac generates: a P-256
/// key, only the sotty.local name as an extension, valid from 1975-01-01 to 4096-01-01. Pairings last
/// for years on that shape, and it passes the client's TLS check only because of its early start
/// date: a certificate starting today is refused if it spans more than 825 days or lacks the server
/// extended key usage. If a later OS applies those rules to older certificates too, these tests fail
/// first. To make new ones, for each of right and wrong:
///   openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout k.pem -out c.pem \
///     -subj "/CN=sotty.local" -not_before 19750101000000Z -not_after 40960101000000Z \
///     -config <(printf '[req]\ndistinguished_name=dn\nx509_extensions=ext\n[dn]\n[ext]\nsubjectAltName=DNS:sotty.local\n')
///   openssl pkcs12 -export -inkey k.pem -in c.pem -out c.p12 -passout pass:sotty-test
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
        let options = [kSecImportExportPassphrase: "sotty-test", kSecImportToMemoryOnly: kCFBooleanTrue!] as CFDictionary
        guard SecPKCS12Import(Data(base64Encoded: base64)! as CFData, options, &items) == errSecSuccess,
              let first = (items as? [[String: Any]])?.first, let value = first[kSecImportItemIdentity as String] else { throw ClientError.invalidPairing }
        let identity = value as! SecIdentity
        var certificate: SecCertificate?
        guard SecIdentityCopyCertificate(identity, &certificate) == errSecSuccess, let certificate else { throw ClientError.invalidPairing }
        return TestIdentity(identity: identity, certificate: certificate)
    }
    private static let rightP12 =
        "MIID9AIBAzCCA6IGCSqGSIb3DQEHAaCCA5MEggOPMIIDizCCAjoGCSqGSIb3DQEHBqCCAiswggInAgEAMIICIAYJKoZIhvcNAQcBMF8GCSqGSIb3" +
        "DQEFDTBSMDEGCSqGSIb3DQEFDDAkBBDEl/jmNO5MkSAMhOsL2NG4AgIIADAMBggqhkiG9w0CCQUAMB0GCWCGSAFlAwQBKgQQNOhu9DDLEu2Ro8LO" +
        "FrE5KoCCAbDIb0gfqMbE3OSmpKREoWoxR3C71a6lNhJYqp5tDHaeLqMCWuWD4I/JNZfao9XXgFX5ZHxJxLNdR8prln5qBwK9TecKrDfHXOP0VVrs" +
        "iHEQZ7eov2mkWr1yP8UxICPE7UXeKYGZx4uJg+Me54cFluOAnmq6V21x8MhHJLSQ1G2vy0Z03r2YQs1XhqQUb7LmnpoB6Dzs5bWfqLls8SnyFYEB" +
        "FCd2LmTQNrsbW8/RrcZbSJpggtac3kfr+CYjfh+0HEa/zpn4YnOGbuk1k/CBrJNmuoC0fTjOi6BEURFX0yZ3z04ALmyHmQZvRSDUBLtuNYTIBqjn" +
        "q04kFNoyk+lofzxMNXRe6HCFLwcLbW93N722thz4GMi2ByH/qCMh3zn/ubYj7c3QPQZ5EEixadLXUKQymaVYbpiEpsUI1n2vd64lXIvUEovd5A2F" +
        "Wg7kWJ/Sry6gcesOrjnZLgxu0Y487WhjasrL24GmcVOaV1JJAwVIYd1Fgqsi3d4ocyjNFhWBGv5moyQURKVpF3cX2qnDfi3qYmMX4YrjYDQrtxuw" +
        "h6uKM4mZaHgiQNfAe6N4I0NGnqcwggFJBgkqhkiG9w0BBwGgggE6BIIBNjCCATIwggEuBgsqhkiG9w0BDAoBAqCB9zCB9DBfBgkqhkiG9w0BBQ0w" +
        "UjAxBgkqhkiG9w0BBQwwJAQQnEHlUUBJF4zWYB3LxI4K0wICCAAwDAYIKoZIhvcNAgkFADAdBglghkgBZQMEASoEENQKMqJUO/nOXJG2CHLjNeAE" +
        "gZDQDM6lk9xGTUlZdCEP+EicUpnV5tRhclPPIhr/XB4Gu3azNDDX3ZDB7RA8Xzs5YhOnuQt3yeIehO7zUW/G0sUwTfp7V23/wEXLlWFn6lwMw8zg" +
        "b2Ez7j5SCWKHXYKBQNUV1yE2i03XyYMBwzz723VwjXzHEIDHOvzTWJV+4518IGnzCaprX1PPlmjM/rN1nesxJTAjBgkqhkiG9w0BCRUxFgQU//0p" +
        "hlX3SzTR5twYBs2OQUF3rpswSTAxMA0GCWCGSAFlAwQCAQUABCDSabVHmpMY29HD2DUc/DLJy556DWPLpM20VhnDHMkGuQQQMupu1uyi6diwGcRU" +
        "XNnvzgICCAA="
    private static let wrongP12 =
        "MIID9AIBAzCCA6IGCSqGSIb3DQEHAaCCA5MEggOPMIIDizCCAjoGCSqGSIb3DQEHBqCCAiswggInAgEAMIICIAYJKoZIhvcNAQcBMF8GCSqGSIb3" +
        "DQEFDTBSMDEGCSqGSIb3DQEFDDAkBBCXGhdTjSvS+cRrHTCa8Y0QAgIIADAMBggqhkiG9w0CCQUAMB0GCWCGSAFlAwQBKgQQ8++RQM7fUtF/CGA1" +
        "/mrCd4CCAbAvoNNVMmteQCtwazltCSfrptTgEq5i0iluDTN8eKh/sNukYILyHIJ5G5mlV7+nHyhuYzp+D2dkUAvyNDrUnK94n6kkNFDvp+INgiJX" +
        "HQlYA5t+LOM7klC4RSFhpdasARvLP8WrlzmMlaWUhULnr3/YPJMcvs79S2lKn8k2szHYdXXAXEUyUic4dXXtt/fKeQrhDDPAKBDWhGOXK07+/c6u" +
        "TXnBr7ex9RPs4v9rUkZA/jAhT7ybgXhmwvzN+gsuygPzWENrwFSh5ypRSIXG7YQuk44SaZLxt5bDZB8ljdLYFAX1u3Pwt6JNd0gfOdZ6XciY9WGd" +
        "p3wIu54fDt8uVPtSir5rQjUwtnQ5Z8hLAM6tTPXaBKZIw9YqgQQUk6MjREriUsFefou4Vp1wELckfKK6yYYR/YR6a9RV4l3MKx4yUhdCh/5IK7D7" +
        "LkFFLSgYtAO1FwK6xuSFa9YE5N4jisFguzrA+w9koeOfKLM6qPSRXYiMWFsiqdmLbCiDl7RIiOM0LgQlaRdiWVKpDqHz5agnKqXLJ2quufRaATKx" +
        "pXZ1BdYToPKnNg1eDcVq68873qEwggFJBgkqhkiG9w0BBwGgggE6BIIBNjCCATIwggEuBgsqhkiG9w0BDAoBAqCB9zCB9DBfBgkqhkiG9w0BBQ0w" +
        "UjAxBgkqhkiG9w0BBQwwJAQQn+et3ez9DaORGQrryu7t/QICCAAwDAYIKoZIhvcNAgkFADAdBglghkgBZQMEASoEED5ZVflCp47w4hJ2sxwE3agE" +
        "gZDb2SJ8/bjNNfJHsoJtWLrc0pN23dDt3q1MSyeQQA6L2ZVs/TNqhlpLL7WgedxQc/0h73PP8cZETe7Hv/yxgXu1VO/6VW3Qsaq9JALRR31aHFXZ" +
        "gexE/+KyepAzFFccN++mcoB25fPPii1a3cXEGsmitx0XkBPUihEKKh/4FPAYBedrm1LL3ZbvhqG0ngLEnwUxJTAjBgkqhkiG9w0BCRUxFgQU8mom" +
        "Ya2XDIJGmbHALuKFsfnCk5wwSTAxMA0GCWCGSAFlAwQCAQUABCA5DmQ7oiMFz2Mc0Vk2nXM5xHMWAV5qQV7jUsYxxw0BMAQQYpEuXcqT0LJ2huFu" +
        "BgOtXgICCAA="
}

/// A TLS 1.3 listener on 127.0.0.1 that records what the client did.
final class TLSServer: @unchecked Sendable {
    private let listener: NWListener
    private let queue = DispatchQueue(label: "sotty.test.tls-server")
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
    private let queue = DispatchQueue(label: "sotty.test.stall-server")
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
