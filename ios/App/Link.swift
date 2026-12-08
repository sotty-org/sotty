import CryptoKit
import Foundation
import Network

enum LinkError: Error, Equatable {
    case invalidPairing
    /// The Mac answered with another certificate: it was paired again, or another machine took its address.
    case rejected
    case unreachable
    case closed
    /// The Mac speaks another protocol version.
    case outdated
}

/// One TLS connection to a paired Mac, with 4-byte length-prefixed JSON frames. The certificate is
/// pinned to the pairing's fingerprint during the handshake, so nothing is sent to anyone else.
/// Callbacks arrive on the main queue.
final class Link {
    private let pairing: Pairing
    private let onReady: () -> Void
    private let onFrame: (Data) -> Void
    private let onClose: (LinkError) -> Void
    private var connection: NWConnection?
    private var dialing: NWConnection?
    private var buffer = Data()
    private var finished = false

    init(pairing: Pairing, onReady: @escaping () -> Void, onFrame: @escaping (Data) -> Void, onClose: @escaping (LinkError) -> Void) {
        self.pairing = pairing; self.onReady = onReady; self.onFrame = onFrame; self.onClose = onClose
    }

    func start() { dial(pairing.dialOrder, rejected: false) }

    func close() { finish(.closed) }

    /// False before the connection is up or after it ended.
    @discardableResult
    func send(_ json: Data) -> Bool {
        guard let connection, !finished else { return false }
        var frame = withUnsafeBytes(of: UInt32(json.count).bigEndian) { Data($0) }
        frame.append(json)
        connection.send(content: frame, completion: .contentProcessed { [weak self] error in
            if error != nil { DispatchQueue.main.async { self?.finish(.closed) } }
        })
        return true
    }

    /// Tries each address for up to 3 s, the last one for up to 10 s (a slow relayed path). A certificate
    /// mismatch anywhere is reported over a timeout.
    private func dial(_ addresses: [String], rejected: Bool) {
        guard !finished else { return }
        guard let host = addresses.first, let port = NWEndpoint.Port(rawValue: pairing.port) else {
            finish(rejected ? .rejected : .unreachable); return
        }
        var verdict: Bool?
        let attempt = NWConnection(host: .init(host), port: port, using: parameters(host: host, port: port) { verdict = $0 })
        dialing = attempt
        var settled = false
        let next = { [weak self] (rejectedHere: Bool) in
            guard !settled, self?.finished == false else { return }
            settled = true
            attempt.stateUpdateHandler = nil
            attempt.cancel()
            self?.dialing = nil
            self?.dial(Array(addresses.dropFirst()), rejected: rejected || rejectedHere)
        }
        attempt.stateUpdateHandler = { [weak self] state in
            guard let self, !settled, !finished else { return }
            switch state {
            case .ready where verdict == true:
                settled = true
                self.dialing = nil
                self.connection = attempt
                attempt.stateUpdateHandler = { [weak self] state in
                    if case .failed = state { self?.finish(.closed) } else if case .cancelled = state { self?.finish(.closed) }
                }
                self.onReady()
                self.receive()
            case .ready, .failed: next(verdict == false)
            case .waiting where verdict == false: next(true)
            default: break
            }
        }
        attempt.start(queue: .main)
        DispatchQueue.main.asyncAfter(deadline: .now() + (addresses.count == 1 ? 10 : 3)) { next(false) }
    }

    private func parameters(host: String, port: NWEndpoint.Port, verdict: @escaping (Bool) -> Void) -> NWParameters {
        let tls = NWProtocolTLS.Options()
        let options = tls.securityProtocolOptions
        sec_protocol_options_set_min_tls_protocol_version(options, .TLSv13)
        sec_protocol_options_set_tls_server_name(options, "sotty.local")
        // Every connection checks the certificate again: a resumed session could skip the check.
        sec_protocol_options_set_tls_resumption_enabled(options, false)
        sec_protocol_options_set_tls_tickets_enabled(options, false)
        let fingerprint = pairing.fingerprint
        sec_protocol_options_set_verify_block(options, { _, trust, complete in
            let ok = Self.trusts(sec_trust_copy_ref(trust).takeRetainedValue(), fingerprint: fingerprint)
            verdict(ok)
            complete(ok)
        }, .main)
        let tcp = NWProtocolTCP.Options()
        tcp.noDelay = true
        let parameters = NWParameters(tls: tls, tcp: tcp)
        // A Mac reachable only through a proxy app (home LAN forwarded while the phone is on
        // cellular) needs the system's HTTPS proxy; a raw connection does not use it on its own.
        if let proxy = Self.httpsProxy(host: host, port: port) {
            let context = NWParameters.PrivacyContext(description: "sotty.proxy")
            context.proxyConfigurations = [ProxyConfiguration(httpCONNECTProxy: proxy)]
            parameters.setPrivacyContext(context)
        }
        return parameters
    }

    private static func httpsProxy(host: String, port: NWEndpoint.Port) -> NWEndpoint? {
        guard let settings = CFNetworkCopySystemProxySettings()?.takeRetainedValue(),
              let url = URL(string: "https://\(host):\(port.rawValue)"),
              let first = (CFNetworkCopyProxiesForURL(url as CFURL, settings).takeRetainedValue() as? [[CFString: Any]])?.first,
              first[kCFProxyTypeKey] as? String == kCFProxyTypeHTTPS as String,
              let name = first[kCFProxyHostNameKey] as? String, let number = first[kCFProxyPortNumberKey] as? Int,
              let proxyPort = NWEndpoint.Port(rawValue: UInt16(clamping: number)) else { return nil }
        return .hostPort(host: .init(name), port: proxyPort)
    }

    /// The pinned leaf is the only anchor; TLS policy, name and validity are still checked.
    private static func trusts(_ trust: SecTrust, fingerprint: String) -> Bool {
        guard let leaf = (SecTrustCopyCertificateChain(trust) as? [SecCertificate])?.first,
              SHA256.hash(data: SecCertificateCopyData(leaf) as Data).map({ String(format: "%02x", $0) }).joined() == fingerprint
        else { return false }
        return SecTrustSetPolicies(trust, SecPolicyCreateSSL(true, "sotty.local" as CFString)) == errSecSuccess
            && SecTrustSetAnchorCertificates(trust, [leaf] as CFArray) == errSecSuccess
            && SecTrustSetAnchorCertificatesOnly(trust, true) == errSecSuccess
            && SecTrustSetNetworkFetchAllowed(trust, false) == errSecSuccess
            && SecTrustEvaluateWithError(trust, nil)
    }

    private func receive() {
        connection?.receive(minimumIncompleteLength: 1, maximumLength: 1 << 16) { [weak self] bytes, _, complete, error in
            guard let self, !self.finished else { return }
            if let bytes { self.buffer.append(bytes) }
            while self.buffer.count >= 4 {
                let length = self.buffer.prefix(4).reduce(0) { $0 << 8 | Int($1) }
                guard length > 0, length <= 4 << 20 else { self.finish(.closed); return }
                guard self.buffer.count >= length + 4 else { break }
                let frame = Data(self.buffer.dropFirst(4).prefix(length))
                self.buffer.removeFirst(length + 4)
                self.onFrame(frame)
                if self.finished { return }
            }
            if error != nil || complete { self.finish(.closed) } else { self.receive() }
        }
    }

    private func finish(_ reason: LinkError) {
        guard !finished else { return }
        finished = true
        dialing?.stateUpdateHandler = nil
        dialing?.cancel()
        dialing = nil
        connection?.stateUpdateHandler = nil
        connection?.cancel()
        connection = nil
        onClose(reason)
    }
}
