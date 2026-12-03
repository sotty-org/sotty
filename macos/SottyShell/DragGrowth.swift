// 拖动图像换大小（sotty.h 的 BEGIN_TAB_DRAG、DRAG_IMAGE）：开会话时图像摆在 Rust 画着的 rect 上，
// 缩略图比它大（拖出前不久才画好、拖出以后才到）时，在 200 ms 里长到缩略图的大小，指针在图像里的
// 比例位置不变。曲线是 ease-out，和 Rust 在窗口里把 tab 变成小窗用的一样，接手以后接着长不换手感。

import AppKit

/// 拖动图像的大小在 duration 里从 from 长到 to。
struct DragGrowth: Equatable {
    var from: NSSize
    var to: NSSize
    var start: CFTimeInterval

    static let duration: CFTimeInterval = 0.2

    /// 走了多少，0...1。
    func progress(at now: CFTimeInterval) -> CGFloat {
        CGFloat(min(max((now - start) / Self.duration, 0), 1))
    }

    func size(at now: CFTimeInterval) -> NSSize {
        let k = Self.easeOut(progress(at: now))
        return NSSize(
            width: from.width + (to.width - from.width) * k, height: from.height + (to.height - from.height) * k)
    }

    func finished(at now: CFTimeInterval) -> Bool { progress(at: now) >= 1 }

    static func easeOut(_ t: CGFloat) -> CGFloat { 1 - pow(1 - t, 3) }

    /// 差不到半个点就当一样大：不为它起定时器。
    static func same(_ a: NSSize, _ b: NSSize) -> Bool {
        abs(a.width - b.width) < 0.5 && abs(a.height - b.height) < 0.5
    }
}

extension TerminalWindowController {
    /// 现在的时刻。测试换掉。
    static var now: () -> CFTimeInterval = { CACurrentMediaTime() }

    /// 起一个每一帧调 body 的定时器。加在 common 模式里：拖动会话期间 run loop 在 eventTracking 模式，
    /// 只加进 default 的话拖着的时候一帧也不走。测试换成只记下、不加进 run loop 的。
    static var scheduleGrowthTimer: (@escaping @MainActor (Timer) -> Void) -> Timer = { body in
        let timer = Timer(timeInterval: 1.0 / 120, repeats: true) { timer in
            MainActor.assumeIsolated { body(timer) }
        }
        RunLoop.main.add(timer, forMode: .common)
        return timer
    }

    /// 定时器的一帧。控制器没 detach 就释放了时定时器自己停，不在 run loop 里空转。
    static func growthStep(_ controller: TerminalWindowController?, _ timer: Timer) {
        guard let controller else { return timer.invalidate() }
        controller.growthTick()
    }

    /// 拖动图像一下子换成新的大小，不逐帧长过去（Debug 构建设了 SOTTY_DRAG_IMAGE_SNAP=1）。两种都留着，
    /// 用户在真窗口里看了再选（macos-shell.md §5.2）。测试直接改它。
    static var snapsDragImage = debugFlag("SOTTY_DRAG_IMAGE_SNAP")

    /// Debug 构建设了 SOTTY_DRAG_IMAGE_LOG=1：拖动图像每换一次大小往 stderr 记一行（离开始多少毫秒、大小），
    /// 不记标题，不写文件。
    static let logsDragImage = debugFlag("SOTTY_DRAG_IMAGE_LOG")

    /// Debug 构建设了 SOTTY_FAKE_THUMB_DELAY_MS：DRAG_IMAGE 晚这么多毫秒再用，手动验证时看得清缩略图
    /// 晚到时怎么长大。
    static let fakeThumbDelay: TimeInterval? = {
        #if DEBUG
            ProcessInfo.processInfo.environment["SOTTY_FAKE_THUMB_DELAY_MS"].flatMap(Double.init).map { $0 / 1000 }
        #else
            nil
        #endif
    }()

    /// 只在 Debug 构建里认的开关：环境变量是 "1"。
    static func debugFlag(_ name: String, _ environment: [String: String] = ProcessInfo.processInfo.environment)
        -> Bool
    {
        #if DEBUG
            environment[name] == "1"
        #else
            false
        #endif
    }

    /// 拖动图像长到 size：从现在摆的大小开始，正在长的就从当时的大小接着长。先按现在的样子换一次会话
    /// 的图像（新图到了时要马上换上），之后每一帧换一次，到了就停。
    func growDragImage(to size: NSSize) {
        guard var image = dragImage else { return }
        if Self.snapsDragImage || DragGrowth.same(image.size, size) {
            stopGrowth()
            image.size = size
            dragImage = image
        } else {
            dragGrowth = DragGrowth(from: image.size, to: size, start: Self.now())
            if growthTimer == nil {
                growthTimer = Self.scheduleGrowthTimer { [weak self] in Self.growthStep(self, $0) }
            }
        }
        showSessionImage()
    }

    /// 长大的一帧。
    func growthTick() {
        guard let growth = dragGrowth, var image = dragImage else {
            stopGrowth()
            return
        }
        let now = Self.now()
        image.size = growth.size(at: now)
        dragImage = image
        if Self.logsDragImage {
            NSLog(
                "Sotty drag image: %.1f ms %.1f x %.1f", (now - growth.start) * 1000, image.size.width,
                image.size.height)
        }
        if growth.finished(at: now) { stopGrowth() }
        showSessionImage()
    }

    func stopGrowth() {
        growthTimer?.invalidate()
        growthTimer = nil
        dragGrowth = nil
    }
}
