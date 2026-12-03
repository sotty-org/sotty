import XCTest
@testable import SottyClientCore

/// A transport that records requests; the test answers them by calling `handle` on the backend.
private final class Wire: WireTransport {
    var requests: [ClientRequest] = []
    func start() {}
    func close() {}
    func send(_ request: ClientRequest) { requests.append(request) }
    func last(_ type: String) -> ClientRequest? { requests.last { $0.type == type } }
    func count(_ type: String) -> Int { requests.filter { $0.type == type }.count }
}

/// Time and delayed work under the test's control.
@MainActor private final class ManualTime {
    var now = Date(timeIntervalSinceReferenceDate: 1_000_000)
    private var queue: [(at: Date, work: @MainActor () -> Void)] = []
    var scheduled: Int { queue.count }
    func schedule(_ delay: TimeInterval, _ work: @escaping @MainActor () -> Void) { queue.append((now.addingTimeInterval(delay), work)) }
    func advance(_ seconds: TimeInterval) {
        now = now.addingTimeInterval(seconds)
        while let index = queue.indices.filter({ queue[$0].at <= now }).min(by: { queue[$0].at < queue[$1].at }) {
            let item = queue.remove(at: index)
            item.work()
        }
    }
}

private let remoteMine = HostControl(owner: "remote", device: "Phone", connected: true, mine: true)
private let folders = [HostFolder(key: "folder:/Users/h/sotty", title: "sotty", path: "/Users/h/sotty"),
                       HostFolder(key: "home", title: "Home", path: "/Users/h")]
private let shells = [
    TerminalInfo(terminal: 7, tab: 1, title: "zsh", cwd: "/Users/h/sotty", cols: 80, rows: 24, owner: "local", device: nil, connected: true, exited: false),
    TerminalInfo(terminal: 8, tab: 2, title: "vim", cwd: "/Users/h", cols: 80, rows: 24, owner: "local", device: nil, connected: true, exited: false)
]
private let tabInfos = [
    TabInfo(tab: 1, window: 100, windowIndex: 0, index: 0, active: true, title: "zsh", group: TabGroupInfo(key: "folder:/Users/h/sotty", title: "sotty")),
    TabInfo(tab: 2, window: 200, windowIndex: 1, index: 0, active: true, title: "vim", group: TabGroupInfo(key: "other", title: "Other"))
]
private func catalog(control: HostControl = .local, folders: [HostFolder]? = folders, extra: [TerminalInfo] = [], extraTabs: [TabInfo] = []) -> HostCatalog {
    HostCatalog(terminals: shells + extra, control: control, tabs: tabInfos + extraTabs, folders: folders)
}
private let newShell = TerminalInfo(terminal: 50, tab: 5, title: "zsh", cwd: "/Users/h/sotty", cols: 80, rows: 24, owner: "remote", device: "Phone",
                                    connected: true, exited: false)
private let newTabInfo = TabInfo(tab: 5, window: 100, windowIndex: 0, index: 1, active: true, title: "zsh",
                                 group: TabGroupInfo(key: "folder:/Users/h/sotty", title: "sotty"))

