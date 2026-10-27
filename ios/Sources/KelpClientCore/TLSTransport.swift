import Foundation
import Network
import Security
import CryptoKit

/// All mutable transport state lives on queue; callbacks are delivered there in wire order.
public final class TLSTransport: @unchecked Sendable {
    public enum Event { case ready, message(ServerMessage), closed(ClientError) }
    private let pairing: Pairing
    private let queue = DispatchQueue(label: "kelp.direct.tls")
    private let callback: (Event) -> Void
    private var connection: NWConnection?
    private var decoder = FrameDecoder()
    private var pending: [Data] = []
    private var pendingBytes = 0
    private var writing = false
    private var closed = false
    private var verified = false
    private var established = false
    private var writeGeneration: UInt64 = 0
    public init(pairing: Pairing, callback: @escaping (Event) -> Void) {
        self.pairing = pairing; self.callback = callback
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
        guard connection == nil, !closed else { return }
        do { try pairing.validate() } catch { finish(.invalidPairing); return }
        let tls = NWProtocolTLS.Options()
        sec_protocol_options_set_min_tls_protocol_version(tls.securityProtocolOptions, .TLSv13)
        sec_protocol_options_set_tls_server_name(tls.securityProtocolOptions, "kelp.local")
        sec_protocol_options_set_verify_block(tls.securityProtocolOptions, { [weak self] _, trust, complete in
            guard let self, !self.closed else { complete(false); return }
            let secTrust = sec_trust_copy_ref(trust).takeRetainedValue()
            guard let chain = SecTrustCopyCertificateChain(secTrust) as? [SecCertificate], let leaf = chain.first else { complete(false); return }
            let der = SecCertificateCopyData(leaf) as Data
            let fingerprint = SHA256.hash(data: der).map { String(format: "%02x", $0) }.joined()
            guard fingerprint == self.pairing.fingerprint else { complete(false); self.finish(.tlsRejected); return }
            // The externally pinned leaf is the sole anchor. Still check TLS policy, name and certificate validity.
            guard SecTrustSetPolicies(secTrust, SecPolicyCreateSSL(true, "kelp.local" as CFString)) == errSecSuccess,
                  SecTrustSetAnchorCertificates(secTrust, [leaf] as CFArray) == errSecSuccess,
                  SecTrustSetAnchorCertificatesOnly(secTrust, true) == errSecSuccess,
                  SecTrustSetNetworkFetchAllowed(secTrust, false) == errSecSuccess,
                  SecTrustEvaluateWithError(secTrust, nil) else { complete(false); self.finish(.tlsRejected); return }
            self.verified = true
            complete(true)
        }, queue)
        let tcp = NWProtocolTCP.Options()
        tcp.noDelay = true
        let parameters = NWParameters(tls: tls, tcp: tcp)
        guard let port = NWEndpoint.Port(rawValue: pairing.port) else { finish(.invalidPairing); return }
        let conn = NWConnection(host: NWEndpoint.Host(pairing.host), port: port, using: parameters)
        connection = conn
        conn.stateUpdateHandler = { [weak self] state in
            guard let self, !self.closed else { return }
            switch state {
            case .ready:
                guard self.verified else { self.finish(.tlsRejected); return }
                guard !self.established else { return }
                self.established = true
                self.callback(.ready); self.receive()
            case .failed: self.finish(.disconnected)
            case .cancelled: self.finish(.disconnected)
            default: break
            }
        }
        conn.start(queue: queue)
        queue.asyncAfter(deadline: .now() + 10) { [weak self] in
            guard let self, !self.closed, !self.established else { return }
            self.finish(.timeout)
        }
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
        pending.removeAll(); pendingBytes = 0
        connection?.stateUpdateHandler = nil
        connection?.cancel(); connection = nil
        callback(.closed(reason))
    }
}
