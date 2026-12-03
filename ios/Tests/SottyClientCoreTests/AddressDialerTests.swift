import XCTest
import Network
@testable import SottyClientCore

/// Runs scheduled work when the test moves time forward; nothing waits on a real clock.
private final class ManualClock {
    private(set) var now: TimeInterval = 0
    private var work: [(at: TimeInterval, order: Int, run: () -> Void)] = []
    private var count = 0
    func schedule(_ delay: TimeInterval, _ run: @escaping () -> Void) { count += 1; work.append((now + delay, count, run)) }
    func advance(by delta: TimeInterval) {
        let end = now + delta
        while let next = work.filter({ $0.at <= end }).min(by: { ($0.at, $0.order) < ($1.at, $1.order) }) {
            work.removeAll { $0.order == next.order }
            now = next.at
            next.run()
        }
        now = end
    }
}

private final class FakeAttempt: DialAttempt {
    let address: String
    let events: (DialEvent) -> Void
    let startedAt: TimeInterval
    var started = false, cancelled = false
    /// Whether this attempt itself reported failing or an unresolved name.
    var gaveUp = false
    init(address: String, startedAt: TimeInterval, events: @escaping (DialEvent) -> Void) {
        self.address = address; self.startedAt = startedAt; self.events = events
    }
    func start() { started = true }
    func cancel() { cancelled = true }
}

private final class Harness {
    let clock = ManualClock()
    var attempts: [FakeAttempt] = []
    var results: [Result<String, ClientError>] = []
    var resultTimes: [TimeInterval] = []
    lazy var dialer = AddressDialer<FakeAttempt>(
        addresses: addresses, schedule: { [clock] in clock.schedule($0, $1) },
        makeAttempt: { [unowned self] address, events in
            let attempt = FakeAttempt(address: address, startedAt: clock.now, events: events); attempts.append(attempt); return attempt
        },
        completion: { [unowned self] in results.append($0.map { $0.address }); resultTimes.append(clock.now) })
    let addresses: [String]
    init(_ addresses: [String]) { self.addresses = addresses }
    var tried: [String] { attempts.map(\.address) }
    /// Delivers an event from attempt `i`; a missing attempt fails the test instead of crashing it.
    func send(_ i: Int, _ event: DialEvent, file: StaticString = #filePath, line: UInt = #line) {
        guard attempts.indices.contains(i) else { XCTFail("attempt \(i) was never started; tried \(tried)", file: file, line: line); return }
        if event != .ready, !attempts[i].cancelled { attempts[i].gaveUp = true }
        attempts[i].events(event)
    }
    func cancelled(_ i: Int) -> Bool { attempts.indices.contains(i) && attempts[i].cancelled }
}

private let lanPairing = "{\"version\":2,\"host\":\"studio.local\",\"port\":9237,\"addresses\":[\"192.168.1.5\",\"10.0.0.7\"],\"fingerprint\":\"\(String(repeating: "a", count: 64))\",\"token\":\"\(String(repeating: "b", count: 64))\"}"

final class AddressDialerTests: XCTestCase {
    func testAFailedAddressMovesOnAndTheFirstReadyOneWins() {
        let h = Harness(["studio.local", "192.168.1.5", "10.0.0.7"])
        h.dialer.start()
        XCTAssertEqual(h.tried, ["studio.local"])
        h.send(0, .failed(.disconnected))
        XCTAssertEqual(h.tried, ["studio.local", "192.168.1.5"])
        XCTAssertTrue(h.cancelled(0))
        h.send(1, .ready)
        XCTAssertEqual(h.results, [.success("192.168.1.5")])
        XCTAssertEqual(h.tried.count, 2, "no address is tried after one is ready")
    }

    func testAnAddressThatIsNotReadyIn3SecondsGivesWay() {
        let h = Harness(["studio.local", "192.168.1.5"])
        h.dialer.start()
        h.clock.advance(by: 2.9)
        XCTAssertEqual(h.tried, ["studio.local"], "a waiting connection is not abandoned early")
        h.clock.advance(by: 0.1)
        XCTAssertEqual(h.tried, ["studio.local", "192.168.1.5"])
        XCTAssertTrue(h.cancelled(0))
        h.send(0, .ready)
        XCTAssertEqual(h.results, [], "a late answer from an abandoned address is ignored")
        h.send(1, .ready)
        XCTAssertEqual(h.results, [.success("192.168.1.5")])
    }

    func testAnUnresolvedNameMovesOnAtOnceButTheLastAddressKeepsWaiting() {
        let h = Harness(["studio.local", "192.168.1.5"])
        h.dialer.start()
        h.send(0, .unresolved)
        XCTAssertEqual(h.tried, ["studio.local", "192.168.1.5"])
        h.send(1, .unresolved)
        h.clock.advance(by: 5)
        XCTAssertEqual(h.results, [], "the last address is not given up while the deadline is ahead")
        h.send(1, .ready)
        XCTAssertEqual(h.results, [.success("192.168.1.5")])
    }

