import Foundation
import Network
import Security
import CryptoKit

/// All mutable transport state lives on queue; callbacks are delivered there in wire order.
public final class TLSTransport: @unchecked Sendable {
    public enum Event { case ready, message(ServerMessage), closed(ClientError) }
    private let pairing: Pairing
    private let queue = DispatchQueue(label: "sotty.direct.tls")
    private let callback: (Event) -> Void
    private var connection: NWConnection?
    private var decoder = FrameDecoder()
    private var pending: [Data] = []
    private var pendingBytes = 0
    private var writing = false
    private var closed = false
    private var verified = false
    private var dialer: AddressDialer<NetworkAttempt>?
    private let reached: ReachedAddresses
    private let timing: DialTiming
    private var writeGeneration: UInt64 = 0
    /// The addresses each Mac was reached at, shared by every connection in this run of the app.
    public static let reachedAddresses = ReachedAddresses()
    public init(pairing: Pairing, reached: ReachedAddresses = TLSTransport.reachedAddresses, timing: DialTiming = .standard,
                callback: @escaping (Event) -> Void) {
        self.pairing = pairing; self.reached = reached; self.timing = timing; self.callback = callback
    }
    public func start() { queue.async { self.startOnQueue() } }
    public func close() { queue.async { self.finish(.disconnected) } }
    public func send(_ request: ClientRequest) {
        queue.async {
            guard !self.closed, self.verified else { self.finish(.disconnected); return }
            do {
                let frame = try FrameDecoder.encode(request)
                guard self.pending.count < 64, self.pendingBytes + frame.count <= 1024 * 1024 else { self.finish(.queueFull); return }
                self.pending.append(frame); self.pendingBytes += frame.count
                self.writeNext()
            } catch { self.finish(.invalidFrame) }
        }
    }
    private func startOnQueue() {
        guard dialer == nil, connection == nil, !closed else { return }
        do { try pairing.validate() } catch { finish(.invalidPairing); return }
        guard let port = NWEndpoint.Port(rawValue: pairing.port) else { finish(.invalidPairing); return }
        let pairing = pairing, queue = queue, reached = reached
        DialTrace.shared.reset("order: " + pairing.dialOrder(preferring: reached.address(for: pairing.fingerprint)).joined(separator: ", "))
        let dialer = AddressDialer<NetworkAttempt>(
            addresses: pairing.dialOrder(preferring: reached.address(for: pairing.fingerprint)), timing: timing,
            schedule: { delay, work in queue.asyncAfter(deadline: .now() + delay, execute: work) },
            makeAttempt: { address, events in
                NetworkAttempt(host: address, port: port, fingerprint: pairing.fingerprint, queue: queue, events: events)
            },
            completion: { [weak self] result in
                guard let self, !self.closed else { return }
                self.dialer = nil
                switch result {
                case .success(let (address, attempt)):
                    reached.record(address, for: pairing.fingerprint)
                    self.established(attempt.connection)
                case .failure(let error): self.finish(error)
                }
            })
        self.dialer = dialer
        dialer.start()
    }
    private func established(_ conn: NWConnection) {
        connection = conn
        verified = true
        conn.stateUpdateHandler = { [weak self] state in
            guard let self, !self.closed else { return }
            switch state {
            case .failed, .cancelled: self.finish(.disconnected)
            default: break
            }
        }
        callback(.ready); receive()
    }
    private func receive() {
        guard !closed else { return }
        connection?.receive(minimumIncompleteLength: 1, maximumLength: 65536) { [weak self] bytes, _, complete, error in
            guard let self, !self.closed else { return }
            do {
                if let bytes {
                    for frame in try self.decoder.append(bytes) { self.callback(.message(try ServerMessage.decode(frame))) }
                }
            } catch { self.finish(.invalidFrame); return }
            if error != nil || complete { self.finish(.disconnected) } else { self.receive() }
        }
    }
    private func writeNext() {
        guard !closed, !writing, let frame = pending.first else { return }
        writing = true; writeGeneration += 1
        let generation = writeGeneration
        connection?.send(content: frame, completion: .contentProcessed { [weak self] error in
            guard let self, !self.closed else { return }
            if error != nil { self.finish(.disconnected); return }
            self.pendingBytes -= self.pending.removeFirst().count
            self.writing = false
            self.writeNext()
        })
        queue.asyncAfter(deadline: .now() + 10) { [weak self] in
            guard let self, !self.closed, self.writing, self.writeGeneration == generation else { return }
            self.finish(.timeout)
        }
    }
    private func finish(_ reason: ClientError) {
        guard !closed else { return }
        closed = true; verified = false
        dialer?.cancel(); dialer = nil
        pending.removeAll(); pendingBytes = 0
        connection?.stateUpdateHandler = nil
        connection?.cancel(); connection = nil
        callback(.closed(reason))
    }
}

