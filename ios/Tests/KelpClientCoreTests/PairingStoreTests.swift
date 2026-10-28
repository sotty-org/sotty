import XCTest
@testable import KelpClientCore

private func pairing(host: String = "10.0.0.2", port: UInt16 = 9237, fingerprint: Character = "a") throws -> Pairing {
    try Pairing(data: Data("{\"version\":2,\"host\":\"\(host)\",\"port\":\(port),\"fingerprint\":\"\(String(repeating: fingerprint, count: 64))\",\"token\":\"\(String(repeating: "b", count: 64))\"}".utf8))
}

final class PairingStoreTests: XCTestCase {
    func testEachMacIsStoredUnderItsFingerprint() throws {
        let items = MemorySecretItems(), store = PairingStore(items: items)
        try store.save(pairing(host: "studio.tailnet", fingerprint: "a"))
        try store.save(pairing(host: "10.0.0.3", fingerprint: "c"), name: "MacBook Pro")
        let records = try store.load()
        XCTAssertEqual(records.map(\.name), ["studio.tailnet", "MacBook Pro"])
        XCTAssertEqual(Set(items.items.keys), [String(repeating: "a", count: 64), String(repeating: "c", count: 64)])
        store.remove(records[0].id)
        XCTAssertEqual(try store.load().map(\.name), ["MacBook Pro"])
    }

    func testLegacySingleItemIsMigrated() throws {
        let items = MemorySecretItems()
        items.items["current-host"] = try JSONEncoder().encode(pairing(fingerprint: "e"))
        let records = try PairingStore(items: items).load()
        XCTAssertEqual(records.map(\.id), [String(repeating: "e", count: 64)])
        XCTAssertNil(items.items["current-host"], "the legacy item is removed after migration")
        items.items["current-host"] = Data("not json".utf8)
        XCTAssertEqual(try PairingStore(items: items).load().count, 1)
        XCTAssertNil(items.items["current-host"], "an unreadable legacy item is dropped")
    }

    func testPairingAgainAtTheSameAddressReplacesTheOldCertificate() throws {
        let store = PairingStore(items: MemorySecretItems())
        try store.save(pairing(fingerprint: "a"), name: "Studio")
        try store.save(pairing(fingerprint: "c"))
        let records = try store.load()
        XCTAssertEqual(records.map(\.id), [String(repeating: "c", count: 64)])
        XCTAssertEqual(records[0].name, "Studio")
        try store.save(pairing(port: 9238, fingerprint: "d"))
        XCTAssertEqual(try store.load().count, 2, "a different port is a different Mac")
    }

    func testScannedOrPastedTextIsRecognizedAsPairing() throws {
        let json = "{\"version\":2,\"host\":\"studio.local\",\"port\":9237,\"fingerprint\":\"\(String(repeating: "a", count: 64))\",\"token\":\"\(String(repeating: "b", count: 64))\"}"
        XCTAssertEqual(try Pairing(text: json).host, "studio.local")
        // JSON allows ASCII whitespace around a value but not the no-break spaces and line separators pasted text can carry.
        XCTAssertEqual(try Pairing(text: "\u{00A0}\n\(json)\u{2028}\r\n"), try Pairing(text: json), "surrounding whitespace is ignored")
        for other in ["", "https://example.com/pair?code=1", "WIFI:S:Home;T:WPA;P:secret;;", "{\"version\":2}", "[1,2,3]",
                      json.replacingOccurrences(of: "\"port\":9237", with: "\"port\":0"),
                      json.replacingOccurrences(of: "}", with: ",\"pad\":\"\(String(repeating: "x", count: 4096))\"}")] {
            XCTAssertThrowsError(try Pairing(text: other)) { XCTAssertEqual($0 as? ClientError, .invalidPairing) }
        }
        XCTAssertThrowsError(try Pairing(text: json.replacingOccurrences(of: "\"version\":2", with: "\"version\":1"))) {
            XCTAssertEqual($0 as? ClientError, .incompatibleVersion, "an older Mac gets the update message, not 'not a pairing code'")
        }
    }

    func testSameFingerprintUpdatesTheMacAndKeepsItsName() throws {
        let store = PairingStore(items: MemorySecretItems())
        let first = try store.save(pairing(host: "10.0.0.2", fingerprint: "a"), name: "Studio")
        try store.save(pairing(host: "studio.tailnet", port: 9300, fingerprint: "a"))
        let records = try store.load()
        XCTAssertEqual(records.count, 1)
        XCTAssertEqual(records[0].name, "Studio")
        XCTAssertEqual(records[0].pairing.host, "studio.tailnet", "the new address is used")
        XCTAssertEqual(records[0].addedAt, first.addedAt)
    }

