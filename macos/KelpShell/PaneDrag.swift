// 把 pane 拖进 tab 栏变成 tab（kelp.h 的 BEGIN_PANE_DRAG、kelp_pane_move_to_tab；
// docs/design/macos-shell.md 4a-6）：在 Rust 画的抓手上按下时，Rust 在这次 kelp_window_mouse_button
// 里发 BEGIN_PANE_DRAG，Swift 当场用这次 mouseDown 开拖动会话。pasteboard 里只有 pane 的编号；
// 只收本进程发起的拖动（draggingSource 是终端窗口的控制器），拖到 app 外面松手就取消、滑回原处。

import AppKit
import CKelp

/// BEGIN_PANE_DRAG 的数据，拷出来的（指针只在效果回调期间有效）。
struct PaneDrag: Equatable {
    var pane: UInt64
    /// 整个 pane，pt，原点在 view 左上角。
    var rect: CGRect
    /// 拖动图像上的字。不写进日志（kelp.h）。
    var title: String

    init(pane: UInt64, rect: CGRect, title: String) {
        self.pane = pane
        self.rect = rect
        self.title = title
    }

    init(_ c: kelp_pane_drag_s) {
        self.init(
            pane: c.pane, rect: CGRect(x: c.rect.x, y: c.rect.y, width: c.rect.w, height: c.rect.h),
            title: Clipboard.string(c.title))
    }

    /// pasteboard 的类型，内容是 pane 编号的十进制文字。
    static let type = NSPasteboard.PasteboardType("com.kelp.pane")

    var pasteboardItem: NSPasteboardItem {
        let item = NSPasteboardItem()
        item.setString(String(pane), forType: Self.type)
        return item
    }

    /// 拖到 tab 栏上的是本进程的哪个 pane、从哪个窗口拖出来的。别的进程的拖动（draggingSource 是
    /// nil）、别的东西都返回 nil。
    static func pane(in info: NSDraggingInfo) -> (pane: UInt64, from: NSWindow)? {
        guard let source = info.draggingSource as? TerminalWindowController,
            let text = info.draggingPasteboard.string(forType: type),
            let pane = UInt64(text)
        else { return nil }
        return (pane, source.window)
    }

    /// 拖动图像：tab 那么大的一块，写着 pane 的标题，中间在指针下面。
    var image: NSImage { Self.image(title: title, width: rect.width) }

    /// 拖动图像：宽 width（夹到 80–240 pt）、高 28 pt 的圆角块，写着 title。拖 tab 也用它。
    static func image(title: String, width: CGFloat) -> NSImage {
        let size = NSSize(width: min(max(width, 80), 240), height: 28)
        return NSImage(size: size, flipped: false) { bounds in
            NSColor.windowBackgroundColor.withAlphaComponent(0.9).setFill()
            NSBezierPath(roundedRect: bounds.insetBy(dx: 1, dy: 1), xRadius: 6, yRadius: 6).fill()
            NSColor.separatorColor.setStroke()
            NSBezierPath(roundedRect: bounds.insetBy(dx: 1, dy: 1), xRadius: 6, yRadius: 6).stroke()
            let font = NSFont.systemFont(ofSize: NSFont.systemFontSize(for: .small))
            let style = NSMutableParagraphStyle()
            style.alignment = .center
            style.lineBreakMode = .byTruncatingTail
            let text = NSAttributedString(
                string: title,
                attributes: [.font: font, .foregroundColor: NSColor.labelColor, .paragraphStyle: style])
            let height = text.size().height
            text.draw(
                in: NSRect(x: 8, y: (bounds.height - height) / 2, width: bounds.width - 16, height: height))
            return true
        }
    }
}

extension TerminalWindowController: NSDraggingSource {
    /// 这次按下的事件。测试换掉：进程内合成的事件不经过 NSApp，currentEvent 是 nil。
    static var currentEvent: () -> NSEvent? = { NSApp.currentEvent }
    /// 开拖动会话，开了返回 true。测试换成记录调用：真的拖动要等真的鼠标松开。view 不在显示着的窗口
    /// 里时不开，见 openDraggingSession。
    static var beginDraggingSession: (NSView, [NSDraggingItem], NSEvent, NSDraggingSource) -> Bool = {
        view, items, event, source in
        guard view.window?.isVisible == true else { return false }
        return openDraggingSession(view, items, event, source)
    }
    /// 真的开会话。用户只能在显示着的窗口里拖；测试的窗口都不显示，哪个用例忘了换掉
    /// beginDraggingSession 也走不到这里（【实测】2026-10-23 走到过一次：xctest 停在 NSCoreDragManager
    /// 里等真的鼠标松开，停了 3 个小时）。测试换成计数的，查不显示的窗口走不到这里。
    static var openDraggingSession: (NSView, [NSDraggingItem], NSEvent, NSDraggingSource) -> Bool = {
        let session = $0.beginDraggingSession(with: $1, event: $2, source: $3)
        session.animatesToStartingPositionsOnCancelOrFail = true
        return true
    }
    /// 屏幕上这一点最上面的窗口号。测试换掉：不显示的窗口不在屏幕上。
    static var windowNumberAt: (NSPoint) -> Int = {
        NSWindow.windowNumber(at: $0, belowWindowWithWindowNumber: 0)
    }

