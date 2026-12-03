// 交接时一个窗口的几何（docs/design/upgrade-handoff.md §3.5）：旧进程的 Swift 编好，经 sotty.h 的
// sotty_app_handoff_send 交给 Rust，Rust 原样放进会话描述交给新进程，新进程的 Swift 解出来摆窗口。
// 交接不经过 AppKit 的窗口恢复（新进程不接它），所以位置、全屏、zoom、最小化、哪个是 key 都由这里带过去。
// Rust 不解析这段字节；格式只有两边的 Swift 认，带版本号，认不了就用默认的几何，不让整次交接失败。

import AppKit

struct HandoffGeometry: Codable, Equatable {
    /// 现在写的格式版本。只认这一个：新进程比旧进程新，以后加了版本也要还认 1。
    static let version = 1
    /// sotty.h：窗口描述不超过 4 KiB。实际一百来个字节。
    static let maxBytes = 4096
    /// 宽、高超过这么多点当作认不出来：没有这么大的屏幕，多半是坏数据。
    static let maxSide: CGFloat = 100_000

    var v = HandoffGeometry.version
    /// 窗口的 frame，屏幕坐标（AppKit 的，原点在主屏左下角）。全屏时是全屏的那个 frame，zoom 时是
    /// zoom 以后的。
    var frame: CGRect
    /// 全屏或 zoom 之前的 frame：新进程先摆到这里再进全屏、再 zoom，用户退出全屏、取消 zoom 时窗口
    /// 回到原来的大小。不在全屏也没 zoom 时没有。
    var restoreFrame: CGRect?
    var fullScreen: Bool
    var zoomed: Bool
    var miniaturized: Bool
    /// 交接时它是 key 窗口。
    var key: Bool

    init(
        frame: CGRect, restoreFrame: CGRect? = nil, fullScreen: Bool = false, zoomed: Bool = false,
        miniaturized: Bool = false, key: Bool = false
    ) {
        self.frame = frame
        self.restoreFrame = restoreFrame
        self.fullScreen = fullScreen
        self.zoomed = zoomed
        self.miniaturized = miniaturized
        self.key = key
    }

    /// 旧进程这边：读窗口现在的样子。normalFrame 是窗口控制器记下的全屏、zoom 之前的 frame，只在全屏
    /// 或 zoom 时交出去。全屏、zoom 按 TerminalWindowController 的 isFullScreen、isZoomed 判断（测试里
    /// 换掉）。
    @MainActor
    init(window: NSWindow, normalFrame: CGRect?) {
        let fullScreen = TerminalWindowController.isFullScreen(window)
        let zoomed = TerminalWindowController.isZoomed(window)
        self.init(
            frame: window.frame, restoreFrame: fullScreen || zoomed ? normalFrame : nil, fullScreen: fullScreen,
            zoomed: zoomed, miniaturized: window.isMiniaturized, key: window.isKeyWindow)
    }

    func encoded() -> Data {
        let encoder = JSONEncoder()
        encoder.outputFormatting = .sortedKeys
        // 只有数和布尔，编码不会失败；frame 里有非有限的数时（不该有）当作没给。
        return (try? encoder.encode(self)) ?? Data()
    }

    /// 新进程这边：认不了（空的、太长、不是这个格式、版本不对、frame 不合理）返回 nil，窗口用默认的几何。
    static func decode(_ bytes: Data) -> HandoffGeometry? {
        guard !bytes.isEmpty, bytes.count <= maxBytes,
            let geometry = try? JSONDecoder().decode(HandoffGeometry.self, from: bytes),
            geometry.v == version, reasonable(geometry.frame), geometry.restoreFrame.map(reasonable) ?? true
        else { return nil }
        return geometry
    }

    /// 看 size 本身：CGRect 的 width、height 是取了绝对值的，负的尺寸也会是正的。非有限的数不用另查：
    /// JSON 里写不出 NaN，1e999 这样超出范围的数 JSONDecoder 直接报错。
    private static func reasonable(_ frame: CGRect) -> Bool {
        let size = frame.size
        return size.width > 0 && size.height > 0 && size.width <= maxSide && size.height <= maxSide
    }

    /// 一块屏幕：frame 和去掉菜单栏、Dock 以后的 visibleFrame。
    struct Screen: Equatable {
        var frame: CGRect
        var visibleFrame: CGRect

        init(frame: CGRect, visibleFrame: CGRect) {
            self.frame = frame
            self.visibleFrame = visibleFrame
        }

        init(_ screen: NSScreen) {
            self.init(frame: screen.frame, visibleFrame: screen.visibleFrame)
        }
    }

    /// 窗口顶上的拖动区至少要有这么多露在某块屏幕的可见区域里，用户才拖得回来。
    static let minVisibleDrag = CGSize(width: 40, height: 1)

    /// 新窗口放在哪。交接只隔几十 ms，屏幕一般没变，原样用。窗口顶上 dragHeight 高的那一条（标题栏或
    /// tab 条，用户拖窗口的地方）和每块屏幕的可见区域（不含菜单栏、Dock）比：哪块上都露不出
    /// minVisibleDrag 那么大（外接屏刚好拔了，或者只剩菜单栏、Dock 后面的一条）时，挪到第一块屏幕
    /// （主屏）的可见区域里居中，放不下就缩到可见区域那么大。screens 是空的（拿不到）时原样用。
    static func placedFrame(_ frame: CGRect, dragHeight: CGFloat, screens: [Screen]) -> CGRect {
        guard let main = screens.first else { return frame }
        let height = min(max(dragHeight, 0), frame.height)
        let drag = CGRect(x: frame.minX, y: frame.maxY - height, width: frame.width, height: height)
        let reachable = screens.contains { screen in
            let shown = screen.visibleFrame.intersection(drag)
            return !shown.isNull && shown.width >= minVisibleDrag.width && shown.height >= minVisibleDrag.height
        }
        if reachable { return frame }
        let area = main.visibleFrame
        let size = CGSize(width: min(frame.width, area.width), height: min(frame.height, area.height))
        return CGRect(
            x: area.midX - size.width / 2, y: area.midY - size.height / 2, width: size.width, height: size.height)
    }
}
