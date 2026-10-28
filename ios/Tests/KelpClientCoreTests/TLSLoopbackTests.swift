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
/// memory, never into a keychain. The TLS policy refuses server certificates valid for more than
/// 825 days, so these run from 2026-10-01 to 2029-01-03. To make new ones, for each of right and wrong:
///   openssl req -x509 -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -nodes -keyout k.pem -out c.pem \
///     -subj "/CN=kelp.local" -addext "subjectAltName=DNS:kelp.local" -addext "extendedKeyUsage=serverAuth" \
///     -addext "keyUsage=digitalSignature" -not_before <start>000000Z -not_after <start + 825 days>000000Z
///   openssl pkcs12 -export -inkey k.pem -in c.pem -out c.p12 -passout pass:kelp-test
/// and paste `base64 -i c.p12` below.
struct TestIdentity {
    static let expires = Date(timeIntervalSince1970: 1862092800) // 2029-01-03T00:00:00Z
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
        // Fail loudly, not skip, so expired fixtures are replaced rather than silently testing nothing.
        guard Date() < expires.addingTimeInterval(-86400) else { XCTFail("the test certificates expire on 2029-01-03; make new ones"); throw ClientError.tlsRejected }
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
        "MIIERAIBAzCCA/IGCSqGSIb3DQEHAaCCA+MEggPfMIID2zCCAooGCSqGSIb3DQEHBqCCAnswggJ3AgEAMIICcAYJKoZIhvcNAQcBMF8GCSqGSIb3" +
        "DQEFDTBSMDEGCSqGSIb3DQEFDDAkBBBvZFspt/BHPW8I5xwbxQqtAgIIADAMBggqhkiG9w0CCQUAMB0GCWCGSAFlAwQBKgQQpL6AOTL3m4PIBNcX" +
        "SOsyNICCAgCTiJWR5nfMT1uXoRA7mStuRNkv3ftXUjuc5ODDx3oI9cKWANYNeUwR1hnU/pWebgS0zacp9LL3AMgC9FKFwwCgvAkMa80HMm+cygFt" +
        "XhQrJAJUQvAggHPFGEKooaatV4HGPVqk81jojX+oWGRqOYvdDptqQu96cBngQEmu0jtMa9O6E7NS6uCcOwqw7r+IfTjUSQPw8KQxVcMTW8HTe3sf" +
        "EuvpZp1Puw0aeA1dXlOMwUPAQTPvir97PeqbE2SfOLMVVwcYfkBIeavKD/PbcTdaRBsxGzc1eVXw7y/75ZHhDBekANpz88dF/A8VdeOxWJBkb0wy" +
        "Xm7hYDTh8Y8bLg+mleESHnZ0LhYFNO3hWu+igSWWUVn74p2JimjbRkFE3vabQGCCZHtRrKvLE+bwJb3KhBRSU2po56ocO0tQhYVVPUqMwXs6dHkc" +
        "uWajEwD/4zUkUrBuqJOGD0ClHU9Z/i+HaxHdp2NGQiyOGj8P7my2485RvmhHHMWDNBu/ZSgcwfTGhQMZLUoHD/2Uyh3AxCVHxHl8QuEey2rzMlpZ" +
        "6CUmSjDn5rsGKywmPNsL8/JZMuNBDUKokeT45dV60+OwGDsTuK05lbhbeT3qVsv/2lcn9wWK2Piu8DPw5s3FvoHg1VILBijDRRce9X1rWdLuAtEs" +
        "1+/MOaU1is63JqBp924sdTCCAUkGCSqGSIb3DQEHAaCCAToEggE2MIIBMjCCAS4GCyqGSIb3DQEMCgECoIH3MIH0MF8GCSqGSIb3DQEFDTBSMDEG" +
        "CSqGSIb3DQEFDDAkBBARVtPkAfpXH307B5TKFLMUAgIIADAMBggqhkiG9w0CCQUAMB0GCWCGSAFlAwQBKgQQwRpmgMmc4REkE4CHYl+a3wSBkOwG" +
        "B3Eru27QjLwv7UqIQqe/NRrsEGLTxQImTiF1ySO0UeRjbSBhHvWIEPShGyb/aiNvfUfMM2plFdIcIRVDRouKWI3FlZ8v7up88Ulzninlmt2Zgwdz" +
        "bG8apUXBD6mxE0pzNFL3h13abuF5tsCE69HbOUO4BCWBSoh7yd+0PlGjhWBG2voh4MzYAx4y2nD16DElMCMGCSqGSIb3DQEJFTEWBBSx7YpQTDuw" +
        "bDa38DHfO/DCmFO8JjBJMDEwDQYJYIZIAWUDBAIBBQAEILW3ZJ93SGFS39SNf3j2DYgKwaF5538TBhODsFYPYwqKBBDT4tShXVZ4WQm56Z0KCpYE" +
        "AgIIAA=="
    private static let wrongP12 =
        "MIIERAIBAzCCA/IGCSqGSIb3DQEHAaCCA+MEggPfMIID2zCCAooGCSqGSIb3DQEHBqCCAnswggJ3AgEAMIICcAYJKoZIhvcNAQcBMF8GCSqGSIb3" +
        "DQEFDTBSMDEGCSqGSIb3DQEFDDAkBBCx15BhJmNqZjry5yP30ItjAgIIADAMBggqhkiG9w0CCQUAMB0GCWCGSAFlAwQBKgQQNU6y4LPBjWyn8B3i" +
        "y+nzYoCCAgChicKfVPBXWYOp3tiEiZEw1ZchDnj7QXeNgimhyx5Oqg0lsP4iBbCZoY+nu64Qzx98Yfqi0dh7OaalOPVmyc/Vs37GJUV5NceC/mkw" +
        "Mw8TuRaG/IkmoltJfLkLLBpsBi8tG2AGOsm5LzyeIM8F6gRXf0UnNmTx+ghtaC4E+32FdEpNAir6z5rnpKNcxqXn8Ub+0u1bx7dJ+brT3fV/fWlH" +
        "lqQMzlM3GwHL4uvhZZSkJ5p5d5yI68745khfdt4CIBGBHbHnmxRJYjJBm/hXZkF6nXyeCrJ6HAjh8BqEbh08Q8jxTBPw03IdamoyCyItKoGUIr63" +
        "6hwnMQrwN21ZF3Foyd/jFCEHPp/D/r4UNPcKEcllUXUsW7N7wRX+e2aZ6miTqkn1FRKiyUnRfmm3Him6AnqaAdpKzR66iWoNCNl37MrrIiMBtXs/" +
        "pUeTOuJJ3rhWBTC9OXLG+hPk5dGoolukT0STGGdbUI/8gaNkDvIl50/OB6omG1YqBIQAuDQw/t6ToGrbAShJMcm8vF1QT3RhijsTtMeSI5utRi0/" +
        "NXJPZylfxwGBynLyYl1WWcw6SCW7fBYhJhTT9ld9sltqPtwSuW338RKFidLo7uk04ZBzzKPY5Mg0sJ7S4b1bAaAxNPaflygQ/DT6gcUhaJH+xiln" +
        "CG0duzS+YKHif3KsMEEdTzCCAUkGCSqGSIb3DQEHAaCCAToEggE2MIIBMjCCAS4GCyqGSIb3DQEMCgECoIH3MIH0MF8GCSqGSIb3DQEFDTBSMDEG" +
        "CSqGSIb3DQEFDDAkBBDX4NsUTG006SxKo3IrY+rWAgIIADAMBggqhkiG9w0CCQUAMB0GCWCGSAFlAwQBKgQQaiu8W7gWK9oS2U0pT+ElgQSBkJyb" +
        "kmB2BljbbbtzIyXvpCRhFYJ3J/XJyXTIIuVknUXPHx+a//PcLcbb7IXEtoHqH/RefokdKoTRpYWeyNJ6MxDTfdD15uFoJP75FsWrapG5PA4wHKL1" +
        "geA4DnMEikd16In6az61AqdkmJrhVqA6xwhYsCj3Re0rWhoshpA9obM/HtajbH2tZpxbr/BMbsWyDjElMCMGCSqGSIb3DQEJFTEWBBSEuWFW0Pkt" +
        "Y5ds/CmwuefK02NfHTBJMDEwDQYJYIZIAWUDBAIBBQAEIIK6+TAtGxXdQQhBEXTNcVle4y5lRPEglr9Pdw0kPP3iBBAzhNOzqQ/abEKok2ynQzZl" +
        "AgIIAA=="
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