final class TabOperationWireTests: XCTestCase {
    func testFoldersDecodeAndAnOlderHostHasNone() throws {
        let json = #"{"type":"catalog","id":0,"terminals":[],"control":{"owner":"local","device":null,"connected":true,"mine":false},"folders":[{"key":"folder:/a","title":"a","path":"/a"},{"key":"folder:/a","title":"dup","path":"/b"},{"key":"","title":"bad","path":"/c"},{"title":"no key"},{"key":"home","title":"Home","path":"/Users/h"}]}"#
        guard case .catalog(_, let decoded) = try ServerMessage.decode(Data(json.utf8)) else { return XCTFail() }
        XCTAssertEqual(decoded.folders?.map(\.key), ["folder:/a", "home"], "duplicates and invalid entries are dropped, order kept")
        XCTAssertEqual(decoded.folders?.last, HostFolder(key: "home", title: "Home", path: "/Users/h"))
        let old = #"{"type":"catalog","id":0,"terminals":[],"control":{"owner":"local","device":null,"connected":true,"mine":false}}"#
        guard case .catalog(_, let oldCatalog) = try ServerMessage.decode(Data(old.utf8)) else { return XCTFail() }
        XCTAssertNil(oldCatalog.folders)
        let many = (0..<40).map { #"{"key":"k\#($0)","title":"t","path":"/p"}"# }.joined(separator: ",")
        let capped = #"{"type":"catalog","id":0,"terminals":[],"control":{"owner":"local","device":null,"connected":true,"mine":false},"folders":[\#(many)]}"#
        guard case .catalog(_, let cappedCatalog) = try ServerMessage.decode(Data(capped.utf8)) else { return XCTFail() }
        XCTAssertEqual(cappedCatalog.folders?.count, HostFolder.limit)
    }

    /// An empty `folders` is a host that can close tabs but has nowhere to open one; it is not an
    /// older host.
    func testEmptyFoldersAreNotAnOlderHost() throws {
        for list in ["[]", #"[{"title":"no key"}]"#] {
            let json = #"{"type":"catalog","id":0,"terminals":[],"control":{"owner":"local","device":null,"connected":true,"mine":false},"folders":\#(list)}"#
            guard case .catalog(_, let decoded) = try ServerMessage.decode(Data(json.utf8)) else { return XCTFail() }
            XCTAssertEqual(decoded.folders, [], list)
        }
    }

    func testTabOpenedAndClosedDecode() throws {
        guard case .tabOpened(let id, let tab, let terminal) = try ServerMessage.decode(Data(#"{"type":"tab_opened","id":4,"tab":5,"terminal":50}"#.utf8)) else { return XCTFail() }
        XCTAssertEqual([id, tab, terminal], [4, 5, 50])
        guard case .tabClosed(let closedID, let closed) = try ServerMessage.decode(Data(#"{"type":"tab_closed","id":6,"tab":5}"#.utf8)) else { return XCTFail() }
        XCTAssertEqual([closedID, closed], [6, 5])
        XCTAssertThrowsError(try ServerMessage.decode(Data(#"{"type":"tab_opened","id":4,"tab":5}"#.utf8)))
        XCTAssertThrowsError(try ServerMessage.decode(Data(#"{"type":"tab_closed","id":6}"#.utf8)))
    }

    /// The host rejects unknown fields, and `window` is an explicit null when the host chooses.
    func testRequestsCarryExactlyTheContractFields() throws {
        func fields(_ request: ClientRequest) throws -> [String: AnyHashable] {
            let frame = try FrameDecoder.encode(request)
            return try JSONSerialization.jsonObject(with: frame.dropFirst(4)) as! [String: AnyHashable]
        }
        var open = ClientRequest(id: 3, type: "new_tab"); open.lease = 9; open.folder = "home"; open.window = WindowChoice(nil)
        let any = try fields(open)
        XCTAssertEqual(Set(any.keys), ["id", "type", "lease", "folder", "window"])
        XCTAssertEqual(any["window"], NSNull())
        open.window = WindowChoice(200)
        XCTAssertEqual(try fields(open)["window"], 200)
        var close = ClientRequest(id: 4, type: "close_tab"); close.lease = 9; close.tab = 5
        XCTAssertEqual(try fields(close), ["id": 4, "type": "close_tab", "lease": 9, "tab": 5])
    }
}

final class TabOperationTests: XCTestCase {
    @MainActor private func connected(_ initial: HostCatalog = catalog()) -> (DirectBackend, Wire, ManualTime) {
        let wire = Wire(), time = ManualTime()
        let backend = DirectBackend(factory: { _, _ in wire }, clock: { time.now }, schedule: { time.schedule($0, $1) })
        backend.connect(try! fixturePairing()); backend.receive(.ready)
        backend.handle(.welcome(id: wire.requests.last!.id, version: 2, epoch: "test"))
        backend.handle(.catalog(id: wire.requests.last!.id, catalog: initial))
        return (backend, wire, time)
    }
    @MainActor private func takeControl(_ backend: DirectBackend, _ wire: Wire, lease: UInt64 = 9) {
        backend.acquire(); backend.handle(.control(id: wire.last("acquire")!.id, lease: lease))
        backend.handle(.catalog(id: 0, catalog: catalog(control: remoteMine)))
    }

    @MainActor func testViewOnlyTakesControlBeforeOpeningAndWaitsForTheLease() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        XCTAssertFalse(backend.isControlling)
        backend.openTab(folder: "home", window: nil)
        XCTAssertEqual(wire.requests.last?.type, "acquire", "view only: control first")
        XCTAssertEqual(wire.count("new_tab"), 0, "nothing is sent before the lease arrives")
        XCTAssertEqual(backend.tabRequest, .acquiring(.open(folder: "home", window: nil)))
        backend.openTab(folder: "home", window: nil)
        XCTAssertEqual(wire.count("acquire"), 1, "one operation at a time")
        backend.handle(.control(id: wire.last("acquire")!.id, lease: 9))
        let request = wire.last("new_tab")
        XCTAssertEqual(request?.lease, 9)
        XCTAssertEqual(request?.folder, "home")
        XCTAssertEqual(request?.window, .any)
        XCTAssertEqual(backend.tabRequest, .sending(.open(folder: "home", window: nil)))
    }

    @MainActor func testControllingOpensAtOnceAndWatchesTheNewPane() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.openTab(folder: "folder:/Users/h/sotty", window: 100)
        let request = wire.last("new_tab")!
        XCTAssertEqual(wire.count("acquire"), 1)
        XCTAssertEqual(request.window, .window(100))
        let catalogs = wire.count("catalog")
        backend.handle(.tabOpened(id: request.id, tab: 5, terminal: 50))
        XCTAssertEqual(backend.tabRequest, .idle)
        XCTAssertEqual(backend.tabEvent?.kind, .opened(tab: 5, terminal: 50))
        XCTAssertEqual(wire.last("watch")?.terminal, 50, "the new pane is watched before the catalog lists it")
        XCTAssertEqual(backend.selectedTerminal, 50)
        XCTAssertEqual(backend.openingTabs, [5])
        XCTAssertEqual(backend.newTabs, [5])
        XCTAssertEqual(wire.count("catalog"), catalogs + 1, "the catalog is asked for at once")
        XCTAssertEqual(TabLayout.screen(phase: backend.phase, catalogLoaded: true, tab: backend.tab(5), opening: backend.openingTabs.contains(5)), .opening)

        backend.handle(.watching(id: wire.last("watch")!.id, view: 500))
        XCTAssertEqual(wire.requests.last?.type, "resize", "a controlling phone sizes the new pane")
        XCTAssertEqual(wire.requests.last?.terminal, 50)
        backend.handle(.catalog(id: 0, catalog: catalog(control: remoteMine)))
        XCTAssertEqual(backend.selectedTerminal, 50, "a catalog from before the tab existed does not drop the watch")
        backend.handle(.catalog(id: 0, catalog: catalog(control: remoteMine, extra: [newShell], extraTabs: [newTabInfo])))
        XCTAssertEqual(backend.openingTabs, [])
        XCTAssertEqual(backend.selectedTerminal, 50)
        XCTAssertNotNil(backend.tab(5))
    }

    @MainActor func testAnOpenedTabTheCatalogNeverListsStopsWaiting() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.openTab(folder: "home", window: nil)
        backend.handle(.tabOpened(id: wire.last("new_tab")!.id, tab: 5, terminal: 50))
        for _ in 1..<DirectBackend.awaitingCatalogs { backend.handle(.catalog(id: 0, catalog: catalog(control: remoteMine))) }
        XCTAssertEqual(backend.openingTabs, [5])
        backend.handle(.catalog(id: 0, catalog: catalog(control: remoteMine)))
        XCTAssertEqual(backend.openingTabs, [])
        XCTAssertNil(backend.selectedTerminal)
        XCTAssertEqual(backend.newTabs, [])
    }

    @MainActor func testCloseWhileControllingAndWhileViewOnly() {
        let (backend, wire, time) = connected()
        defer { backend.disconnect() }
        backend.closeTab(2)
        XCTAssertEqual(wire.requests.last?.type, "acquire")
        XCTAssertEqual(wire.count("close_tab"), 0)
        backend.handle(.control(id: wire.last("acquire")!.id, lease: 9))
        let close = wire.last("close_tab")!
        XCTAssertEqual(close.tab, 2); XCTAssertEqual(close.lease, 9)
        backend.handle(.tabClosed(id: close.id, tab: 2))
        XCTAssertEqual(backend.tabEvent?.kind, .closed(tab: 2))
        XCTAssertEqual(backend.tabRequest, .idle)
        XCTAssertEqual(wire.requests.last?.type, "catalog")

        time.advance(1)
        backend.closeTab(1)
        XCTAssertEqual(wire.count("acquire"), 1, "already controlling")
        XCTAssertEqual(wire.last("close_tab")?.tab, 1)
        backend.handle(.tabClosed(id: wire.last("close_tab")!.id, tab: 1))
        XCTAssertEqual(backend.tabEvent?.kind, .closed(tab: 1))
        backend.closeTab(99)
        XCTAssertEqual(wire.count("close_tab"), 2, "a tab the catalog does not list is not sent")
    }

    /// The Mac's catalog push after Take Back Control can arrive after the host has already refused
    /// the request; the phone is view only from then on and does not take control again.
    @MainActor func testNotControllingEndsTheOperationWithoutTakingControlAgain() {
        let (backend, wire, time) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.openTab(folder: "home", window: nil)
        let catalogs = wire.count("catalog")
        backend.handle(.failure(id: wire.last("new_tab")!.id, code: "not_controlling", message: "x"))
        XCTAssertEqual(wire.count("catalog"), catalogs + 1, "the catalog shows who has control now")
        time.advance(5)
        XCTAssertEqual(wire.count("acquire"), 1, "only the user's Take Control takes control")
        XCTAssertEqual(wire.count("new_tab"), 1)
        XCTAssertEqual(backend.control, .viewOnly, "the host says this phone has no lease")
        XCTAssertEqual(backend.error, TabOperationMessage.controlFailed)
        XCTAssertEqual(backend.tabRequest, .idle)
        backend.input(.text("x"))
        XCTAssertEqual(wire.count("input"), 0, "the old lease is not used again")
    }

    /// The Mac takes control back while a third operation waits for the rate limit.
    @MainActor func testControlTakenBackWhileWaitingForTheRateLimitIsNotRetaken() {
        let (backend, wire, time) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.closeTab(1); backend.handle(.tabClosed(id: wire.last("close_tab")!.id, tab: 1))
        backend.closeTab(2); backend.handle(.tabClosed(id: wire.last("close_tab")!.id, tab: 2))
        backend.openTab(folder: "home", window: nil)
        XCTAssertEqual(backend.tabRequest, .waiting(.open(folder: "home", window: nil)))
        backend.handle(.catalog(id: 0, catalog: catalog(control: .local)))
        XCTAssertFalse(backend.isControlling)
        XCTAssertEqual(backend.tabRequest, .idle, "ends as soon as control goes, not when the timer fires")
        XCTAssertEqual(backend.error, TabOperationMessage.controlFailed)
        time.advance(2)
        XCTAssertEqual(wire.count("acquire"), 1, "not taken back after the Mac took control")
        XCTAssertEqual(wire.count("new_tab"), 0)
        XCTAssertEqual(backend.tabRequest, .idle)
        XCTAssertEqual(backend.error, TabOperationMessage.controlFailed)
    }

    /// The Mac takes control back while a third operation waits for the rate limit, and the user
    /// takes control again before the wait is over: the old operation is not sent with the new lease.
    @MainActor func testAnOperationEndedByTakeBackIsNotSentAfterControlIsRetaken() {
        let (backend, wire, time) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.closeTab(1); backend.handle(.tabClosed(id: wire.last("close_tab")!.id, tab: 1))
        backend.closeTab(2); backend.handle(.tabClosed(id: wire.last("close_tab")!.id, tab: 2))
        backend.openTab(folder: "home", window: nil)
        backend.handle(.catalog(id: 0, catalog: catalog(control: .local)))
        time.advance(0.3)
        takeControl(backend, wire, lease: 10)
        time.advance(2)
        XCTAssertEqual(wire.count("new_tab"), 0, "the ended operation's timer does nothing")
        XCTAssertEqual(backend.tabRequest, .idle)
    }

    /// The Mac takes control back during the send and the user takes control again before the
    /// host's `not_controlling` for the old lease arrives: the new lease is kept.
    @MainActor func testALateNotControllingKeepsTheNewLease() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.closeTab(1)
        let close = wire.last("close_tab")!
        backend.handle(.catalog(id: 0, catalog: catalog(control: .local)))
        XCTAssertFalse(backend.isControlling)
        takeControl(backend, wire, lease: 10)
        backend.handle(.failure(id: close.id, code: "not_controlling", message: "x"))
        XCTAssertTrue(backend.isControlling, "the new lease is not dropped")
        XCTAssertEqual(wire.count("acquire"), 2, "only the user's two acquires")
        backend.input(.text("x"))
        XCTAssertEqual(wire.count("input"), 0, "no view yet, but the lease stands")
        backend.select(7); backend.handle(.watching(id: wire.last("watch")!.id, view: 3))
        backend.input(.text("x"))
        XCTAssertEqual(wire.last("input")?.lease, 10)
    }

    /// The same while waiting to retry after `busy`.
    @MainActor func testControlTakenBackWhileWaitingToRetryBusyIsNotRetaken() {
        let (backend, wire, time) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.openTab(folder: "home", window: nil)
        backend.handle(.failure(id: wire.last("new_tab")!.id, code: "busy", message: "x"))
        backend.handle(.catalog(id: 0, catalog: catalog(control: .local)))
        XCTAssertEqual(backend.tabRequest, .idle, "ends as soon as control goes, not when the timer fires")
        time.advance(DirectBackend.busyRetryDelay + 1)
        XCTAssertEqual(wire.count("acquire"), 1, "not taken back after the Mac took control")
        XCTAssertEqual(wire.count("new_tab"), 1)
        XCTAssertEqual(backend.tabRequest, .idle)
        XCTAssertEqual(backend.error, TabOperationMessage.controlFailed)
    }

    @MainActor private func watch(_ backend: DirectBackend, _ wire: Wire, _ terminal: UInt64, view: UInt64) {
        backend.select(terminal)
        backend.handle(.watching(id: wire.last("watch")!.id, view: view))
    }

    /// Closing the tab on screen: its pane is unwatched before the close is sent, and an id-less
    /// MissingTerminal for it (the host may still send one) does not end the connection.
    @MainActor func testClosingTheWatchedTabStopsWatchingFirstAndKeepsTheConnection() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        watch(backend, wire, 7, view: 3)
        backend.closeTab(1)
        let close = wire.last("close_tab")!
        let unwatch = wire.last("unwatch")
        XCTAssertEqual(unwatch?.view, 3, "the pane on screen is unwatched before its tab closes")
        XCTAssertLessThan(unwatch?.id ?? .max, close.id)
        if let unwatch { backend.handle(.ack(id: unwatch.id, status: "ok", written: 0)) }
        backend.handle(.tabClosed(id: close.id, tab: 1))
        backend.handle(.failure(id: nil, code: "MissingTerminal", message: "The terminal has closed."))
        XCTAssertTrue(backend.isConnected)
        XCTAssertNil(backend.failure)
        XCTAssertNil(backend.error)
        XCTAssertEqual(backend.tabEvent?.kind, .closed(tab: 1))
        backend.select(nil)
        XCTAssertEqual(wire.count("unwatch"), 1, "nothing left to unwatch")
    }

    /// A pane closed on the Mac while watched: the host reports it without an id. Only that
    /// pane is dropped; the connection stays.
    @MainActor func testAnIdlessMissingTerminalDropsOnlyTheWatchedPane() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        watch(backend, wire, 7, view: 3)
        let catalogs = wire.count("catalog"), unwatches = wire.count("unwatch")
        backend.handle(.failure(id: nil, code: "MissingTerminal", message: "The terminal has closed."))
        XCTAssertTrue(backend.isConnected)
        XCTAssertNil(backend.failure)
        XCTAssertNil(backend.selectedTerminal)
        XCTAssertNil(backend.state)
        XCTAssertEqual(wire.count("unwatch"), unwatches, "the host has dropped the view already")
        XCTAssertEqual(wire.count("catalog"), catalogs + 1, "the catalog is asked for at once")
        XCTAssertTrue(backend.isControlling)
        backend.input(.text("x"))
        XCTAssertEqual(wire.count("input"), 0)
        backend.select(8)
        XCTAssertEqual(wire.last("watch")?.terminal, 8, "another pane can be watched")
    }

    /// While an unwatch is still on its way, an id-less MissingTerminal may be for that view;
    /// the pane on screen is kept, and the late unwatch's MissingView is not shown.
    @MainActor func testAMissingTerminalWhileUnwatchingKeepsThePaneOnScreen() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        watch(backend, wire, 7, view: 3)
        watch(backend, wire, 8, view: 4)
        let unwatch = wire.last("unwatch")!
        XCTAssertEqual(unwatch.view, 3)
        backend.handle(.failure(id: nil, code: "MissingTerminal", message: "The terminal has closed."))
        backend.handle(.failure(id: unwatch.id, code: "MissingView", message: "x"))
        XCTAssertTrue(backend.isConnected)
        XCTAssertEqual(backend.selectedTerminal, 8)
        XCTAssertNil(backend.error)
        backend.handle(.state(TerminalState(view: 4, revision: 1, cols: 80, rows: 24, foreground: 0, background: 0,
                                            cursor: TerminalCursor(row: 0, col: 0, visible: true), lines: [])))
        XCTAssertNotNil(backend.state, "the view on screen still delivers")
    }

    /// A close the Mac refuses leaves the tab open; the pane on screen is watched again.
    @MainActor func testARefusedCloseWatchesThePaneAgain() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        watch(backend, wire, 7, view: 3)
        let watches = wire.count("watch")
        backend.closeTab(1)
        XCTAssertEqual(wire.count("unwatch"), 1)
        backend.handle(.failure(id: wire.last("close_tab")!.id, code: "unknown_tab", message: "x"))
        XCTAssertEqual(wire.count("watch"), watches + 1)
        XCTAssertEqual(wire.last("watch")?.terminal, 7)
        XCTAssertEqual(backend.selectedTerminal, 7)
    }

    /// Releasing control gives up the close; the pane on screen is watched again.
    @MainActor func testReleasingDuringACloseWatchesThePaneAgain() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        watch(backend, wire, 7, view: 3)
        let watches = wire.count("watch")
        backend.closeTab(1)
        backend.release()
        XCTAssertEqual(wire.count("watch"), watches + 1)
        XCTAssertEqual(wire.last("watch")?.terminal, 7)
    }

    /// The Mac closes the tab anyway after the user released control during the close: the pane
    /// watched again is gone, and that is no error to show.
    @MainActor func testAReleasedCloseThatHappensAnywayShowsNoError() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        watch(backend, wire, 7, view: 3)
        backend.closeTab(1)
        let close = wire.last("close_tab")!
        backend.release()
        let rewatch = wire.last("watch")!
        XCTAssertEqual(rewatch.terminal, 7)
        backend.handle(.tabClosed(id: close.id, tab: 1))
        let catalogs = wire.count("catalog")
        backend.handle(.failure(id: rewatch.id, code: "MissingTerminal", message: "x"))
        XCTAssertTrue(backend.isConnected)
        XCTAssertNil(backend.error)
        XCTAssertNil(backend.selectedTerminal)
        XCTAssertNil(backend.state)
        XCTAssertGreaterThanOrEqual(wire.count("catalog"), catalogs + 1)
    }

    /// Other failed watches still say so.
    @MainActor func testOtherFailedWatchesStillShowAnError() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        backend.select(7)
        backend.handle(.failure(id: wire.last("watch")!.id, code: "Limit", message: "x"))
        XCTAssertEqual(backend.error, "The host rejected the request.")
    }

