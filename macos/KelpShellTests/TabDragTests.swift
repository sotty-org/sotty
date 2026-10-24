// 拖 tab（TabDrag.swift）：顶部 tab 条和侧栏开拖动、接 tab 的 drop、拖动结束交给窗口控制器、新窗口
// 收进屏幕。没有 Rust；挪 tab、开新窗口走真库的在 RuntimeTests。窗口只建不显示，拖动会话换成记录
// 调用（真的会话要等真的鼠标松开），pasteboard 是私有的，鼠标事件在进程内合成、直接交给自己的 view。

import AppKit
import XCTest

@testable import KelpShell

@MainActor
final class TabDragTests: XCTestCase {
    var window: NSWindow!
    var strip: TabStrip!
    var sidebarWindow: NSWindow!
    var sidebar: SidebarTabsController!
    var source: TerminalWindowController!
    var calls: [String] = []
    var sessions: [(view: NSView, items: [NSDraggingItem], event: NSEvent, source: NSDraggingSource)] = []
    var saved: ((NSView, [NSDraggingItem], NSEvent, NSDraggingSource) -> Bool)!
    var boards: [NSPasteboard] = []

    let three = TabSnapshot(
        active: 5,
        tabs: [TabItem(id: 5, title: "zsh"), TabItem(id: 7, title: "claude"), TabItem(id: 9, title: "top")])

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        saved = TerminalWindowController.beginDraggingSession
        TerminalWindowController.beginDraggingSession = { [unowned self] view, items, event, source in
            sessions.append((view, items, event, source))
            return true
        }
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 600, height: 40), styleMask: [.borderless],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        strip = TabStrip()
        let content = try XCTUnwrap(window.contentView)
        content.addSubview(strip)
        NSLayoutConstraint.activate([
            strip.leadingAnchor.constraint(equalTo: content.leadingAnchor),
            strip.topAnchor.constraint(equalTo: content.topAnchor),
            strip.widthAnchor.constraint(equalToConstant: 600),
        ])
        strip.actions = recording()
        strip.dragWindow = { [unowned self] _ in calls.append("drag window") }

        sidebar = SidebarTabsController(background: SidebarBackground())
        sidebar.actions = recording()
        sidebarWindow = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 220, height: 300), styleMask: [.titled],
            backing: .buffered, defer: false)
        sidebarWindow.isReleasedWhenClosed = false
        sidebarWindow.contentViewController = sidebar
        sidebarWindow.setContentSize(NSSize(width: 220, height: 300))
        source = TerminalWindowController(
            contentSize: NSSize(width: 400, height: 300), runtime: nil)
        source.window.title = "source"
    }

    override func tearDown() async throws {
        TerminalWindowController.beginDraggingSession = saved
        for window in [window, sidebarWindow, source.window] {
            XCTAssertFalse(window?.isVisible ?? false, "the tests never show a window")
        }
        for board in boards { board.releaseGlobally() }
        source.detach()
        window.close()
        sidebarWindow.contentViewController = nil
        window = nil
        strip = nil
        sidebarWindow = nil
        sidebar = nil
        source = nil
    }

    func recording() -> TabActions {
        TabActions(
            select: { [unowned self] in calls.append("select \($0)") },
            close: { [unowned self] in calls.append("close \($0)") },
            new: { [unowned self] in calls.append("new") },
            movePane: { [unowned self] in calls.append("move pane \($0) \($1) \($2.title)") },
            moveTab: { [unowned self] in calls.append("move tab \($0) \($1)") },
            tabDragBegan: { [unowned self] in calls.append("began \($0)") },
            tabDragEnded: { [unowned self] in calls.append("ended \($0) \($1) \($2)") })
    }

    /// 私有的 pasteboard，tearDown 里放掉。
    func board(_ items: [NSPasteboardItem]) -> NSPasteboard {
        let board = NSPasteboard.withUniqueName()
        boards.append(board)
        board.clearContents()
        board.writeObjects(items)
        return board
    }

    func showStrip(_ snapshot: TabSnapshot) {
        strip.show(snapshot)
        window.layoutIfNeeded()
    }

    func showSidebar(_ snapshot: TabSnapshot) {
        sidebar.show(snapshot)
        sidebarWindow.layoutIfNeeded()
    }

    /// cell 里 (x, 1) 处的左键事件。
    func mouse(_ type: NSEvent.EventType, _ cell: NSView, x: CGFloat) -> NSEvent {
        NSEvent.mouseEvent(
            with: type, location: cell.convert(NSPoint(x: x, y: 1), to: nil),
            modifierFlags: [], timestamp: 0, windowNumber: window.windowNumber, context: nil,
            eventNumber: 0, clickCount: 1, pressure: 1)!
    }

    // MARK: tab 条是来源

    /// 有多个 tab 时在格子上按下再拖过阈值：选了 tab，开拖动会话（不拖窗口），来源是 tab 条，交出
    /// 按下的事件，pasteboard 里只有 tab 的编号，图像中间在指针下面；告诉窗口控制器按下的屏幕坐标。
    /// 一次按下只开一次。
    func testDraggingACellOfSeveralDragsTheTab() throws {
        showStrip(three)
        let cell = strip.cells[1]
        let down = mouse(.leftMouseDown, cell, x: 30)
        cell.mouseDown(with: down)
        cell.mouseDragged(with: mouse(.leftMouseDragged, cell, x: 32))
        XCTAssertEqual(sessions.count, 0, "under the threshold")
        cell.mouseDragged(with: mouse(.leftMouseDragged, cell, x: 40))
        cell.mouseDragged(with: mouse(.leftMouseDragged, cell, x: 60))
        XCTAssertEqual(sessions.count, 1, "once per press")
        let session = try XCTUnwrap(sessions.first)
        XCTAssertTrue(session.view === cell)
        XCTAssertTrue(session.source === strip)
        XCTAssertTrue(session.event === down)
        XCTAssertEqual(session.items.count, 1)
        let item = try XCTUnwrap(session.items[0].item as? NSPasteboardItem)
        XCTAssertEqual(item.types, [TabDrag.type])
        XCTAssertEqual(item.string(forType: TabDrag.type), "7")
        XCTAssertEqual(session.items[0].draggingFrame.midX, 30, accuracy: 0.5, "under the pointer")
        XCTAssertEqual(session.items[0].draggingFrame.width, cell.bounds.width)
        let screen = window.convertPoint(toScreen: down.locationInWindow)
        XCTAssertEqual(calls, ["select 7", "began \(screen)"])
    }

    /// 会话没开（返回 false）：不告诉窗口控制器开始拖了。
    func testAFailedSessionIsNotReported() {
        TerminalWindowController.beginDraggingSession = { [unowned self] view, items, event, source in
            sessions.append((view, items, event, source))
            return false
        }
        showStrip(three)
        let cell = strip.cells[2]
        cell.mouseDown(with: mouse(.leftMouseDown, cell, x: 30))
        cell.mouseDragged(with: mouse(.leftMouseDragged, cell, x: 60))
        XCTAssertEqual(sessions.count, 1)
        XCTAssertEqual(calls, ["select 9"])
    }

    /// 拖动结束交给窗口控制器：tab、松手的屏幕坐标、放下了没有。pasteboard 里没有 tab 时不交。
    func testTheEndOfATabDragIsHandedOn() {
        let tab = board([TabDrag.pasteboardItem(7)])
        TabDrag.ended(tab, at: NSPoint(x: 10, y: 20), operation: .move, strip.actions)
        TabDrag.ended(tab, at: NSPoint(x: 30, y: 40), operation: [], strip.actions)
        TabDrag.ended(
            board([PaneDrag(pane: 3, rect: .zero, title: "zsh").pasteboardItem]), at: .zero,
            operation: [], strip.actions)
        XCTAssertEqual(calls, ["ended 7 (10.0, 20.0) true", "ended 7 (30.0, 40.0) false"])
    }

    // MARK: 侧栏是来源

    /// 有多个 tab 时一行能拖，pasteboard 里只有那一行的 tab 编号；只有一行、行号不对时不拖。窗口
    /// 不显示时不给 writer（NSTableView 就开不出真的会话）。能放的操作：app 里 .move，app 外不能放。
    func testASidebarRowOfSeveralDragsTheTab() throws {
        showSidebar(three)
        let table = sidebar.table
        XCTAssertNotNil(table.window)
        XCTAssertNil(sidebar.tableView(table, pasteboardWriterForRow: 1), "a hidden window")
        let saved = TerminalWindowController.isOnScreen
        defer { TerminalWindowController.isOnScreen = saved }
        TerminalWindowController.isOnScreen = { _ in true }
        let item = try XCTUnwrap(sidebar.tableView(table, pasteboardWriterForRow: 1) as? NSPasteboardItem)
        XCTAssertEqual(item.types, [TabDrag.type])
        XCTAssertEqual(item.string(forType: TabDrag.type), "7")
        XCTAssertNil(sidebar.tableView(table, pasteboardWriterForRow: 3))
        XCTAssertNil(sidebar.tableView(table, pasteboardWriterForRow: -1))
        showSidebar(TabSnapshot(active: 5, tabs: [three.tabs[0]]))
        XCTAssertNil(sidebar.tableView(table, pasteboardWriterForRow: 0), "the only tab")
        XCTAssertTrue(table.registeredDraggedTypes.contains(TabDrag.type))
    }

    // MARK: 拖出窗口

    /// 落点算不算落在 Kelp 上：最上面的窗口是本进程的，而且落点在显示着的终端窗口里，才算。
    func testADropCountsAsOnKelpOnlyUnderOurOwnWindowAndInsideATerminal() {
        let saved = (TerminalWindowController.topWindowOwner, TerminalWindowController.isOnScreen)
        defer { (TerminalWindowController.topWindowOwner, TerminalWindowController.isOnScreen) = saved }
        let terminal = TerminalWindowController(
            contentSize: NSSize(width: 400, height: 300), runtime: nil)
        defer { terminal.detach() }
        terminal.window.setFrameOrigin(NSPoint(x: 100, y: 100))
        let inside = NSPoint(x: terminal.window.frame.midX, y: terminal.window.frame.midY)
        let outside = NSPoint(x: terminal.window.frame.maxX + 50, y: inside.y)
        var owner = TerminalWindowController.TopWindow.kelp
        var shown = true
        TerminalWindowController.topWindowOwner = { _ in owner }
        TerminalWindowController.isOnScreen = { _ in shown }
        func onKelp(_ point: NSPoint) -> Bool { TerminalWindowController.dropsOnKelp(point, [terminal]) }
        XCTAssertTrue(onKelp(inside), "our window on top, inside a terminal")
        XCTAssertFalse(onKelp(outside), "our window on top (the drag image), outside every terminal")
        shown = false
        XCTAssertFalse(onKelp(inside), "a terminal that is not shown")
        shown = true
        owner = .unknown
        XCTAssertTrue(onKelp(inside), "unknown falls back to the frame")
        XCTAssertFalse(onKelp(outside))
        owner = .otherApp
        XCTAssertFalse(onKelp(inside), "another app's window over the terminal")
        owner = .nothing
        XCTAssertFalse(onKelp(inside), "no window")
    }

    /// 最上面窗口的主人：别的进程在拖动层（500）以上的窗口、查不到的窗口跳过，往下找；本进程的不跳。
    /// 跳完下面没有窗口是 nothing，跳过过查不到的窗口时是 unknown；看满 maxDepth 层或者兜圈是 unknown。
    func testTheTopWindowOwnerSkipsAnotherProcesssDragImage() {
        let saved = (TerminalWindowController.windowBelow, TerminalWindowController.windowInfo)
        defer { (TerminalWindowController.windowBelow, TerminalWindowController.windowInfo) = saved }
        let me = getpid()
        let other: pid_t = 424_242
        let dragging = CGWindowLevelForKey(.draggingWindow)
        XCTAssertEqual(dragging, 500)
        XCTAssertEqual(TerminalWindowController.maxDepth, 8)
        // 从上到下的窗口：号码、主人（nil 是查不到）、层级。号码就是 1、2、3……
        var stack: [(owner: pid_t?, layer: Int32)] = []
        var asked: [Int] = []
        TerminalWindowController.windowBelow = { _, below in
            asked.append(below)
            return below < stack.count ? below + 1 : 0
        }
        TerminalWindowController.windowInfo = { number in
            guard (1...stack.count).contains(number), let owner = stack[number - 1].owner else { return nil }
            return (owner, stack[number - 1].layer)
        }
        func top() -> TerminalWindowController.TopWindow {
            TerminalWindowController.ownerOfTopWindow(at: .zero)
        }
        XCTAssertEqual(top(), .nothing, "no window")
        stack = [(me, 0)]
        XCTAssertEqual(top(), .kelp)
        stack = [(other, 0), (me, 0)]
        XCTAssertEqual(top(), .otherApp, "another app's window")
        stack = [(other, dragging), (me, 0)]
        XCTAssertEqual(top(), .kelp, "another process's drag image over our terminal")
        stack = [(other, dragging + 1), (other, 0), (me, 0)]
        XCTAssertEqual(top(), .otherApp, "a drag image over another app")
        stack = [(other, dragging)]
        XCTAssertEqual(top(), .nothing, "a drag image over the desktop")
        stack = [(me, dragging), (other, 0)]
        asked = []
        XCTAssertEqual(top(), .kelp, "our own drag image is not skipped")
        XCTAssertEqual(asked, [0])
        stack = [(other, dragging - 1), (me, 0)]
        XCTAssertEqual(top(), .otherApp, "below the drag level")
        stack = [(nil, 0), (me, 0)]
        XCTAssertEqual(top(), .kelp, "a window that went away")
        stack = [(nil, 0)]
        XCTAssertEqual(top(), .unknown, "only a window that went away: what is below it is not known")
        stack = [(nil, 0), (other, dragging)]
        XCTAssertEqual(top(), .unknown, "a window that went away over a drag image")
        stack = Array(repeating: (other, dragging), count: 7) + [(me, 0)]
        XCTAssertEqual(top(), .kelp, "the eighth window")
        stack = Array(repeating: (other, dragging), count: 9)
        XCTAssertEqual(top(), .unknown, "nine drag images")
        stack = Array(repeating: (other, dragging), count: 8) + [(me, 0)]
        XCTAssertEqual(top(), .unknown, "past the depth")
        // 窗口号兜圈：下一层还是自己。
        TerminalWindowController.windowBelow = { _, _ in 1 }
        stack = [(other, dragging)]
        XCTAssertEqual(top(), .unknown, "a loop")
    }

    // MARK: 接 tab

    /// tab 条收本进程拖来的 tab：插在落点（和 pane 一样按中线），松手交出 tab 和格子号；别的进程的
    /// （来源是 nil）不收。pane 照旧交给 movePane。
    func testTheStripTakesTabs() throws {
        XCTAssertTrue(strip.registeredDraggedTypes.contains(TabDrag.type))
        showStrip(three)
        let tabs = board([TabDrag.pasteboardItem(9)])
        let content = try XCTUnwrap(strip.scrollView.documentView)
        let at = content.convert(NSPoint(x: 250, y: 10), to: nil)
        let foreign = TerminalViewTests.Drag(tabs, at: at)
        XCTAssertEqual(strip.draggingEntered(foreign), [])
        XCTAssertFalse(strip.performDragOperation(foreign))
        let drag = TerminalViewTests.Drag(tabs, at: at, source: strip)
        XCTAssertEqual(strip.draggingEntered(drag), .move)
        XCTAssertFalse(strip.dropIndicator.isHidden)
        XCTAssertEqual(strip.dropIndicator.frame.midX, 200)
        XCTAssertTrue(strip.performDragOperation(drag))
        XCTAssertTrue(strip.dropIndicator.isHidden)
        let pane = TerminalViewTests.Drag(
            board([PaneDrag(pane: 3, rect: .zero, title: "zsh").pasteboardItem]), at: at, source: source)
        XCTAssertTrue(strip.performDragOperation(pane))
        XCTAssertEqual(calls, ["move tab 9 1", "move pane 3 1 source"])
    }

    /// 侧栏收本进程拖来的 tab：插在两行之间，松手交出 tab 和行号；别的进程的不收。
    func testTheSidebarTakesTabs() {
        showSidebar(three)
        let table = sidebar.table
        let tabs = board([TabDrag.pasteboardItem(5)])
        let at = table.convert(NSPoint(x: 50, y: table.rect(ofRow: 2).midY + 3), to: nil)
        let foreign = TerminalViewTests.Drag(tabs, at: at)
        XCTAssertEqual(table.draggingEntered(foreign), [])
        XCTAssertFalse(table.performDragOperation(foreign))
        let drag = TerminalViewTests.Drag(tabs, at: at, source: table)
        XCTAssertEqual(table.draggingEntered(drag), .move)
        XCTAssertEqual(table.draggingUpdated(drag), .move)
        XCTAssertTrue(table.performDragOperation(drag))
        table.concludeDragOperation(drag)
        XCTAssertEqual(calls, ["move tab 5 3"])
    }

    // MARK: 新窗口的位置

    /// 新窗口照源窗口的大小，按下的那一点（离左上角 40、20）落在松手的地方。
    func testATornOffTabKeepsTheGrabPointUnderThePointer() {
        XCTAssertEqual(
            TerminalWindowController.tornOffFrame(
                size: NSSize(width: 400, height: 300), grab: NSSize(width: 40, height: 20),
                drop: NSPoint(x: 500, y: 600)),
            NSRect(x: 460, y: 320, width: 400, height: 300))
    }

    /// 收进屏幕：大小不变；露出去的一边贴回屏幕边；比屏幕宽、高时左边、顶边对齐。
    func testANewWindowFitsTheScreen() {
        let visible = NSRect(x: 0, y: 0, width: 1000, height: 800)
        let fit = TerminalWindowController.fit
        XCTAssertEqual(
            fit(NSRect(x: 100, y: 100, width: 400, height: 300), visible),
            NSRect(x: 100, y: 100, width: 400, height: 300))
        XCTAssertEqual(
            fit(NSRect(x: -50, y: 600, width: 400, height: 300), visible),
            NSRect(x: 0, y: 500, width: 400, height: 300))
        XCTAssertEqual(
            fit(NSRect(x: 800, y: -20, width: 400, height: 300), visible),
            NSRect(x: 600, y: 0, width: 400, height: 300))
        XCTAssertEqual(
            fit(NSRect(x: 50, y: 50, width: 1200, height: 900), visible),
            NSRect(x: 0, y: -100, width: 1200, height: 900))
    }
}
