// 拖 tab 出窗口（ABI 13；docs/design/macos-shell.md "4a-6 续"）：pasteboard 里只有 tab 的编号，只收本进程
// 的拖动；松在所有终端窗口外面时开新窗口放它（kelp_tab_move_to_new_window），摆在松手的地方。Drawn 下
// 从 tab 条开拖动会话、落在 tab 条上挪 tab 是第 2 步（BEGIN_TAB_DRAG、kelp_window_drop_hover），这里先
// 留着 pasteboard 和开新窗口这一半。

import AppKit
import CKelp

/// 拖 tab 的 pasteboard。
enum TabDrag {
    /// 内容是 tab 编号的十进制文字。不带 .string：带了的话落在终端上会被当成文字粘进去（和 pane 一样）。
    static let type = NSPasteboard.PasteboardType("com.kelp.tab")

    static func pasteboardItem(_ tab: UInt64) -> NSPasteboardItem {
        let item = NSPasteboardItem()
        item.setString(String(tab), forType: type)
        return item
    }

    static func tab(on board: NSPasteboard) -> UInt64? {
        board.string(forType: type).flatMap { UInt64($0) }
    }

    /// 本进程拖出来的 tab。别的进程的拖动没有来源（draggingSource 是 nil）。
    static func tab(in info: NSDraggingInfo) -> UInt64? {
        guard info.draggingSource != nil else { return nil }
        return tab(on: info.draggingPasteboard)
    }
}

// MARK: 窗口控制器

extension TerminalWindowController {
    /// 窗口显示着没有（dropsOnKelp 只看显示着的终端窗口；标题栏上的按下只在显示着的窗口里处理）。
    /// 测试换掉：测试的窗口都不显示。
    static var isOnScreen: (NSWindow) -> Bool = { $0.isVisible }

    /// 落点上最上面的窗口是谁的。
    enum TopWindow: Equatable {
        /// 本进程的（终端窗口、拖动图像或别的）。
        case kelp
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
    /// 拖动图像不跳：dropsOnKelp 对本进程的窗口照 frame 判断。跳完下面没有窗口了，就是 nothing；但跳过
    /// 查不到的窗口以后碰到的"没有"是 unknown：参考窗口已经没了时 windowNumber(at:belowWindowWithWindowNumber:)
    /// 返回什么，头文件没写（ac9 复查）。最多看
    /// maxDepth 层；到了上限或者窗口号兜圈是 unknown，dropsOnKelp 也照 frame 判断：判不出时宁可取消这次
    /// 拖动（重拖一次就行），不误开新窗口（还得把 tab 拖回去）。
    static func ownerOfTopWindow(at point: NSPoint) -> TopWindow {
        let dragging = CGWindowLevelForKey(.draggingWindow)
        var number = windowBelow(point, 0)
        var skippedGone = false
        for _ in 0..<maxDepth {
            guard number > 0 else { return skippedGone ? .unknown : .nothing }
            if let info = windowInfo(number) {
                if info.owner == getpid() { return .kelp }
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

    /// 松手的地方算不算落在 Kelp 上（算的话不开新窗口）。最上面的窗口是别的 app 的、或者没有窗口：
    /// 不算。是本进程的：不管是终端窗口、拖动图像（【待验证】松手时它还在不在落点上）还是别的窗口，
    /// 都按 frame 看落点在不在某个显示着的终端窗口里。这样不论拖动图像算不算最上面的窗口，松在自己的
    /// 终端区上都不开新窗口。判不出最上面是谁（unknown）时也按 frame：判错了宁可取消这次拖动（重拖
    /// 一次就行），不误开新窗口（还得把 tab 拖回去）。
    static func dropsOnKelp(_ point: NSPoint, _ windows: [TerminalWindowController]) -> Bool {
        switch topWindowOwner(point) {
        case .otherApp, .nothing: false
        case .kelp, .unknown: windows.contains { isOnScreen($0.window) && $0.window.frame.contains(point) }
        }
    }

    /// 这个窗口开始拖 tab（第 2 步由 BEGIN_TAB_DRAG 开会话时调）：拖动结束前 Runtime 留着这个控制器（tab 拖进别的窗口可能
    /// 把这个窗口拆空关掉，AppKit 没说会不会留着来源），记下按下那一点离窗口左上角多远。
    func tabDragBegan(at screenPoint: NSPoint) {
        runtime?.dragSource = self
        let frame = window.frame
        tabGrab = NSSize(width: screenPoint.x - frame.minX, height: frame.maxY - screenPoint.y)
    }

    /// 拖 tab 结束。没放下、是松开鼠标（按 Esc 取消时 operation 也是 none，当前事件是 keyDown）、
    /// 落点又不算落在 Kelp 上（dropsOnKelp：终端窗口被别的 app 盖住时，松在那个 app 上算拖出）时，
    /// 开新窗口放这个 tab：大小照这个窗口，摆成按下的那一点正好在松手的地方，再收进那块屏幕。落在终端窗口里、又不在 tab 条和侧栏上：算取消，
    /// 滑回原处。最后照 pane 那样按落点补报指针。窗口已经关了时 handle 是 nil，什么也不开。
    func tabDragEnded(_ tab: UInt64, at screenPoint: NSPoint, dropped: Bool) {
        defer { dragEnded(at: screenPoint) }
        let grab = tabGrab ?? NSSize(width: window.frame.width / 2, height: 0)
        tabGrab = nil
        guard !dropped, let handle, let runtime, Self.currentEvent()?.type == .leftMouseUp,
            !Self.dropsOnKelp(screenPoint, runtime.windows)
        else { return }
        let frame = Self.tornOffFrame(size: window.frame.size, grab: grab, drop: screenPoint)
        let screen = NSScreen.screens.first { $0.frame.contains(screenPoint) } ?? window.screen
        runtime.newWindowFrame = screen.map { Self.fit(frame, in: $0.visibleFrame) } ?? frame
        kelp_tab_move_to_new_window(handle, tab)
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