    /// Closing another tab leaves the watch alone.
    @MainActor func testClosingAnotherTabKeepsTheWatch() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        watch(backend, wire, 7, view: 3)
        backend.closeTab(2)
        XCTAssertEqual(wire.count("unwatch"), 0)
        XCTAssertEqual(wire.last("close_tab")?.tab, 2)
    }

    /// Other id-less errors are handled by code; only unknown ones end the connection.
    @MainActor func testIdlessErrorsByCode() {
        let (backend, wire, _) = connected()
        watch(backend, wire, 7, view: 3)
        backend.handle(.failure(id: nil, code: "StateTooLarge", message: "x"))
        XCTAssertTrue(backend.isConnected)
        XCTAssertEqual(backend.error, DirectBackend.stateTooLargeMessage)
        backend.handle(.failure(id: nil, code: "SomethingNew", message: "x"))
        XCTAssertFalse(backend.isConnected)
        XCTAssertEqual(backend.failure, .protocolError)
    }

    /// The Mac's Take Back Control is the user's choice; an operation in flight does not take control back.
    @MainActor func testControlTakenBackDuringTheRequestIsNotRetaken() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.closeTab(1)
        backend.handle(.catalog(id: 0, catalog: catalog(control: .local)))
        backend.handle(.failure(id: wire.last("close_tab")!.id, code: "not_controlling", message: "x"))
        XCTAssertEqual(wire.count("acquire"), 1)
        XCTAssertEqual(backend.error, TabOperationMessage.controlFailed)
    }

    @MainActor func testUnknownTargetsReportAndRefreshTheCatalog() {
        let cases: [(String, TabOperation, String)] = [
            ("unknown_folder", .open(folder: "home", window: nil), TabOperationMessage.unknownFolder),
            ("unknown_window", .open(folder: "home", window: 200), TabOperationMessage.unknownWindow),
            ("unknown_tab", .close(tab: 2), TabOperationMessage.unknownTab),
            ("bad_request", .open(folder: "home", window: nil), TabOperationMessage.openFailed),
            ("bad_request", .close(tab: 2), TabOperationMessage.closeFailed)
        ]
        for (code, operation, message) in cases {
            let (backend, wire, _) = connected()
            takeControl(backend, wire)
            switch operation {
            case .open(let folder, let window): backend.openTab(folder: folder, window: window)
            case .close(let tab): backend.closeTab(tab)
            }
            let sent = wire.requests.last!
            XCTAssertTrue(["new_tab", "close_tab"].contains(sent.type), code)
            let catalogs = wire.count("catalog")
            backend.handle(.failure(id: sent.id, code: code, message: "secret /Users/h/sotty token"))
            XCTAssertEqual(backend.error, message, code)
            XCTAssertFalse(backend.error!.contains("/Users"), "host text never reaches the message")
            XCTAssertEqual(backend.tabRequest, .idle, code)
            XCTAssertTrue(backend.isConnected, code)
            XCTAssertEqual(wire.count("catalog"), catalogs + (code.hasPrefix("unknown_") ? 1 : 0), code)
            backend.disconnect()
        }
    }

    @MainActor func testBusyIsRetriedOnceAfterAPause() {
        let (backend, wire, time) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.openTab(folder: "home", window: nil)
        backend.handle(.failure(id: wire.last("new_tab")!.id, code: "busy", message: "x"))
        XCTAssertEqual(backend.tabRequest, .waiting(.open(folder: "home", window: nil)))
        XCTAssertNil(backend.error)
        time.advance(DirectBackend.busyRetryDelay - 0.1)
        XCTAssertEqual(wire.count("new_tab"), 1, "not before the pause")
        time.advance(0.1)
        XCTAssertEqual(wire.count("new_tab"), 2)
        backend.handle(.failure(id: wire.last("new_tab")!.id, code: "busy", message: "x"))
        time.advance(5)
        XCTAssertEqual(wire.count("new_tab"), 2, "only once")
        XCTAssertEqual(backend.error, TabOperationMessage.busy)
        XCTAssertEqual(backend.tabRequest, .idle)
    }

    @MainActor func testBusyRetrySucceeds() {
        let (backend, wire, time) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.closeTab(2)
        backend.handle(.failure(id: wire.last("close_tab")!.id, code: "busy", message: "x"))
        time.advance(DirectBackend.busyRetryDelay)
        backend.handle(.tabClosed(id: wire.last("close_tab")!.id, tab: 2))
        XCTAssertEqual(backend.tabEvent?.kind, .closed(tab: 2))
        XCTAssertNil(backend.error)
    }

    @MainActor func testAtMostTwoOperationsASecond() {
        let (backend, wire, time) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.closeTab(1); backend.handle(.tabClosed(id: wire.last("close_tab")!.id, tab: 1))
        backend.closeTab(2); backend.handle(.tabClosed(id: wire.last("close_tab")!.id, tab: 2))
        time.advance(0.4)
        backend.openTab(folder: "home", window: nil)
        XCTAssertEqual(wire.count("new_tab"), 0, "a third within a second waits")
        XCTAssertEqual(backend.tabRequest, .waiting(.open(folder: "home", window: nil)))
        time.advance(0.6)
        XCTAssertEqual(wire.count("new_tab"), 0, "not yet one second plus the margin")
        time.advance(0.1)
        XCTAssertEqual(wire.count("new_tab"), 1, "sent 1.1 seconds after the first")
    }

    @MainActor func testAnOlderHostOffersNothingAndIsSentNothing() {
        let (backend, wire, _) = connected(catalog(folders: nil))
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.handle(.catalog(id: 0, catalog: catalog(control: remoteMine, folders: nil)))
        let actions = TabActions(backend: backend)
        XCTAssertFalse(backend.canManageTabs)
        XCTAssertFalse(actions.showsNewTab)
        XCTAssertFalse(actions.showsClose)
        XCTAssertTrue(backend.sections.allSatisfy { actions.folder(for: $0) == nil })
        let before = wire.requests.count
        backend.openTab(folder: "home", window: nil)
        backend.closeTab(1)
        actions.askToClose(backend.tab(1)!)
        XCTAssertNil(actions.closePrompt)
        actions.confirmClose(CloseTabPrompt(tab: backend.tab(1)!))
        XCTAssertEqual(wire.requests.count, before, "an older host drops the connection on requests it does not know")
    }

    @MainActor func testASecondOperationWaitsForTheFirstToFinish() {
        let (backend, wire, time) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.openTab(folder: "home", window: nil)
        time.advance(2)
        backend.openTab(folder: "folder:/Users/h/sotty", window: nil)
        backend.closeTab(1)
        XCTAssertEqual(wire.count("new_tab") + wire.count("close_tab"), 1, "one request in flight at a time")
        XCTAssertEqual(backend.tabRequest, .sending(.open(folder: "home", window: nil)))
        backend.handle(.tabOpened(id: wire.last("new_tab")!.id, tab: 5, terminal: 50))
        backend.closeTab(1)
        XCTAssertEqual(wire.count("close_tab"), 1, "accepted once the first has finished")
    }

    @MainActor func testAFolderTheCatalogDoesNotListIsNotSent() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.openTab(folder: "folder:/etc", window: nil)
        XCTAssertEqual(wire.count("new_tab"), 0)
    }

    @MainActor func testReleasingControlAbandonsTheOperation() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        backend.openTab(folder: "home", window: nil)
        let acquire = wire.last("acquire")!
        backend.release()
        XCTAssertEqual(backend.tabRequest, .idle)
        backend.handle(.control(id: acquire.id, lease: 9))
        XCTAssertEqual(wire.requests.last?.type, "release", "the late grant is handed back")
        XCTAssertEqual(wire.count("new_tab"), 0)
    }

    @MainActor func testRefusedControlEndsTheOperation() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        backend.openTab(folder: "home", window: nil)
        backend.handle(.failure(id: wire.last("acquire")!.id, code: "busy", message: "x"))
        XCTAssertEqual(backend.tabRequest, .idle)
        XCTAssertEqual(backend.error, TabOperationMessage.controlFailed)
        XCTAssertEqual(wire.count("new_tab"), 0)
    }

    @MainActor func testDisconnectCancelsAPendingRetry() {
        let (backend, wire, time) = connected()
        takeControl(backend, wire)
        backend.openTab(folder: "home", window: nil)
        backend.handle(.failure(id: wire.last("new_tab")!.id, code: "busy", message: "x"))
        backend.disconnect()
        time.advance(5)
        XCTAssertEqual(wire.count("new_tab"), 1)
        XCTAssertEqual(backend.tabRequest, .idle)
    }

    /// With no terminal window the Mac opens one first and answers up to 10 seconds later.
    @MainActor func testATabRequestWaitsLongerThanOtherRequestsBeforeTimingOut() {
        let (backend, wire, time) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.openTab(folder: "home", window: nil)
        XCTAssertEqual(wire.count("new_tab"), 1)
        time.advance(12)
        backend.tick()
        XCTAssertTrue(backend.isConnected, "a new window may take 10 seconds")
        if let renew = wire.last("renew") { backend.handle(.ack(id: renew.id, status: "ok", written: 0)) }
        time.advance(DirectBackend.tabRequestTimeout - 12 + 0.5)
        backend.tick()
        XCTAssertFalse(backend.isConnected)
        XCTAssertEqual(backend.failure, .timeout)
    }

    @MainActor func testOtherRequestsStillTimeOutAfterTenSeconds() {
        let (backend, _, time) = connected()
        defer { backend.disconnect() }
        backend.refresh()
        time.advance(DirectBackend.requestTimeout - 0.5)
        backend.tick()
        XCTAssertTrue(backend.isConnected)
        time.advance(1)
        backend.tick()
        XCTAssertEqual(backend.failure, .timeout)
    }

    /// A tab_opened that arrives after the user gave up control belongs to an abandoned operation:
    /// the phone does not jump to the new tab.
    @MainActor func testALateTabOpenedAfterReleaseIsNotFollowed() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.openTab(folder: "home", window: nil)
        let request = wire.last("new_tab")!
        backend.release()
        let watches = wire.count("watch"), catalogs = wire.count("catalog")
        backend.handle(.tabOpened(id: request.id, tab: 5, terminal: 50))
        XCTAssertNil(backend.tabEvent)
        XCTAssertNil(backend.selectedTerminal)
        XCTAssertEqual(wire.count("watch"), watches)
        XCTAssertEqual(backend.openingTabs, [])
        XCTAssertEqual(backend.newTabs, [])
        XCTAssertEqual(wire.count("catalog"), catalogs + 1, "the catalog shows the tab the Mac opened")
    }

    @MainActor func testEmptyFoldersStillAllowClosing() throws {
        let json = #"{"type":"catalog","id":0,"terminals":[{"terminal":7,"tab":1,"title":"zsh","cwd":"/Users/h","cols":80,"rows":24,"owner":"local","device":null,"connected":true,"exited":false}],"control":{"owner":"local","device":null,"connected":true,"mine":false},"folders":[]}"#
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        backend.handle(try ServerMessage.decode(Data(json.utf8)))
        XCTAssertTrue(backend.canManageTabs)
        XCTAssertFalse(backend.canOpenTabs)
        backend.closeTab(1)
        XCTAssertEqual(wire.requests.last?.type, "acquire")
        backend.handle(.control(id: wire.last("acquire")!.id, lease: 9))
        XCTAssertEqual(wire.last("close_tab")?.tab, 1)
    }

    @MainActor func testTheNewTabStaysHighlightedUntilSeenInTheList() {
        let (backend, wire, _) = connected()
        defer { backend.disconnect() }
        takeControl(backend, wire)
        backend.tabListVisible(true)
        backend.openTab(folder: "home", window: nil)
        backend.handle(.tabOpened(id: wire.last("new_tab")!.id, tab: 5, terminal: 50))
        backend.tabListVisible(false) // the phone shows the new tab
        backend.handle(.catalog(id: 0, catalog: catalog(control: remoteMine, extra: [newShell], extraTabs: [newTabInfo])))
        XCTAssertEqual(backend.newTabs, [5], "not seen in the list yet")
        backend.tabListVisible(true)
        XCTAssertEqual(backend.newTabs, [5], "highlighted while the list shows it")
        backend.tabListVisible(false)
        XCTAssertEqual(backend.newTabs, [], "gone once the list is left")
    }
}