    func testTheLastAddressGetsTheFullDeadline() {
        let single = Harness(["100.64.0.2"])
        single.dialer.start()
        single.clock.advance(by: 9.9)
        XCTAssertEqual(single.results, [], "one address keeps the 10 s it had before fallbacks")
        single.clock.advance(by: 0.1)
        XCTAssertEqual(single.results, [.failure(.timeout)])
        XCTAssertTrue(single.cancelled(0))

        // A last address started just before the deadline still gets its own 3 s.
        let late = Harness(["a.local", "192.168.1.5", "10.0.0.7", "172.16.0.4"])
        late.dialer.start()
        late.clock.advance(by: 9)
        XCTAssertEqual(late.tried.count, 4)
        late.clock.advance(by: 2.9)
        XCTAssertEqual(late.results, [])
        late.clock.advance(by: 0.1)
        XCTAssertEqual(late.results, [.failure(.timeout)])
    }

    func testACertificateMismatchIsReportedOverOtherFailures() {
        let h = Harness(["studio.local", "192.168.1.5", "10.0.0.7"])
        h.dialer.start()
        h.send(0, .failed(.tlsRejected))
        h.send(1, .failed(.disconnected))
        h.send(2, .failed(.disconnected))
        XCTAssertEqual(h.results, [.failure(.tlsRejected)])

        let refused = Harness(["studio.local", "192.168.1.5"])
        refused.dialer.start()
        refused.send(0, .failed(.disconnected))
        refused.send(1, .failed(.disconnected))
        XCTAssertEqual(refused.results, [.failure(.disconnected)])

        let slow = Harness(["studio.local", "192.168.1.5"])
        slow.dialer.start()
        slow.clock.advance(by: 3)
        slow.send(1, .failed(.disconnected))
        XCTAssertEqual(slow.results, [.failure(.timeout)], "an address that timed out makes the result a timeout")
    }

    func testCancelStopsTheAttemptWithoutAResult() {
        let h = Harness(["studio.local", "192.168.1.5"])
        h.dialer.start()
        h.dialer.cancel()
        XCTAssertTrue(h.cancelled(0))
        h.send(0, .ready)
        h.clock.advance(by: 20)
        XCTAssertEqual(h.results, [])
        XCTAssertEqual(h.tried.count, 1)
    }

    func testDialOrderPrefersTheLastReachedAddressThenHostThenAddresses() throws {
        let pairing = try Pairing(text: lanPairing)
        XCTAssertEqual(pairing.dialOrder(), ["studio.local", "192.168.1.5", "10.0.0.7"])
        XCTAssertEqual(pairing.dialOrder(preferring: "10.0.0.7"), ["10.0.0.7", "studio.local", "192.168.1.5"])
        XCTAssertEqual(pairing.dialOrder(preferring: "Studio.local"), ["Studio.local", "192.168.1.5", "10.0.0.7"])
        XCTAssertEqual(pairing.dialOrder(preferring: "192.168.9.9"), ["studio.local", "192.168.1.5", "10.0.0.7"],
                       "an address that is no longer in the pairing is not tried")
        let with = { (list: String) in try Pairing(text: lanPairing.replacingOccurrences(of: "[\"192.168.1.5\",\"10.0.0.7\"]", with: list)) }
        let many = try with("[\"STUDIO.local\",\"10.0.0.1\",\"10.0.0.2\",\"10.0.0.1\",\"10.0.0.3\",\"10.0.0.4\",\"10.0.0.5\"]")
        XCTAssertEqual(many.dialOrder(), ["studio.local", "10.0.0.1", "10.0.0.2", "10.0.0.3", "10.0.0.4"],
                       "the host plus four distinct addresses; repeats do not use up the four")
        XCTAssertEqual(many.dialOrder(preferring: "10.0.0.3"), ["10.0.0.3", "studio.local", "10.0.0.1", "10.0.0.2", "10.0.0.4"])
        XCTAssertEqual(many.dialOrder(preferring: "10.0.0.5"), ["10.0.0.5", "studio.local", "10.0.0.1", "10.0.0.2", "10.0.0.3"],
                       "never more than five")
    }

    func testHostMustBeASingleName() throws {
        for host in ["", "studio local", "studio.local\\n", "studio\\u0007.local", String(repeating: "a", count: 254)] {
            let text = lanPairing.replacingOccurrences(of: "\"host\":\"studio.local\"", with: "\"host\":\"\(host)\"")
            XCTAssertThrowsError(try Pairing(text: text), host) { XCTAssertEqual($0 as? ClientError, .invalidPairing) }
        }
        let longest = lanPairing.replacingOccurrences(of: "\"host\":\"studio.local\"", with: "\"host\":\"\(String(repeating: "a", count: 253))\"")
        XCTAssertNoThrow(try Pairing(text: longest))
    }

