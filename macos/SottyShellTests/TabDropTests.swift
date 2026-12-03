// 拖 tab 出 tab 条、落到窗口上（sotty.h 的"tab 和 pane 的拖放"）接上真库：在 Rust 画的 tab 上按下、
// 拖出 tab 条，Rust 发 BEGIN_TAB_DRAG，Swift 开拖动会话（换成记录的，不开真的）；之后的拖动用
// TerminalViewTests.Drag 交给各个窗口的 view，收不收、插到哪由 Rust 回答。窗口只建不显示，事件在
// 进程内合成、直接交给 view（AGENTS.md）。

import AppKit
import XCTest

@testable import SottyShell

/// 拖动会话的测试缝：开会话换成记录的；真的那一步换成计数的，哪里漏换了也开不出真的会话。
/// currentEvent 换成 current（合成的事件不经过 NSApp），key 窗口换成 key。用完 restore。
@MainActor
final class DragSeams {
    var sessions: [(view: NSView, items: [NSDraggingItem], event: NSEvent, slidesBack: Bool)] = []
    var opened = 0
    var current: NSEvent?
    var key: NSWindow?
    /// 换掉之前的开会话缝（默认的那个窗口没显示时不开）。
    let original = TerminalWindowController.beginDraggingSession
    private let saved = (
        TerminalWindowController.currentEvent, TerminalWindowController.openDraggingSession,
        TerminalWindowController.windowNumberAt, MenuKeys.keyWindow
    )

    init() {
        TerminalWindowController.currentEvent = { [unowned self] in self.current }
        TerminalWindowController.beginDraggingSession = { [unowned self] view, items, event, _, slidesBack in
            self.sessions.append((view, items, event, slidesBack))
            return true
        }
        TerminalWindowController.openDraggingSession = { [unowned self] _, _, _, _, _ in
            self.opened += 1
            return true
        }
        TerminalWindowController.windowNumberAt = { _ in 0 }
        MenuKeys.keyWindow = { [unowned self] in self.key }
    }

    func restore() {
        TerminalWindowController.beginDraggingSession = original
        (
            TerminalWindowController.currentEvent, TerminalWindowController.openDraggingSession,
            TerminalWindowController.windowNumberAt, MenuKeys.keyWindow
        ) = saved
    }

    /// 第一个会话拖的 tab（pasteboard 里的编号）。
    func tab() throws -> UInt64 {
        let writer = try XCTUnwrap(sessions.first?.items.first?.item as? NSPasteboardItem, "a drag session")
        return try XCTUnwrap(writer.string(forType: TabDrag.type).flatMap { UInt64($0) })
    }
}

extension RuntimeTests {
    /// 两个窗口：第一个两个 tab，第二个（New Window）一个，tab 条在 position。key 窗口留在第二个。
    func openTwoWindows(tabs position: String, _ seams: DragSeams) throws
        -> (Runtime, TerminalWindowController, TerminalWindowController)
    {
        let config = dir.appendingPathComponent("config/config.toml")
        try (String(contentsOf: config, encoding: .utf8) + "[window]\ntab_position = \"\(position)\"\n")
            .write(to: config, atomically: true, encoding: .utf8)
        let (runtime, controller) = try open()
        do {
            runtime.terminate = {}
            seams.key = controller.window
            controller.pushGeometry()
            runtime.start()
            waitUntil("the first tab", controller.tabs.tabs.count, tick: { runtime.tick() }) { $0 == 1 }
            runtime.perform(try commandID(runtime, "New Tab"), isRepeat: false)
            waitUntil("a second tab", controller.tabs.tabs.count, tick: { runtime.tick() }) { $0 == 2 }
            runtime.perform(try commandID(runtime, "New Window"), isRepeat: false)
            runtime.tick()
            waitUntil("the new window", runtime.windows.count, timeout: 5) { $0 == 2 }
            let other = try XCTUnwrap(runtime.windows.last)
            other.pushGeometry()
            waitUntil("a tab in the new window", other.tabs.tabs.count, tick: { runtime.tick() }) { $0 == 1 }
            seams.key = other.window
            return (runtime, controller, other)
        } catch {
            runtime.shutdown()
            throw error
        }
    }

