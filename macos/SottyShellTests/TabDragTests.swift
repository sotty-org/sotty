// 拖 tab（TabDrag.swift）：松手的地方算不算落在 Sotty 上、新窗口收进屏幕。没有 Rust；开新窗口走真库
// 的在 RuntimeTests。从 tab 条开拖动、接 tab 的 drop 在 TabDropTests（真库）和 TerminalViewTests。

import AppKit
import CSotty
import XCTest

@testable import SottyShell

@MainActor
final class TabDragTests: XCTestCase {
    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
    }

    // MARK: 拖出窗口

    /// 落点算不算落在 Sotty 上：最上面的窗口是本进程的，而且落点在显示着的终端窗口里，才算。
    func testADropCountsAsOnSottyOnlyUnderOurOwnWindowAndInsideATerminal() {
        let saved = (TerminalWindowController.topWindowOwner, TerminalWindowController.isOnScreen)
        defer { (TerminalWindowController.topWindowOwner, TerminalWindowController.isOnScreen) = saved }
        let terminal = TerminalWindowController(
            contentSize: NSSize(width: 400, height: 300), runtime: nil)
        defer { terminal.detach() }
        terminal.window.setFrameOrigin(NSPoint(x: 100, y: 100))
        let inside = NSPoint(x: terminal.window.frame.midX, y: terminal.window.frame.midY)
        let outside = NSPoint(x: terminal.window.frame.maxX + 50, y: inside.y)
        var owner = TerminalWindowController.TopWindow.sotty
        var shown = true
        TerminalWindowController.topWindowOwner = { _ in owner }
        TerminalWindowController.isOnScreen = { _ in shown }
        func onSotty(_ point: NSPoint) -> Bool { TerminalWindowController.dropsOnSotty(point, [terminal]) }
        XCTAssertTrue(onSotty(inside), "our window on top, inside a terminal")
        XCTAssertFalse(onSotty(outside), "our window on top (the drag image), outside every terminal")
        shown = false
        XCTAssertFalse(onSotty(inside), "a terminal that is not shown")
        shown = true
        owner = .unknown
        XCTAssertTrue(onSotty(inside), "unknown falls back to the frame")
        XCTAssertFalse(onSotty(outside))
        owner = .otherApp
        XCTAssertFalse(onSotty(inside), "another app's window over the terminal")
        owner = .nothing
        XCTAssertFalse(onSotty(inside), "no window")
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
        XCTAssertEqual(top(), .sotty)
        stack = [(other, 0), (me, 0)]
        XCTAssertEqual(top(), .otherApp, "another app's window")
        stack = [(other, dragging), (me, 0)]
        XCTAssertEqual(top(), .sotty, "another process's drag image over our terminal")
        stack = [(other, dragging + 1), (other, 0), (me, 0)]
        XCTAssertEqual(top(), .otherApp, "a drag image over another app")
        stack = [(other, dragging)]
        XCTAssertEqual(top(), .nothing, "a drag image over the desktop")
        stack = [(me, dragging), (other, 0)]
        asked = []
        XCTAssertEqual(top(), .sotty, "our own drag image is not skipped")
        XCTAssertEqual(asked, [0])
        stack = [(other, dragging - 1), (me, 0)]
        XCTAssertEqual(top(), .otherApp, "below the drag level")
        stack = [(nil, 0), (me, 0)]
        XCTAssertEqual(top(), .sotty, "a window that went away")
        stack = [(nil, 0)]
        XCTAssertEqual(top(), .unknown, "only a window that went away: what is below it is not known")
        stack = [(nil, 0), (other, dragging)]
        XCTAssertEqual(top(), .unknown, "a window that went away over a drag image")
        stack = Array(repeating: (other, dragging), count: 7) + [(me, 0)]
        XCTAssertEqual(top(), .sotty, "the eighth window")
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

    /// 开会话时拖动图像放在哪（Drop.swift 的"拖动图像的锚点"）：拖 tab 时图像的 frame 就是 Rust 给的
    /// rect，指针在图像里的比例位置和它在 rect 里的一样，缩略图、标题图都是；缩略图比 rect 大时接着长到
    /// 缩略图的大小。拖 pane 时指针在图像顶边中间。开了会话记下图像和锚点，
    /// 会话结束时清掉。tab 和 pane 的会话取消时图像都不滑回起点（sotty.h）。pane 只用拖动开会话，按下
    /// 不开；别的窗口的拖动也不开。会话换成记录的（DragSeams），窗口不显示。
    func testDragImagesKeepThePointerWhereItGrabbed() throws {
        let seams = DragSeams()
        defer { seams.restore() }
        let controller = TerminalWindowController(contentSize: NSSize(width: 400, height: 300), runtime: nil)
        defer { controller.detach() }
        let view = controller.view
        let pointer = NSPoint(x: 100, y: 200)
        func event(_ type: NSEvent.EventType, in window: NSWindow? = nil) throws -> NSEvent {
            try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: view.convert(pointer, to: nil), modifierFlags: [], timestamp: 0,
                    windowNumber: (window ?? controller.window).windowNumber, context: nil, eventNumber: 0,
                    clickCount: 1, pressure: 1))
        }
        let pixels = [UInt8](repeating: 255, count: 400 * 4 * 300)
        let thumb = try XCTUnwrap(
            pixels.withUnsafeBufferPointer {
                DragImage.thumbnail($0.baseAddress, width: 400, height: 300, stride: 1600)
            })
        /// 第 index 个会话里指针在图像里的比例位置（x 从左、y 从下）。
        func grab(_ index: Int) -> CGPoint? {
            guard seams.sessions.count > index, let frame = seams.sessions[index].items.first?.draggingFrame
            else { return nil }
            return CGPoint(x: (pointer.x - frame.minX) / frame.width, y: (pointer.y - frame.minY) / frame.height)
        }
        // tab 在 x 80–180、y（从上）90–110：指针在左边 20%、中间高度。
        let top = view.topLeft(pointer)
        let rect = CGRect(x: top.x - 20, y: top.y - 10, width: 100, height: 20)

        seams.current = try event(.leftMouseDragged)
        controller.beginTabDrag(TabDrag.Start(tab: 5, rect: rect, title: "t", thumb: thumb))
        XCTAssertEqual(grab(0), CGPoint(x: 0.2, y: 0.5), "a thumbnail keeps the grab")
        XCTAssertEqual(seams.sessions.first?.items.first?.draggingFrame, controller.topLeft(rect), "the rect first")
        XCTAssertEqual(controller.dragImage?.anchor, CGPoint(x: 0.2, y: 0.5))
        let scale = controller.window.backingScaleFactor
        XCTAssertEqual(
            controller.dragGrowth?.to, NSSize(width: CGFloat(thumb.width) / scale, height: CGFloat(thumb.height) / scale),
            "then it grows to the thumbnail")
        controller.sessionEnded(at: .zero, operation: .move)
        XCTAssertNil(controller.dragImage)

        controller.beginTabDrag(TabDrag.Start(tab: 5, rect: rect, title: "t"))
        XCTAssertEqual(grab(1), CGPoint(x: 0.2, y: 0.5), "so does the title image")
        XCTAssertEqual(seams.sessions[1].items.first?.draggingFrame, controller.topLeft(rect))
        XCTAssertNil(controller.dragGrowth, "a title image stays the size of the rect")
        controller.sessionEnded(at: .zero, operation: .move)

        controller.beginPaneDrag(PaneDrag(pane: 6, rect: rect, title: "p", thumb: thumb))
        XCTAssertEqual(grab(2), CGPoint(x: 0.5, y: 1), "a pane hangs from its top middle")
        XCTAssertNotNil(controller.dragImage)
        XCTAssertEqual(seams.sessions.map(\.slidesBack), [false, false, false], "nothing slides back")
        controller.sessionEnded(at: .zero, operation: .move)

        seams.current = try event(.leftMouseDown)
        controller.beginPaneDrag(PaneDrag(pane: 6, rect: rect, title: "p", thumb: thumb))
        XCTAssertEqual(seams.sessions.count, 3, "a press does not start a pane session")
        XCTAssertNil(controller.dragImage)

        let other = TerminalWindowController(contentSize: NSSize(width: 400, height: 300), runtime: nil)
        defer { other.detach() }
        seams.current = try event(.leftMouseDragged, in: other.window)
        XCTAssertTrue(seams.current?.window === other.window)
        controller.beginPaneDrag(PaneDrag(pane: 6, rect: rect, title: "p", thumb: thumb))
        controller.beginTabDrag(TabDrag.Start(tab: 5, rect: rect, title: "t", thumb: thumb))
        XCTAssertEqual(seams.sessions.count, 3, "another window's drag starts no session")
        XCTAssertNil(controller.dragImage)
        XCTAssertNil(controller.draggedTab)
        XCTAssertEqual(seams.opened, 0)
    }

    /// DRAG_IMAGE：先用标题图开的会话，缩略图画好了就换。换图只变大小：指针在图像里的比例位置不变。
    /// kind、id 对不上，会话已经结束时不管。哪个窗口正藏着图像时只记下，那个窗口放回图像（离开 tab 条）
    /// 或者指针离开它时才换会话的图像。换会话图像那一步换成计数的（NSDraggingSession 建不出来）。
    func testALateThumbnailReplacesTheTitleImage() throws {
        let seams = DragSeams()
        defer { seams.restore() }
        let savedReplace = TerminalWindowController.replaceSessionImage
        defer { TerminalWindowController.replaceSessionImage = savedReplace }
        var replaced = 0
        TerminalWindowController.replaceSessionImage = { _ in replaced += 1 }
        let controller = TerminalWindowController(contentSize: NSSize(width: 400, height: 300), runtime: nil)
        defer { controller.detach() }
        let view = controller.view
        let pointer = NSPoint(x: 100, y: 200)
        seams.current = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseDragged, location: view.convert(pointer, to: nil), modifierFlags: [], timestamp: 0,
                windowNumber: controller.window.windowNumber, context: nil, eventNumber: 0, clickCount: 1,
                pressure: 1))
        let top = view.topLeft(pointer)
        // 抓在 tab 左边 1/4、上边 1/4：两个方向都不在正中，锚点换了哪一维都看得出来。
        controller.beginTabDrag(
            TabDrag.Start(tab: 5, rect: CGRect(x: top.x - 30, y: top.y - 7, width: 120, height: 28), title: "t"))
        let before = try XCTUnwrap(controller.dragImage)
        XCTAssertEqual(before.image.size.height, 28, "the title image first")
        XCTAssertEqual(before.anchor, CGPoint(x: 0.25, y: 0.75))
        func grab(_ frame: NSRect) -> CGPoint {
            CGPoint(x: (pointer.x - frame.minX) / frame.width, y: (pointer.y - frame.minY) / frame.height)
        }

        let pixels = [UInt8](repeating: 255, count: 400 * 4 * 300)
        func arrive(kind: Int32, id: UInt64) {
            pixels.withUnsafeBufferPointer { p in
                var c = sotty_drag_image_s()
                (c.id, c.kind) = (id, UInt8(kind))
                (c.thumb, c.thumb_w, c.thumb_h, c.thumb_stride) = (p.baseAddress, 400, 300, 1600)
                var effect = sotty_effect_s()
                effect.tag = SOTTY_EFFECT_DRAG_IMAGE.rawValue
                withUnsafePointer(to: &c) { pointer in
                    effect.data.drag_image = pointer
                    _ = controller.handle(effect: effect)
                }
            }
        }
        arrive(kind: SOTTY_DROP_PANE, id: 5)
        arrive(kind: SOTTY_DROP_TAB, id: 6)
        XCTAssertEqual(controller.dragImage?.image.size, before.image.size, "not this drag")
        XCTAssertEqual(replaced, 0)

        arrive(kind: SOTTY_DROP_TAB, id: 5)
        let after = try XCTUnwrap(controller.dragImage)
        let scale = controller.window.backingScaleFactor
        XCTAssertEqual(after.image.size, NSSize(width: 400 / scale, height: 300 / scale))
        XCTAssertEqual(after.anchor, before.anchor)
        let (old, new) = (grab(before.frame(at: pointer)), grab(after.frame(at: pointer)))
        XCTAssertEqual(old.x, new.x, accuracy: 1e-9)
        XCTAssertEqual(old.y, new.y, accuracy: 1e-9)
        XCTAssertEqual(replaced, 1)

        // 图像藏着时只记下；放回（不在 tab 条上了）时换。
        view.dragImageHidden = true
        arrive(kind: SOTTY_DROP_TAB, id: 5)
        XCTAssertEqual(replaced, 1, "not while hidden")
        XCTAssertTrue(controller.sessionImageStale)
        let board = NSPasteboard.withUniqueName()
        defer { board.releaseGlobally() }
        board.writeObjects([TabDrag.pasteboardItem(5)])
        let drag = TerminalViewTests.Drag(board, at: view.convert(pointer, to: nil), source: controller)
        _ = view.draggingUpdated(drag)
        XCTAssertFalse(view.dragImageHidden)
        XCTAssertEqual(replaced, 2, "put back off the strip")
        XCTAssertFalse(controller.sessionImageStale)
        // 藏着时指针离开 view：也换。
        view.dragImageHidden = true
        arrive(kind: SOTTY_DROP_TAB, id: 5)
        view.draggingExited(drag)
        XCTAssertEqual(replaced, 3, "left the view")
        view.draggingExited(drag)
        XCTAssertEqual(replaced, 3, "nothing waiting")

        controller.sessionEnded(at: .zero, operation: .move)
        arrive(kind: SOTTY_DROP_TAB, id: 5)
        XCTAssertNil(controller.dragImage, "the drag is over")
        XCTAssertEqual(replaced, 3)
        XCTAssertEqual(seams.opened, 0)
    }

    /// 锚点夹到 0...1，tab 没有宽高时取中间；frame 让指针落在锚点上。
    func testAnchorsStayInsideTheImage() {
        let rect = CGRect(x: 10, y: 20, width: 100, height: 40)
        XCTAssertEqual(DragImage.anchor(CGPoint(x: 35, y: 30), in: rect), CGPoint(x: 0.25, y: 0.75))
        XCTAssertEqual(DragImage.anchor(CGPoint(x: -5, y: 90), in: rect), CGPoint(x: 0, y: 0))
        XCTAssertEqual(DragImage.anchor(CGPoint(x: 500, y: 0), in: rect), CGPoint(x: 1, y: 1))
        XCTAssertEqual(
            DragImage.anchor(CGPoint(x: 35, y: 30), in: CGRect(x: 10, y: 20, width: 0, height: 0)),
            CGPoint(x: 0.5, y: 0.5))
        let image = DragImage(image: NSImage(size: NSSize(width: 200, height: 100)), anchor: CGPoint(x: 0.25, y: 0.75))
        XCTAssertEqual(image.frame(at: NSPoint(x: 300, y: 400)), NSRect(x: 250, y: 325, width: 200, height: 100))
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