    func testAReadyAttemptEndsTheDialForGood() {
        let h = Harness(["studio.local", "192.168.1.5"])
        h.dialer.start()
        h.send(0, .ready)
        h.send(0, .ready)
        h.send(0, .failed(.disconnected))
        h.clock.advance(by: 30)
        XCTAssertEqual(h.results, [.success("studio.local")], "one result, and no timer reports again later")
        XCTAssertEqual(h.tried, ["studio.local"])
        XCTAssertFalse(h.attempts[0].cancelled, "the winning connection is handed over, not cancelled")
    }

    func testAnEarlierAttemptsTimerDoesNotCutTheNextOneShort() {
        let h = Harness(["studio.local", "192.168.1.5", "10.0.0.7"])
        h.dialer.start()
        h.clock.advance(by: 1)
        h.send(0, .failed(.disconnected))
        h.clock.advance(by: 2.9)
        XCTAssertEqual(h.tried.count, 2, "the second address started at 1 s and has until 4 s")
        h.clock.advance(by: 0.1)
        XCTAssertEqual(h.tried.count, 3)
    }

    /// Random interleavings of events, stale events and time. Whatever the order, there is exactly
    /// one result, nothing starts after it, no address is abandoned for time before it had
    /// `DialTiming.attempt`, and a timeout is never reported before the deadline.
    func testRandomEventOrdersKeepTheDialInvariants() {
        var rng = SplitMix64(seed: 0x6b656c70)
        for run in 0..<2000 {
            let count = Int(rng.next() % 5) + 1
            let h = Harness((0..<count).map { "10.0.0.\($0)" })
            h.dialer.start()
            var attemptsAtResult: Int?
            for _ in 0..<Int(rng.next() % 12) {
                switch rng.next() % 6 {
                case 0, 1: h.clock.advance(by: Double(rng.next() % 40) / 10)
                default:
                    guard !h.attempts.isEmpty else { continue }
                    let target = Int(rng.next() % UInt64(h.attempts.count))
                    let event: DialEvent = [.ready, .unresolved, .failed(.disconnected), .failed(.tlsRejected)][Int(rng.next() % 4)]
                    h.send(target, event)
                }
                if attemptsAtResult == nil, !h.results.isEmpty { attemptsAtResult = h.attempts.count }
                XCTAssertLessThanOrEqual(h.results.count, 1, "run \(run)")
            }
            h.clock.advance(by: 30)
            if attemptsAtResult == nil { attemptsAtResult = h.attempts.count }
            XCTAssertEqual(h.results.count, 1, "run \(run): exactly one result")
            XCTAssertEqual(h.attempts.count, attemptsAtResult, "run \(run): nothing starts after the result")
            XCTAssertEqual(h.tried, Array(h.addresses.prefix(h.attempts.count)), "run \(run): addresses are tried in order")
            for (i, attempt) in h.attempts.enumerated() where i + 1 < h.attempts.count && !attempt.gaveUp {
                XCTAssertGreaterThanOrEqual(h.attempts[i + 1].startedAt - attempt.startedAt, DialTiming.standard.attempt - 1e-9,
                                            "run \(run): attempt \(i) was cut short")
            }
            // A timeout the clock produced (the last address did not fail by itself) waits for both limits.
            if case .failure(.timeout)? = h.results.first, h.attempts.count == h.addresses.count, !h.attempts.last!.gaveUp {
                XCTAssertGreaterThanOrEqual(h.resultTimes[0], DialTiming.standard.deadline, "run \(run): timed out early")
                XCTAssertGreaterThanOrEqual(h.resultTimes[0] - h.attempts.last!.startedAt, DialTiming.standard.attempt - 1e-9,
                                            "run \(run): the last address was cut short")
            }
            if case .success(let address)? = h.results.first {
                let winner = h.attempts.lastIndex { $0.address == address }!
                XCTAssertFalse(h.attempts[winner].cancelled, "run \(run)")
                XCTAssertTrue(h.attempts.enumerated().allSatisfy { $0.offset == winner || $0.element.cancelled }, "run \(run): the others are cancelled")
            } else {
                XCTAssertTrue(h.attempts.allSatisfy(\.cancelled), "run \(run): a failed dial leaves nothing open")
            }
        }
    }