    func testUpdateMatchesFingerprintOrAddressAndKeepsTheName() throws {
        let addedA = Date(timeIntervalSince1970: 100), addedB = Date(timeIntervalSince1970: 200), now = Date(timeIntervalSince1970: 300)
        let existing = [HostRecord(pairing: try pairing(host: "Studio.Local", fingerprint: "a"), name: "Studio", addedAt: addedA),
                        HostRecord(pairing: try pairing(host: "10.0.0.9", fingerprint: "c"), name: "Laptop", addedAt: addedB)]
        let fp = { (c: Character) in String(repeating: c, count: 64) }

        let reset = PairingStore.update(for: try pairing(host: "studio.local", fingerprint: "d"), name: nil, existing: existing, now: now)
        XCTAssertEqual(reset.record.name, "Studio", "a reset Mac at the same address keeps its name; host names ignore case")
        XCTAssertEqual(reset.record.addedAt, addedA)
        XCTAssertEqual(reset.replaced, [fp("a")])

        let moved = PairingStore.update(for: try pairing(host: "10.0.0.9", fingerprint: "a"), name: nil, existing: existing, now: now)
        XCTAssertEqual(moved.record.name, "Studio", "the fingerprint match wins over the record at the new address")
        XCTAssertEqual(moved.record.addedAt, addedA)
        XCTAssertEqual(moved.replaced, [fp("c")], "the stale record at that address goes too")

        let blank = PairingStore.update(for: try pairing(host: "10.0.0.9", fingerprint: "c"), name: "   ", existing: existing, now: now)
        XCTAssertEqual(blank.record.name, "Laptop", "a blank name field does not erase the name")
        XCTAssertEqual(blank.replaced, [])

        let named = PairingStore.update(for: try pairing(host: "10.0.0.9", fingerprint: "c"), name: " Work ", existing: existing, now: now)
        XCTAssertEqual(named.record.name, "Work")

        let other = PairingStore.update(for: try pairing(host: "studio.local", port: 9238, fingerprint: "e"), name: nil, existing: existing, now: now)
        XCTAssertEqual(other.record.name, "studio.local", "another port is another Mac")
        XCTAssertEqual(other.record.addedAt, now)
        XCTAssertEqual(other.replaced, [])
    }

    func testSharedFallbackAddressesDoNotMakeTwoMacsOne() throws {
        let json = { (host: String, fingerprint: Character, addresses: String) in
            "{\"version\":2,\"host\":\"\(host)\",\"port\":9237,\"addresses\":\(addresses),\"fingerprint\":\"\(String(repeating: fingerprint, count: 64))\",\"token\":\"\(String(repeating: "b", count: 64))\"}"
        }
        let store = PairingStore(items: MemorySecretItems())
        try store.save(Pairing(text: json("home.local", "a", "[\"192.168.1.5\"]")), name: "Home")
        try store.save(Pairing(text: json("office.local", "c", "[\"192.168.1.5\"]")), name: "Office")
        try store.save(Pairing(text: json("192.168.1.5", "d", "[]")))
        XCTAssertEqual(try store.load().map(\.name), ["Home", "Office", "192.168.1.5"])
    }

    func testDamagedOrMismatchedItemsAreSkipped() throws {
        let items = MemorySecretItems(), store = PairingStore(items: items)
        try store.save(pairing(fingerprint: "a"))
        items.items["junk"] = Data("{}".utf8)
        items.items[String(repeating: "f", count: 64)] = items.items[String(repeating: "a", count: 64)]
        XCTAssertEqual(try store.load().map(\.id), [String(repeating: "a", count: 64)])
    }

    func testRenameTrimsAndFallsBackToHost() throws {
        let store = PairingStore(items: MemorySecretItems())
        let record = try store.save(pairing())
        try store.rename(record.id, to: "  Studio  ")
        XCTAssertEqual(try store.load()[0].name, "Studio")
        try store.rename(record.id, to: "   ")
        XCTAssertEqual(try store.load()[0].name, "10.0.0.2")
    }

    func testDumpRedactsTheToken() throws {
        let record = HostRecord(pairing: try pairing(), name: "Studio")
        var pairingDump = "", recordDump = ""
        dump(record.pairing, to: &pairingDump); dump(record, to: &recordDump)
        for text in [pairingDump, recordDump, String(reflecting: record), "\(record)"] {
            XCTAssertFalse(text.contains(String(repeating: "b", count: 64)), text)
        }
        XCTAssertTrue(recordDump.contains("Studio"))
    }
}
