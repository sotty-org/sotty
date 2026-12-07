import XCTest
@testable import SottyClientCore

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
        json["version"] = 1
        XCTAssertThrowsError(try Pairing(data: JSONSerialization.data(withJSONObject: json))) { error in
            XCTAssertEqual(error as? ClientError, .incompatibleVersion)
        }
        json["version"] = 2
        json["port"] = 0
        XCTAssertThrowsError(try Pairing(data: JSONSerialization.data(withJSONObject: json)))
    }
    func testVersionTwoControlHasNoPaneAndCatalogIdentifiesThisController() throws {
        let grant = Data(#"{"type":"control","id":5,"lease":9}"#.utf8)
        guard case .control(let id, let lease) = try ServerMessage.decode(grant) else { return XCTFail() }
        XCTAssertEqual(id, 5); XCTAssertEqual(lease, 9)
        let catalog = Data(#"{"type":"catalog","id":0,"terminals":[],"control":{"owner":"remote","device":"Phone","connected":true,"mine":true}}"#.utf8)
        guard case .catalog(_, let decoded) = try ServerMessage.decode(catalog) else { return XCTFail() }
        XCTAssertTrue(decoded.control.mine)
        XCTAssertNil(decoded.tabs, "an older host sends no tabs")
        let oldCatalog = Data(#"{"type":"catalog","id":0,"terminals":[]}"#.utf8)
        XCTAssertThrowsError(try ServerMessage.decode(oldCatalog))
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
    try Pairing(data: Data("{\"version\":2,\"host\":\"127.0.0.1\",\"port\":9237,\"fingerprint\":\"\(String(repeating: "a", count: 64))\",\"token\":\"\(String(repeating: "b", count: 64))\"}".utf8))
}

private final class RecordingTransport: WireTransport {
    var requests: [ClientRequest] = []
    var closed = false
    func start() {}
    func close() { closed = true }
    func send(_ request: ClientRequest) { requests.append(request) }
}

final class BackendTests: XCTestCase {
    private let terminals = [
        TerminalInfo(terminal: 7, tab: 1, title: "Shell", cwd: nil, cols: 80, rows: 24, owner: "local", device: nil, connected: true, exited: false),
        TerminalInfo(terminal: 8, tab: 1, title: "Editor", cwd: nil, cols: 80, rows: 24, owner: "local", device: nil, connected: true, exited: false)
    ]
    @MainActor private func connected() throws -> (DirectBackend, RecordingTransport) {
        let wire = RecordingTransport(); let backend = DirectBackend { _, _ in wire }
        backend.connect(try fixturePairing()); backend.receive(.ready)
        backend.handle(.welcome(id: wire.requests.last!.id, version: 2, epoch: "test"))
        backend.handle(.catalog(id: wire.requests.last!.id, catalog: HostCatalog(terminals: terminals, control: .local)))
        return (backend, wire)
    }
    /// A Mac that moved networks since pairing reports its addresses in welcome; the stored pairing
    /// is updated so the next connection, from anywhere, tries them. Unchanged addresses are not resaved.
    @MainActor func testWelcomeReportsMovedPairing() throws {
        let wire = RecordingTransport(); let backend = DirectBackend { _, _ in wire }
        var moved: [Pairing] = []
        backend.onPairingMoved = { moved.append($0) }
        let pairing = try fixturePairing()
        backend.connect(pairing); backend.receive(.ready)
        backend.handle(.welcome(id: wire.requests.last!.id, version: 2, epoch: "test", reach: ["mac.local", "10.0.0.12"]))
        XCTAssertEqual(moved.map(\.host), ["mac.local"])
        XCTAssertEqual(moved.first?.addresses, ["10.0.0.12"])
        XCTAssertEqual(moved.first?.token, pairing.token)
        XCTAssertNil(pairing.moved(to: [pairing.host]))
        XCTAssertEqual(pairing.moved(to: ["mac.local", "192.168.1.5"], keeping: "10.0.0.12")?.addresses, ["10.0.0.12", "192.168.1.5"],
                       "the address this phone reached the Mac at survives a report that does not list it")
        XCTAssertNil(pairing.moved(to: [pairing.host], keeping: pairing.host))
        XCTAssertEqual(try ServerMessage.welcomeReach(#"{"type":"welcome","id":1,"version":2,"host_epoch":"e","host":"mac.local","addresses":["10.0.0.12"]}"#),
                       ["mac.local", "10.0.0.12"])
        XCTAssertNil(try ServerMessage.welcomeReach(#"{"type":"welcome","id":1,"version":2,"host_epoch":"e"}"#), "older Macs send no addresses")
        backend.disconnect()
    }
    @MainActor func testGlobalControlSurvivesPaneSwitchAndSequenceIsShared() throws {
        let (backend, wire) = try connected()
        defer { backend.disconnect() }
        backend.acquire()
        XCTAssertNil(wire.requests.last!.view)
        XCTAssertNil(wire.requests.last!.terminal)
        backend.handle(.control(id: wire.requests.last!.id, lease: 9))
        XCTAssertTrue(backend.isControlling, "acquisition does not require a selected pane")
        backend.input(.text("no selected pane"))
        XCTAssertFalse(wire.requests.contains { $0.type == "input" })
        backend.select(7)
        backend.input(.text("watch is not ready"))
        XCTAssertFalse(wire.requests.contains { $0.type == "input" })
        backend.handle(.watching(id: wire.requests.last!.id, view: 70))
        XCTAssertEqual(wire.requests.last!.type, "resize")
        backend.input(.text("a")); backend.input(.paste("line one\nline two"))
        backend.select(8)
        XCTAssertTrue(backend.isControlling)
        XCTAssertFalse(wire.requests.contains { $0.type == "release" })
        backend.handle(.watching(id: wire.requests.last!.id, view: 80))
        backend.input(.text("b"))
        let operations = wire.requests.filter { $0.type == "input" || $0.type == "resize" }
        XCTAssertEqual(operations.map(\.seq), [1, 2, 3, 4, 5])
        XCTAssertEqual(operations.map(\.terminal), [7, 7, 7, 8, 8])
        XCTAssertEqual(operations[2].input?.kind, "paste")
        XCTAssertEqual(operations[2].input?.text, "line one\nline two")
        XCTAssertEqual(wire.requests.filter { $0.type == "acquire" }.count, 1)
        backend.release()
        XCTAssertNil(wire.requests.last!.terminal)
        backend.input(.text("released"))
        XCTAssertEqual(wire.requests.filter { $0.type == "input" }.count, 3)
    }
    @MainActor func testTypingBurstWaitsForAcksAndMergesInsteadOfClosing() throws {
        let (backend, wire) = try connected()
        defer { backend.disconnect() }
        backend.select(7); backend.handle(.watching(id: wire.requests.last!.id, view: 70))
        backend.acquire(); backend.handle(.control(id: wire.requests.last!.id, lease: 9))
        for character in "the quick brown fox jumps over the lazy dog" { backend.input(.text(String(character))) }
        var inputs: [ClientRequest] { wire.requests.filter { $0.type == "input" } }
        XCTAssertEqual(inputs.count, DirectBackend.inputWindow, "the rest waits for acks")
        XCTAssertTrue(backend.isConnected)
        for sent in inputs { backend.handle(.ack(id: sent.id, status: "ok", written: 1)) }
        XCTAssertEqual(inputs.count, DirectBackend.inputWindow + 1, "what waited goes as one request")
        XCTAssertEqual(inputs.compactMap(\.input?.text).joined(), "the quick brown fox jumps over the lazy dog")
        XCTAssertEqual(inputs.map(\.seq), Array(1...UInt64(inputs.count)).map { $0 + 1 }, "after the resize")
    }
    @MainActor func testTypingWithoutControlTakesItFirst() throws {
        let (backend, wire) = try connected()
        defer { backend.disconnect() }
        backend.select(7); backend.handle(.watching(id: wire.requests.last!.id, view: 70))
        backend.input(.text("l")); backend.input(.text("s"))
        XCTAssertEqual(wire.requests.filter { $0.type == "acquire" }.count, 1, "one request for both keys")
        XCTAssertFalse(wire.requests.contains { $0.type == "input" }, "nothing is typed before the Mac grants control")
        backend.handle(.control(id: wire.requests.last { $0.type == "acquire" }!.id, lease: 9))
        XCTAssertEqual(wire.requests.filter { $0.type == "input" }.compactMap(\.input?.text), ["ls"])
        XCTAssertEqual(wire.requests.last { $0.type == "input" }?.lease, 9)
        backend.release()
        backend.input(.text("x"))
        backend.handle(.failure(id: wire.requests.last { $0.type == "acquire" }!.id, code: "busy", message: ""))
        XCTAssertEqual(backend.control, .viewOnly)
        XCTAssertEqual(wire.requests.filter { $0.type == "input" }.count, 1, "a refused request drops what waited")
    }
    @MainActor func testOnlyNetworkFailuresReportARetryableLoss() throws {
        XCTAssertTrue([ClientError.disconnected, .timeout, .queueFull].allSatisfy(\.isTransient))
        XCTAssertFalse([ClientError.tlsRejected, .invalidPairing, .incompatibleVersion, .protocolError].contains(where: \.isTransient))
        let (backend, _) = try connected()
        var events: [ConnectionEvent] = []
        backend.onConnection = { events.append($0) }
        backend.receive(.closed(.disconnected))
        backend.disconnect()
        XCTAssertEqual(events, [.lost(.disconnected)], "disconnect() itself reports nothing")
    }
    @MainActor func testLateAcquisitionStillAppliesAfterChangingPane() throws {
        let (backend, wire) = try connected()
        defer { backend.disconnect() }
        backend.select(7); backend.handle(.watching(id: wire.requests.last!.id, view: 70))
        backend.acquire(); let acquireID = wire.requests.last!.id
        backend.select(8); backend.handle(.watching(id: wire.requests.last!.id, view: 80))
        backend.handle(.control(id: acquireID, lease: 9))
        XCTAssertTrue(backend.isControlling)
        XCTAssertEqual(wire.requests.last!.type, "resize")
        XCTAssertEqual(wire.requests.last!.terminal, 8)
        XCTAssertFalse(wire.requests.contains { $0.type == "release" })
    }
    @MainActor func testCanceledAcquisitionReleasesLateGrant() throws {
        let (backend, wire) = try connected()
        defer { backend.disconnect() }
        backend.acquire(); let id = wire.requests.last!.id
        backend.release()
        backend.handle(.control(id: id, lease: 9))
        XCTAssertFalse(backend.isControlling)
        XCTAssertEqual(wire.requests.last!.type, "release")
        XCTAssertEqual(wire.requests.last!.lease, 9)
    }
    @MainActor func testHostTakeoverOrAnotherPhoneRevokesGlobalControl() throws {
        for control in [HostControl.local, HostControl(owner: "remote", device: "Other Phone", connected: true, mine: false)] {
            let (backend, wire) = try connected()
            backend.acquire(); backend.handle(.control(id: wire.requests.last!.id, lease: 9))
            backend.select(7); backend.handle(.watching(id: wire.requests.last!.id, view: 70))
            backend.handle(.catalog(id: 0, catalog: HostCatalog(terminals: terminals, control: control)))
            XCTAssertFalse(backend.isControlling)
            backend.input(.text("stale"))
            XCTAssertFalse(wire.requests.contains { $0.type == "input" })
            backend.disconnect(); XCTAssertTrue(wire.closed)
        }
    }
    @MainActor func testClosingSelectedPaneDoesNotReleaseInstanceControl() throws {
        let (backend, wire) = try connected()
        defer { backend.disconnect() }
        backend.acquire(); backend.handle(.control(id: wire.requests.last!.id, lease: 9))
        backend.select(7); backend.handle(.watching(id: wire.requests.last!.id, view: 70))
        backend.handle(.catalog(id: 0, catalog: HostCatalog(terminals: [terminals[1]], control: HostControl(owner: "remote", device: "Phone", connected: true, mine: true))))
        XCTAssertTrue(backend.isControlling)
        XCTAssertNil(backend.selectedTerminal)
        XCTAssertFalse(wire.requests.contains { $0.type == "release" })
        backend.select(8); backend.handle(.watching(id: wire.requests.last!.id, view: 80))
        XCTAssertEqual(wire.requests.last!.type, "resize")
        XCTAssertEqual(wire.requests.last!.seq, 2)
    }
    @MainActor func testLateWatchCannotResizeTheWrongPane() throws {
        let (backend, wire) = try connected()
        defer { backend.disconnect() }
        backend.acquire(); backend.handle(.control(id: wire.requests.last!.id, lease: 9))
        backend.select(7); let old = wire.requests.last!.id
        backend.select(8)
        backend.handle(.watching(id: old, view: 70))
        XCTAssertEqual(wire.requests.last!.type, "unwatch")
        XCTAssertFalse(wire.requests.contains { $0.type == "resize" })
        XCTAssertTrue(backend.isControlling)
    }
}

private func screen(view: UInt64, revision: UInt64, text: String) -> TerminalState {
    TerminalState(view: view, revision: revision, cols: 10, rows: 1, foreground: 0xffffff, background: 0,
                  cursor: TerminalCursor(row: 0, col: 0, visible: true), lines: [[Glyph(col: 0, text: text, width: 1, fg: 0xffffff, bg: 0, flags: 0)]])
}

extension BackendTests {
    @MainActor func testSwitchingPanesShowsTheLastSnapshotInsteadOfBlank() throws {
        let (backend, wire) = try connected()
        defer { backend.disconnect() }
        backend.select(7); backend.handle(.watching(id: wire.requests.last!.id, view: 70))
        backend.handle(.state(screen(view: 70, revision: 5, text: "a")))
        backend.select(8)
        XCTAssertNil(backend.state, "no snapshot of pane 8 yet")
        backend.handle(.watching(id: wire.requests.last!.id, view: 80))
        backend.handle(.state(screen(view: 80, revision: 9, text: "b")))
        backend.select(7)
        XCTAssertEqual(backend.state?.lines[0][0].text, "a", "the cached snapshot shows while the new watch starts")
        backend.handle(.state(screen(view: 70, revision: 6, text: "stale view")))
        XCTAssertEqual(backend.state?.lines[0][0].text, "a", "states of the closed view are ignored")
        backend.handle(.watching(id: wire.requests.last!.id, view: 71))
        backend.handle(.state(screen(view: 71, revision: 1, text: "c")))
        XCTAssertEqual(backend.state?.lines[0][0].text, "c", "a new view starts its own revision count")
        backend.handle(.catalog(id: 0, catalog: HostCatalog(terminals: [terminals[0]], control: .local)))
        XCTAssertNil(backend.snapshot(for: 8), "snapshots of closed panes are dropped")
    }

    @MainActor func testQuickSwitchBackUnwatchesTheEarlierWatchOfTheSamePane() throws {
        let (backend, wire) = try connected()
        defer { backend.disconnect() }
        backend.select(7); let first = wire.requests.last!.id
        backend.select(8); let second = wire.requests.last!.id
        backend.select(7); let third = wire.requests.last!.id
        backend.handle(.watching(id: first, view: 70))
        XCTAssertEqual(wire.requests.last!.type, "unwatch", "the first watch of pane 7 is stale even though pane 7 is selected again")
        XCTAssertEqual(wire.requests.last!.view, 70)
        backend.handle(.state(screen(view: 70, revision: 1, text: "stale")))
        XCTAssertNil(backend.state)
        backend.handle(.watching(id: second, view: 80))
        XCTAssertEqual(wire.requests.last!.view, 80)
        backend.handle(.watching(id: third, view: 71))
        backend.handle(.state(screen(view: 71, revision: 1, text: "current")))
        XCTAssertEqual(backend.state?.lines[0][0].text, "current")
    }

    @MainActor func testCatalogLoadedResetsOnDisconnect() throws {
        let (backend, _) = try connected()
        XCTAssertTrue(backend.catalogLoaded)
        backend.disconnect()
        XCTAssertFalse(backend.catalogLoaded)
        XCTAssertTrue(backend.sections.isEmpty)
    }

    @MainActor func testSelectingTheSameTerminalTwiceSendsOneWatch() throws {
        let (backend, wire) = try connected()
        defer { backend.disconnect() }
        backend.select(7); backend.select(7)
        XCTAssertEqual(wire.requests.filter { $0.type == "watch" }.count, 1)
        backend.select(nil)
        XCTAssertNil(backend.selectedTerminal)
    }

    @MainActor func testFontRequestsAreSerializedPerConnection() throws {
        let (backend, wire) = try connected()
        let font = String(repeating: "c", count: 64)
        var results: [String] = []
        backend.fetchFontChunk(font: font, offset: 0) { results.append("first:\(($0.map(\.offset)))") }
        let first = wire.requests.last!
        XCTAssertEqual(first.type, "font"); XCTAssertEqual(first.offset, 0)
        backend.fetchFontChunk(font: font, offset: 10) { results.append("second:\(($0.map(\.offset)))") }
        XCTAssertEqual(wire.requests.filter { $0.type == "font" }.count, 1, "the second request waits for the first response")
        backend.handle(.failure(id: first.id, code: "font_changed", message: "x"))
        XCTAssertEqual(results, ["first:failure(SottyClientCore.FontFetchError.host(\"font_changed\"))"])
        XCTAssertNil(backend.error, "font errors go to the downloader, not the connection banner")
        let second = wire.requests.last!
        XCTAssertEqual(second.offset, 10)
        backend.handle(.fontChunk(id: second.id, chunk: FontChunk(font: font, offset: 10, total: 20, data: Data(count: 10))))
        XCTAssertEqual(results.last, "second:success(10)")
        backend.fetchFontChunk(font: font, offset: 0) { results.append("third:\(($0.map(\.offset)))") }
        backend.disconnect()
        XCTAssertEqual(results.last, "third:failure(SottyClientCore.FontFetchError.disconnected)")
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

private extension ServerMessage {
    static func welcomeReach(_ json: String) throws -> [String]? {
        guard case .welcome(_, _, _, let reach) = try decode(Data(json.utf8)) else { throw ClientError.protocolError }
        return reach
    }
}