final class TabActionsTests: XCTestCase {
    @MainActor private func connected(_ initial: HostCatalog = catalog()) -> (DirectBackend, Wire) {
        let wire = Wire()
        let backend = DirectBackend(factory: { _, _ in wire })
        backend.connect(try! fixturePairing()); backend.receive(.ready)
        backend.handle(.welcome(id: wire.requests.last!.id, version: 2, epoch: "test"))
        backend.handle(.catalog(id: wire.requests.last!.id, catalog: initial))
        return (backend, wire)
    }

    @MainActor func testClosingAsksFirstAndCancelSendsNothing() {
        let (backend, wire) = connected()
        defer { backend.disconnect() }
        let actions = TabActions(backend: backend)
        let tab = backend.tab(2)!
        actions.askToClose(tab)
        XCTAssertEqual(actions.closePrompt?.heading, "Close \u{201C}vim\u{201D}?")
        XCTAssertEqual(wire.count("acquire") + wire.count("close_tab"), 0, "nothing happens before the user confirms")
        actions.cancelClose()
        XCTAssertNil(actions.closePrompt)
        XCTAssertEqual(wire.count("acquire") + wire.count("close_tab"), 0)
        actions.askToClose(tab)
        actions.confirmClose(actions.closePrompt!)
        XCTAssertNil(actions.closePrompt)
        XCTAssertEqual(wire.requests.last?.type, "acquire", "view only: take control, then close")
        backend.handle(.control(id: wire.last("acquire")!.id, lease: 9))
        XCTAssertEqual(wire.last("close_tab")?.tab, 2)
    }

