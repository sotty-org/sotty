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

    /// 一行一个 tab：标题、状态图标和 tooltip、退出的淡色、VoiceOver 的 label 和 value；活动 tab 是选中行。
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
        XCTAssertEqual(zsh.accessibilityLabel(), "zsh")
        XCTAssertNil(zsh.accessibilityValue() as? String)

        let claude = try XCTUnwrap(cell(1))
        XCTAssertFalse(claude.icon.isHidden)
        XCTAssertEqual(claude.icon.status, .working)
        XCTAssertEqual(claude.icon.toolTip, "Working\nPermissions bypassed")
        XCTAssertNil(claude.toolTip, "the tooltip sits on the icon only")
        XCTAssertEqual(claude.accessibilityLabel(), "claude")
        XCTAssertEqual(claude.accessibilityValue() as? String, "Working\nPermissions bypassed")
        XCTAssertEqual(claude.close.accessibilityLabel(), "Close Tab")

        let old = try XCTUnwrap(cell(2))
        XCTAssertEqual(old.title.textColor, .tertiaryLabelColor)
        XCTAssertEqual(old.icon.status, .error)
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

    /// × 和中键：kelp_tab_close。
    func testCloseButtonAndMiddleClick() throws {
        show(three)
        try XCTUnwrap(cell(0)).close.performClick(nil)
        XCTAssertEqual(calls, ["close 5"])

        let table = sidebar.table
        let rect = table.rect(ofRow: 2)
        let point = table.convert(NSPoint(x: rect.midX, y: rect.midY), to: nil)
        let other = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .otherMouseDown, location: point, modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1,
                pressure: 1))
        // mouseEvent 给不了按键号（总是 0）：经 CGEvent 改成中键再转回来。只在进程里建，不投递。
        let cg = try XCTUnwrap(other.cgEvent)
        cg.setIntegerValueField(.mouseEventButtonNumber, value: 2)
        let event = try XCTUnwrap(NSEvent(cgEvent: cg))
        XCTAssertEqual(event.buttonNumber, 2)
        table.otherMouseDown(with: event)
        XCTAssertEqual(calls, ["close 5", "close 9"])
        XCTAssertEqual(table.selectedRow, 1, "a middle click does not select")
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
