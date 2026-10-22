// 按 display link 画帧（docs/design/macos-shell.md §1.2、§3.5）：REQUEST_FRAME 时 resume，之后每个
// vsync 调一次 frame，它返回 false 就暂停，空闲时一帧不画。用 NSView.displayLink（macOS 14+）而不是
// CVDisplayLink：后者从 macOS 15 起废弃，回调又在另一个线程上，还得跳回主线程。view 隐藏或不在任何
// 屏幕上时系统不回调（NSView.h）。注册在 common modes：live resize、菜单、sheet 期间照样出帧。

import AppKit
import QuartzCore

@MainActor
final class FrameLink {
    /// CADisplayLink 强引用 target，target 只弱引用回来，FrameLink 释放时不被它留住。
    private final class Target: NSObject {
        weak var owner: FrameLink?

        @objc func step(_ link: CADisplayLink) {
            MainActor.assumeIsolated { owner?.step(targetTimestamp: link.targetTimestamp) }
        }
    }

    private let target = Target()
    private var link: CADisplayLink?
    private let frame: (CFTimeInterval) -> Bool
    /// 上一次 step 之后有没有人要帧：frame 里 Rust 可能派发 REQUEST_FRAME（resume），然后才返回
    /// false，这时不能暂停。
    private var wanted = false

    /// makeLink 用 target 和 selector 建 display link，一般是 view.displayLink(target:selector:)；
    /// 测试换成 NSScreen 的，不用窗口。frame 拿到目标显示时间，返回下一个 vsync 还要不要画。
    init(
        makeLink: (Any, Selector) -> CADisplayLink,
        frame: @escaping (CFTimeInterval) -> Bool
    ) {
        self.frame = frame
        target.owner = self
        let link = makeLink(target, #selector(Target.step(_:)))
        link.isPaused = true
        link.add(to: .main, forMode: .common)
        self.link = link
    }

    convenience init(view: NSView, frame: @escaping (CFTimeInterval) -> Bool) {
        self.init(makeLink: { view.displayLink(target: $0, selector: $1) }, frame: frame)
    }

    var isRunning: Bool { link.map { !$0.isPaused } ?? false }

    /// 下一个 vsync 画一帧（REQUEST_FRAME）。已经在跑时什么也不多做。
    func resume() {
        wanted = true
        link?.isPaused = false
    }

    func invalidate() {
        link?.invalidate()
        link = nil
    }

    /// 一个 vsync。测试直接调它，不等真的 vsync。
    func step(targetTimestamp: CFTimeInterval) {
        wanted = false
        if frame(targetTimestamp) {
            wanted = true
        }
        if !wanted {
            link?.isPaused = true
        }
    }
}
