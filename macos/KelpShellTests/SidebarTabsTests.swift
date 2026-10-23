// 侧栏的 tab 列表（SidebarTabs.swift），和它在 ChromeController、TerminalWindowController 里的接线。
// 窗口只建不显示，tearDown 里放掉（留着会在后面的测试里占主线程，见 NativeChromeTests）。中键、
// 悬停的事件在进程内合成，直接交给自己的 view（AGENTS.md）。

import AppKit
import CKelp
import XCTest

@testable import KelpShell

@MainActor
final class SidebarTabsTests: XCTestCase {
    var window: NSWindow!
    var sidebar: SidebarTabsController!
    var calls: [String] = []

    let three = TabSnapshot(
        active: 7,
        tabs: [
            TabItem(id: 5, title: "zsh"),
            TabItem(id: 7, title: "claude", status: .working, tooltip: "Working\nPermissions bypassed"),
            TabItem(id: 9, title: "old", status: .error, tooltip: "Error", exited: true),
        ])

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        sidebar = SidebarTabsController(background: SidebarBackground())
        sidebar.actions = recording()
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 220, height: 300), styleMask: [.titled],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentViewController = sidebar
        window.setContentSize(NSSize(width: 220, height: 300))
    }

    override func tearDown() async throws {
        XCTAssertFalse(window.isVisible, "the tests never show a window")
        window.contentViewController = nil
        window = nil
        sidebar = nil
    }

    func recording() -> TabActions {
        TabActions(
            select: { [unowned self] in calls.append("select \($0)") },
            close: { [unowned self] in calls.append("close \($0)") },
            new: { [unowned self] in calls.append("new") })
    }

    func show(_ snapshot: TabSnapshot) {
        sidebar.show(snapshot)
        window.layoutIfNeeded()
    }

    func cell(_ row: Int) -> SidebarTabCell? {
        sidebar.table.view(atColumn: 0, row: row, makeIfNecessary: true) as? SidebarTabCell
    }

    /// 一行一个 tab：标题、状态图标和 tooltip、退出的淡色、VoiceOver 的角色和 label（标题接上状态）；
    /// 活动 tab 是选中行。
    /// 按快照设选中行不算用户点的，不调 select。
    func testShowsTheSnapshot() throws {
        show(three)
        XCTAssertEqual(sidebar.table.numberOfRows, 3)
        XCTAssertEqual(sidebar.table.selectedRow, 1)
        XCTAssertEqual(calls, [])

        let zsh = try XCTUnwrap(cell(0))
        XCTAssertEqual(zsh.title.stringValue, "zsh")
        XCTAssertTrue(zsh.icon.isHidden)
        XCTAssertEqual(zsh.title.textColor, .labelColor)
        XCTAssertEqual(zsh.accessibilityRole(), .cell)
        XCTAssertEqual(zsh.accessibilityLabel(), "zsh")
        XCTAssertNil(zsh.accessibilityValue() as? String)

        let claude = try XCTUnwrap(cell(1))
        XCTAssertFalse(claude.icon.isHidden)
        XCTAssertEqual(claude.icon.status, .working)
        XCTAssertEqual(claude.icon.toolTip, "Working\nPermissions bypassed")
        XCTAssertNil(claude.toolTip, "the tooltip sits on the icon only")
        XCTAssertEqual(claude.accessibilityLabel(), "claude, Working, Permissions bypassed")
        XCTAssertNil(claude.accessibilityValue() as? String)
        XCTAssertEqual(claude.close.accessibilityLabel(), "Close Tab")
        XCTAssertEqual(claude.close.toolTip, "Close Tab")

        let old = try XCTUnwrap(cell(2))
        XCTAssertEqual(old.title.textColor, .tertiaryLabelColor)
        XCTAssertEqual(old.icon.status, .error)
    }

    /// VoiceOver：每格有 "Close Tab" 动作，关的是这一格现在的 tab。同一个 tab 的状态变了发
    /// .titleChanged；格子拿去给别的 tab 用时不发。
    func testVoiceOverClosesAndRetitles() throws {
        let posts = Posts()
        defer { posts.restore() }
        show(three)
        let claude = try XCTUnwrap(cell(1))
        let close = try XCTUnwrap(claude.accessibilityCustomActions()?.first)
        XCTAssertEqual(close.name, "Close Tab")
        XCTAssertTrue(close.handler?() ?? false)
        XCTAssertEqual(calls, ["close 7"])

        var blocked = three
        blocked.tabs[1].status = .blocked
        blocked.tabs[1].tooltip = "Waiting for you"
        show(blocked)
        XCTAssertTrue(cell(1) === claude)
        XCTAssertEqual(claude.accessibilityLabel(), "claude, Waiting for you")
        XCTAssertEqual(posts.titleChanges(claude), 1)

        // 重建列表时表格不一定复用格子（实测 reloadData 以后拿到的是新的），直接给格子换 tab。
        claude.tab = TabItem(id: 8, title: "vim")
        XCTAssertEqual(claude.accessibilityLabel(), "vim")
        XCTAssertEqual(posts.titleChanges(claude), 1, "a reused cell is not a retitle")
    }

    /// 整份替换，按 id 对比：id 和顺序没变时只重载变了的行（working 的那一行不重来）；变了就整个
    /// 重建，选中行跟着 active。
    func testReplacesTheListByID() throws {
        show(three)
        let working = try XCTUnwrap(cell(1))
        let spinner = try XCTUnwrap(working.icon.spinner)

        var renamed = three
        renamed.tabs[0].title = "vim"
        show(renamed)
        XCTAssertEqual(cell(0)?.title.stringValue, "vim")
        XCTAssertTrue(cell(1) === working, "an unchanged row was reloaded")
        XCTAssertTrue(working.icon.spinner === spinner)

        show(TabSnapshot(active: 5, tabs: [three.tabs[2], three.tabs[0]]))
        XCTAssertEqual(sidebar.table.numberOfRows, 2)
        XCTAssertEqual(cell(0)?.title.stringValue, "old")
        XCTAssertEqual(sidebar.table.selectedRow, 1)

        show(.empty)
        XCTAssertEqual(sidebar.table.numberOfRows, 0)
        XCTAssertEqual(sidebar.table.selectedRow, -1)
        XCTAssertEqual(calls, [])
    }

    /// 用户选了一行：kelp_tab_select。Rust 回发的快照把选中行设回 active，不再调 select。
    func testSelectingARowSelectsTheTab() {
        show(three)
        sidebar.table.selectRowIndexes(IndexSet(integer: 2), byExtendingSelection: false)
        XCTAssertEqual(calls, ["select 9"])
        show(three)
        XCTAssertEqual(sidebar.table.selectedRow, 1)
        XCTAssertEqual(calls, ["select 9"])
    }

    /// 中键在第 row 行的中间按下或者松开。
    func middle(_ type: NSEvent.EventType, row: Int) throws -> NSEvent {
        let table = sidebar.table
        let rect = table.rect(ofRow: row)
        let point = table.convert(NSPoint(x: rect.midX, y: rect.midY), to: nil)
        let other = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: type, location: point, modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1,
                pressure: 1))
        // mouseEvent 给不了按键号（总是 0）：经 CGEvent 改成中键再转回来。只在进程里建，不投递。
        let cg = try XCTUnwrap(other.cgEvent)
        cg.setIntegerValueField(.mouseEventButtonNumber, value: 2)
        let event = try XCTUnwrap(NSEvent(cgEvent: cg))
        XCTAssertEqual(event.buttonNumber, 2)
        return event
    }

    /// × 和中键：kelp_tab_close。中键松开时还在按下的那一行才关，和顶部 tab 条一样。
    func testCloseButtonAndMiddleClick() throws {
        show(three)
        try XCTUnwrap(cell(0)).close.performClick(nil)
        XCTAssertEqual(calls, ["close 5"])

        let table = sidebar.table
        table.otherMouseDown(with: try middle(.otherMouseDown, row: 2))
        XCTAssertEqual(calls, ["close 5"], "nothing closes on the press")
        table.otherMouseUp(with: try middle(.otherMouseUp, row: 2))
        XCTAssertEqual(calls, ["close 5", "close 9"])
        XCTAssertEqual(table.selectedRow, 1, "a middle click does not select")

        // 按下以后移到别的行再松开：不关。
        table.otherMouseDown(with: try middle(.otherMouseDown, row: 2))
        table.otherMouseUp(with: try middle(.otherMouseUp, row: 0))
        XCTAssertEqual(calls, ["close 5", "close 9"])
    }

    /// 第 row 行中间（row 为 nil 时在最后一行下面的空白处）的鼠标事件。
    func click(_ type: NSEvent.EventType, row: Int?, flags: NSEvent.ModifierFlags = []) -> NSEvent {
        let table = sidebar.table
        let rect = row.map { table.rect(ofRow: $0) } ?? table.rect(ofRow: table.numberOfRows - 1).offsetBy(dx: 0, dy: 100)
        return NSEvent.mouseEvent(
            with: type, location: table.convert(NSPoint(x: rect.midX, y: rect.midY), to: nil),
            modifierFlags: flags, timestamp: 0, windowNumber: window.windowNumber, context: nil,
            eventNumber: 0, clickCount: 1, pressure: 1)!
    }

    /// 右键和 Ctrl+点击一行：kelp_tab_context_menu，带表格和按下的点，不改选中行；空白处是
    /// kelp_tab_bar_context_menu。
    func testRightClicksAskForMenus() throws {
        var menus: [String] = []
        let table = sidebar.table
        sidebar.actions.contextMenu = { id, view, point in
            menus.append("tab \(id)")
            XCTAssertTrue(view === table)
            XCTAssertEqual(table.row(at: point), 2)
        }
        sidebar.actions.barContextMenu = { view, point in
            menus.append("bar")
            XCTAssertTrue(view === table)
            XCTAssertEqual(table.row(at: point), -1)
        }
        show(three)
        table.rightMouseDown(with: click(.rightMouseDown, row: 2))
        table.mouseDown(with: click(.leftMouseDown, row: 2, flags: .control))
        table.rightMouseDown(with: click(.rightMouseDown, row: nil))
        table.mouseDown(with: click(.leftMouseDown, row: nil, flags: .control))
        XCTAssertEqual(menus, ["tab 9", "tab 9", "bar", "bar"])
        XCTAssertEqual(table.selectedRow, 1)
        XCTAssertEqual(calls, [])
    }

    func key(_ chars: String, _ code: UInt16) {
        window.sendEvent(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, characters: chars,
                charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code)!)
    }

    /// 正在改名的输入框（叠在表格上）。
    var field: NSTextField? { sidebar.table.subviews.compactMap { $0 as? NSTextField }.first }

    /// 改名（双击一行、BEGIN_TAB_RENAME）：输入框叠在那一行的标题上，预填标题，标题藏起来；Return
    /// 提交给 kelp_tab_rename，带预填的标题；Esc 不调。【实测】不显示的窗口里合成的按下不跑表格的
    /// 跟踪循环（testSelectingARowKeepsTheKeyboardInTheTerminal），双击只看 doubleAction 接上了。
    func testRenamingARow() throws {
        var renames: [String] = []
        sidebar.actions.rename = { renames.append("\($0) \($1) \($2)") }
        show(three)
        let table = sidebar.table
        XCTAssertTrue(table.target === sidebar)
        XCTAssertNotNil(table.doubleAction)

        sidebar.beginRename(7)
        let input = try XCTUnwrap(field)
        XCTAssertEqual(input.stringValue, "claude")
        XCTAssertEqual(input.accessibilityLabel(), "Tab Name")
        let row = table.rect(ofRow: 1)
        XCTAssertEqual(input.frame.midY, row.midY, accuracy: 1)
        let claude = try XCTUnwrap(cell(1))
        XCTAssertTrue(claude.title.isHidden)
        XCTAssertFalse(try XCTUnwrap(cell(0)).title.isHidden)
        // 输入框的左右在标题的左边和 × 的左边之间。
        let title = claude.convert(claude.title.frame, to: table)
        let close = claude.convert(claude.close.frame, to: table)
        XCTAssertLessThan(input.frame.minX, title.minX)
        XCTAssertLessThan(input.frame.maxX, close.maxX)

        key("x", 7)
        key("\r", 36)
        XCTAssertEqual(renames, ["7 x claude"])
        XCTAssertNil(field)
        XCTAssertFalse(claude.title.isHidden)

        sidebar.beginRename(5)
        XCTAssertNotNil(field)
        key("\u{1b}", 53)
        XCTAssertEqual(renames, ["7 x claude"], "escape does not rename")
        XCTAssertNil(field)
        sidebar.beginRename(42)
        XCTAssertNil(field)
    }

    /// 双击一行（doubleAction 带 clickedRow 调到 renameRow）：那一行开始改名；空白处（-1）和越界的
    /// 行不开始。
    func testDoubleClickingARowRenamesIt() {
        show(three)
        sidebar.renameRow(-1)
        sidebar.renameRow(3)
        XCTAssertNil(sidebar.rename.id)
        sidebar.renameRow(2)
        XCTAssertEqual(sidebar.rename.id, 9)
        XCTAssertEqual(field?.stringValue, "old")
    }

    /// 侧栏变宽：输入框的右边跟着 × 走。
    func testTheFieldFollowsTheSidebarWidth() throws {
        show(three)
        sidebar.beginRename(7)
        let input = try XCTUnwrap(field)
        let narrow = input.frame.maxX
        window.setContentSize(NSSize(width: 360, height: 300))
        window.layoutIfNeeded()
        let claude = try XCTUnwrap(cell(1))
        let close = claude.convert(claude.close.frame, to: sidebar.table)
        XCTAssertEqual(input.frame.maxX - narrow, 140, accuracy: 1)
        XCTAssertLessThan(input.frame.maxX, close.maxX)
    }

    /// 编辑中：那个 tab 没了就取消（不调）；活动 tab 换了就提交；行挪了输入框跟着走。
    func testTheSnapshotEndsARename() throws {
        var renames: [String] = []
        sidebar.actions.rename = { renames.append("\($0) \($1) \($2)") }
        show(three)
        sidebar.beginRename(9)
        var gone = three
        gone.tabs.removeLast()
        show(gone)
        XCTAssertNil(field)
        XCTAssertEqual(renames, [])
        XCTAssertNil(sidebar.rename.id)

        sidebar.beginRename(7)
        let input = try XCTUnwrap(field)
        var moved = three
        moved.tabs.removeFirst()
        show(moved)
        XCTAssertTrue(input.superview === sidebar.table)
        XCTAssertEqual(input.frame.midY, sidebar.table.rect(ofRow: 0).midY, accuracy: 1)
        XCTAssertTrue(try XCTUnwrap(cell(0)).title.isHidden)
        XCTAssertFalse(try XCTUnwrap(cell(1)).title.isHidden)
        moved.active = 9
        show(moved)
        XCTAssertNil(field)
        XCTAssertEqual(renames, ["7 claude claude"])
        XCTAssertFalse(try XCTUnwrap(cell(0)).title.isHidden)
    }

    /// 中键按下以后、松开之前列表变了：按 tab 算，不按行号。在第 2 行（id 3）按下，前面的 id 1 关掉了：
    /// 在原来的位置松开是 id 4 那一行，不关；移到 id 3 现在的那一行松开，关的是 id 3。
    func testMiddleClickAcrossASnapshotClosesThePressedTab() throws {
        let four = TabSnapshot(
            active: 2, tabs: (1...4).map { TabItem(id: UInt64($0), title: "tab \($0)") })
        var closed = four
        closed.tabs.removeFirst()
        let table = sidebar.table

        show(four)
        table.otherMouseDown(with: try middle(.otherMouseDown, row: 2))
        show(closed)
        table.otherMouseUp(with: try middle(.otherMouseUp, row: 2))
        XCTAssertEqual(calls, [], "the row under the pointer is another tab now")

        show(four)
        table.otherMouseDown(with: try middle(.otherMouseDown, row: 2))
        show(closed)
        table.otherMouseUp(with: try middle(.otherMouseUp, row: 1))
        XCTAssertEqual(calls, ["close 3"])
    }

    /// 40 个 tab，一屏放不下。
    func many(active: UInt64) -> TabSnapshot {
        TabSnapshot(active: active, tabs: (0..<40).map { TabItem(id: UInt64($0), title: "tab \($0)") })
    }

    func isVisible(_ row: Int) -> Bool {
        sidebar.table.visibleRect.intersects(sidebar.table.rect(ofRow: row))
    }

    /// 用户手动滚开以后，只改了标题、状态的快照不把列表拽回活动 tab（Claude Code 干活时状态一直在变）。
    func testATitleChangeKeepsTheScrollPosition() {
        show(many(active: 0))
        XCTAssertTrue(isVisible(0))
        sidebar.table.scrollRowToVisible(39)
        let scrolled = sidebar.table.visibleRect.origin.y
        XCTAssertFalse(isVisible(0), "the list is scrolled away from the active tab")

        var renamed = many(active: 0)
        renamed.tabs[0].title = "vim"
        renamed.tabs[1].status = .working
        show(renamed)
        XCTAssertEqual(sidebar.table.visibleRect.origin.y, scrolled)
        XCTAssertEqual(calls, [])
    }

    /// 活动 tab 前面的 tab 关掉以后，活动 tab 换了位置：滚过去，还在视野里。
    func testClosingTabsBeforeTheActiveOneKeepsItInView() {
        show(many(active: 20))
        XCTAssertTrue(isVisible(20))
        XCTAssertFalse(isVisible(5), "row 5 starts out of view")

        var closed = many(active: 20)
        closed.tabs.removeFirst(15)
        show(closed)
        XCTAssertEqual(sidebar.table.selectedRow, 5)
        XCTAssertTrue(isVisible(5))
    }

    /// 选中行被清掉（⌘ 点选中的那一行）：回到活动 tab，不调 select。
    func testClearingTheSelectionGoesBackToTheActiveTab() {
        show(three)
        sidebar.table.deselectAll(nil)
        XCTAssertEqual(sidebar.table.selectedRow, 1)
        XCTAssertEqual(calls, [])
    }

    /// select 返回时活动 tab 没变（Rust 没切过去，没回发快照）：选中行回到活动 tab。切过去了就停在
    /// 点的那一行。
    func testASelectionRustDidNotTakeGoesBack() {
        show(three)
        sidebar.table.selectRowIndexes(IndexSet(integer: 2), byExtendingSelection: false)
        XCTAssertEqual(calls, ["select 9"])
        XCTAssertEqual(sidebar.table.selectedRow, 1)

        sidebar.actions.select = { [unowned self] id in
            calls.append("select \(id)")
            var switched = three
            switched.active = id
            sidebar.show(switched)
        }
        sidebar.table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        XCTAssertEqual(calls, ["select 9", "select 5"])
        XCTAssertEqual(sidebar.table.selectedRow, 0)
        XCTAssertEqual(sidebar.snapshot.active, 5)
    }

    /// × 只在悬停和活动 tab 上显示。
    func testCloseShowsOnHoverAndOnTheActiveTab() throws {
        show(three)
        let zsh = try XCTUnwrap(cell(0))
        XCTAssertTrue(zsh.close.isHidden)
        XCTAssertFalse(try XCTUnwrap(cell(1)).close.isHidden)
        let enter = try XCTUnwrap(
            NSEvent.enterExitEvent(
                with: .mouseEntered, location: .zero, modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, trackingNumber: 0,
                userData: nil))
        zsh.mouseEntered(with: enter)
        XCTAssertFalse(zsh.close.isHidden)
        zsh.mouseExited(with: enter)
        XCTAssertTrue(zsh.close.isHidden)
    }

    /// kelp-app.md §6.4：有图标时标题截到图标左边；没有时可以用图标的位置，一直到 × 左边。
    /// 图标和 × 的位置不跟着变。
    func testTheTitleMakesRoomForTheIcon() throws {
        let long = String(repeating: "a very long title ", count: 8)
        show(
            TabSnapshot(
                active: 1,
                tabs: [
                    TabItem(id: 1, title: long, status: .done, tooltip: "Done"),
                    TabItem(id: 2, title: long),
                ]))
        let withIcon = try XCTUnwrap(cell(0))
        let without = try XCTUnwrap(cell(1))
        for cell in [withIcon, without] { cell.layoutSubtreeIfNeeded() }
        XCTAssertGreaterThan(withIcon.frame.width, 100)
        XCTAssertLessThanOrEqual(withIcon.title.frame.maxX, withIcon.icon.frame.minX)
        XCTAssertGreaterThan(without.title.frame.maxX, without.icon.frame.minX)
        XCTAssertLessThanOrEqual(without.title.frame.maxX, without.close.frame.minX)
        XCTAssertEqual(withIcon.icon.frame, without.icon.frame)
        XCTAssertEqual(withIcon.close.frame, without.close.frame)
    }
}

