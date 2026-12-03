import Foundation

/// What one connection attempt to one address reports. `.ready` means TLS finished and the
/// certificate matched the pairing; nothing else may lead to sending the token.
public enum DialEvent: Equatable { case ready, unresolved, failed(ClientError) }

/// One connection attempt to one address.
public protocol DialAttempt: AnyObject {
    func start()
    func cancel()
}

public struct DialTiming: Equatable {
    /// How long an address may take to become ready before the next one is tried. A reachable Mac
    /// on the same network finishes TCP and TLS 1.3 in well under a second, and 3 s leaves room for
    /// the first mDNS retries. A `.local` name that cannot be resolved (multicast blocked, Local
    /// Network access off) usually leaves the connection waiting rather than failed, so without
    /// this limit the IP addresses would never be tried.
    public var attempt: TimeInterval
    /// The last address keeps trying until this long after the start, the limit a connection had
    /// before there were fallbacks, so a slow single path such as a relayed Tailscale connection
    /// still gets the full time. A last address started close to the deadline still gets `attempt`.
    public var deadline: TimeInterval
    public init(attempt: TimeInterval, deadline: TimeInterval) { self.attempt = attempt; self.deadline = deadline }
    public static let standard = DialTiming(attempt: 3, deadline: 10)
}

/// Tries a Mac's addresses one at a time until one is ready. Every attempt pins the certificate
/// fingerprint, so a different machine at any address fails before the token is sent, and moving
/// on to the next address is safe. Not thread safe: call it and deliver events on one queue.
public final class AddressDialer<Attempt: DialAttempt> {
    public typealias Schedule = (TimeInterval, @escaping () -> Void) -> Void
    private let addresses: [String]
    private let timing: DialTiming
    private let schedule: Schedule
    private let makeAttempt: (String, @escaping (DialEvent) -> Void) -> Attempt
    private let completion: (Result<(address: String, attempt: Attempt), ClientError>) -> Void
    private var index = -1
    private var current: Attempt?
    private var finished = false
    private var pastDeadline = false
    /// The current attempt has had its `timing.attempt`.
    private var attemptExpired = false
    private var rejected = false
    private var timedOut = false

    public init(addresses: [String], timing: DialTiming = .standard, schedule: @escaping Schedule,
                makeAttempt: @escaping (String, @escaping (DialEvent) -> Void) -> Attempt,
                completion: @escaping (Result<(address: String, attempt: Attempt), ClientError>) -> Void) {
        self.addresses = addresses; self.timing = timing; self.schedule = schedule; self.makeAttempt = makeAttempt; self.completion = completion
    }

    public func start() {
        guard index < 0, !finished else { return }
        schedule(timing.deadline) { [weak self] in
            guard let self, !self.finished else { return }
            self.pastDeadline = true
            if self.isLast && self.attemptExpired { self.timedOut = true; self.fail() }
        }
        next()
    }

    /// Stops without calling the completion.
    public func cancel() {
        guard !finished else { return }
        finished = true
        current?.cancel(); current = nil
    }

    private var isLast: Bool { index >= addresses.count - 1 }

    private func next() {
        current?.cancel(); current = nil
        index += 1; attemptExpired = false
        guard index < addresses.count else { fail(); return }
        let attemptIndex = index
        let attempt = makeAttempt(addresses[index]) { [weak self] event in self?.handle(event, from: attemptIndex) }
        current = attempt
        schedule(timing.attempt) { [weak self] in
            guard let self, !self.finished, self.index == attemptIndex else { return }
            self.attemptExpired = true
            if !self.isLast { self.timedOut = true; self.next() }
            else if self.pastDeadline { self.timedOut = true; self.fail() }
        }
        attempt.start()
    }

    private func handle(_ event: DialEvent, from attemptIndex: Int) {
        guard !finished, attemptIndex == index, let attempt = current else { return }
        switch event {
        case .ready:
            finished = true; current = nil
            completion(.success((addresses[attemptIndex], attempt)))
        case .unresolved:
            // The last address keeps waiting: the network may still come up before the deadline.
            if !isLast { next() }
        case .failed(let error):
            if error == .tlsRejected { rejected = true }
            next()
        }
    }

    /// A certificate mismatch anywhere is the most useful thing to report: the Mac was reached but
    /// its pairing changed.
    private func fail() {
        guard !finished else { return }
        finished = true
        current?.cancel(); current = nil
        completion(.failure(rejected ? .tlsRejected : timedOut ? .timeout : .disconnected))
    }
}

/// The address each Mac was last reached at, by certificate fingerprint, for this run of the app.
/// It is kept in memory only: the app disconnects whenever it goes to the background, so most
/// reconnects happen within one run, and an address from a network the phone has since left is
/// not carried into the next launch.
public final class ReachedAddresses: @unchecked Sendable {
    private let lock = NSLock()
    private var addresses: [String: String] = [:]
    public init() {}
    public func address(for fingerprint: String) -> String? {
        lock.lock(); defer { lock.unlock() }
        return addresses[fingerprint]
    }
    public func record(_ address: String, for fingerprint: String) {
        lock.lock(); defer { lock.unlock() }
        addresses[fingerprint] = address
    }
}
