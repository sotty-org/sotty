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