/// 侧栏在 Native 窗口里：TABS_CHANGED 经窗口控制器转给侧栏，换位置重建的侧栏照样拿到列表和背景色，
/// 用户的操作经窗口控制器的 tabActions 出去。没有 Rust 的窗口。
@MainActor
final class SidebarChromeTests: XCTestCase {
    var controller: TerminalWindowController!
    var chrome: ChromeController!
    var calls: [String] = []

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        controller = TerminalWindowController(
            contentSize: NSSize(width: 800, height: 400), runtime: nil, chrome: .native)
        chrome = try XCTUnwrap(controller.chromeController)
        controller.tabActions = TabActions(
            select: { [unowned self] in calls.append("select \($0)") },
            close: { [unowned self] in calls.append("close \($0)") },
            new: { [unowned self] in calls.append("new") })
    }

    override func tearDown() async throws {
        controller.detach()
        XCTAssertFalse(controller.window.isVisible, "the tests never show a window")
        controller = nil
        chrome = nil
    }

    func layout(_ position: kelp_tab_position_e) {
        var effect = kelp_effect_s()
        effect.tag = KELP_EFFECT_TAB_LAYOUT_CHANGED.rawValue
        effect.data.tab_layout = kelp_tab_layout_s(
            position: UInt8(position.rawValue), collapsed: false, sidebar_glass: false, width: 220,
            min_width: 140, max_width: 400)
        XCTAssertTrue(controller.handle(effect: effect))
        controller.window.layoutIfNeeded()
    }

    /// 和 Rust 发来的一样：data.string 只在回调期间有效。
    func tabs(_ json: String) {
        var bytes = Array(json.utf8)
        bytes.withUnsafeMutableBufferPointer { buffer in
            var effect = kelp_effect_s()
            effect.tag = KELP_EFFECT_TABS_CHANGED.rawValue
            effect.data.string = kelp_string_s(ptr: UnsafePointer(buffer.baseAddress), len: buffer.count)
            XCTAssertTrue(controller.handle(effect: effect))
            // 回调之后字节就失效了：改掉它们，侧栏不能还在用。
            for i in buffer.indices { buffer[i] = UInt8(ascii: " ") }
        }
    }

    let json = #"{"active": 3, "tabs": [{"id": 3, "title": "zsh", "status": null, "tooltip": null, "exited": false}, {"id": 4, "title": "top", "status": "blocked", "tooltip": "Waiting for you", "exited": false}]}"#

    func testTabsReachTheSidebarAcrossPositions() throws {
        layout(KELP_TAB_POSITION_LEFT)
        tabs(json)
        let left = try XCTUnwrap(chrome.sidebarTabs)
        XCTAssertEqual(left.snapshot.tabs.map(\.title), ["zsh", "top"])
        XCTAssertEqual(left.table.numberOfRows, 2)

        // 坏的 JSON：留着旧的。
        tabs("not json")
        XCTAssertEqual(left.snapshot.tabs.count, 2)

        // 换位置重建的侧栏：拿到同一份列表，背景色也照旧。
        chrome.setBackground(.systemPurple)
        layout(KELP_TAB_POSITION_RIGHT)
        let right = try XCTUnwrap(chrome.sidebarTabs)
        XCTAssertFalse(right === left)
        XCTAssertEqual(right.snapshot, chrome.tabs)
        XCTAssertEqual(right.table.numberOfRows, 2)
        XCTAssertEqual((right.view as? SidebarBackground)?.color, .systemPurple)
        XCTAssertEqual((right.view as? SidebarBackground)?.solid, true)

        // 顶部没有侧栏：列表先存着，回到侧栏时补上。
        layout(KELP_TAB_POSITION_TOP)
        XCTAssertNil(chrome.sidebarTabs)
        tabs(#"{"active": 4, "tabs": [{"id": 4, "title": "top", "status": null, "tooltip": null, "exited": false}]}"#)
        layout(KELP_TAB_POSITION_LEFT)
        XCTAssertEqual(try XCTUnwrap(chrome.sidebarTabs).snapshot.tabs.map(\.id), [4])
    }

    /// 侧栏上的操作经窗口控制器的 tabActions 出去（测试在窗口建好以后才换）。
    func testSidebarActionsGoThroughTheWindowController() throws {
        layout(KELP_TAB_POSITION_LEFT)
        tabs(json)
        let sidebar = try XCTUnwrap(chrome.sidebarTabs)
        sidebar.table.selectRowIndexes(IndexSet(integer: 1), byExtendingSelection: false)
        let cell = try XCTUnwrap(
            sidebar.table.view(atColumn: 0, row: 0, makeIfNecessary: true) as? SidebarTabCell)
        cell.close.performClick(nil)
        XCTAssertEqual(calls, ["select 4", "close 3"])
    }

    /// 关窗口以后侧栏整个放得掉：窗口、侧栏、working 的 spinner 都不留下。
    func testTheSidebarIsReleasedWithTheWindow() throws {
        weak var weakWindow: NSWindow?
        weak var weakSidebar: SidebarTabsController?
        weak var weakSpinner: NSProgressIndicator?
        try autoreleasepool {
            let other = TerminalWindowController(
                contentSize: NSSize(width: 800, height: 400), runtime: nil, chrome: .native)
            var effect = kelp_effect_s()
            effect.tag = KELP_EFFECT_TAB_LAYOUT_CHANGED.rawValue
            effect.data.tab_layout = kelp_tab_layout_s(
                position: UInt8(KELP_TAB_POSITION_LEFT.rawValue), collapsed: false, sidebar_glass: true,
                width: 220, min_width: 140, max_width: 400)
            XCTAssertTrue(other.handle(effect: effect))
            let chrome = try XCTUnwrap(other.chromeController)
            chrome.showTabs(
                TabSnapshot(active: 1, tabs: [TabItem(id: 1, title: "claude", status: .working)]))
            other.window.layoutIfNeeded()
            let sidebar = try XCTUnwrap(chrome.sidebarTabs)
            let cell = try XCTUnwrap(
                sidebar.table.view(atColumn: 0, row: 0, makeIfNecessary: true) as? SidebarTabCell)
            weakSpinner = try XCTUnwrap(cell.icon.spinner)
            weakSidebar = sidebar
            weakWindow = other.window
            other.detach()
        }
        // AppKit 要等 run loop 转一圈才放掉（实测：不转时侧栏和 spinner 还在，转 0.2 秒都放掉了）。
        _ = CFRunLoopRunInMode(.defaultMode, 0.2, false)
        XCTAssertNil(weakWindow)
        XCTAssertNil(weakSidebar)
        XCTAssertNil(weakSpinner)
    }

    /// 点侧栏的一行：切 tab，键盘还在终端里；窗口不在前面时第一下就算。【实测】不显示的窗口里合成的
    /// 按下选不中行（直接交给表格、经 window.sendEvent 都不行，跟踪循环不跑），所以这里只看表格的两个
    /// 属性，加上选中、Rust 回发快照以后第一响应者还是终端；真的点击在 §5.2 里看。
    func testSelectingARowKeepsTheKeyboardInTheTerminal() throws {
        layout(KELP_TAB_POSITION_LEFT)
        tabs(json)
        let window = controller.window
        XCTAssertTrue(window.makeFirstResponder(controller.view))
        let table = try XCTUnwrap(chrome.sidebarTabs).table
        XCTAssertFalse(table.acceptsFirstResponder)
        XCTAssertTrue(table.acceptsFirstMouse(for: nil))
        table.selectRowIndexes(IndexSet(integer: 1), byExtendingSelection: false)
        tabs(#"{"active": 4, "tabs": [{"id": 3, "title": "zsh", "status": null, "tooltip": null, "exited": false}, {"id": 4, "title": "top", "status": null, "tooltip": null, "exited": false}]}"#)
        XCTAssertEqual(calls, ["select 4"])
        XCTAssertTrue(window.firstResponder === controller.view)
    }
}
