// 唤醒 sotty_app_tick 的 run loop 接线（docs/design/macos-shell.md §3.2）：wakeup 用 CFRunLoopSource，
// tick 要求的下一次用 CFRunLoopTimer。两者都注册在 common modes：菜单打开、live resize
// （eventTracking）、sheet 和 applicationShouldTerminate 返回 later 之后（modalPanel）照样跑，
// 只加 default mode 的话退出确认会卡住。

import CoreFoundation

/// signal 可以在任意线程上调，只碰 source 和 runLoop（建好之后不变）；其余只在 run loop 所在的
/// 线程上用。
final class TickDriver {
    let runLoop: CFRunLoop
    private let tick: () -> Void
    private var source: CFRunLoopSource!
    private var timer: CFRunLoopTimer?

    /// tick 在 runLoop 所在的线程上调。调 invalidate 之前 driver 要活着（source 不持有它）。
    init(runLoop: CFRunLoop = CFRunLoopGetMain(), tick: @escaping () -> Void) {
        self.runLoop = runLoop
        self.tick = tick
        var context = CFRunLoopSourceContext()
        context.info = Unmanaged.passUnretained(self).toOpaque()
        context.perform = { info in
            guard let info else { return }
            Unmanaged<TickDriver>.fromOpaque(info).takeUnretainedValue().tick()
        }
        source = CFRunLoopSourceCreate(nil, 0, &context)
        CFRunLoopAddSource(runLoop, source, .commonModes)
        let timer = CFRunLoopTimerCreateWithHandler(nil, .greatestFiniteMagnitude, 1e9, 0, 0) {
            [weak self] _ in self?.tick()
        }!
        CFRunLoopAddTimer(runLoop, timer, .commonModes)
        self.timer = timer
    }

    /// 尽快 tick 一次（sotty_host_s.wakeup）。
    func signal() {
        CFRunLoopSourceSignal(source)
        CFRunLoopWakeUp(runLoop)
    }

    /// delay 秒后 tick；nil 表示不用定时，等下一次 signal。
    func schedule(after delay: Double?) {
        guard let timer else { return }
        let date = delay.map { CFAbsoluteTimeGetCurrent() + max($0, 0) } ?? .greatestFiniteMagnitude
        CFRunLoopTimerSetNextFireDate(timer, date)
    }

    func invalidate() {
        CFRunLoopSourceInvalidate(source)
        if let timer {
            CFRunLoopTimerInvalidate(timer)
        }
        timer = nil
    }
}
