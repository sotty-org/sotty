import XCTest
@testable import KelpClientCore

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
    var started = false, cancelled = false
    init(address: String, events: @escaping (DialEvent) -> Void) { self.address = address; self.events = events }
    func start() { started = true }
    func cancel() { cancelled = true }
}

private final class Harness {
    let clock = ManualClock()
    var attempts: [FakeAttempt] = []
    var results: [Result<String, ClientError>] = []
    lazy var dialer = AddressDialer<FakeAttempt>(
        addresses: addresses, schedule: { [clock] in clock.schedule($0, $1) },
        makeAttempt: { [unowned self] address, events in
            let attempt = FakeAttempt(address: address, events: events); attempts.append(attempt); return attempt
        },
        completion: { [unowned self] in results.append($0.map { $0.address }) })
    let addresses: [String]
    init(_ addresses: [String]) { self.addresses = addresses }
    var tried: [String] { attempts.map(\.address) }
    /// Delivers an event from attempt `i`; a missing attempt fails the test instead of crashing it.
    func send(_ i: Int, _ event: DialEvent, file: StaticString = #filePath, line: UInt = #line) {
        guard attempts.indices.contains(i) else { XCTFail("attempt \(i) was never started; tried \(tried)", file: file, line: line); return }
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
        let many = try Pairing(text: lanPairing.replacingOccurrences(of: "[\"192.168.1.5\",\"10.0.0.7\"]",
                                                                      with: "[\"STUDIO.local\",\"10.0.0.1\",\"10.0.0.2\",\"10.0.0.1\",\"10.0.0.3\",\"10.0.0.4\"]"))
        XCTAssertEqual(many.dialOrder(), ["studio.local", "10.0.0.1", "10.0.0.2", "10.0.0.3"], "no repeats, at most four")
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