    func draggingSession(
        _ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext
    ) -> NSDragOperation {
        Self.dragOperations(context)
    }

    /// 只在 app 里能放：拖到 Finder、别的 app 上不行，松手就取消（pane）或开新窗口（tab，TabDrag.swift）。
    static func dragOperations(_ context: NSDraggingContext) -> NSDragOperation {
        context == .withinApplication ? .move : []
    }

    /// 拖动期间 view 收不到移动事件：Rust 还当指针停在抓手上（光标是张开的手）。松手时按落点上最上面
    /// 的终端窗口补一次：是这个窗口，就在 view 里报移动、在外面报离开；是别的终端窗口，这个窗口报
    /// 离开，那个窗口按那一点报（它的分隔线、抓手、链接上的光标当场就对）；不是终端窗口，只报离开。
    /// 不能按这个窗口报移动：Rust 会按被盖住的抓手、分隔线改全局光标。窗口已经关了（pane 挪走以后
    /// 拆空了）时 handle 是 nil，mouseMove、mouseExit 什么也不做。
    func draggingSession(
        _ session: NSDraggingSession, endedAt screenPoint: NSPoint, operation: NSDragOperation
    ) {
        dragEnded(at: screenPoint)
    }

    func dragEnded(at screenPoint: NSPoint) {
        if runtime?.dragSource === self { runtime?.dragSource = nil }
        let number = Self.windowNumberAt(screenPoint)
        let top =
            number == window.windowNumber
            ? self : runtime?.windows.first { $0.window.windowNumber == number }
        if top !== self { mouseExit() }
        top?.pointerMoved(toScreen: screenPoint)
    }

    /// 指针在屏幕上的 screenPoint：在 view 里报移动，不在报离开。
    private func pointerMoved(toScreen screenPoint: NSPoint) {
        let point = view.convert(window.convertPoint(fromScreen: screenPoint), from: nil)
        if view.bounds.contains(point) {
            mouseMove(at: view.topLeft(point), mods: 0)
        } else {
            mouseExit()
        }
    }

    /// BEGIN_PANE_DRAG：还在 mouseDown 的处理里（kelp_window_mouse_button 的派发），
    /// NSApp.currentEvent 就是这次按下。拖动会话开了就返回，拖动在之后的事件里进行。拖动期间
    /// Runtime 留着自己：AppKit 没说会不会留着来源，而拖动途中窗口可能关掉（别的 pane 退出了，
    /// 被拖的 pane 成了 tab 里唯一的一个，整个 tab 挪走，窗口空了）。
    func beginPaneDrag(_ drag: PaneDrag) {
        guard let event = Self.currentEvent(), event.type == .leftMouseDown, event.window === window
        else { return }
        let image = drag.image
        let at = view.convert(event.locationInWindow, from: nil)
        let frame = NSRect(
            x: at.x - image.size.width / 2, y: at.y - image.size.height / 2,
            width: image.size.width, height: image.size.height)
        let item = NSDraggingItem(pasteboardWriter: drag.pasteboardItem)
        item.setDraggingFrame(frame, contents: image)
        if Self.beginDraggingSession(view, [item], event, self) { runtime?.dragSource = self }
    }
}

// MARK: 侧栏接收

extension SidebarTabsController {
    /// 落点插到哪两行之间（按最后一份快照，0...n，和顶部 tab 条的格子号一样）：中线在落点上面的行有
    /// 几个。y 是表格的坐标（原点在左上角）。只有插在两行之间，没有"合进这个 tab"这回事。
    func dropIndex(at y: CGFloat) -> Int {
        snapshot.tabs.indices.filter { table.rect(ofRow: $0).midY < y }.count
    }

    private func dropIndex(_ info: NSDraggingInfo) -> Int {
        dropIndex(at: table.convert(info.draggingLocation, from: nil).y)
    }

    /// 只收本进程拖出来的 pane 和 tab（TabBarDrop）。NSTableView 提议的行和 .on、.above 都不用（整张
    /// 表的 .on 是 -1），按落点重算，插入线画在那里。
    func tableView(
        _ tableView: NSTableView, validateDrop info: NSDraggingInfo, proposedRow row: Int,
        proposedDropOperation dropOperation: NSTableView.DropOperation
    ) -> NSDragOperation {
        guard TabBarDrop(info) != nil else { return [] }
        tableView.setDropRow(dropIndex(info), dropOperation: .above)
        return .move
    }

    /// 松手时按落点再算一次：最后一次 validate 之后可能来了新快照（别的 tab 退出了），row 是旧的。
    func tableView(
        _ tableView: NSTableView, acceptDrop info: NSDraggingInfo, row: Int,
        dropOperation: NSTableView.DropOperation
    ) -> Bool {
        guard let drop = TabBarDrop(info) else { return false }
        drop.perform(actions, at: dropIndex(info))
        return true
    }
}