    @MainActor func testEntriesFollowTheHostsFolders() {
        let (backend, _) = connected()
        defer { backend.disconnect() }
        let actions = TabActions(backend: backend)
        XCTAssertTrue(actions.showsNewTab); XCTAssertTrue(actions.showsClose)
        XCTAssertEqual(actions.openTitle, "Take Control and Open")
        let sections = backend.sections
        XCTAssertEqual(sections.map { actions.folder(for: $0)?.key }, ["folder:/Users/h/sotty", nil], "only folder groups get a +")
        XCTAssertEqual(actions.windowChoices.map(\.label), ["Window 1", "Window 2"])
        XCTAssertEqual(actions.windowChoices.map(\.window), [100, 200])
        XCTAssertEqual(actions.defaultFolder(lastTab: nil)?.key, "folder:/Users/h/sotty", "the Mac's current tab in the front window")
        XCTAssertEqual(actions.defaultFolder(lastTab: 2)?.key, "folder:/Users/h/sotty", "a group that is not a folder falls back")
        XCTAssertEqual(actions.homePath, "/Users/h")
        backend.handle(.catalog(id: 0, catalog: HostCatalog(terminals: [shells[0]], control: .local, tabs: [tabInfos[0]], folders: [folders[1]])))
        XCTAssertEqual(actions.windowChoices.count, 0, "one window: no choice")
        XCTAssertNil(backend.sections.compactMap { actions.folder(for: $0) }.first, "the folder is no longer listed")
        XCTAssertEqual(actions.defaultFolder(lastTab: 1)?.key, "home", "first folder when the group has none")
        backend.handle(.catalog(id: 0, catalog: HostCatalog(terminals: [shells[0]], control: .local, tabs: [tabInfos[0]], folders: [])))
        XCTAssertFalse(actions.showsNewTab, "no folders: nothing to open in")
        XCTAssertTrue(actions.showsClose)
    }

