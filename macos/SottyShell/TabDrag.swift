// 拖 tab 出 tab 条（sotty.h 的 BEGIN_TAB_DRAG，docs/design/macos-shell.md "回到 Drawn"）：Rust 在
// tab 拖出 tab 条时、那次 sotty_window_mouse_move 里发 BEGIN_TAB_DRAG，Swift 当场用这次
// leftMouseDragged 开拖动会话。pasteboard 里只有 tab 的编号，只收本进程的拖动；落在哪个窗口上由那个
// 窗口的 view 问 Rust（Drop.swift 的 ChromeDrop）。松在所有终端窗口外面时开新窗口放它
// （sotty_tab_move_to_new_window），摆在松手的地方。

import AppKit
import CSotty

/// 拖 tab 的 pasteboard。
enum TabDrag {
    /// 内容是 tab 编号的十进制文字。不带 .string：带了的话落在终端上会被当成文字粘进去（和 pane 一样）。
    static let type = NSPasteboard.PasteboardType("com.sotty.tab")

    static func pasteboardItem(_ tab: UInt64) -> NSPasteboardItem {
        let item = NSPasteboardItem()
        item.setString(String(tab), forType: type)
        return item
    }

    static func tab(on board: NSPasteboard) -> UInt64? {
        board.string(forType: type).flatMap { UInt64($0) }
    }

    /// 本进程终端窗口拖出来的 tab。别的进程的拖动（draggingSource 是 nil）、别的来源都返回 nil，
    /// 和 PaneDrag.pane(in:) 一样。
    static func tab(in info: NSDraggingInfo) -> UInt64? {
        guard info.draggingSource is TerminalWindowController else { return nil }
        return tab(on: info.draggingPasteboard)
    }

    /// BEGIN_TAB_DRAG 的数据，拷出来的（指针只在效果回调期间有效）。
    struct Start: Equatable {
        var tab: UInt64
        /// Rust 这一刻画着的被拖的 tab（已经变成拖动图像的样子），pt，原点在 view 左上角。拖动图像
        /// 的 frame 就是它。
        var rect: CGRect
        /// 没有缩略图时拖动图像上的字。可能带路径，不写进日志（sotty.h）。
        var title: String
        /// Rust 画的缩略图（tab 里所有的 pane），拷出来的。画不出来时 nil。
        var thumb: CGImage?

        init(tab: UInt64, rect: CGRect, title: String, thumb: CGImage? = nil) {
            self.tab = tab
            self.rect = rect
            self.title = title
            self.thumb = thumb
        }

        init(_ c: sotty_tab_drag_s) {
            self.init(
                tab: c.tab, rect: CGRect(x: c.rect.x, y: c.rect.y, width: c.rect.w, height: c.rect.h),
                title: Clipboard.string(c.title),
                thumb: DragImage.thumbnail(c.thumb, width: c.thumb_w, height: c.thumb_h, stride: c.thumb_stride))
        }
    }
}

// MARK: 窗口控制器

extension TerminalWindowController {
    /// 窗口显示着没有（dropsOnSotty 只看显示着的终端窗口；标题栏上的按下只在显示着的窗口里处理）。
    /// 测试换掉：测试的窗口都不显示。
    static var isOnScreen: (NSWindow) -> Bool = { $0.isVisible }

    /// 落点上最上面的窗口是谁的。
    enum TopWindow: Equatable {
        /// 本进程的（终端窗口、拖动图像或别的）。
        case sotty
        /// 别的 app 的。
        case otherApp
        /// 没有窗口（桌面）。
        case nothing
        /// 找不出来：往下找到了上限，或者窗口号兜圈。
        case unknown
    }

    /// 屏幕上这一点最上面的窗口是谁的（ownerOfTopWindow）。测试换掉。
    static var topWindowOwner: (NSPoint) -> TopWindow = { ownerOfTopWindow(at: $0) }

    /// 这一点上、below 号窗口下面最上面的窗口号（below 是 0 时从最上面找），没有时 0。按"在这一点按下
    /// 鼠标会点到哪个窗口"算（windowNumber(at:)，【推断】能点穿的浮层不算）。测试换掉。
    static var windowBelow: (NSPoint, Int) -> Int = {
        NSWindow.windowNumber(at: $0, belowWindowWithWindowNumber: $1)
    }

