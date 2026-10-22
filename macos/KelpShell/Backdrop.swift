// 终端下面的背景（kelp.h 的 SET_BACKDROP，kelp-render.md §7.7）：透明背景时模糊桌面的
// NSVisualEffectView。TerminalView 的 backing layer 就是 CAMetalLayer，子 view 只能盖在 Metal 上面，
// 所以模糊放在它的父 view 里、排在它下面。
//
// 玻璃侧栏（has_glass）不做：Swift 外壳不推 set_glass_supported，Rust 发的 has_glass 恒为 false；
// Native 下侧栏是系统的 sidebar。

import AppKit

/// TerminalView 的父 view：Drawn 时是窗口的 contentView（终端铺满），Native 时是终端那一栏（终端的
/// 约束由 ChromeController 加）。模糊第一次要用时才建，不要时只是藏起来。
final class TerminalContainer: NSView {
    let terminal: TerminalView
    private var blur: BackdropBlur?

    init(terminal: TerminalView, frame: NSRect) {
        self.terminal = terminal
        super.init(frame: frame)
        addSubview(terminal)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    /// 透明标题栏加铺满内容时，非 opaque 的 view 默认能拖窗口：终端盖住的地方不能拖。
    override var mouseDownCanMoveWindow: Bool { false }

    /// 模糊开着（测试用）。
    var isBlurred: Bool { blur.map { !$0.isHidden } ?? false }

    func setBlur(_ on: Bool) {
        if on && blur == nil {
            let v = BackdropBlur(frame: bounds)
            v.autoresizingMask = [.width, .height]
            // 和 kelp-platform 的 Backdrop 一样（glass-bench 的配置 D）
            v.material = .underWindowBackground
            v.blendingMode = .behindWindow
            v.state = .active
            addSubview(v, positioned: .below, relativeTo: nil)
            blur = v
        }
        blur?.isHidden = !on
    }
}

/// 不接点击，也不当拖窗口的区域（kelp-render.md §7.7：不覆盖时默认是 YES）。
final class BackdropBlur: NSVisualEffectView {
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
    override var mouseDownCanMoveWindow: Bool { false }
}