    @MainActor func testTheCloseButtonSaysItTakesControlWhenViewOnly() {
        let (backend, wire) = connected()
        defer { backend.disconnect() }
        let actions = TabActions(backend: backend)
        XCTAssertEqual(actions.closeTitle, "Take Control and Close")
        backend.acquire(); backend.handle(.control(id: wire.last("acquire")!.id, lease: 9))
        XCTAssertEqual(actions.closeTitle, "Close Tab")
    }

    /// While an operation is under way the entries are disabled; a close confirmed anyway (its
    /// prompt was already open) says why nothing happened.
    @MainActor func testACloseConfirmedWhileBusySaysWhy() {
        let (backend, wire) = connected()
        defer { backend.disconnect() }
        let actions = TabActions(backend: backend)
        XCTAssertFalse(actions.isBusy)
        actions.askToClose(backend.tab(2)!)
        backend.openTab(folder: "home", window: nil)
        XCTAssertTrue(actions.isBusy)
        actions.confirmClose(actions.closePrompt!)
        XCTAssertEqual(backend.error, TabOperationMessage.inProgress)
        XCTAssertEqual(wire.count("acquire"), 1)
        XCTAssertEqual(wire.count("close_tab"), 0)
        XCTAssertEqual(backend.tabRequest, .acquiring(.open(folder: "home", window: nil)), "the first operation goes on")
        backend.handle(.control(id: wire.last("acquire")!.id, lease: 9))
        XCTAssertNil(backend.error, "cleared when the first operation is sent")
    }

