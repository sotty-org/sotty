import XCTest
@testable import KelpClientCore

final class CoreTests: XCTestCase {
    func testFramingHandlesFragmentationCoalescingAndRejectsOversize() throws {
        let a = try FrameDecoder.encode(ClientRequest(id: 1, type: "catalog"))
        let b = try FrameDecoder.encode(ClientRequest(id: 2, type: "catalog"))
        var decoder = FrameDecoder()
        XCTAssertTrue(try decoder.append(a.prefix(2)).isEmpty)
        let frames = try decoder.append(Data(a.dropFirst(2)) + b)
        XCTAssertEqual(frames.count, 2)
        XCTAssertEqual(try JSONSerialization.jsonObject(with: frames[1]) as? [String: AnyHashable], ["id": 2, "type": "catalog"])
        var oversized = FrameDecoder()
        XCTAssertThrowsError(try oversized.append(Data([0, 64, 0, 1])))
        var empty = FrameDecoder()
        XCTAssertThrowsError(try empty.append(Data([0, 0, 0, 0])))
    }
    func testPairingValidationAndDescriptionNeverExposeToken() throws {
        let pairing = try fixturePairing()
        XCTAssertEqual(pairing.host, "127.0.0.1")
        XCTAssertFalse(pairing.description.contains(pairing.token))
        XCTAssertThrowsError(try Pairing(data: Data("{}".utf8)))
        var json = try JSONSerialization.jsonObject(with: JSONEncoder().encode(pairing)) as! [String: Any]
        json["port"] = 0
        XCTAssertThrowsError(try Pairing(data: JSONSerialization.data(withJSONObject: json)))
    }
    func testStateUsesHostWidthsAndRejectsOverlappingGlyphs() throws {
        let data = Data(#"{"type":"state","view":1,"revision":1,"cols":4,"rows":1,"foreground":16777215,"background":0,"cursor":{"row":0,"col":3,"visible":true},"lines":[[{"col":0,"text":"你","width":2,"fg":16777215,"bg":0,"flags":0},{"col":2,"text":"é","width":1,"fg":16777215,"bg":0,"flags":1}]]}"#.utf8)
        guard case .state(let state) = try ServerMessage.decode(data) else { return XCTFail() }
        XCTAssertEqual(state.lines[0][0].width, 2)
        XCTAssertEqual(state.lines[0][1].col, 2)
        let bad = String(data: data, encoding: .utf8)!.replacingOccurrences(of: "\"col\":2", with: "\"col\":1")
        XCTAssertThrowsError(try ServerMessage.decode(Data(bad.utf8)))
    }
}

func fixturePairing() throws -> Pairing {
    try Pairing(data: Data("{\"version\":1,\"host\":\"127.0.0.1\",\"port\":9237,\"fingerprint\":\"\(String(repeating: "a", count: 64))\",\"token\":\"\(String(repeating: "b", count: 64))\"}".utf8))
}

private final class RecordingTransport: WireTransport {
    var requests: [ClientRequest] = []
    var closed = false
    func start() {}
    func close() { closed = true }
    func send(_ request: ClientRequest) { requests.append(request) }
}

final class BackendTests: XCTestCase {
    @MainActor func testInputRequiresLeaseAndPipelinesSequenceWithoutAck() throws {
        let wire = RecordingTransport()
        let backend = DirectBackend { _, _ in wire }
        backend.connect(try fixturePairing())
        backend.input(.text("forbidden"))
        XCTAssertTrue(wire.requests.isEmpty)
        backend.receive(.ready)
        backend.handle(.welcome(id: wire.requests.last!.id, version: 1, epoch: "test"))
        let catalog = Data(#"{"type":"catalog","id":2,"terminals":[{"terminal":7,"tab":1,"title":"Shell","cwd":null,"cols":80,"rows":24,"owner":"local","device":null,"connected":false,"exited":false}]}"#.utf8)
        backend.handle(try ServerMessage.decode(catalog))
        backend.select(7)
        backend.handle(.watching(id: wire.requests.last!.id, view: 8))
        backend.acquire()
        backend.handle(.control(id: wire.requests.last!.id, terminal: 7, lease: 9))
        backend.input(.text("a")); backend.input(.text("b")); backend.input(.paste("line one\nline two"))
        let inputs = wire.requests.filter { $0.type == "input" }
        XCTAssertEqual(inputs.map(\.seq), [1, 2, 3])
        XCTAssertEqual(inputs.last?.input?.kind, "paste")
        XCTAssertEqual(inputs.last?.input?.text, "line one\nline two")
        backend.handle(.catalog(id: 0, terminals: [TerminalInfo(terminal: 7, tab: 1, title: "Shell", cwd: nil, cols: 80, rows: 24, owner: "local", device: nil, connected: false, exited: false)]))
        XCTAssertFalse(backend.isControlling, "Mac explicitly reclaimed control")
        backend.input(.text("stale after host takeover"))
        XCTAssertEqual(wire.requests.filter { $0.type == "input" }.count, 3)
        backend.disconnect()
        XCTAssertTrue(wire.closed)
        XCTAssertFalse(backend.isControlling)
        backend.input(.text("stale"))
        XCTAssertEqual(wire.requests.filter { $0.type == "input" }.count, 3)
    }
    @MainActor func testLateAcquisitionAfterChangingViewIsReleased() throws {
        let wire = RecordingTransport(); let backend = DirectBackend { _, _ in wire }
        backend.connect(try fixturePairing()); backend.receive(.ready)
        backend.handle(.welcome(id: 1, version: 1, epoch: "test"))
        let data = Data(#"{"type":"catalog","id":2,"terminals":[{"terminal":7,"tab":1,"title":"Shell","cwd":null,"cols":80,"rows":24,"owner":"local","device":null,"connected":false,"exited":false}]}"#.utf8)
        backend.handle(try ServerMessage.decode(data)); backend.select(7)
        backend.handle(.watching(id: wire.requests.last!.id, view: 8)); backend.acquire()
        let acquireID = wire.requests.last!.id
        backend.select(7)
        backend.handle(.control(id: acquireID, terminal: 7, lease: 9))
        XCTAssertFalse(backend.isControlling)
        XCTAssertEqual(wire.requests.last!.type, "release")
        XCTAssertEqual(wire.requests.last!.lease, 9)
        backend.disconnect()
    }
}

final class InboxTests: XCTestCase {
    @MainActor func testPendingCompleteStatesCoalesceBehindReliableResponses() async {
        let delivered = expectation(description: "reliable event and newest state")
        delivered.expectedFulfillmentCount = 2
        var seen: [String] = []
        let inbox = MainEventInbox { event in
            switch event {
            case .message(.watching): seen.append("watching")
            case .message(.state(let state)): seen.append("state-\(state.revision)")
            default: XCTFail("unexpected event")
            }
            delivered.fulfill()
        }
        inbox.receive(.message(.watching(id: 1, view: 7)))
        for revision in 1...1000 {
            inbox.receive(.message(.state(TerminalState(view: 7, revision: UInt64(revision), cols: 2, rows: 1, foreground: 0xffffff, background: 0, cursor: TerminalCursor(row: 0, col: 0, visible: false), lines: [[]]))))
        }
        await fulfillment(of: [delivered], timeout: 2)
        XCTAssertEqual(seen, ["watching", "state-1000"])
    }
    @MainActor func testReliableOverflowFailsClosed() async {
        let delivered = expectation(description: "overflow")
        let inbox = MainEventInbox { event in
            guard case .closed(.queueFull) = event else { return XCTFail("must fail closed") }
            delivered.fulfill()
        }
        for id in 1...100 { inbox.receive(.message(.ack(id: UInt64(id), status: "ok", written: 0))) }
        await fulfillment(of: [delivered], timeout: 2)
    }
}