    /// 窗口的主人（进程号）和层级，拿不到时 nil。CGWindowListCopyWindowInfo 只取这一个窗口
    /// （optionIncludingWindow）；CGWindow.h 把 kCGWindowNumber、kCGWindowLayer、kCGWindowOwnerPID 列在
    /// 必有的键里，kCGWindowName 才是可选的。测试换掉：不调真的 CGWindowList。
    static var windowInfo: (Int) -> (owner: pid_t, layer: Int32)? = { number in
        guard number > 0,
            let list = CGWindowListCopyWindowInfo(.optionIncludingWindow, CGWindowID(number))
                as? [[String: Any]],
            let info = list.first,
            let owner = info[kCGWindowOwnerPID as String] as? Int32,
            let layer = info[kCGWindowLayer as String] as? Int32
        else { return nil }
        return (owner, layer)
    }

    /// 这一点最上面的窗口是谁的。跳过、往下找的有两种：别的进程的、层级不低于拖动层
    /// （kCGDraggingWindowLevel，CGWindowLevel.h，500）的窗口，这样拖动图像不管归哪个进程，都不当成
    /// 盖在落点上的别的 app；查不到主人和层级的窗口，当它已经没了（比如拖动图像正在收起）。本进程的
    /// 拖动图像不跳：dropsOnSotty 对本进程的窗口照 frame 判断。跳完下面没有窗口了，就是 nothing；但跳过
    /// 查不到的窗口以后碰到的"没有"是 unknown：参考窗口已经没了时 windowNumber(at:belowWindowWithWindowNumber:)
    /// 返回什么，头文件没写（ac9 复查）。最多看
    /// maxDepth 层；到了上限或者窗口号兜圈是 unknown，dropsOnSotty 也照 frame 判断：判不出时宁可取消这次
    /// 拖动（重拖一次就行），不误开新窗口（还得把 tab 拖回去）。
    static func ownerOfTopWindow(at point: NSPoint) -> TopWindow {
        let dragging = CGWindowLevelForKey(.draggingWindow)
        var number = windowBelow(point, 0)
        var skippedGone = false
        for _ in 0..<maxDepth {
            guard number > 0 else { return skippedGone ? .unknown : .nothing }
            if let info = windowInfo(number) {
                if info.owner == getpid() { return .sotty }
                if info.layer < dragging { return .otherApp }
            } else {
                skippedGone = true
            }
            let next = windowBelow(point, number)
            guard next != number else { return .unknown }
            number = next
        }
        return .unknown
    }

    /// ownerOfTopWindow 最多看几层。
    static let maxDepth = 8

    /// 松手的地方算不算落在 Sotty 上（算的话不开新窗口）。最上面的窗口是别的 app 的、或者没有窗口：
    /// 不算。是本进程的：不管是终端窗口、拖动图像（【待验证】松手时它还在不在落点上）还是别的窗口，
    /// 都按 frame 看落点在不在某个显示着的终端窗口里。这样不论拖动图像算不算最上面的窗口，松在自己的
    /// 终端区上都不开新窗口。判不出最上面是谁（unknown）时也按 frame：判错了宁可取消这次拖动（重拖
    /// 一次就行），不误开新窗口（还得把 tab 拖回去）。
    static func dropsOnSotty(_ point: NSPoint, _ windows: [TerminalWindowController]) -> Bool {
        switch topWindowOwner(point) {
        case .otherApp, .nothing: false
        case .sotty, .unknown: windows.contains { isOnScreen($0.window) && $0.window.frame.contains(point) }
        }
    }

