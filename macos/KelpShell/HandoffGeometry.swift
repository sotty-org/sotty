// 交接时一个窗口的几何（docs/design/upgrade-handoff.md §3.5）：旧进程的 Swift 编好，经 kelp.h 的
// kelp_app_handoff_send 交给 Rust，Rust 原样放进会话描述交给新进程，新进程的 Swift 解出来摆窗口。
// 交接不经过 AppKit 的窗口恢复（新进程不接它），所以位置、全屏、最小化、哪个是 key 都由这里带过去。
// Rust 不解析这段字节；格式只有两边的 Swift 认，带版本号，认不了就用默认的几何，不让整次交接失败。

import AppKit

struct HandoffGeometry: Codable, Equatable {
    /// 现在写的格式版本。只认这一个：新进程比旧进程新，以后加了版本也要还认 1。
    static let version = 1
    /// kelp.h：窗口描述不超过 4 KiB。实际几十个字节。
    static let maxBytes = 4096

    var v = HandoffGeometry.version
    /// 窗口的 frame，屏幕坐标（AppKit 的，原点在主屏左下角）。全屏时是全屏的那个 frame。
    var frame: CGRect
    var fullScreen: Bool
    var miniaturized: Bool
    /// 交接时它是 key 窗口。
    var key: Bool

    init(frame: CGRect, fullScreen: Bool = false, miniaturized: Bool = false, key: Bool = false) {
        self.frame = frame
        self.fullScreen = fullScreen
        self.miniaturized = miniaturized
        self.key = key
    }

    /// 旧进程这边：读窗口现在的样子。全屏按 TerminalWindowController.isFullScreen 判断（测试里换掉）。
    @MainActor
    init(window: NSWindow) {
        self.init(
            frame: window.frame, fullScreen: TerminalWindowController.isFullScreen(window),
            miniaturized: window.isMiniaturized, key: window.isKeyWindow)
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
            geometry.v == version
        else { return nil }
        // 看 size 本身：CGRect 的 width、height 是取了绝对值的，负的尺寸也会是正的。非有限的数不用
        // 另查：JSON 里写不出 NaN，1e999 这样超出范围的数 JSONDecoder 直接报错。
        guard geometry.frame.size.width > 0, geometry.frame.size.height > 0 else { return nil }
        return geometry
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

    /// 新窗口放在哪。交接只隔几十 ms，屏幕一般没变，原样用；只有原来的位置和现在的哪块屏幕都不沾边时
    /// （外接屏刚好拔了），挪到第一块屏幕（主屏）的可见区域里居中，放不下就缩到可见区域那么大。
    /// screens 是空的（拿不到）时原样用。
    static func placedFrame(_ frame: CGRect, screens: [Screen]) -> CGRect {
        guard let main = screens.first else { return frame }
        if screens.contains(where: { $0.visibleFrame.intersects(frame) }) { return frame }
        let area = main.visibleFrame
        let size = CGSize(width: min(frame.width, area.width), height: min(frame.height, area.height))
        return CGRect(
            x: area.midX - size.width / 2, y: area.midY - size.height / 2, width: size.width, height: size.height)
    }
}
