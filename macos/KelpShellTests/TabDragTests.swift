// 拖 tab（TabDrag.swift）：松手的地方算不算落在 Kelp 上、新窗口收进屏幕。没有 Rust；开新窗口走真库
// 的在 RuntimeTests。从 tab 条开拖动、接 tab 的 drop 在 TabDropTests（真库）和 TerminalViewTests。

import AppKit
import XCTest

@testable import KelpShell

@MainActor
final class TabDragTests: XCTestCase {
    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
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

    // MARK: 拖动图像

    /// 开会话时拖动图像放在哪：有缩略图时中心在指针下面（tab、pane 都是）；没有时 tab 用标题图，中心
    /// 对着被拖的 tab 现在画的地方。开了会话记下图像和它相对指针的位置，会话结束时清掉。pane 只用
    /// 拖动开会话，按下不开。会话换成记录的（DragSeams），窗口不显示。
    func testDragImagesStartUnderThePointer() throws {
        let seams = DragSeams()
        defer { seams.restore() }
        let controller = TerminalWindowController(contentSize: NSSize(width: 400, height: 300), runtime: nil)
        defer { controller.detach() }
        let view = controller.view
        func event(_ type: NSEvent.EventType) throws -> NSEvent {
            try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: view.convert(NSPoint(x: 100, y: 200), to: nil), modifierFlags: [],
                    timestamp: 0, windowNumber: controller.window.windowNumber, context: nil, eventNumber: 0,
                    clickCount: 1, pressure: 1))
        }
        let pixels = [UInt8](repeating: 255, count: 4 * 4 * 2)
        let thumb = try XCTUnwrap(
            pixels.withUnsafeBufferPointer { DragImage.thumbnail($0.baseAddress, width: 4, height: 2, stride: 16) })
        func center(_ index: Int) -> NSPoint? {
            seams.sessions.count > index ? seams.sessions[index].items.first.map {
                NSPoint(x: $0.draggingFrame.midX, y: $0.draggingFrame.midY)
            } : nil
        }
        let pointer = NSPoint(x: 100, y: 200)
        let rect = CGRect(x: 10, y: 0, width: 120, height: 28)

        seams.current = try event(.leftMouseDragged)
        controller.beginTabDrag(TabDrag.Start(tab: 5, rect: rect, title: "t", thumb: thumb))
        XCTAssertEqual(center(0), pointer, "a thumbnail sits under the pointer")
        let image = try XCTUnwrap(controller.dragImage)
        XCTAssertEqual(image.offset, CGSize(width: -image.image.size.width / 2, height: -image.image.size.height / 2))
        controller.sessionEnded(at: .zero, operation: .move)
        XCTAssertNil(controller.dragImage)

        controller.beginTabDrag(TabDrag.Start(tab: 5, rect: rect, title: "t"))
        XCTAssertEqual(center(1), NSPoint(x: rect.midX, y: view.bounds.height - rect.midY), "the title image")
        controller.sessionEnded(at: .zero, operation: .move)

        controller.beginPaneDrag(PaneDrag(pane: 6, rect: rect, title: "p", thumb: thumb))
        XCTAssertEqual(center(2), pointer)
        XCTAssertNotNil(controller.dragImage)
        controller.sessionEnded(at: .zero, operation: .move)

        seams.current = try event(.leftMouseDown)
        controller.beginPaneDrag(PaneDrag(pane: 6, rect: rect, title: "p", thumb: thumb))
        XCTAssertEqual(seams.sessions.count, 3, "a press does not start a pane session")
        XCTAssertNil(controller.dragImage)
        XCTAssertEqual(seams.opened, 0)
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
