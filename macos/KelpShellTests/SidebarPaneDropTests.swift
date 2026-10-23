// 把 pane 拖到侧栏的列表上变成 tab（4a-6，PaneDrag.swift 的侧栏接收）。拖动在进程内合成：
// TerminalViewTests.Drag 直接交给侧栏的表格，pasteboard 是私有的，不碰通用剪贴板。窗口只建不显示。

import AppKit
import CKelp
import XCTest

@testable import KelpShell

@MainActor
final class SidebarPaneDropTests: XCTestCase {
    var window: NSWindow!
    var sidebar: SidebarTabsController!
    var source: TerminalWindowController!
    var board: NSPasteboard!
    var moves: [String] = []

    let three = TabSnapshot(
        active: 7,
        tabs: [TabItem(id: 5, title: "zsh"), TabItem(id: 7, title: "claude"), TabItem(id: 9, title: "top")])

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        sidebar = SidebarTabsController(background: SidebarBackground())
        sidebar.actions.movePane = { [unowned self] in moves.append("move \($0) \($1) \($2.title)") }
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 220, height: 300), styleMask: [.titled],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentViewController = sidebar
        window.setContentSize(NSSize(width: 220, height: 300))
        sidebar.show(three)
        window.layoutIfNeeded()
        source = TerminalWindowController(
            contentSize: NSSize(width: 400, height: 300), runtime: nil, chrome: .drawn)
        source.window.title = "source"
        board = NSPasteboard.withUniqueName()
        board.clearContents()
        board.writeObjects([PaneDrag(pane: 7, rect: .zero, title: "zsh").pasteboardItem])
    }

    override func tearDown() async throws {
        XCTAssertFalse(window.isVisible, "the tests never show a window")
        XCTAssertFalse(source.window.isVisible, "the tests never show a window")
        board.releaseGlobally()
        source.detach()
        window.contentViewController = nil
        window = nil
        sidebar = nil
        source = nil
    }

    /// 表格里这一点（原点在左上角）换成窗口坐标。
    func at(_ y: CGFloat) -> NSPoint {
        sidebar.table.convert(NSPoint(x: 50, y: y), to: nil)
    }

    /// 只收本进程终端窗口开的、带 pane 编号的拖动：别的进程的（来源是 nil）、没有编号的都不收。
    func testOnlyPanesDraggedFromThisAppAreAccepted() {
        let table = sidebar.table
        XCTAssertTrue(table.registeredDraggedTypes.contains(PaneDrag.type))
        let middle = at(table.rect(ofRow: 1).midY)
        let foreign = TerminalViewTests.Drag(board, at: middle)
        XCTAssertEqual(table.draggingEntered(foreign), [])
        XCTAssertFalse(table.performDragOperation(foreign))
        let other = NSPasteboard.withUniqueName()
        defer { other.releaseGlobally() }
        other.clearContents()
        other.setString("7", forType: .string)
        let text = TerminalViewTests.Drag(other, at: middle, source: source)
        XCTAssertEqual(table.draggingEntered(text), [])
        XCTAssertFalse(table.performDragOperation(text))
        XCTAssertEqual(moves, [])

        let pane = TerminalViewTests.Drag(board, at: middle, source: source)
        XCTAssertEqual(table.draggingEntered(pane), .move)
        table.draggingExited(pane)
        XCTAssertEqual(moves, [])
    }

    /// 只插在两行之间（0...n）：落在一行的上半插在它前面，下半插在它后面；最后一行下面的空白插在
    /// 最后。松手交出 pane、行号和来源窗口，侧栏不自己改列表（等 Rust 回发快照）。
    func testAPaneDropsBetweenTheRows() {
        let table = sidebar.table
        let drag = TerminalViewTests.Drag(board, at: .zero, source: source)
        var cases: [(CGFloat, Int)] = []
        for row in 0..<3 {
            let rect = table.rect(ofRow: row)
            cases += [
                (rect.minY + 2, row), (rect.midY - 3, row), (rect.midY + 3, row + 1), (rect.maxY - 2, row + 1),
            ]
        }
        cases.append((table.rect(ofRow: 2).maxY + 60, 3))
        for (y, index) in cases {
            drag.draggingLocation = at(y)
            XCTAssertEqual(table.draggingEntered(drag), .move, "y \(y)")
            XCTAssertEqual(table.draggingUpdated(drag), .move, "y \(y)")
            XCTAssertTrue(table.performDragOperation(drag), "y \(y)")
            table.concludeDragOperation(drag)
            XCTAssertEqual(moves.last, "move 7 \(index) source", "y \(y)")
        }
        XCTAssertEqual(moves.count, cases.count)
        XCTAssertEqual(sidebar.snapshot, three)
    }

    /// 空列表（快照还没来）也能放，插在 0。
    func testAPaneDropsOnAnEmptyList() {
        sidebar.show(.empty)
        window.layoutIfNeeded()
        let drag = TerminalViewTests.Drag(board, at: at(40), source: source)
        XCTAssertEqual(sidebar.table.draggingEntered(drag), .move)
        XCTAssertTrue(sidebar.table.performDragOperation(drag))
        XCTAssertEqual(moves, ["move 7 0 source"])
    }
}

/// 侧栏放下的 pane 经窗口控制器的 tabActions 出去（测试在窗口建好以后才换）。没有 Rust 的窗口。
@MainActor
final class SidebarPaneDropChromeTests: XCTestCase {
    func testDropsGoThroughTheWindowController() throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        let controller = TerminalWindowController(
            contentSize: NSSize(width: 800, height: 400), runtime: nil, chrome: .native)
        defer { controller.detach() }
        var effect = kelp_effect_s()
        effect.tag = KELP_EFFECT_TAB_LAYOUT_CHANGED.rawValue
        effect.data.tab_layout = kelp_tab_layout_s(
            position: UInt8(KELP_TAB_POSITION_LEFT.rawValue), collapsed: false, sidebar_glass: false,
            width: 220, min_width: 140, max_width: 400)
        XCTAssertTrue(controller.handle(effect: effect))
        var moves: [String] = []
        controller.tabActions.movePane = { moves.append("move \($0) \($1) \($2 === controller.window)") }
        let sidebar = try XCTUnwrap(controller.chromeController?.sidebarTabs)
        sidebar.actions.movePane(9, 1, controller.window)
        XCTAssertEqual(moves, ["move 9 1 true"])
        XCTAssertFalse(controller.window.isVisible, "the tests never show a window")
    }
}