    /// BEGIN_TAB_DRAG：还在 leftMouseDragged 的处理里（sotty_window_mouse_move 的派发），
    /// NSApp.currentEvent 就是这次拖动。有缩略图用缩略图，没有时是标题图；图像摆在 rect 上，和 Rust
    /// 在窗口里画的最后一帧重合，接手时不跳。缩略图比 rect 大（Rust 还没把它长到那么大）时，接着长到
    /// 缩略图的大小（DragGrowth.swift）。之后重摆图像时指针在图像里的比例位置和开会话时在 rect 里的
    /// 一样（Drop.swift 的"拖动图像的锚点"）。开不了会话
    /// （窗口没显示、当前事件不是这个窗口的拖动）时当场告诉 Rust 拖完了：sotty.h 允许在这次效果
    /// 回调里调，被拖的 tab 不再画淡。取消、松在不收的地方时图像不滑回起点：松在 app 外面是开新
    /// 窗口，滑回去再弹出窗口不对；源 tab 收起以后原位也被邻居占了。
    func beginTabDrag(_ drag: TabDrag.Start) {
        guard let event = Self.currentEvent(), event.type == .leftMouseDragged, event.window === window
        else {
            dragEnd()
            return
        }
        let image =
            drag.thumb.map { DragImage.image($0, scale: window.backingScaleFactor) }
            ?? PaneDrag.image(title: drag.title, width: drag.rect.width)
        let pointer = view.topLeft(view.convert(event.locationInWindow, from: nil))
        let anchor = DragImage.anchor(pointer, in: drag.rect)
        let start = DragImage(image: image, anchor: anchor, size: drag.rect.size)
        guard
            beginSession(
                .tab(drag.tab), start, frame: topLeft(drag.rect), event: event, slidesBack: false)
        else {
            dragEnd()
            return
        }
        if drag.thumb != nil, !DragGrowth.same(drag.rect.size, image.size) { growDragImage(to: image.size) }
        draggedTab = drag.tab
        tabDragBegan(at: window.convertPoint(toScreen: event.locationInWindow))
    }

    /// 这个窗口开始拖 tab：拖动结束前 Runtime 留着这个控制器（tab 拖进别的窗口可能把这个窗口拆空
    /// 关掉，AppKit 没说会不会留着来源），记下拖出来那一刻指针离窗口左上角多远。
    func tabDragBegan(at screenPoint: NSPoint) {
        runtime?.dragSource = self
        let frame = window.frame
        tabGrab = NSSize(width: screenPoint.x - frame.minX, height: frame.maxY - screenPoint.y)
    }

    /// 拖 tab 结束（sessionEnded 调，之后它调 sotty_window_drag_end、补报指针）。没放下、是松开鼠标
    /// （按 Esc 取消时 operation 也是 none，当前事件是 keyDown）、落点又不算落在 Sotty 上
    /// （dropsOnSotty：终端窗口被别的 app 盖住时，松在那个 app 上算拖出）时，开新窗口放这个 tab：
    /// 大小照这个窗口，摆成拖出来那一点正好在松手的地方，再收进那块屏幕。落在终端窗口里、Rust 又
    /// 不收（源窗口自己的终端区）：算取消，tab 留在原处。窗口已经关了时 handle 是 nil，什么也不开。
    func tabDragEnded(_ tab: UInt64, at screenPoint: NSPoint, dropped: Bool) {
        let grab = tabGrab ?? NSSize(width: window.frame.width / 2, height: 0)
        tabGrab = nil
        guard !dropped, let handle, let runtime, Self.currentEvent()?.type == .leftMouseUp,
            !Self.dropsOnSotty(screenPoint, runtime.windows)
        else { return }
        let frame = Self.tornOffFrame(size: window.frame.size, grab: grab, drop: screenPoint)
        let screen = NSScreen.screens.first { $0.frame.contains(screenPoint) } ?? window.screen
        runtime.newWindowFrame = screen.map { Self.fit(frame, in: $0.visibleFrame) } ?? frame
        sotty_tab_move_to_new_window(handle, tab)
        runtime.newWindowFrame = nil
    }

    /// 拖出去的 tab 开的新窗口（收进屏幕之前）：大小 size，按下的那一点（离左上角 grab）落在 drop。
    static func tornOffFrame(size: NSSize, grab: NSSize, drop: NSPoint) -> NSRect {
        NSRect(
            x: drop.x - grab.width, y: drop.y + grab.height - size.height, width: size.width,
            height: size.height)
    }

    /// frame 挪进 visible 里，大小不变；比 visible 宽、高时左边、顶边对齐。
    static func fit(_ frame: NSRect, in visible: NSRect) -> NSRect {
        var fitted = frame
        fitted.origin.x = max(min(frame.minX, visible.maxX - frame.width), visible.minX)
        fitted.origin.y = min(max(frame.minY, visible.minY), visible.maxY - frame.height)
        return fitted
    }
}
