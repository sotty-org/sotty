// 顶部的 tab 条（TabStrip.swift）：格子跟着快照、Idle 没有图标、点击和中键、右键菜单、双击改名、
// 拖唯一的格子拖窗口、× 的显示、放不下时滚动、VoiceOver。tab 条放在不显示的窗口里；鼠标事件在进程内
// 合成，直接交给格子（AGENTS.md）。

import AppKit
import XCTest

@testable import KelpShell

@MainActor
final class TabStripTests: XCTestCase {
    var window: NSWindow!
    var strip: TabStrip!
    var width: NSLayoutConstraint!
    var calls: [String] = []

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 600, height: 40), styleMask: [.borderless],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        strip = TabStrip()
        let content = try XCTUnwrap(window.contentView)
        content.addSubview(strip)
        width = strip.widthAnchor.constraint(equalToConstant: 600)
        NSLayoutConstraint.activate([
            strip.leadingAnchor.constraint(equalTo: content.leadingAnchor),
            strip.topAnchor.constraint(equalTo: content.topAnchor),
            width,
        ])
        strip.actions = TabActions(
            select: { [unowned self] in calls.append("select \($0)") },
            close: { [unowned self] in calls.append("close \($0)") },
            new: { [unowned self] in calls.append("new") })
    }

    override func tearDown() async throws {
        XCTAssertFalse(window.isVisible, "the tests never show a window")
        window.close()
        window = nil
        strip = nil
    }

    func show(_ tabs: [TabItem], active: UInt64?) {
        strip.show(TabSnapshot(active: active, tabs: tabs))
        window.layoutIfNeeded()
    }

    func tabs(_ count: Int) -> [TabItem] {
        (1...count).map { TabItem(id: UInt64($0), title: "tab \($0)") }
    }

    func press(_ cell: NSView) -> NSEvent {
        mouse(.leftMouseDown, cell, x: 1)
    }

    /// cell 里 (x, 1) 处的鼠标事件。
    /// 拖动会话和拖窗口都换成计数的，在 body 里数：多个 tab 时格子上拖动开的是拖动会话
    /// （TabDrag.swift），只有一个 tab 时才拖窗口，两样都要数。
    func countingDrags(_ body: (_ drags: () -> Int) throws -> Void) rethrows {
        let saved = TerminalWindowController.beginDraggingSession
        defer { TerminalWindowController.beginDraggingSession = saved }
        var sessions = 0, windows = 0
        TerminalWindowController.beginDraggingSession = { _, _, _, _ in
            sessions += 1
            return true
        }
        strip.dragWindow = { _ in windows += 1 }
        try body { sessions + windows }
    }

    func mouse(
        _ type: NSEvent.EventType, _ cell: NSView, x: CGFloat, flags: NSEvent.ModifierFlags = [],
        clicks: Int = 1
    ) -> NSEvent {
        NSEvent.mouseEvent(
            with: type, location: cell.convert(NSPoint(x: x, y: 1), to: nil),
            modifierFlags: flags, timestamp: 0, windowNumber: window.windowNumber, context: nil,
            eventNumber: 0, clickCount: clicks, pressure: 1)!
    }

    func key(_ chars: String, _ code: UInt16) {
        window.sendEvent(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, characters: chars,
                charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code)!)
    }

    /// 正在改名的输入框（叠在格子上）。
    func field(_ cell: TabStripCell) -> NSTextField? {
        cell.subviews.compactMap { $0 as? NSTextField }.first { $0 !== cell.title }
    }

    /// 滚轮往下滚 3 行（没有 precise deltas，是鼠标的滚轮）。
    func wheel() throws -> NSEvent {
        let cg = try XCTUnwrap(
            CGEvent(scrollWheelEvent2Source: nil, units: .line, wheelCount: 1, wheel1: -3, wheel2: 0, wheel3: 0))
        return try XCTUnwrap(NSEvent(cgEvent: cg))
    }

    /// 在 cell 中间松开第 button 个键。NSEvent.mouseEvent 定不了键号，从 CGEvent 转；没有窗口的事件
    /// 坐标是屏幕坐标，窗口在屏幕原点，正好就是窗口坐标。
    func release(at cell: NSView, button: Int) throws -> NSEvent {
        let point = cell.convert(NSPoint(x: cell.bounds.midX, y: cell.bounds.midY), to: nil)
        XCTAssertEqual(window.frame.origin, .zero)
        let height = NSScreen.screens.first?.frame.height ?? 0
        let cg = try XCTUnwrap(
            CGEvent(
                mouseEventSource: nil, mouseType: .otherMouseUp,
                mouseCursorPosition: CGPoint(x: point.x, y: height - point.y), mouseButton: .center))
        cg.setIntegerValueField(.mouseEventButtonNumber, value: Int64(button))
        let event = try XCTUnwrap(NSEvent(cgEvent: cg))
        XCTAssertEqual(event.buttonNumber, button)
        XCTAssertEqual(event.locationInWindow.x, point.x, accuracy: 0.5)
        XCTAssertEqual(event.locationInWindow.y, point.y, accuracy: 0.5)
        return event
    }

    /// 格子的顺序、标题、活动 tab 跟着快照；同一个 id 的格子留着，没了的移走。
    func testCellsFollowTheSnapshot() {
        show(tabs(3), active: 2)
        XCTAssertEqual(strip.cells.map(\.title.stringValue), ["tab 1", "tab 2", "tab 3"])
        XCTAssertEqual(strip.cells.map(\.active), [false, true, false])
        let kept = strip.cells[2]
        let gone = strip.cells[0]
        show([TabItem(id: 3, title: "renamed"), TabItem(id: 2, title: "tab 2"), TabItem(id: 9, title: "new")], active: 9)
        XCTAssertEqual(strip.cells.map(\.id), [3, 2, 9])
        XCTAssertTrue(strip.cells[0] === kept)
        XCTAssertEqual(kept.title.stringValue, "renamed")
        XCTAssertNil(gone.superview)
        XCTAssertEqual(strip.cells.map(\.active), [false, false, true])
        // 从左到右排，等宽铺满。
        XCTAssertEqual(strip.cells.map(\.frame.minX), [0, 200, 400])
        XCTAssertEqual(strip.cells.map(\.frame.width), [200, 200, 200])
        // 活动 tab 的标题最显眼，退出了的最淡。
        show([TabItem(id: 3, title: "a"), TabItem(id: 2, title: "b"), TabItem(id: 9, title: "c", exited: true)], active: 3)
        XCTAssertEqual(
            strip.cells.map(\.title.textColor),
            [NSColor.labelColor, .secondaryLabelColor, .tertiaryLabelColor])
        show([], active: nil)
        XCTAssertTrue(strip.cells.isEmpty)
        XCTAssertNil(kept.superview)
    }

    /// Idle（status 为 nil）不显示图标，标题用那块地方；有状态时图标在标题左边，带 tooltip。
    func testIdleTabsHaveNoIcon() {
        let long = String(repeating: "long title ", count: 20)
        show(
            [
                TabItem(id: 1, title: long),
                TabItem(id: 2, title: long, status: .blocked, tooltip: "Waiting for you"),
            ], active: 1)
        let (idle, busy) = (strip.cells[0], strip.cells[1])
        XCTAssertTrue(idle.icon.isHidden)
        XCTAssertFalse(busy.icon.isHidden)
        XCTAssertEqual(busy.icon.status, .blocked)
        XCTAssertEqual(busy.icon.toolTip, "Waiting for you")
        XCTAssertLessThan(busy.icon.frame.maxX, busy.title.frame.minX)
        XCTAssertEqual(
            idle.title.frame.width - busy.title.frame.width, TabStatusIcon.side + TabStripCell.iconGap,
            accuracy: 0.5)
        // 标题不压到 × 上，左右留的一样宽（居中）。
        for cell in [idle, busy] {
            XCTAssertGreaterThan(cell.title.frame.minX, cell.closeButton.frame.maxX)
            XCTAssertLessThanOrEqual(cell.title.frame.maxX, cell.bounds.width - TabStripCell.inset + 0.5)
        }
        // 变回 Idle：图标藏起来。
        show([TabItem(id: 1, title: "a"), TabItem(id: 2, title: "b")], active: 1)
        XCTAssertTrue(busy.icon.isHidden)
        XCTAssertEqual(busy.title.frame.midX, busy.bounds.midX, accuracy: 0.5)
    }

    /// 按下选 tab；× 和中键关 tab；别的键不关。
    func testClicksGoToTheActions() throws {
        show(tabs(3), active: 1)
        strip.cells[1].mouseDown(with: press(strip.cells[1]))
        strip.cells[0].closeButton.performClick(nil)
        strip.cells[2].otherMouseUp(with: try release(at: strip.cells[2], button: 2))
        strip.cells[2].otherMouseUp(with: try release(at: strip.cells[2], button: 3))
        XCTAssertEqual(calls, ["select 2", "close 1", "close 3"])
    }

    /// 只有一个 tab 时（格子占满整条，标题栏上没有别处可拖）在格子上按下再拖过阈值：选了 tab，再拖
    /// 窗口，交出的是按下时的事件，一次按下只拖一次；没拖过阈值、松开以后再拖都不算。多个 tab 时拖的
    /// 是 tab（TabDragTests）。
    func testDraggingTheOnlyCellMovesTheWindow() {
        var dragged: [NSEvent] = []
        strip.dragWindow = { dragged.append($0) }
        show(tabs(1), active: 1)
        let cell = strip.cells[0]
        XCTAssertEqual(cell.frame.width, strip.bounds.width)
        let down = mouse(.leftMouseDown, cell, x: 10)
        cell.mouseDown(with: down)
        cell.mouseDragged(with: mouse(.leftMouseDragged, cell, x: 13))
        XCTAssertEqual(dragged.count, 0, "under the threshold")
        cell.mouseDragged(with: mouse(.leftMouseDragged, cell, x: 15))
        XCTAssertEqual(dragged.count, 1)
        XCTAssertTrue(dragged.first === down)
        cell.mouseDragged(with: mouse(.leftMouseDragged, cell, x: 30))
        XCTAssertEqual(dragged.count, 1, "once per press")
        cell.mouseUp(with: mouse(.leftMouseUp, cell, x: 30))
        // 按下、松开，再来一个拖动事件：没按着，不拖。
        cell.mouseDown(with: mouse(.leftMouseDown, cell, x: 10))
        cell.mouseUp(with: mouse(.leftMouseUp, cell, x: 10))
        cell.mouseDragged(with: mouse(.leftMouseDragged, cell, x: 30))
        XCTAssertEqual(dragged.count, 1, "released")
        XCTAssertEqual(calls, ["select 1", "select 1"])
    }

    /// 中键在别的格子松开不算。
    func testAMiddleClickReleasedElsewhereDoesNotClose() throws {
        show(tabs(2), active: 1)
        strip.cells[0].otherMouseUp(with: try release(at: strip.cells[1], button: 2))
        XCTAssertEqual(calls, [])
    }

    /// × 在活动 tab 上和悬停时显示，其余时候藏着。
    func testTheCloseButtonShowsOnHoverAndOnTheActiveTab() {
        show(tabs(2), active: 1)
        let (active, other) = (strip.cells[0], strip.cells[1])
        XCTAssertFalse(active.closeButton.isHidden)
        XCTAssertTrue(other.closeButton.isHidden)
        let enter = NSEvent.enterExitEvent(
            with: .mouseEntered, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: window.windowNumber, context: nil, eventNumber: 0, trackingNumber: 0,
            userData: nil)!
        other.mouseEntered(with: enter)
        XCTAssertFalse(other.closeButton.isHidden)
        other.mouseExited(with: enter)
        XCTAssertTrue(other.closeButton.isHidden)
        // 悬停的状态跨快照留着。
        other.mouseEntered(with: enter)
        show(tabs(2), active: 1)
        XCTAssertFalse(other.closeButton.isHidden)
    }

    /// 格子不到最小宽度时按最小宽度排、横向滚动；活动 tab 换了时滚进视野，窗口变窄时也是。
    func testTabsThatDoNotFitScrollTheActiveOneIntoView() {
        show(tabs(20), active: 20)
        let clip = strip.scrollView.contentView
        XCTAssertEqual(strip.cells[0].frame.width, TabStrip.cellMinWidth)
        XCTAssertEqual(strip.cells[19].frame.maxX, 20 * TabStrip.cellMinWidth)
        func visible(_ index: Int) -> Bool {
            clip.documentVisibleRect.contains(strip.cells[index].frame)
        }
        XCTAssertTrue(visible(19))
        XCTAssertFalse(visible(0))
        show(tabs(20), active: 1)
        XCTAssertTrue(visible(0))
        show(tabs(20), active: 8)
        XCTAssertTrue(visible(7))
        width.constant = 250
        window.layoutIfNeeded()
        XCTAssertTrue(visible(7), "\(clip.documentVisibleRect) \(strip.cells[7].frame)")
    }

    /// 滚轮上下滚也横着滚（鼠标没有横向滚轮）。
    func testAWheelScrollsSideways() throws {
        show(tabs(20), active: 1)
        let clip = strip.scrollView.contentView
        XCTAssertEqual(clip.bounds.minX, 0)
        let event = try wheel()
        XCTAssertFalse(event.hasPreciseScrollingDeltas)
        strip.scrollView.scrollWheel(with: event)
        XCTAssertGreaterThan(clip.bounds.minX, 0)
        let max = strip.cells.last!.frame.maxX - clip.bounds.width
        for _ in 0..<100 { strip.scrollView.scrollWheel(with: event) }
        XCTAssertEqual(clip.bounds.minX, max, accuracy: 0.5, "stops at the end")
    }

    /// 手动滚开以后，只改了标题的快照（活动 tab 和它的位置都没变）不把视野拽回去。
    func testARetitleKeepsAManualScroll() throws {
        show(tabs(20), active: 1)
        let clip = strip.scrollView.contentView
        let event = try wheel()
        for _ in 0..<100 { strip.scrollView.scrollWheel(with: event) }
        let scrolled = clip.bounds.minX
        XCTAssertGreaterThan(scrolled, 0)
        var renamed = tabs(20)
        renamed[4].title = "renamed"
        show(renamed, active: 1)
        XCTAssertEqual(clip.bounds.minX, scrolled, accuracy: 0.5)
    }

    /// 活动 tab 没换，但它前面的 tab 关了（位置变了）：还在视野里。
    func testTheActiveTabStaysInViewWhenTabsBeforeItClose() throws {
        show(tabs(20), active: 10)
        let clip = strip.scrollView.contentView
        clip.scroll(to: NSPoint(x: strip.cells[9].frame.minX, y: 0))
        strip.scrollView.reflectScrolledClipView(clip)
        XCTAssertTrue(clip.documentVisibleRect.contains(strip.cells[9].frame))
        show(Array(tabs(20).dropFirst(3)), active: 10)
        let cell = try XCTUnwrap(strip.cells.first { $0.id == 10 })
        XCTAssertTrue(
            clip.documentVisibleRect.contains(cell.frame), "\(clip.documentVisibleRect) \(cell.frame)")
    }

    /// 快照里 id 重复时多出来的格子，下一份快照里照样移走。
    func testDuplicateIDsLeaveNoOrphans() throws {
        show(
            [TabItem(id: 1, title: "a"), TabItem(id: 1, title: "b"), TabItem(id: 2, title: "c")],
            active: 1)
        let content = try XCTUnwrap(strip.scrollView.documentView)
        func cellViews() -> Int { content.subviews.filter { $0 is TabStripCell }.count }
        XCTAssertEqual(cellViews(), 3)
        show([], active: nil)
        XCTAssertEqual(cellViews(), 0)
    }

    // MARK: pane 拖进来（4a-6）

    /// 只收本进程终端窗口开的、带 pane 编号的拖动：别的进程的（来源是 nil）、没有编号的都不收。
    /// pasteboard 是私有的，不碰通用剪贴板。
    func testOnlyPanesDraggedFromThisAppAreAccepted() throws {
        XCTAssertTrue(strip.registeredDraggedTypes.contains(PaneDrag.type))
        show(tabs(3), active: 1)
        let source = TerminalWindowController(
            contentSize: NSSize(width: 400, height: 300), runtime: nil)
        defer { source.detach() }
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        board.clearContents()
        board.writeObjects([PaneDrag(pane: 7, rect: .zero, title: "zsh").pasteboardItem])
        let at = window.contentView!.convert(NSPoint(x: 150, y: 30), to: nil)
        let foreign = TerminalViewTests.Drag(board, at: at)
        XCTAssertEqual(strip.draggingEntered(foreign), [])
        XCTAssertFalse(strip.performDragOperation(foreign))
        let other = NSPasteboard.withUniqueName()
        defer { other.releaseGlobally() }
        other.clearContents()
        other.setString("7", forType: .string)
        let text = TerminalViewTests.Drag(other, at: at, source: source)
        XCTAssertEqual(strip.draggingEntered(text), [])
        XCTAssertFalse(strip.performDragOperation(text))
        XCTAssertEqual(calls, [])

        let pane = TerminalViewTests.Drag(board, at: at, source: source)
        XCTAssertEqual(strip.draggingEntered(pane), .move)
        XCTAssertFalse(strip.dropIndicator.isHidden)
        strip.draggingExited(pane)
        XCTAssertTrue(strip.dropIndicator.isHidden)
    }

    /// 落点插在中线左边的格子后面（0...n），竖线画在那里；松手交出 pane、格子号和来源窗口，竖线藏起来。
    func testAPaneDropsBetweenTheTabs() throws {
        var moves: [String] = []
        strip.actions.movePane = { moves.append("move \($0) \($1) \($2.title)") }
        show(tabs(3), active: 1)
        XCTAssertEqual(strip.cells.map(\.frame.width), [200, 200, 200])
        let source = TerminalWindowController(
            contentSize: NSSize(width: 400, height: 300), runtime: nil)
        defer { source.detach() }
        source.window.title = "source"
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        board.clearContents()
        board.writeObjects([PaneDrag(pane: 7, rect: .zero, title: "zsh").pasteboardItem])
        let drag = TerminalViewTests.Drag(board, at: .zero, source: source)
        let content = try XCTUnwrap(strip.scrollView.documentView)
        for (x, index, line) in [(50.0, 0, 0.0), (150.0, 1, 200.0), (450.0, 2, 400.0), (590.0, 3, 600.0)] {
            drag.draggingLocation = content.convert(NSPoint(x: x, y: 10), to: nil)
            XCTAssertEqual(strip.draggingUpdated(drag), .move)
            XCTAssertEqual(strip.dropIndicator.frame.midX, line, "x \(x)")
            XCTAssertTrue(strip.performDragOperation(drag))
            XCTAssertTrue(strip.dropIndicator.isHidden)
            XCTAssertEqual(moves.last, "move 7 \(index) source")
        }
        // 滚开以后：落点按格子所在的 content 坐标算，不按 tab 条的坐标。离左边 40：不在自动滚动的边上。
        show(tabs(20), active: 20)
        let clip = strip.scrollView.contentView
        XCTAssertGreaterThan(clip.bounds.minX, 1000)
        let x = clip.bounds.minX + 40
        let index = strip.cells.filter { $0.frame.midX < x }.count
        XCTAssertGreaterThan(index, 10)
        drag.draggingLocation = strip.convert(NSPoint(x: 40, y: 10), to: nil)
        XCTAssertEqual(strip.draggingUpdated(drag), .move)
        XCTAssertEqual(strip.dropIndicator.frame.midX, strip.cells[index].frame.minX, "scrolled")
        XCTAssertTrue(strip.performDragOperation(drag))
        XCTAssertEqual(moves.last, "move 7 \(index) source")
    }

    /// 拖到两端时自动滚：离边不到 autoscrollEdge 时每次更新滚一步，滚到头为止；先滚再算落点，滚一步
    /// 以后马上松手落在竖线那里。中间不滚。
    func testDraggingToAnEndScrollsTheStrip() throws {
        show(tabs(20), active: 1)
        let clip = strip.scrollView.contentView
        XCTAssertEqual(clip.bounds.minX, 0)
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        board.clearContents()
        board.writeObjects([TabDrag.pasteboardItem(5)])
        let drag = TerminalViewTests.Drag(board, at: .zero, source: strip)
        var moves: [String] = []
        strip.actions.moveTab = { moves.append("move \($0) \($1)") }
        func update(at x: CGFloat) {
            drag.draggingLocation = strip.convert(NSPoint(x: x, y: 10), to: nil)
            XCTAssertEqual(strip.draggingUpdated(drag), .move)
        }
        let width = clip.bounds.width
        update(at: width / 2)
        XCTAssertEqual(clip.bounds.minX, 0, "the middle")
        update(at: width - TabStrip.autoscrollEdge + 1)
        XCTAssertEqual(clip.bounds.minX, TabStrip.autoscrollStep, "inside the edge zone")
        update(at: width - TabStrip.autoscrollEdge - 1)
        XCTAssertEqual(clip.bounds.minX, TabStrip.autoscrollStep, "just outside it")
        // 第 10 格的中线滚到离右边 2 pt：在离右边 3 pt 处更新，滚了一步以后落点过了中线，竖线画在第 11
        // 格左边；马上松手，tab 也落在第 11 格（先算再滚的话竖线在第 10 格，tab 却落在第 11 格）。
        let mid = strip.cells[10].frame.midX
        strip.scrollView.scroll(byX: mid - (width - 2) - clip.bounds.minX)
        let before = clip.bounds.minX
        update(at: width - 3)
        XCTAssertEqual(clip.bounds.minX, before + TabStrip.autoscrollStep)
        XCTAssertEqual(strip.dropIndicator.frame.midX, strip.cells[11].frame.minX, "the drop after the step")
        XCTAssertTrue(strip.performDragOperation(drag), "released right after the step")
        XCTAssertEqual(moves, ["move 5 11"], "where the line was")
        XCTAssertEqual(clip.bounds.minX, before + TabStrip.autoscrollStep, "releasing does not scroll")
        let end = strip.cells.last!.frame.maxX - width
        for _ in 0..<1000 { update(at: width - 1) }
        XCTAssertEqual(clip.bounds.minX, end, accuracy: 0.5, "stops at the end")
        update(at: TabStrip.autoscrollEdge - 1)
        XCTAssertEqual(clip.bounds.minX, end - TabStrip.autoscrollStep, accuracy: 0.5)
        for _ in 0..<1000 { update(at: 1) }
        XCTAssertEqual(clip.bounds.minX, 0, "stops at the start")
        strip.draggingExited(drag)
    }

    /// tab 少、放得下时拖到两端不滚：滚不动，落点照常按指针算（复查 ac9 的探针）。
    func testAFewTabsDoNotScrollAtTheEnds() throws {
        show(tabs(3), active: 1)
        let clip = strip.scrollView.contentView
        let width = clip.bounds.width
        XCTAssertLessThanOrEqual(strip.cells.last!.frame.maxX, width, "they fit")
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        board.clearContents()
        board.writeObjects([TabDrag.pasteboardItem(5)])
        let drag = TerminalViewTests.Drag(board, at: .zero, source: strip)
        for (x, index) in [(width - 1, 3), (1.0, 0)] {
            for _ in 0..<20 {
                drag.draggingLocation = strip.convert(NSPoint(x: x, y: 10), to: nil)
                XCTAssertEqual(strip.draggingUpdated(drag), .move)
            }
            XCTAssertEqual(clip.bounds.minX, 0, "x \(x)")
            let line = index < strip.cells.count ? strip.cells[index].frame.minX : strip.cells.last!.frame.maxX
            XCTAssertEqual(strip.dropIndicator.frame.midX, line, "x \(x)")
        }
        strip.draggingExited(drag)
    }

    /// 点 tab、点 × 都不抢键盘：键盘还在终端里。
    func testTabsNeverTakeTheKeyboard() {
        show(tabs(2), active: 1)
        let cell = strip.cells[1]
        XCTAssertFalse(cell.acceptsFirstResponder)
        XCTAssertTrue(cell.closeButton.refusesFirstResponder)
        XCTAssertFalse(cell.mouseDownCanMoveWindow)
        XCTAssertTrue(cell.acceptsFirstMouse(for: nil))
    }

    /// VoiceOver：tab 条是 tab group，每格是 tab button，label 是标题接上状态的 tooltip，不设 value
    /// （radio 的 value 是选中状态），选中的是活动 tab；按一下选 tab，"Close Tab" 关 tab。
    func testVoiceOverReadsEachTab() throws {
        show(
            [
                TabItem(id: 1, title: "zsh"),
                TabItem(id: 2, title: "claude", status: .working, tooltip: "Working"),
            ], active: 1)
        XCTAssertEqual(strip.accessibilityRole(), .tabGroup)
        XCTAssertEqual(strip.accessibilityChildren()?.count, 2)
        let (first, second) = (strip.cells[0], strip.cells[1])
        XCTAssertEqual(second.accessibilityRole(), .radioButton)
        XCTAssertEqual(second.accessibilitySubrole(), .tabButtonSubrole)
        XCTAssertEqual(first.accessibilityLabel(), "zsh")
        XCTAssertEqual(second.accessibilityLabel(), "claude, Working")
        XCTAssertEqual(first.accessibilityValue() as? NSNumber, true, "a radio's value is whether it is on")
        XCTAssertEqual(second.accessibilityValue() as? NSNumber, false)
        XCTAssertTrue(first.isAccessibilitySelected())
        XCTAssertFalse(second.isAccessibilitySelected())
        XCTAssertFalse(second.title.isAccessibilityElement())
        XCTAssertTrue(second.accessibilityPerformPress())
        let close = try XCTUnwrap(second.accessibilityCustomActions()?.first)
        XCTAssertEqual(close.name, "Close Tab")
        XCTAssertTrue(close.handler?() ?? false)
        XCTAssertEqual(first.closeButton.accessibilityLabel(), "Close Tab")
        XCTAssertEqual(calls, ["select 2", "close 2"])
    }

    /// 状态变了 label 跟着变，发 .titleChanged；只有选中变了时不发，发的是 .valueChanged（第一次设不发）。
    func testAStatusChangeRetitlesTheTab() {
        let posts = Posts()
        defer { posts.restore() }
        show([TabItem(id: 1, title: "zsh"), TabItem(id: 2, title: "claude")], active: 1)
        let second = strip.cells[1]
        XCTAssertEqual(posts.titleChanges(second), 0)
        show(
            [TabItem(id: 1, title: "zsh"), TabItem(id: 2, title: "claude", status: .blocked, tooltip: "Waiting for you")],
            active: 2)
        XCTAssertTrue(strip.cells[1] === second)
        XCTAssertEqual(second.accessibilityLabel(), "claude, Waiting for you")
        XCTAssertEqual(posts.titleChanges(second), 1)
        XCTAssertEqual(posts.titleChanges(strip.cells[0]), 0)
        XCTAssertEqual(second.accessibilityValue() as? NSNumber, true)
        XCTAssertEqual(strip.cells[0].accessibilityValue() as? NSNumber, false)
        XCTAssertEqual(posts.valueChanges(second), 1)
        XCTAssertEqual(posts.valueChanges(strip.cells[0]), 1)
        show(
            [TabItem(id: 1, title: "zsh"), TabItem(id: 2, title: "claude", status: .blocked, tooltip: "Waiting for you")],
            active: 2)
        XCTAssertEqual(posts.valueChanges(second), 1, "nothing changed")
    }

    // MARK: 右键菜单和改名（4a-4）

    /// 右键和 Ctrl+点击 tab：kelp_tab_context_menu，带格子和按下的点，不选 tab（和 Safari 一样）；
    /// tab 栏的空白处是 kelp_tab_bar_context_menu。
    func testRightClicksAskForMenus() throws {
        var menus: [String] = []
        strip.actions.contextMenu = { menus.append("tab \($0) \($2)"); XCTAssertTrue($1 is TabStripCell) }
        strip.actions.barContextMenu = { view, point in
            menus.append("bar \(point)")
            XCTAssertTrue(view === self.strip.dropIndicator.superview)
        }
        show(tabs(3), active: 1)
        let cell = strip.cells[1]
        countingDrags { drags in
            cell.rightMouseDown(with: mouse(.rightMouseDown, cell, x: 30))
            cell.mouseDragged(with: mouse(.leftMouseDragged, cell, x: 80))
            cell.mouseDown(with: mouse(.leftMouseDown, cell, x: 40, flags: .control))
            // 按 Ctrl 按下的不是拖动的起点。
            cell.mouseDragged(with: mouse(.leftMouseDragged, cell, x: 80))
            XCTAssertEqual(drags(), 0)
            XCTAssertEqual(calls, [], "a right click does not select")
            // 反过来：不按 Ctrl 按下再拖，开了拖动（计数数得到）。
            cell.mouseDown(with: mouse(.leftMouseDown, cell, x: 40))
            cell.mouseDragged(with: mouse(.leftMouseDragged, cell, x: 80))
            XCTAssertEqual(drags(), 1)
        }

        show([], active: nil)
        let content = try XCTUnwrap(strip.dropIndicator.superview)
        content.rightMouseDown(with: mouse(.rightMouseDown, content, x: 50))
        content.mouseDown(with: mouse(.leftMouseDown, content, x: 60, flags: .control))
        XCTAssertEqual(
            menus, ["tab 2 (30.0, 1.0)", "tab 2 (40.0, 1.0)", "bar (50.0, 1.0)", "bar (60.0, 1.0)"])
        XCTAssertEqual(calls, ["select 2"], "only the plain press selects")
    }

    /// 双击：第一下选 tab，第二下开始改名，预填标题，标题藏起来，接着拖不拖窗口。Return 提交：
    /// kelp_tab_rename 带输入框的文字和预填的标题；Esc 取消，不调。
    func testDoubleClickRenames() throws {
        var renames: [String] = []
        strip.actions.rename = { renames.append("\($0) \($1) \($2)") }
        show(tabs(2), active: 1)
        let cell = strip.cells[1]
        try countingDrags { drags in
            cell.mouseDown(with: mouse(.leftMouseDown, cell, x: 30))
            XCTAssertNil(field(cell))
            cell.mouseDown(with: mouse(.leftMouseDown, cell, x: 30, clicks: 2))
            XCTAssertEqual(calls, ["select 2", "select 2"])
            let input = try XCTUnwrap(field(cell))
            XCTAssertEqual(input.stringValue, "tab 2")
            XCTAssertEqual(input.accessibilityLabel(), "Tab Name")
            XCTAssertTrue(cell.title.isHidden)
            XCTAssertEqual(strip.rename.id, 2)
            cell.mouseDragged(with: mouse(.leftMouseDragged, cell, x: 80))
            XCTAssertEqual(drags(), 0, "the second press does not start a drag")
    
            key("x", 7)
            key("\r", 36)
            XCTAssertEqual(renames, ["2 x tab 2"])
            XCTAssertNil(field(cell))
            XCTAssertFalse(cell.title.isHidden)
            XCTAssertNil(strip.rename.id)
    
            strip.beginRename(1)
            let first = strip.cells[0]
            XCTAssertNotNil(field(first))
            key("y", 16)
            key("\u{1b}", 53)
            XCTAssertEqual(renames, ["2 x tab 2"], "escape does not rename")
            XCTAssertNil(field(first))
            XCTAssertFalse(first.title.isHidden)
    
            // 反过来：单击按下再拖，开了拖动（计数数得到）。
            cell.mouseDown(with: mouse(.leftMouseDown, cell, x: 30))
            cell.mouseDragged(with: mouse(.leftMouseDragged, cell, x: 80))
            XCTAssertEqual(drags(), 1)
        }
    }

    /// 编辑中：那个 tab 没了就取消（不调）；活动 tab 换了就提交；标题和格子宽度变了输入框跟着走。
    /// 不在快照里的 tab 不开始。
    func testTheSnapshotEndsARename() throws {
        var renames: [String] = []
        strip.actions.rename = { renames.append("\($0) \($1) \($2)") }
        show(tabs(3), active: 1)
        strip.beginRename(3)
        let third = strip.cells[2]
        let input = try XCTUnwrap(field(third))
        XCTAssertEqual(input.frame.midX, third.titleRect.midX, accuracy: 0.5)
        show(tabs(2), active: 1)
        XCTAssertNil(input.superview)
        XCTAssertNil(strip.rename.id)
        XCTAssertEqual(renames, [])

        strip.beginRename(2)
        let second = strip.cells[1]
        let moved = try XCTUnwrap(field(second))
        width.constant = 300
        window.layoutIfNeeded()
        XCTAssertEqual(second.frame.width, 150)
        XCTAssertEqual(moved.frame.midX, second.titleRect.midX, accuracy: 0.5)
        // Rust 回发同一个活动 tab（比如标题变了）：还在编辑。
        show([TabItem(id: 1, title: "one"), TabItem(id: 2, title: "two")], active: 1)
        XCTAssertNotNil(moved.superview)
        show([TabItem(id: 1, title: "one"), TabItem(id: 2, title: "two")], active: 2)
        XCTAssertNil(moved.superview)
        XCTAssertEqual(renames, ["2 tab 2 tab 2"], "the prefill is the title when editing began")

        strip.beginRename(42)
        XCTAssertNil(strip.rename.id)
    }

    /// 编辑中又开始改另一个 tab（菜单的 Rename Tab）：先提交上一个。
    func testANewRenameCommitsTheLastOne() throws {
        var renames: [String] = []
        strip.actions.rename = { renames.append("\($0) \($1) \($2)") }
        show(tabs(2), active: 1)
        strip.beginRename(1)
        key("a", 0)
        strip.beginRename(2)
        XCTAssertEqual(renames, ["1 a tab 1"])
        XCTAssertNil(field(strip.cells[0]))
        XCTAssertFalse(strip.cells[0].title.isHidden)
        XCTAssertNotNil(field(strip.cells[1]))
        XCTAssertTrue(strip.cells[1].title.isHidden)
    }
}