    /// The Mac's home folder is listed last with the key "home", or with the key of a folder group
    /// when a tab's group is the home folder; the key switches as tabs come and go. A choice in
    /// the New Tab sheet stays on the same folder either way.
    @MainActor func testAChosenFolderStaysChosenWhenTheHomeKeyChanges() {
        let (backend, _) = connected()
        defer { backend.disconnect() }
        let actions = TabActions(backend: backend)
        let homeAsGroup = HostFolder(key: "folder:/Users/h", title: "Home", path: "/Users/h")
        func push(_ list: [HostFolder]) {
            backend.handle(.catalog(id: 0, catalog: HostCatalog(terminals: shells, control: .local, tabs: tabInfos, folders: list)))
        }
        XCTAssertEqual(actions.defaultFolder(lastTab: nil)?.key, "folder:/Users/h/sotty", "the default is another folder")
        let home = FolderChoice(folders[1])
        XCTAssertEqual(actions.selectedFolder(home, lastTab: nil)?.key, "home")
        push([folders[0], homeAsGroup])
        XCTAssertEqual(actions.selectedFolder(home, lastTab: nil), homeAsGroup, "\"home\" became the group's key")
        let homeGroup = FolderChoice(homeAsGroup)
        push(folders)
        XCTAssertEqual(actions.selectedFolder(homeGroup, lastTab: nil)?.key, "home", "and back")
        XCTAssertEqual(actions.selectedFolder(FolderChoice(folders[0]), lastTab: nil)?.key, "folder:/Users/h/sotty")
        let gone = FolderChoice(HostFolder(key: "folder:/gone", title: "gone", path: "/gone"))
        XCTAssertEqual(actions.selectedFolder(gone, lastTab: nil)?.key, "folder:/Users/h/sotty", "a folder no longer listed falls back")
        XCTAssertEqual(actions.selectedFolder(nil, lastTab: nil)?.key, "folder:/Users/h/sotty")
    }

