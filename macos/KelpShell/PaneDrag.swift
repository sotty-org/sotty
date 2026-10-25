// 把 pane 拖进 tab 条变成 tab（kelp.h 的 BEGIN_PANE_DRAG、kelp_pane_move_to_tab；
// docs/design/macos-shell.md）：在 Rust 画的抓手上按下时，Rust 在这次 kelp_window_mouse_button
// 里发 BEGIN_PANE_DRAG，Swift 当场用这次 mouseDown 开拖动会话。pasteboard 里只有 pane 的编号；
// 只收本进程发起的拖动（draggingSource 是终端窗口的控制器），拖到 app 外面松手就取消、滑回原处（tab 不滑回，见 TabDrag.swift）。
// 落在哪个窗口的 tab 条上由那个窗口的 view 问 Rust（Drop.swift 的 ChromeDrop）；会话结束时源窗口调
// kelp_window_drag_end。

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

    /// 拖过来的是本进程的哪个 pane。别的进程的拖动（draggingSource 是 nil）、别的东西都返回 nil。
    static func pane(in info: NSDraggingInfo) -> UInt64? {
        guard info.draggingSource is TerminalWindowController,
            let text = info.draggingPasteboard.string(forType: type)
        else { return nil }
        return UInt64(text)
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
    /// 开拖动会话，开了返回 true。最后一个参数：取消或松在不收的地方时，拖动图像滑不滑回起点（tab
    /// 不滑：松在 app 外面是开新窗口，源 tab 也可能已经收起，见 TabDrag.swift）。测试换成记录调用：
    /// 真的拖动要等真的鼠标松开。view 不在显示着的窗口里时不开，见 openDraggingSession。
    static var beginDraggingSession: (NSView, [NSDraggingItem], NSEvent, NSDraggingSource, Bool) -> Bool = {
        view, items, event, source, slidesBack in
        guard view.window?.isVisible == true else { return false }
        return openDraggingSession(view, items, event, source, slidesBack)
    }
    /// 真的开会话。用户只能在显示着的窗口里拖；测试的窗口都不显示，哪个用例忘了换掉
    /// beginDraggingSession 也走不到这里（【实测】2026-10-23 走到过一次：xctest 停在 NSCoreDragManager
    /// 里等真的鼠标松开，停了 3 个小时）。测试换成计数的，查不显示的窗口走不到这里。
    static var openDraggingSession: (NSView, [NSDraggingItem], NSEvent, NSDraggingSource, Bool) -> Bool = {
        let session = $0.beginDraggingSession(with: $1, event: $2, source: $3)
        session.animatesToStartingPositionsOnCancelOrFail = $4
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

    func draggingSession(
        _ session: NSDraggingSession, endedAt screenPoint: NSPoint, operation: NSDragOperation
    ) {
        sessionEnded(at: screenPoint, operation: operation)
    }

    /// 拖动会话结束了（pane 和 tab 都走这里；测试直接调，NSDraggingSession 建不出来）。拖的是 tab
    /// 时先看要不要开新窗口（TabDrag.swift），再告诉 Rust 拖完了（kelp.h：所有结局都调，开新窗口的
    /// 要在 kelp_tab_move_to_new_window 之后），最后补报指针。
    func sessionEnded(at screenPoint: NSPoint, operation: NSDragOperation) {
        if let tab = draggedTab {
            draggedTab = nil
            tabDragEnded(tab, at: screenPoint, dropped: operation != [])
        }
        dragEnd()
        dragEnded(at: screenPoint)
    }

    /// kelp_window_drag_end。窗口已经关了（tab、pane 挪走以后拆空了）时 handle 是 nil，不调：Rust
    /// 释放窗口时自己收尾。
    func dragEnd() {
        guard let handle else { return }
        kelp_window_drag_end(handle)
    }

    /// 拖动期间 view 收不到移动事件：Rust 还当指针停在抓手上（光标是张开的手）。松手时按落点上最上面
    /// 的终端窗口补一次：是这个窗口，就在 view 里报移动、在外面报离开；是别的终端窗口，这个窗口报
    /// 离开，那个窗口按那一点报（它的分隔线、抓手、链接上的光标当场就对）；不是终端窗口，只报离开。
    /// 不能按这个窗口报移动：Rust 会按被盖住的抓手、分隔线改全局光标。窗口已经关了（pane 挪走以后
    /// 拆空了）时 handle 是 nil，mouseMove、mouseExit 什么也不做。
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
    /// 被拖的 pane 成了 tab 里唯一的一个，整个 tab 挪走，窗口空了）。开不了会话（窗口没显示、
    /// 当前事件不是这个窗口的按下）时当场告诉 Rust 拖完了：kelp.h 允许在这次效果回调里调。
    func beginPaneDrag(_ drag: PaneDrag) {
        guard let event = Self.currentEvent(), event.type == .leftMouseDown, event.window === window
        else {
            dragEnd()
            return
        }
        let image = drag.image
        let at = view.convert(event.locationInWindow, from: nil)
        let frame = NSRect(
            x: at.x - image.size.width / 2, y: at.y - image.size.height / 2,
            width: image.size.width, height: image.size.height)
        let item = NSDraggingItem(pasteboardWriter: drag.pasteboardItem)
        item.setDraggingFrame(frame, contents: image)
        if Self.beginDraggingSession(view, [item], event, self, true) {
            runtime?.dragSource = self
        } else {
            dragEnd()
        }
    }
}