/// One TCP and TLS 1.3 connection to one address. The certificate is pinned to the pairing's
/// fingerprint during the handshake; the attempt reports `.ready` only after that check passed.
final class NetworkAttempt: DialAttempt {
    private(set) var connection: NWConnection!
    private let fingerprint: String
    private let queue: DispatchQueue
    private let events: (DialEvent) -> Void
    private var verified = false
    private var rejected = false
    private var cancelled = false

    init(host: String, port: NWEndpoint.Port, fingerprint: String, queue: DispatchQueue, events: @escaping (DialEvent) -> Void) {
        self.fingerprint = fingerprint; self.queue = queue; self.events = events
        let tls = NWProtocolTLS.Options()
        sec_protocol_options_set_min_tls_protocol_version(tls.securityProtocolOptions, .TLSv13)
        sec_protocol_options_set_tls_server_name(tls.securityProtocolOptions, "sotty.local")
        sec_protocol_options_set_verify_block(tls.securityProtocolOptions, { [weak self] _, trust, complete in
            guard let self, !self.cancelled else { complete(false); return }
            complete(self.check(sec_trust_copy_ref(trust).takeRetainedValue()))
        }, queue)
        let tcp = NWProtocolTCP.Options()
        tcp.noDelay = true
        let parameters = NWParameters(tls: tls, tcp: tcp)
        if let proxy = Self.systemProxy(host: host, port: port) {
            let context = NWParameters.PrivacyContext(description: "sotty.proxy")
            context.proxyConfigurations = [ProxyConfiguration(httpCONNECTProxy: proxy)]
            parameters.setPrivacyContext(context)
        }
        connection = NWConnection(host: NWEndpoint.Host(host), port: port, using: parameters)
        DialTrace.shared.add("\(host): \(Self.systemProxy(host: host, port: port).map { "proxy \($0)" } ?? "direct (\(Self.proxyDescription(host: host, port: port)))")")
    }

    /// Diagnostics: the system's proxy answer for this address, in short.
    static func proxyDescription(host: String, port: NWEndpoint.Port) -> String {
        guard let settings = CFNetworkCopySystemProxySettings()?.takeRetainedValue() else { return "no settings" }
        guard let url = URL(string: "https://\(host):\(port.rawValue)") else { return "bad url" }
        let proxies = CFNetworkCopyProxiesForURL(url as CFURL, settings).takeRetainedValue() as? [[CFString: Any]] ?? []
        let dict = settings as NSDictionary
        let https = "\(dict["HTTPSEnable"] ?? "-")/\(dict["HTTPSProxy"] ?? "-"):\(dict["HTTPSPort"] ?? "-")"
        return "https=\(https) list=" + proxies.map { "\($0[kCFProxyTypeKey] ?? "?")" }.joined(separator: ",")
    }

