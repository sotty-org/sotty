import XCTest
@testable import SottyClientCore

private let sha = String(repeating: "c", count: 64)

private func pane(_ id: UInt64, tab: UInt64, _ title: String = "zsh", cwd: String? = nil, rect: PaneRect? = nil,
                  status: PaneStatus? = nil, exited: Bool = false) -> TerminalInfo {
    TerminalInfo(terminal: id, tab: tab, title: title, cwd: cwd, cols: 80, rows: 24, owner: "local", device: nil,
                 connected: true, exited: exited, rect: rect, status: status)
}

final class CatalogDecodingTests: XCTestCase {
    func testExtendedCatalogDecodesTabsRectsStatusAndFonts() throws {
        let json = #"""
        {"type":"catalog","id":3,"control":{"owner":"local","device":null,"connected":true,"mine":false},
         "terminals":[
          {"terminal":7,"tab":1,"title":"claude","cwd":"/Users/h/sotty","cols":80,"rows":24,"owner":"local","device":null,"connected":true,"exited":false,"rect":[0,0,0.6,1],"status":"blocked"},
          {"terminal":8,"tab":1,"title":"zsh","cwd":null,"cols":40,"rows":24,"owner":"local","device":null,"connected":true,"exited":false,"rect":[0.6,0,0.4,1],"status":"something_new"},
          {"terminal":9,"tab":2,"title":"zsh","cwd":null,"cols":80,"rows":24,"owner":"local","device":null,"connected":true,"exited":false,"rect":[0,0,1.5,1]}],
         "tabs":[
          {"tab":1,"window":11,"window_index":0,"index":0,"active":true,"title":"Claude Code","group":{"key":"k1","title":"sotty"},"focused":7,"status":"blocked","bypass":true},
          {"tab":2,"window":11,"window_index":0,"index":1,"active":false,"title":"cargo","group":null,"focused":null,"status":null,"bypass":false},
          {"tab":"broken"}],
         "fonts":[
          {"font":"\#(sha)","family":"Maple Mono NF CN","style":"Regular","roles":["primary","symbols"],"bytes":20971520,"format":"ttf"},
          {"font":"short","family":"Bad","style":"Regular","roles":["symbols"],"bytes":10,"format":"ttf"},
          {"font":"\#(String(repeating: "d", count: 64))","family":"Huge","style":"Regular","roles":["symbols"],"bytes":99999999999,"format":"ttf"}]}
        """#
        guard case .catalog(let id, let catalog) = try ServerMessage.decode(Data(json.utf8)) else { return XCTFail() }
        XCTAssertEqual(id, 3)
        XCTAssertEqual(catalog.terminals[0].rect, PaneRect(x: 0, y: 0, width: 0.6, height: 1))
        XCTAssertEqual(catalog.terminals[0].status, .blocked)
        XCTAssertNil(catalog.terminals[1].status, "unknown status values are ignored")
        XCTAssertNil(catalog.terminals[2].rect, "a rectangle outside the unit square is dropped")
        XCTAssertEqual(catalog.tabs?.count, 2, "a malformed tab entry is dropped, not the catalog")
        XCTAssertEqual(catalog.tabs?[0].group, TabGroupInfo(key: "k1", title: "sotty"))
        XCTAssertEqual(catalog.tabs?[0].focused, 7)
        XCTAssertTrue(catalog.tabs?[0].bypass ?? false)
        XCTAssertEqual(catalog.fonts.map(\.family), ["Maple Mono NF CN"], "invalid hashes and oversized files are not offered")
        XCTAssertEqual(catalog.fonts[0].roles, [.primary, .symbols])
    }

    func testOlderCatalogStillDecodesWithoutExtensionFields() throws {
        let json = #"{"type":"catalog","id":0,"control":{"owner":"unowned","device":null,"connected":false,"mine":false},"terminals":[{"terminal":1,"tab":5,"title":"zsh","cwd":null,"cols":80,"rows":24,"owner":"unowned","device":null,"connected":false,"exited":false}]}"#
        guard case .catalog(_, let catalog) = try ServerMessage.decode(Data(json.utf8)) else { return XCTFail() }
        XCTAssertNil(catalog.tabs)
        XCTAssertNil(catalog.terminals[0].rect)
        XCTAssertTrue(catalog.fonts.isEmpty)
    }

    func testFontChunkDecodingRejectsInconsistentSizes() throws {
        let data = Data(repeating: 7, count: 10).base64EncodedString()
        let ok = #"{"type":"font_chunk","id":4,"font":"\#(sha)","offset":90,"total":100,"data":"\#(data)"}"#
        guard case .fontChunk(4, let chunk) = try ServerMessage.decode(Data(ok.utf8)) else { return XCTFail() }
        XCTAssertTrue(chunk.isLast)
        let past = ok.replacingOccurrences(of: "\"offset\":90", with: "\"offset\":95")
        XCTAssertThrowsError(try ServerMessage.decode(Data(past.utf8)))
        let notBase64 = ok.replacingOccurrences(of: data, with: "%%%")
        XCTAssertThrowsError(try ServerMessage.decode(Data(notBase64.utf8)))
        let big = Data(count: FontChunk.maximumBytes + 1).base64EncodedString()
        let oversized = #"{"type":"font_chunk","id":4,"font":"\#(sha)","offset":0,"total":100000,"data":"\#(big)"}"#
        XCTAssertThrowsError(try ServerMessage.decode(Data(oversized.utf8)))
    }

    func testFontRequestEncodesFontAndOffset() throws {
        var request = ClientRequest(id: 9, type: "font"); request.font = sha; request.offset = 65536
        let frame = try FrameDecoder.encode(request)
        let object = try JSONSerialization.jsonObject(with: frame.dropFirst(4)) as? [String: AnyHashable]
        XCTAssertEqual(object, ["id": 9, "type": "font", "font": sha, "offset": 65536])
    }
}

final class TabLayoutTests: XCTestCase {
    func testRectValidation() {
        XCTAssertNotNil(PaneRect(array: [0, 0, 1, 1]))
        XCTAssertNotNil(PaneRect(array: [0.5, 0, 0.5001, 1]), "host rounding to four decimals is accepted")
        XCTAssertNil(PaneRect(array: [0, 0, 1]))
        XCTAssertNil(PaneRect(array: [-0.1, 0, 0.5, 1]))
        XCTAssertNil(PaneRect(array: [0, 0, 0, 1]))
        XCTAssertNil(PaneRect(array: [0.6, 0, 0.5, 1]))
        XCTAssertNil(PaneRect(array: [0, 0, .nan, 1]))
    }

    func testOverlappingOrMissingRectsFallBackToColumns() {
        let overlapping = [pane(1, tab: 1, rect: PaneRect(x: 0, y: 0, width: 0.6, height: 1)), pane(2, tab: 1, rect: PaneRect(x: 0.5, y: 0, width: 0.5, height: 1))]
        let (rects, fromHost) = TabLayout.resolvedRects(overlapping)
        XCTAssertFalse(fromHost)
        XCTAssertEqual(rects, [PaneRect(x: 0, y: 0, width: 0.5, height: 1), PaneRect(x: 0.5, y: 0, width: 0.5, height: 1)])
        let missing = [pane(1, tab: 1, rect: .full), pane(2, tab: 1)]
        XCTAssertFalse(TabLayout.resolvedRects(missing).1)
        let adjacent = [pane(1, tab: 1, rect: PaneRect(x: 0, y: 0, width: 0.5, height: 1)), pane(2, tab: 1, rect: PaneRect(x: 0.5, y: 0, width: 0.5, height: 1))]
        XCTAssertTrue(TabLayout.resolvedRects(adjacent).1, "touching edges are not an overlap")
    }

    func testSectionsFollowWindowsGroupsAndTabOrder() {
        let catalog = HostCatalog(terminals: [
            pane(1, tab: 10), pane(2, tab: 11), pane(3, tab: 12), pane(4, tab: 13), pane(5, tab: 99),
        ], tabs: [
            TabInfo(tab: 13, window: 2, windowIndex: 1, index: 0, title: "back window"),
            TabInfo(tab: 12, window: 1, windowIndex: 0, index: 2, title: "ios", group: TabGroupInfo(key: "b", title: "sotty-ios")),
            TabInfo(tab: 10, window: 1, windowIndex: 0, index: 0, title: "claude", group: TabGroupInfo(key: "a", title: "sotty")),
            TabInfo(tab: 11, window: 1, windowIndex: 0, index: 1, title: "cargo", group: TabGroupInfo(key: "a", title: "sotty")),
            TabInfo(tab: 14, window: 1, windowIndex: 0, index: 3, title: "no panes"),
        ])
        let sections = TabLayout.sections(for: catalog)
        XCTAssertEqual(sections.map(\.title), ["sotty · Window 1", "sotty-ios · Window 1", "Window 2", "Other Tabs"])
        XCTAssertEqual(sections.map { $0.tabs.map(\.tab) }, [[10, 11], [12], [13], [99]])
    }

    func testSingleWindowWithoutGroupsHasNoHeading() {
        let catalog = HostCatalog(terminals: [pane(1, tab: 10)], tabs: [TabInfo(tab: 10, window: 1, windowIndex: 0, index: 0, title: "zsh")])
        XCTAssertEqual(TabLayout.sections(for: catalog).map(\.title), [nil])
    }

    func testOlderHostGroupsTerminalsByTabField() {
        let catalog = HostCatalog(terminals: [
            pane(1, tab: 5, "claude", status: .working), pane(2, tab: 6, "vim"), pane(3, tab: 5, "zsh", status: .blocked),
        ])
        let sections = TabLayout.sections(for: catalog)
        XCTAssertEqual(sections.count, 1)
        let tabs = sections[0].tabs
        XCTAssertEqual(tabs.map(\.tab), [5, 6])
        XCTAssertEqual(tabs[0].panes.map(\.terminal), [1, 3])
        XCTAssertEqual(tabs[0].title, "claude")
        XCTAssertEqual(tabs[0].status, .blocked, "without tab status the most urgent pane wins")
        XCTAssertFalse(tabs[0].layoutFromHost)
    }

    func testPhoneFocusPrefersLocalChoiceThenHostFocusThenFirstLivePane() {
        let catalog = HostCatalog(terminals: [pane(1, tab: 1, exited: true), pane(2, tab: 1), pane(3, tab: 1)],
                                  tabs: [TabInfo(tab: 1, window: 1, windowIndex: 0, index: 0, title: "t", focused: 3)])
        let tab = TabLayout.sections(for: catalog)[0].tabs[0]
        XCTAssertEqual(TabLayout.focusedPane(in: tab, preferred: 2), 2)
        XCTAssertEqual(TabLayout.focusedPane(in: tab, preferred: nil), 3)
        XCTAssertEqual(TabLayout.focusedPane(in: tab, preferred: 1), 3, "an exited pane is never focused")
        XCTAssertEqual(TabLayout.focusedPane(in: tab, preferred: 42), 3)
        XCTAssertEqual(TabLayout.adjacentPane(in: tab, from: 2, step: 1), 3)
        XCTAssertNil(TabLayout.adjacentPane(in: tab, from: 3, step: 1))
        XCTAssertNil(TabLayout.adjacentPane(in: tab, from: 2, step: -1), "exited panes are skipped and there is no wrap")
    }

    func testDisplayPathShortensOnlyTheHomeDirectory() {
        let home = "/Users/henrylo"
        XCTAssertEqual(TabLayout.displayPath("/Users/henrylo/Documents/sotty", home: home), "~/Documents/sotty")
        XCTAssertEqual(TabLayout.displayPath("/Users/henrylo", home: home), "~")
        XCTAssertEqual(TabLayout.displayPath("/Users/Shared/x", home: home), "/Users/Shared/x")
        XCTAssertEqual(TabLayout.displayPath("/Users/henrylo2/x", home: home), "/Users/henrylo2/x", "a longer name is not the home")
        XCTAssertEqual(TabLayout.displayPath("/Users/henrylo/x", home: nil), "/Users/henrylo/x")
        XCTAssertEqual(TabLayout.displayPath("/opt/homebrew", home: home), "/opt/homebrew")
        XCTAssertNil(TabLayout.displayPath("", home: home))
    }

    func testHomeIsInferredOnlyWhenOneUserDirectoryAppears() {
        XCTAssertEqual(TabLayout.inferredHome([pane(1, tab: 1, cwd: "/Users/h/sotty"), pane(2, tab: 1, cwd: "/Users/Shared/x"), pane(3, tab: 1, cwd: "/tmp")]), "/Users/h")
        XCTAssertNil(TabLayout.inferredHome([pane(1, tab: 1, cwd: "/Users/a/x"), pane(2, tab: 1, cwd: "/Users/b")]), "two users: do not guess")
        XCTAssertNil(TabLayout.inferredHome([pane(1, tab: 1, cwd: "/Users/Shared/x")]))
    }

    func testSharedIsNeverAHomeWhateverItsCase() {
        // The default APFS volume ignores case, so `cd /users/shared` lands in the same folder.
        XCTAssertEqual(TabLayout.inferredHome([pane(1, tab: 1, cwd: "/Users/h/sotty"), pane(2, tab: 1, cwd: "/Users/shared/x")]), "/Users/h")
        XCTAssertNil(TabLayout.inferredHome([pane(1, tab: 1, cwd: "/Users/SHARED")]))
    }

    func testTabScreenWaitsForTheCatalogAndOffersReconnecting() {
        let catalog = HostCatalog(terminals: [pane(1, tab: 1)], tabs: [TabInfo(tab: 1, window: 1, windowIndex: 0, index: 0, title: "t")])
        let tab = TabLayout.sections(for: catalog)[0].tabs[0]
        XCTAssertEqual(TabLayout.screen(phase: .disconnected, catalogLoaded: false, tab: nil), .disconnected,
                       "a lost connection is not an exited tab")
        XCTAssertEqual(TabLayout.screen(phase: .connecting, catalogLoaded: false, tab: nil), .connecting)
        XCTAssertEqual(TabLayout.screen(phase: .connected, catalogLoaded: false, tab: nil), .loading, "not closed before the first catalog")
        XCTAssertEqual(TabLayout.screen(phase: .connected, catalogLoaded: true, tab: nil), .closed)
        XCTAssertEqual(TabLayout.screen(phase: .connected, catalogLoaded: true, tab: tab), .open)
        let exited = TabLayout.sections(for: HostCatalog(terminals: [pane(1, tab: 1, exited: true)]))[0].tabs[0]
        XCTAssertEqual(TabLayout.screen(phase: .connected, catalogLoaded: true, tab: exited), .noLivePanes)
    }

    func testEnteringATabPinsThePaneAgainstLaterMacFocusChanges() {
        func tab(focused: UInt64) -> TabSummary {
            TabLayout.sections(for: HostCatalog(terminals: [pane(1, tab: 1), pane(2, tab: 1)],
                                                tabs: [TabInfo(tab: 1, window: 1, windowIndex: 0, index: 0, title: "t", focused: focused)]))[0].tabs[0]
        }
        var memory = PaneFocusMemory()
        XCTAssertEqual(memory.focusedPane(in: tab(focused: 2)), 2, "follows the Mac until the tab is entered")
        memory.pin(tab(focused: 2))
        XCTAssertEqual(memory.focusedPane(in: tab(focused: 1)), 2, "the Mac moving focus does not switch the phone")
        XCTAssertTrue(memory.choose(1, in: tab(focused: 1)))
        XCTAssertEqual(memory.focusedPane(in: tab(focused: 2)), 1)
        XCTAssertFalse(memory.choose(9, in: tab(focused: 2)))
    }

    private func twoPaneTab() -> TabSummary {
        TabLayout.sections(for: HostCatalog(terminals: [pane(1, tab: 1), pane(2, tab: 1)],
                                            tabs: [TabInfo(tab: 1, window: 1, windowIndex: 0, index: 0, title: "t", focused: 1)]))[0].tabs[0]
    }

    /// Opens tab 1 on Mac a and picks its second pane, then the connection drops.
    private func screensOnMacA() -> HostScreens {
        var screens = HostScreens()
        screens.connect(to: "a")
        screens.path = [1]
        XCTAssertTrue(screens.panes.choose(2, in: twoPaneTab()))
        return screens
    }

    func testReconnectingTheSameMacKeepsTheOpenTabAndPanes() {
        var screens = screensOnMacA()
        screens.reconnect(to: "a")
        XCTAssertEqual(screens.host, "a")
        XCTAssertEqual(screens.path, [1])
        XCTAssertEqual(screens.panes.focusedPane(in: twoPaneTab()), 2)
    }

    func testReconnectingAnotherMacDropsTheOpenTabAndPanes() {
        var screens = screensOnMacA()
        screens.reconnect(to: "b")
        XCTAssertEqual(screens.host, "b")
        XCTAssertEqual(screens.path, [], "tab 1 on Mac b is a different tab")
        XCTAssertEqual(screens.panes, PaneFocusMemory())
        XCTAssertEqual(screens.panes.focusedPane(in: twoPaneTab()), 1, "follows Mac b's focus")
    }

    func testConnectingFromTheMacListStartsAtTheTabList() {
        var same = screensOnMacA()
        same.connect(to: "a")
        XCTAssertEqual(same.path, [])
        XCTAssertEqual(same.panes.focusedPane(in: twoPaneTab()), 2, "pane choices stay for the same Mac")
        var other = screensOnMacA()
        other.connect(to: "b")
        XCTAssertEqual(other.path, [])
        XCTAssertEqual(other.panes, PaneFocusMemory())
    }

    func testAccessibleTextKeepsColumnGaps() {
        let state = TerminalState(view: 1, revision: 1, cols: 10, rows: 1, foreground: 0, background: 0,
                                  cursor: TerminalCursor(row: 0, col: 0, visible: false),
                                  lines: [[Glyph(col: 0, text: "你", width: 2, fg: 0, bg: 0, flags: 0), Glyph(col: 4, text: "a", width: 1, fg: 0, bg: 0, flags: 0)]])
        XCTAssertEqual(state.accessibleText, "你  a")
    }
}