    @MainActor func testHomePathIsTheLastFolderWhateverItsKey() {
        let (backend, _) = connected()
        defer { backend.disconnect() }
        let actions = TabActions(backend: backend)
        let other = TerminalInfo(terminal: 9, tab: 3, title: "sh", cwd: "/Users/other", cols: 80, rows: 24, owner: "local", device: nil, connected: true, exited: false)
        let homeAsGroup = HostFolder(key: "folder:/Users/h", title: "Home", path: "/Users/h")
        backend.handle(.catalog(id: 0, catalog: HostCatalog(terminals: shells + [other], control: .local, tabs: tabInfos,
                                                             folders: [folders[0], homeAsGroup])))
        XCTAssertNil(backend.homeDirectory, "two homes in the working directories: nothing to infer")
        XCTAssertEqual(actions.homePath, "/Users/h", "the home folder is a folder group here")
        backend.handle(.catalog(id: 0, catalog: HostCatalog(terminals: shells, control: .local, tabs: tabInfos, folders: nil)))
        XCTAssertEqual(actions.homePath, "/Users/h", "an older Mac: inferred from the working directories")
        XCTAssertEqual(actions.homePath, backend.homeDirectory)
    }

    @MainActor func testOpenTitleWhileControlling() {
        let (backend, wire) = connected()
        defer { backend.disconnect() }
        let actions = TabActions(backend: backend)
        backend.acquire(); backend.handle(.control(id: wire.last("acquire")!.id, lease: 9))
        XCTAssertEqual(actions.openTitle, "Open")
        actions.open(folders[0], window: 200)
        XCTAssertEqual(wire.last("new_tab")?.folder, "folder:/Users/h/sotty")
        XCTAssertEqual(wire.last("new_tab")?.window, .window(200))
    }
}

final class NewTabMarksTests: XCTestCase {
    func testMarksWaitForTheListThenClearWhenItIsLeft() {
        var marks = NewTabMarks()
        marks.add(5)
        marks.update(listVisible: true, present: [1])
        XCTAssertEqual(marks.marked, [5], "not listed yet: still waiting")
        marks.update(listVisible: false, present: [1, 5])
        XCTAssertEqual(marks.marked, [5])
        marks.update(listVisible: true, present: [1, 5])
        XCTAssertTrue(marks.contains(5))
        marks.update(listVisible: true, present: [1, 5])
        XCTAssertTrue(marks.contains(5), "stays while the list is on screen")
        marks.update(listVisible: false, present: [1, 5])
        XCTAssertFalse(marks.contains(5))
    }
    func testPruneDropsClosedTabsButKeepsOnesNotListedYet() {
        var marks = NewTabMarks()
        marks.add(5); marks.add(6)
        marks.prune(known: [1], pending: [5])
        XCTAssertEqual(marks.marked, [5])
        marks.remove(5)
        XCTAssertEqual(marks.marked, [])
    }
    func testLimiterSpacesTheThirdSend() {
        var limiter = TabRequestLimiter()
        let start = Date(timeIntervalSinceReferenceDate: 0)
        XCTAssertEqual(limiter.delay(at: start), 0)
        limiter.record(start); limiter.record(start.addingTimeInterval(0.2))
        XCTAssertEqual(limiter.delay(at: start.addingTimeInterval(0.3)), 0.8, accuracy: 1e-9)
        XCTAssertEqual(limiter.delay(at: start.addingTimeInterval(1)), 0.1, accuracy: 1e-9, "a margin over the host's one second")
        XCTAssertEqual(limiter.delay(at: start.addingTimeInterval(1.1)), 0)
        limiter.record(start.addingTimeInterval(1.1))
        XCTAssertEqual(limiter.delay(at: start.addingTimeInterval(1.1)), 0.2, accuracy: 1e-9)
    }
    func testOpeningScreenWaitsInsteadOfClosing() {
        XCTAssertEqual(TabLayout.screen(phase: .connected, catalogLoaded: true, tab: nil, opening: true), .opening)
        XCTAssertEqual(TabLayout.screen(phase: .connected, catalogLoaded: true, tab: nil, opening: false), .closed)
    }
}