    /// The HTTPS proxy the system would pick for this address, as Safari does. A raw NWConnection
    /// does not go through it on its own, so a Mac reachable only through a proxy app (Surge
    /// forwarding a home LAN address over Ponte while the phone is on cellular) was dialled
    /// directly and timed out. The system's own exceptions decide, so `.local` names stay direct.
    static func systemProxy(host: String, port: NWEndpoint.Port) -> NWEndpoint? {
        guard let settings = CFNetworkCopySystemProxySettings()?.takeRetainedValue(),
              let url = URL(string: "https://\(host):\(port.rawValue)") else { return nil }
        let proxies = CFNetworkCopyProxiesForURL(url as CFURL, settings).takeRetainedValue() as? [[CFString: Any]]
        guard let first = proxies?.first, first[kCFProxyTypeKey] as? String == kCFProxyTypeHTTPS as String,
              let name = first[kCFProxyHostNameKey] as? String,
              let number = first[kCFProxyPortNumberKey] as? Int, let proxyPort = NWEndpoint.Port(rawValue: UInt16(clamping: number))
        else { return nil }
        return .hostPort(host: NWEndpoint.Host(name), port: proxyPort)
    }

    func start() {
        let host = "\(connection.endpoint)"
        connection.stateUpdateHandler = { [weak self] state in
            guard let self, !self.cancelled else { return }
            DialTrace.shared.add("  \(host) \(state)")
            if let event = Self.event(for: state, verified: self.verified, rejected: self.rejected) { self.events(event) }
        }
        connection.start(queue: queue)
    }

    /// Runs during the handshake; the result is the TLS verdict, so a mismatch aborts the handshake.
    func check(_ trust: SecTrust) -> Bool {
        let ok = Self.trusts(trust, fingerprint: fingerprint)
        verified = ok; rejected = !ok
        return ok
    }

    /// The dial event for a connection state. Ready counts only after the certificate check passed.
    /// A refused certificate leaves the connection waiting with a TLS error, not failed, so it is
    /// reported as a mismatch here; a waiting connection with a DNS error is reported so the next
    /// address can be tried at once.
    static func event(for state: NWConnection.State, verified: Bool, rejected: Bool) -> DialEvent? {
        switch state {
        case .ready: return verified ? .ready : .failed(.tlsRejected)
        case .waiting(let error):
            if rejected { return .failed(.tlsRejected) }
            if case .dns = error { return .unresolved }
            return nil
        case .failed: return .failed(rejected ? .tlsRejected : .disconnected)
        default: return nil
        }
    }

    func cancel() {
        cancelled = true
        connection.stateUpdateHandler = nil
        connection.cancel()
    }

    static func trusts(_ trust: SecTrust, fingerprint: String) -> Bool {
        guard let chain = SecTrustCopyCertificateChain(trust) as? [SecCertificate], let leaf = chain.first else { return false }
        let der = SecCertificateCopyData(leaf) as Data
        guard SHA256.hash(data: der).map({ String(format: "%02x", $0) }).joined() == fingerprint else { return false }
        // The externally pinned leaf is the sole anchor. Still check TLS policy, name and certificate validity.
        return SecTrustSetPolicies(trust, SecPolicyCreateSSL(true, "sotty.local" as CFString)) == errSecSuccess
            && SecTrustSetAnchorCertificates(trust, [leaf] as CFArray) == errSecSuccess
            && SecTrustSetAnchorCertificatesOnly(trust, true) == errSecSuccess
            && SecTrustSetNetworkFetchAllowed(trust, false) == errSecSuccess
            && SecTrustEvaluateWithError(trust, nil)
    }
}

/// Temporary diagnostics (build 10): what each address did during the last dial, shown with a
/// timeout so a failure on cellular can be read off the phone.
public final class DialTrace: @unchecked Sendable {
    public static let shared = DialTrace()
    private let lock = NSLock()
    private var lines: [String] = []
    func reset(_ first: String) { lock.lock(); lines = [first]; lock.unlock() }
    func add(_ line: String) { lock.lock(); if lines.count < 40 { lines.append(line) }; lock.unlock() }
    public var text: String { lock.lock(); defer { lock.unlock() }; return lines.joined(separator: "\n") }
}