    /// 在 controller 的 view 里按下 from（原点在左上角），拖到 via、再拖到 to，事件直接交给 view，
    /// 当前事件跟着换。拖出了 tab（torn）就停在那里：真的会话开起来以后 view 收不到松开；没拖出
    /// 来时补一个松开，免得下一次按下前还按着。
    func drag(
        _ controller: TerminalWindowController, _ seams: DragSeams, from: CGPoint, via: CGPoint,
        to: CGPoint, torn: () -> Bool
    ) throws {
        let view = controller.view
        func send(_ type: NSEvent.EventType, _ p: CGPoint) throws {
            let event = try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: view.convert(NSPoint(x: p.x, y: view.bounds.height - p.y), to: nil),
                    modifierFlags: [], timestamp: 0, windowNumber: controller.window.windowNumber,
                    context: nil, eventNumber: 0, clickCount: 1, pressure: 1))
            seams.current = event
            switch type {
            case .leftMouseDown: view.mouseDown(with: event)
            case .leftMouseDragged: view.mouseDragged(with: event)
            default: view.mouseUp(with: event)
            }
        }
        try send(.leftMouseDown, from)
        try send(.leftMouseDragged, via)
        try send(.leftMouseDragged, to)
        if !torn() { try send(.leftMouseUp, to) }
        seams.current = nil
    }

    /// 顶上的 tab 条：从红绿灯右边往右逐个位置试，按下、拖出 tab 条下面 24 pt 以外，直到开了会话。
    /// 返回试到的 x。
    func tearFromTheTop(_ controller: TerminalWindowController, _ seams: DragSeams, torn: () -> Bool)
        throws -> CGFloat
    {
        let titlebar = controller.titlebarMetrics()
        var x = CGFloat(titlebar.buttons.x + titlebar.buttons.w) + 8
        while !torn(), x < controller.view.bounds.width {
            try drag(
                controller, seams, from: CGPoint(x: x, y: 12), via: CGPoint(x: x + 8, y: 12),
                to: CGPoint(x: x + 8, y: 120), torn: torn)
            if !torn() { x += 24 }
        }
        return x
    }

    /// 本进程拖 tab 的 pasteboard 和位置：view 里的 p（原点在左上角）换成窗口坐标。来源是 source。
    func tabDrag(
        _ tab: UInt64, from source: TerminalWindowController, over controller: TerminalWindowController,
        at p: CGPoint
    ) -> TerminalViewTests.Drag {
        let board = NSPasteboard.withUniqueName()
        board.writeObjects([TabDrag.pasteboardItem(tab)])
        let view = controller.view
        return TerminalViewTests.Drag(
            board, at: view.convert(NSPoint(x: p.x, y: view.bounds.height - p.y), to: nil), source: source)
    }

    /// 顶上的 tab 条：tab 拖出 tab 条，Rust 发 BEGIN_TAB_DRAG，Swift 用那次拖动开会话，pasteboard 里是
    /// tab 的编号，图像取消时不滑回起点，源窗口记着它和拖动图像、Runtime 留着源窗口。之后：
    /// - 源窗口自己的 tab 条上收（.move），藏起拖动图像；自己的终端区（这时显示相邻的 tab）也收，
    ///   图像放回来；
    /// - 别的窗口的终端区上收（分屏进去）；松在别的窗口的 tab 条上，tab 挪过去，点它的通知切到那个窗口；
    /// - 会话结束：源窗口忘掉 tab、Runtime 放开源窗口，Rust 也忘了在拖（再问就不收），不开新窗口。
    func testATornTabLandsWhereRustSays() throws {
        let restore = try isolateShell()
        defer { restore() }
        let seams = DragSeams()
        defer { seams.restore() }
        let (runtime, controller, other) = try openTwoWindows(tabs: "top", seams)
        defer { runtime.shutdown() }

        let x = try tearFromTheTop(controller, seams) { !seams.sessions.isEmpty }
        XCTAssertEqual(seams.sessions.count, 1, "a tab torn off the top strip")
        let tab = try seams.tab()
        XCTAssertTrue(seams.sessions.first?.view === controller.view)
        XCTAssertEqual(seams.sessions.first?.event.type, .leftMouseDragged)
        XCTAssertEqual(seams.sessions.first?.slidesBack, false)
        XCTAssertTrue(controller.tabs.tabs.contains { $0.id == tab })
        XCTAssertEqual(controller.draggedTab, tab)
        XCTAssertNotNil(controller.dragImage)
        XCTAssertTrue(runtime.dragSource === controller)

        let strip = CGPoint(x: x, y: 12)
        let terminal = CGPoint(x: controller.view.bounds.midX, y: controller.view.bounds.midY)
        func over(_ window: TerminalWindowController, _ p: CGPoint) -> TerminalViewTests.Drag {
            tabDrag(tab, from: controller, over: window, at: p)
        }
        XCTAssertEqual(controller.view.draggingEntered(over(controller, strip)), .move, "its own strip")
        XCTAssertTrue(controller.view.dragImageHidden, "Rust draws the tab on the strip")
        XCTAssertEqual(controller.view.draggingUpdated(over(controller, terminal)), .move, "its neighbour's panes")
        XCTAssertFalse(controller.view.dragImageHidden, "the image is back off the strip")
        controller.view.draggingExited(nil)
        XCTAssertEqual(other.view.draggingEntered(over(other, terminal)), .move, "another window's terminal")
        other.view.draggingExited(nil)
        let onStrip = over(other, strip)
        XCTAssertEqual(other.view.draggingUpdated(onStrip), .move)
        XCTAssertTrue(other.view.performDragOperation(onStrip))
        waitUntil("the tab in the other window", other.tabs.tabs.map(\.id), tick: { runtime.tick() }) {
            $0.count == 2 && $0.contains(tab)
        }
        XCTAssertFalse(controller.tabs.tabs.contains { $0.id == tab })
        // 点它的通知：到它现在的窗口里找。
        var presented: [NSWindow] = []
        runtime.present = { presented.append($0) }
        runtime.openNotice(tab: tab)
        XCTAssertTrue(presented.count == 1 && presented[0] === other.window, "the notice follows the tab")

        controller.sessionEnded(at: .zero, operation: .move)
        XCTAssertNil(controller.draggedTab)
        XCTAssertNil(controller.dragImage)
        XCTAssertNil(runtime.dragSource)
        XCTAssertEqual(other.view.draggingUpdated(over(other, terminal)), [], "the drag is over")
        runtime.tick()
        XCTAssertEqual(runtime.windows.count, 2, "no new window")
        XCTAssertEqual(seams.opened, 0)
    }

    /// 侧栏：在侧栏的一行上按下、往右拖出侧栏 24 pt 以外，同样发 BEGIN_TAB_DRAG。别的窗口收起了
    /// 侧栏（tab 条看不见）时，它的 pane 照样收：松手 tab 分屏进那个 pane，tab 本身没了，那个窗口
    /// 还是一个 tab。
    func testATabDropsIntoAWindowWithItsSidebarHidden() throws {
        let restore = try isolateShell()
        defer { restore() }
        let seams = DragSeams()
        defer { seams.restore() }
        let (runtime, controller, other) = try openTwoWindows(tabs: "left", seams)
        defer { runtime.shutdown() }
        // key 窗口是第二个：收起它的侧栏。Rust 把收起记进状态文件，从那里确认真的收起了。
        runtime.perform(try commandID(runtime, "Toggle Sidebar"), isRepeat: false)
        let state = dir.appendingPathComponent("state/state.toml")
        waitUntil("the sidebar hidden", (try? String(contentsOf: state, encoding: .utf8)) ?? "",
            tick: { runtime.tick() }) { $0.contains("collapsed = true") }

        let width = controller.view.bounds.width
        var y = CGFloat(controller.titlebarMetrics().height)
        while seams.sessions.isEmpty, y < controller.view.bounds.height {
            try drag(
                controller, seams, from: CGPoint(x: 40, y: y), via: CGPoint(x: 40, y: y + 8),
                to: CGPoint(x: width - 10, y: y + 8), torn: { !seams.sessions.isEmpty })
            y += 8
        }
        let tab = try seams.tab()

        let pane = tabDrag(
            tab, from: controller, over: other, at: CGPoint(x: other.view.bounds.midX, y: other.view.bounds.midY))
        XCTAssertEqual(other.view.draggingUpdated(pane), .move)
        XCTAssertFalse(other.view.dragImageHidden, "not on a strip")
        XCTAssertTrue(other.view.performDragOperation(pane))
        waitUntil("the tab split into the other window", controller.tabs.tabs.map(\.id), tick: { runtime.tick() }) {
            !$0.contains(tab)
        }
        XCTAssertEqual(other.tabs.tabs.count, 1, "split into its pane, not a new tab")
        controller.sessionEnded(at: .zero, operation: .move)
        XCTAssertNil(runtime.dragSource)
        XCTAssertEqual(seams.opened, 0)
    }

    /// 拖动图像换成 Rust 画的缩略图：拖出时 Rust 不等图（BEGIN 里 thumb 多半是 NULL，先挂标题图），
    /// 画好以后在某次 tick 里补发 DRAG_IMAGE，源窗口换掉记下的图像、换会话的图像（换会话那一步计数），
    /// 再长到缩略图的大小，锚点不变。BEGIN 带了图时 rect 已经是缩略图的大小。换上的是缩略图：长边约 200 pt，短边也远大于标题图的 28 pt，颜色对得上。终端背景配成
    /// #204060；取图像下边中间往里 10 pt 那一点（角上裁成圆角，第一个像素是透明的；新开的 shell 底下
    /// 是空的，只有背景色），画进 sRGB 的位图读回来，R、G、B 各差不超过 2。
    func testATornTabCarriesItsThumbnail() throws {
        let restore = try isolateShell()
        defer { restore() }
        let seams = DragSeams()
        defer { seams.restore() }
        let savedReplace = TerminalWindowController.replaceSessionImage
        defer { TerminalWindowController.replaceSessionImage = savedReplace }
        var replaced = 0
        TerminalWindowController.replaceSessionImage = { _ in replaced += 1 }
        let config = dir.appendingPathComponent("config/config.toml")
        try (String(contentsOf: config, encoding: .utf8) + "\n[colors.terminal]\nbackground = \"#204060\"\n")
            .write(to: config, atomically: true, encoding: .utf8)
        let (runtime, controller, _) = try openTwoWindows(tabs: "top", seams)
        defer { runtime.shutdown() }

        _ = try tearFromTheTop(controller, seams) { !seams.sessions.isEmpty }
        XCTAssertNotNil(seams.sessions.first, "a tab torn off the top strip")
        let anchor = try XCTUnwrap(controller.dragImage?.anchor)
        // BEGIN 带了图（偶尔来得及画好）就不再补发。
        waitUntil("the thumbnail", controller.dragImage?.image.size.height ?? 0, tick: { runtime.tick() }) {
            $0 > 60
        }
        let image = try XCTUnwrap(controller.dragImage?.image)
        XCTAssertEqual(controller.dragImage?.anchor, anchor, "the grab stays where it was")
        let first = try XCTUnwrap(seams.sessions.first?.items.first?.draggingFrame)
        let fromBegin = first.height > 60
        if fromBegin {
            // BEGIN 带了图时 rect 已经是缩略图的大小（sotty.h），不用再换。
            XCTAssertTrue(DragGrowth.same(first.size, image.size), "\(first.size) vs \(image.size)")
            XCTAssertEqual(replaced, 0, "nothing to swap")
        } else {
            // 换上缩略图，再一帧帧长到它的大小（DragGrowth.swift）。
            waitUntil("the image to grow", controller.growthTimer == nil, tick: { runtime.tick() }) { $0 }
            XCTAssertGreaterThanOrEqual(replaced, 1, "the session image swapped")
        }
        XCTAssertEqual(controller.dragImage?.size, image.size)
        let long = max(image.size.width, image.size.height)
        XCTAssertTrue((180...220).contains(long), "about 200 pt on the long side, got \(image.size)")
        // 标题图宽可能也在这个范围里（tab 多宽就多宽，夹到 240），高总是 28 pt。
        XCTAssertGreaterThan(min(image.size.width, image.size.height), 60, "not the title image")

        let space = try XCTUnwrap(CGColorSpace(name: CGColorSpace.sRGB))
        let (w, h) = (Int(image.size.width), Int(image.size.height))
        var pixels = [UInt8](repeating: 0, count: w * h * 4)
        pixels.withUnsafeMutableBytes { raw in
            guard
                let context = CGContext(
                    data: raw.baseAddress, width: w, height: h, bitsPerComponent: 8, bytesPerRow: w * 4,
                    space: space, bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)
            else { return }
            NSGraphicsContext.saveGraphicsState()
            NSGraphicsContext.current = NSGraphicsContext(cgContext: context, flipped: false)
            image.draw(in: NSRect(x: 0, y: 0, width: w, height: h))
            NSGraphicsContext.restoreGraphicsState()
        }
        // CGContext 的第一行在上面：下边往里 10 pt 是倒数第 11 行。
        let offset = ((h - 11) * w + w / 2) * 4
        let rgb = Array(pixels[offset..<offset + 3]).map(Int.init)
        for (got, want) in zip(rgb, [0x20, 0x40, 0x60]) {
            XCTAssertLessThanOrEqual(abs(got - want), 2, "background #204060, got \(rgb)")
        }
        controller.sessionEnded(at: .zero, operation: [])
    }

    /// 窗口没显示：默认的开会话缝不开（真的那一步是计数的，也走不到），Swift 当场告诉 Rust 拖完了：
    /// 别的窗口的终端区再问就不收（还在拖的话会收）。源窗口不记着 tab，Runtime 也不留着它。
    func testAHiddenWindowEndsATabDragAtOnce() throws {
        let restore = try isolateShell()
        defer { restore() }
        let seams = DragSeams()
        defer { seams.restore() }
        var asked: [UInt64] = []
        TerminalWindowController.beginDraggingSession = {
            [original = seams.original] view, items, event, source, slidesBack in
            asked += items.compactMap {
                ($0.item as? NSPasteboardItem)?.string(forType: TabDrag.type).flatMap { UInt64($0) }
            }
            return original(view, items, event, source, slidesBack)
        }
        let (runtime, controller, other) = try openTwoWindows(tabs: "top", seams)
        defer { runtime.shutdown() }

        _ = try tearFromTheTop(controller, seams) { !asked.isEmpty }
        let tab = try XCTUnwrap(asked.first, "a tab torn off the top strip")
        XCTAssertEqual(asked.count, 1)
        XCTAssertFalse(controller.window.isVisible)
        XCTAssertNil(controller.draggedTab)
        XCTAssertNil(runtime.dragSource)
        let terminal = CGPoint(x: other.view.bounds.midX, y: other.view.bounds.midY)
        XCTAssertEqual(other.view.draggingUpdated(tabDrag(tab, from: controller, over: other, at: terminal)), [])
        XCTAssertEqual(seams.opened, 0)
    }

    /// 分屏后 pane 顶边中间的抓手（三个点）：在左边那个 pane 的顶边附近往下逐个位置试，按下、往下拖
    /// 2 pt、再拖到 8 pt（过了 4 pt，还在窗口里），直到 Rust 发 BEGIN_PANE_DRAG（asked 里多了一个
    /// pane）；没发就松开。返回那个 pane 的编号，找不到时 nil。
    func grabAPane(
        _ controller: TerminalWindowController, _ seams: DragSeams, asked: () -> [UInt64]
    ) throws -> UInt64? {
        let view = controller.view
        let before = asked().count
        let x = view.bounds.width / 4
        var y = CGFloat(controller.titlebarMetrics().height)
        while y < view.bounds.height / 2 {
            try drag(
                controller, seams, from: CGPoint(x: x, y: y), via: CGPoint(x: x, y: y + 2),
                to: CGPoint(x: x, y: y + 8), torn: { asked().count > before })
            if asked().count > before { return asked().last }
            y += 2
        }
        return nil
    }

    /// 拖着 pane 到 view 里的 p（原点在左上角）：pasteboard 里是 pane 的编号，来源是 source。
    func paneDrag(
        _ pane: UInt64, from source: TerminalWindowController, over view: TerminalView, at p: CGPoint
    ) -> TerminalViewTests.Drag {
        let board = NSPasteboard.withUniqueName()
        board.writeObjects([PaneDrag(pane: pane, rect: .zero, title: "").pasteboardItem])
        return TerminalViewTests.Drag(
            board, at: view.convert(NSPoint(x: p.x, y: view.bounds.height - p.y), to: nil), source: source)
    }

    /// 开 pane 会话的缝：窗口没显示（hidden）时走默认的（不开，当场拖完），否则记下会话；拖的 pane
    /// 记进 asked。
    func recordPaneSessions(_ seams: DragSeams, hidden: @escaping () -> Bool, asked: @escaping (UInt64) -> Void) {
        TerminalWindowController.beginDraggingSession = {
            [original = seams.original, unowned seams] view, items, event, source, slidesBack in
            items.compactMap {
                ($0.item as? NSPasteboardItem)?.string(forType: PaneDrag.type).flatMap { UInt64($0) }
            }.forEach(asked)
            guard !hidden() else { return original(view, items, event, source, slidesBack) }
            seams.sessions.append((view, items, event, slidesBack))
            return true
        }
    }

    /// 两个窗口，第一个（controller）的当前 tab 左右分屏，画几帧让抓手出现。
    func openTwoWindowsWithASplit(_ seams: DragSeams) throws
        -> (Runtime, TerminalWindowController, TerminalWindowController)
    {
        let (runtime, controller, other) = try openTwoWindows(tabs: "top", seams)
        seams.key = controller.window
        runtime.perform(try commandID(runtime, "Split Right"), isRepeat: false)
        runtime.tick()
        for _ in 0..<5 {
            _ = controller.drawFrame(0)
            runtime.tick()
        }
        return (runtime, controller, other)
    }

    /// 分屏的 pane 能拖到别的窗口：从抓手拖过 4 pt 时 Rust 发 BEGIN_PANE_DRAG，Swift 用那次拖动开
    /// 会话。窗口没显示时不开会话，Swift 当场告诉 Rust 拖完了（别的窗口的 tab 条再问就不收）；
    /// 开了会话时（图像取消时不滑回起点，和 tab 一样），别的窗口的终端区不收 pane、tab 条收（藏起图像），
    /// 松手 pane 成了那个窗口的新 tab；会话结束后 Rust 忘了在拖。
    func testAPaneDragsOntoAnotherWindowsStrip() throws {
        let restore = try isolateShell()
        defer { restore() }
        let seams = DragSeams()
        defer { seams.restore() }
        var asked: [UInt64] = []
        var hidden = true
        recordPaneSessions(seams, hidden: { hidden }, asked: { asked.append($0) })
        let (runtime, controller, other) = try openTwoWindowsWithASplit(seams)
        defer { runtime.shutdown() }
        func board(_ pane: UInt64, at p: CGPoint) -> TerminalViewTests.Drag {
            paneDrag(pane, from: controller, over: other.view, at: p)
        }
        let titlebar = other.titlebarMetrics()
        let strip = CGPoint(x: CGFloat(titlebar.buttons.x + titlebar.buttons.w) + 20, y: 12)
        let terminal = CGPoint(x: other.view.bounds.midX, y: other.view.bounds.midY)

        let first = try XCTUnwrap(try grabAPane(controller, seams) { asked }, "a pane handle")
        XCTAssertTrue(seams.sessions.isEmpty)
        XCTAssertNil(runtime.dragSource)
        XCTAssertEqual(other.view.draggingUpdated(board(first, at: strip)), [], "ended at once")

        hidden = false
        let pane = try XCTUnwrap(try grabAPane(controller, seams) { asked }, "the handle again")
        XCTAssertEqual(seams.sessions.count, 1)
        XCTAssertEqual(seams.sessions.first?.event.type, .leftMouseDragged)
        XCTAssertEqual(seams.sessions.first?.slidesBack, false)
        XCTAssertTrue(runtime.dragSource === controller)
        XCTAssertNil(controller.draggedTab, "a pane, not a tab")
        XCTAssertEqual(other.view.draggingUpdated(board(pane, at: terminal)), [], "not on a terminal")
        let onStrip = board(pane, at: strip)
        XCTAssertEqual(other.view.draggingUpdated(onStrip), .move)
        XCTAssertTrue(other.view.dragImageHidden)
        XCTAssertTrue(other.view.performDragOperation(onStrip))
        waitUntil("the pane as a new tab", other.tabs.tabs.count, tick: { runtime.tick() }) { $0 == 2 }
        controller.sessionEnded(at: .zero, operation: .move)
        XCTAssertNil(runtime.dragSource)
        XCTAssertEqual(other.view.draggingUpdated(board(pane, at: strip)), [], "the drag is over")
        XCTAssertEqual(seams.opened, 0)
    }

    /// 在自己的窗口里拖 pane（阶段 B1c）：源窗口自己的 view 也是目标，照样问 Rust。左右两个 pane，从
    /// 左边那个的抓手拖过 4 pt 开会话；指着它自己不收；指着右边那个的中间收、不藏图像（Rust 在那里画
    /// 换位置的预览）；指着自己的 tab 条收、藏起图像；回到终端区放回图像。松在右边那个中间：两个 pane
    /// 换了位置，左边抓手再拖起来的是另一个 pane。再拖到自己的 tab 条上松开：自己窗口多一个 tab。
    func testAPaneMovesWithinItsOwnWindow() throws {
        let restore = try isolateShell()
        defer { restore() }
        let seams = DragSeams()
        defer { seams.restore() }
        var asked: [UInt64] = []
        recordPaneSessions(seams, hidden: { false }, asked: { asked.append($0) })
        let (runtime, controller, _) = try openTwoWindowsWithASplit(seams)
        defer { runtime.shutdown() }
        let view = controller.view
        let titlebar = controller.titlebarMetrics()
        let strip = CGPoint(x: CGFloat(titlebar.buttons.x + titlebar.buttons.w) + 20, y: 12)
        let left = CGPoint(x: view.bounds.width / 4, y: view.bounds.height / 2)
        let right = CGPoint(x: view.bounds.width * 3 / 4, y: view.bounds.height / 2)
        let tabs = controller.tabs.tabs.count

        let first = try XCTUnwrap(try grabAPane(controller, seams) { asked }, "the left pane's grip")
        XCTAssertEqual(seams.sessions.last?.slidesBack, false)
        XCTAssertTrue(runtime.dragSource === controller)
        XCTAssertEqual(view.draggingUpdated(paneDrag(first, from: controller, over: view, at: left)), [], "itself")
        XCTAssertEqual(view.draggingUpdated(paneDrag(first, from: controller, over: view, at: right)), .move)
        XCTAssertFalse(view.dragImageHidden, "a swap shows the image")
        XCTAssertEqual(view.draggingUpdated(paneDrag(first, from: controller, over: view, at: strip)), .move)
        XCTAssertTrue(view.dragImageHidden, "its own strip hides the image")
        let drop = paneDrag(first, from: controller, over: view, at: right)
        XCTAssertEqual(view.draggingUpdated(drop), .move)
        XCTAssertFalse(view.dragImageHidden, "back over the terminal")
        XCTAssertTrue(view.performDragOperation(drop))
        controller.sessionEnded(at: .zero, operation: .move)
        XCTAssertNil(runtime.dragSource)
        for _ in 0..<5 {
            _ = controller.drawFrame(0)
            runtime.tick()
        }

        let second = try XCTUnwrap(try grabAPane(controller, seams) { asked }, "the left grip after the swap")
        XCTAssertNotEqual(second, first, "the panes swapped")
        let onStrip = paneDrag(second, from: controller, over: view, at: strip)
        XCTAssertEqual(view.draggingUpdated(onStrip), .move)
        XCTAssertTrue(view.performDragOperation(onStrip))
        controller.sessionEnded(at: .zero, operation: .move)
        waitUntil("the pane as a new tab", controller.tabs.tabs.count, tick: { runtime.tick() }) { $0 == tabs + 1 }
        XCTAssertEqual(seams.opened, 0)
    }
}