    func testConnectionStatesMapToDialEvents() {
        typealias A = NetworkAttempt
        XCTAssertEqual(A.event(for: .ready, verified: true, rejected: false), .ready)
        XCTAssertEqual(A.event(for: .ready, verified: false, rejected: false), .failed(.tlsRejected), "ready without a passed check is not ready")
        XCTAssertEqual(A.event(for: .failed(.tls(errSSLBadCert)), verified: false, rejected: true), .failed(.tlsRejected))
        XCTAssertEqual(A.event(for: .failed(.posix(.ECONNREFUSED)), verified: false, rejected: false), .failed(.disconnected))
        XCTAssertEqual(A.event(for: .waiting(.tls(errSSLBadCert)), verified: false, rejected: true), .failed(.tlsRejected),
                       "a refused certificate leaves the connection waiting; it is a mismatch, not a slow address")
        XCTAssertNil(A.event(for: .waiting(.tls(errSSLClosedAbort)), verified: false, rejected: false),
                     "a TLS wait without a refused certificate is not a mismatch")
        XCTAssertEqual(A.event(for: .waiting(.dns(-65554)), verified: false, rejected: false), .unresolved)
        XCTAssertNil(A.event(for: .waiting(.posix(.ENETDOWN)), verified: false, rejected: false), "other waits keep the timer in charge")
        XCTAssertNil(A.event(for: .preparing, verified: false, rejected: false))
        XCTAssertNil(A.event(for: .cancelled, verified: false, rejected: false))
    }


    func testReachedAddressesAreKeptPerMac() {
        let reached = ReachedAddresses()
        reached.record("192.168.1.5", for: "a")
        reached.record("10.0.0.7", for: "c")
        reached.record("192.168.1.6", for: "a")
        XCTAssertEqual(reached.address(for: "a"), "192.168.1.6")
        XCTAssertEqual(reached.address(for: "c"), "10.0.0.7")
        XCTAssertNil(reached.address(for: "e"))
    }

    func testAddressesAreOptionalAndRoundTrip() throws {
        let old = try Pairing(text: lanPairing.replacingOccurrences(of: "\"addresses\":[\"192.168.1.5\",\"10.0.0.7\"],", with: ""))
        XCTAssertNil(old.addresses)
        XCTAssertEqual(old.dialOrder(), ["studio.local"])
        let encodedOld = try JSONSerialization.jsonObject(with: JSONEncoder().encode(old)) as! [String: Any]
        XCTAssertNil(encodedOld["addresses"], "a pairing without addresses is written without the key")

        let new = try Pairing(text: lanPairing)
        XCTAssertEqual(new.addresses, ["192.168.1.5", "10.0.0.7"])
        XCTAssertEqual(try Pairing(data: JSONEncoder().encode(new)), new)

        for bad in ["[\"\"]", "[\"10.0.0.1 \"]", "[\"10.0.0.1\\n\"]", "\"10.0.0.1\"", "[1]",
                    "[" + Array(repeating: "\"10.0.0.1\"", count: 17).joined(separator: ",") + "]"] {
            XCTAssertThrowsError(try Pairing(text: lanPairing.replacingOccurrences(of: "[\"192.168.1.5\",\"10.0.0.7\"]", with: bad)), bad) {
                XCTAssertEqual($0 as? ClientError, .invalidPairing)
            }
        }
        var dumped = ""
        dump(new, to: &dumped)
        XCTAssertTrue(dumped.contains("192.168.1.5"))
        for text in [dumped, "\(new)", String(reflecting: new)] { XCTAssertFalse(text.contains(String(repeating: "b", count: 64)), text) }
    }

    func testRecordsSavedBeforeAddressesStillLoad() throws {
        let items = MemorySecretItems()
        let fingerprint = String(repeating: "a", count: 64)
        // A Keychain item written by the previous version: the pairing has no addresses key.
        items.items[fingerprint] = Data("{\"name\":\"Studio\",\"addedAt\":700000000,\"pairing\":{\"version\":2,\"host\":\"10.0.0.2\",\"port\":9237,\"fingerprint\":\"\(fingerprint)\",\"token\":\"\(String(repeating: "b", count: 64))\"}}".utf8)
        let records = try PairingStore(items: items).load()
        XCTAssertEqual(records.map(\.name), ["Studio"])
        XCTAssertNil(records[0].pairing.addresses)
        let updated = try PairingStore(items: items).save(try Pairing(text: lanPairing))
        XCTAssertEqual(updated.name, "Studio")
        XCTAssertEqual(try PairingStore(items: items).load()[0].pairing.addresses, ["192.168.1.5", "10.0.0.7"])
    }
}

/// A small seeded generator so the random test is the same on every run.
private struct SplitMix64 {
    var state: UInt64
    init(seed: UInt64) { state = seed }
    mutating func next() -> UInt64 {
        state &+= 0x9E3779B97F4A7C15
        var z = state
        z = (z ^ (z >> 30)) &* 0xBF58476D1CE4E5B9
        z = (z ^ (z >> 27)) &* 0x94D049BB133111EB
        return z ^ (z >> 31)
    }
}
