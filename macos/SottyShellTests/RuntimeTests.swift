// 链接真的 libsotty_ffi.a：建 app 和窗口，按键和改尺寸走到 Rust 里。配置和状态文件都在临时目录，
// 除了空闲测试都不调 sotty_app_start（不开 tab、不建命令行目录和 socket）；空闲测试开一个真的 zsh，
// rc 和历史文件都换到临时目录（isolateShell）。窗口只建不显示。

import AppKit
import CSotty
import UserNotifications
import XCTest

@testable import SottyShell

@MainActor
final class RuntimeTests: XCTestCase {
    var dir: URL!
    /// isolateShell 设的资源目录，open() 用它。
    var resourcesDir: URL?

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("sotty-runtime-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    }

    override func tearDown() async throws {
        try? FileManager.default.removeItem(at: dir)
    }

    func testTheLibraryMatchesTheHeader() {
        XCTAssertEqual(sotty_abi_version(), UInt32(SOTTY_ABI_VERSION))
    }

    /// 建 app 和一个窗口（只建不显示）。用完要调 runtime.shutdown()。
    func open() throws -> (Runtime, TerminalWindowController) {
        var argv = HostPaths.argvJSON(
            bundle: Bundle(for: Self.self),
            configDir: dir.appendingPathComponent("config"),
            stateDir: dir.appendingPathComponent("state"))
        if let resourcesDir {
            // isolateShell 的资源目录：换掉 paths.resources_dir。
            var json = try XCTUnwrap(
                JSONSerialization.jsonObject(with: Data(argv.utf8)) as? [String: Any])
            var paths = json["paths"] as? [String: Any] ?? [:]
            paths["resources_dir"] = resourcesDir.path
            json["paths"] = paths
            argv = String(decoding: try JSONSerialization.data(withJSONObject: json), as: UTF8.self)
        }
        let runtime = try XCTUnwrap(Runtime(argvJSON: argv))
        runtime.pushSystemState()
        runtime.silenceForTests()
        let controller = runtime.openWindow(contentSize: NSSize(width: 480, height: 320))
        if controller == nil {
            runtime.shutdown()
        }
        return (runtime, try XCTUnwrap(controller))
    }

    func testAWindowTakesKeysAndResizes() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        XCTAssertNotNil(controller.handle)
        XCTAssertFalse(controller.window.isVisible)
        // sotty_window_new 返回前已经派发了背景色：窗口背景不再是系统默认的。
        XCTAssertNotEqual(controller.window.backgroundColor, NSColor.windowBackgroundColor)

        controller.pushGeometry()
        controller.window.setContentSize(NSSize(width: 520, height: 360))
        let a = NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: controller.window.windowNumber, context: nil, characters: "a",
            charactersIgnoringModifiers: "a", isARepeat: false, keyCode: 0)!
        controller.window.sendEvent(a)
        runtime.tick()
        XCTAssertEqual(runtime.windows.count, 1)
        // 没开 tab，没有任务在跑：当场放行，不问。
        XCTAssertEqual(runtime.shouldTerminate(), .terminateNow)
    }

    /// 没有任务在跑时关窗：Rust 不问，直接发 QUIT。terminate 不在效果派发途中调（那之后
    /// applicationWillTerminate 要释放 app），而是在下一轮 run loop 调一次。
    func testClosingAnIdleWindowQuitsOnTheNextTurnOnce() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        var quits = 0
        runtime.terminate = { quits += 1 }
        controller.pushGeometry()

        XCTAssertFalse(controller.windowShouldClose(controller.window), "Rust decides")
        XCTAssertEqual(quits, 0, "not inside the effect dispatch")
        waitUntil("the quit", quits, timeout: 2) { $0 > 0 }
        XCTAssertEqual(quits, 1)
        _ = CFRunLoopRunInMode(.defaultMode, 0.2, false)
        XCTAssertEqual(quits, 1, "only once")
        XCTAssertTrue(controller.window.delegate === controller, "the window stays open")
    }

    /// REQUEST_FRAME 让 display link 跑起来，等下一个 vsync（窗口不显示，系统不会真的回调）。关窗时
    /// 先停掉它再释放 Rust 的窗口。
    func testAFrameRequestStartsTheDisplayLink() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        XCTAssertNotNil(controller.frameLinkRunning)
        var request = sotty_effect_s()
        request.tag = SOTTY_EFFECT_REQUEST_FRAME.rawValue
        XCTAssertTrue(controller.handle(effect: request))
        XCTAssertEqual(controller.frameLinkRunning, true)
        controller.detach()
        XCTAssertNil(controller.frameLinkRunning)
    }

    /// 关掉 display link 时走第 1 阶段的路：下一轮 run loop 画。
    func testWithoutTheDisplayLinkFramesComeOnTheNextTurn() throws {
        let saved = TerminalWindowController.usesDisplayLink
        TerminalWindowController.usesDisplayLink = false
        defer { TerminalWindowController.usesDisplayLink = saved }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        XCTAssertNil(controller.frameLinkRunning)
        controller.pushGeometry()
        var request = sotty_effect_s()
        request.tag = SOTTY_EFFECT_REQUEST_FRAME.rawValue
        // sotty_window_frame 返回 true（侧栏还在滑）时接着在下一轮画，返回 false 就停。
        var frames = 0
        controller.drawFrame = { _ in
            frames += 1
            return frames < 3
        }
        XCTAssertTrue(controller.handle(effect: request))
        waitUntil("3 frames", frames, timeout: 2, step: 0.01, once: true) { $0 >= 3 }
        XCTAssertEqual(frames, 3)
        _ = CFRunLoopRunInMode(.defaultMode, 0.1, false)
        XCTAssertEqual(frames, 3, "stops when no more frames are wanted")
    }

    /// 拖窗口边缘结束时 Rust 要一帧（网格回到居中的位置）；开始时不要，下一次改尺寸当场画。
    func testTheEndOfALiveResizeAsksForAFrame() throws {
        let saved = TerminalWindowController.usesDisplayLink
        TerminalWindowController.usesDisplayLink = false
        defer { TerminalWindowController.usesDisplayLink = saved }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        controller.pushGeometry()
        var frames = 0
        controller.drawFrame = { _ in
            frames += 1
            return false
        }
        _ = CFRunLoopRunInMode(.defaultMode, 0.2, false)
        frames = 0
        controller.liveResize(true)
        // 比 RESIZE_SYNC（300 ms）长：拖动中按住不动时 Rust 定时回来看一眼，不画。
        _ = CFRunLoopRunInMode(.defaultMode, 0.5, false)
        XCTAssertEqual(frames, 0, "held still, nothing to draw")
        controller.liveResize(false)
        waitUntil("a frame", frames, timeout: 2, step: 0.01, once: true) { $0 > 0 }
        XCTAssertEqual(frames, 1)
    }

    /// 保底：view 的结束事件没到时，窗口的 windowDidEndLiveResize 也告诉 Rust 拖完了。
    func testTheWindowsEndOfALiveResizeReachesRust() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        let original = TerminalWindowController.liveResizeC
        defer { TerminalWindowController.liveResizeC = original }
        var calls: [(win: sotty_window_t, active: Bool)] = []
        TerminalWindowController.liveResizeC = { calls.append(($0, $1)) }
        controller.windowDidEndLiveResize(
            Notification(name: NSWindow.didEndLiveResizeNotification, object: controller.window))
        XCTAssertEqual(calls.count, 1)
        XCTAssertEqual(calls.first?.win, controller.handle)
        XCTAssertEqual(calls.first?.active, false)
    }

    /// 空闲的 tab 不出帧，主线程也几乎不占 CPU：下一轮 run loop 画帧，tab 里是真的 zsh。抓的是"没事
    /// 也在转"：tick 的定时器停不下来、下一轮画帧停不下来。不要 vsync，
    /// 显示器睡着也跑。
    func testAnIdleTabCostsNothingWithoutTheDisplayLink() throws {
        try assertAnIdleTabCostsNothing(link: false)
    }

    /// 同上，用 display link 画帧：display link 停不下来也算。窗口不显示，view 的 display link 不回调，
    /// 所以换成 NSScreen 的：有真的 vsync，没事也要帧就会真的画出来。没有 vsync（显示器睡眠、锁屏）
    /// 时跳过。
    func testAnIdleTabCostsNothingWithTheDisplayLink() throws {
        try requireVsync(on: NSScreen.main)
        try assertAnIdleTabCostsNothing(link: true)
    }

    /// 起一个真的 zsh，等提示符出来、Rust 不再 tick 以后量空闲时的帧数和主线程 CPU，再确认要一帧时
    /// 画得出来。link 为 true 时用 display link 画帧。
    private func assertAnIdleTabCostsNothing(link: Bool) throws {
        let screen = NSScreen.main
        let saved = (TerminalWindowController.usesDisplayLink, TerminalWindowController.makeDisplayLink)
        defer {
            (TerminalWindowController.usesDisplayLink, TerminalWindowController.makeDisplayLink) = saved
        }
        TerminalWindowController.makeDisplayLink = { view, target, selector in
            screen?.displayLink(target: target, selector: selector)
                ?? view.displayLink(target: target, selector: selector)
        }
        let restore = try isolateShell()
        defer { restore() }
        TerminalWindowController.usesDisplayLink = link
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        runtime.terminate = {}
        controller.pushGeometry()
        let draw = controller.drawFrame
        var frames = 0
        controller.drawFrame = {
            frames += 1
            return draw($0)
        }
        runtime.start()
        // 等提示符画到屏幕上（负载高时 zsh 起得慢，固定等几秒不够），最多 15 秒。
        waitUntil("display link \(link): the prompt on screen", lastVisibleLine(controller), timeout: 15) {
            $0 == Self.prompt
        }
        XCTAssertGreaterThan(runtime.ticks, 0, "display link \(link): ticks are not counted")
        // 再等 Rust 1.2 秒没有 tick，最多 10 秒：提示符之后还有推迟的进程探测（同一个 pane 每秒
        // 最多一次），落进下面的测量里约 0.3 ms。
        let quietBy = Date(timeIntervalSinceNow: 10)
        var quietSince = Date()
        var seen = runtime.ticks
        while Date().timeIntervalSince(quietSince) < 1.2 && Date() < quietBy {
            _ = CFRunLoopRunInMode(.defaultMode, 0.05, false)
            if runtime.ticks != seen {
                (seen, quietSince) = (runtime.ticks, Date())
            }
        }
        XCTAssertGreaterThanOrEqual(
            Date().timeIntervalSince(quietSince), 1.2,
            "display link \(link): Rust kept ticking after the prompt")
        let fellThrough = dir.appendingPathComponent("fell-through").path
        XCTAssertFalse(
            FileManager.default.fileExists(atPath: fellThrough), "zsh read the fallback rc")
        try assertHistoryIsOurs()

        // 最多量 3 个 3 秒的窗口，有一个 CPU 低于 3 ms、tick 不超过 1 次就算过：前面的测试留下的
        // AppKit 延时工作（输入法、手势的 timer 等）偶尔落进第一个窗口。以前提示符后只等 0.5 秒、
        // 只量一个窗口，配前缀跑实测 0.1–3.9 ms，下一个窗口回到 0.65–0.93 ms。真在空转的话每个
        // 窗口都超；CPU 不超的周期性醒来（每 1.5 秒一次时实测每个窗口 0.3 ms），tick 次数照样多。
        frames = 0
        var windows: [(ms: Double, ticks: Int)] = []
        repeat {
            let (cpu, ticks) = (threadCPU(), runtime.ticks)
            let start = Date()
            while Date().timeIntervalSince(start) < 3 {
                _ = CFRunLoopRunInMode(.defaultMode, 3 - Date().timeIntervalSince(start), false)
            }
            windows.append((threadCPU() - cpu, runtime.ticks - ticks))
        } while windows.count < 3 && !windows.contains { $0.ms < 3 && $0.ticks <= 1 }
        // 显示器睡着时 display link 那一轮跳过，配前缀的数字差得多：只和同一状态的比。
        let report = windows.map { String(format: "%.2f ms %d ticks", $0.ms, $0.ticks) }
            .joined(separator: ", ") + "; display asleep \(displayIsAsleep(screen))"
        NSLog("idle 3 s, display link \(link): \(frames) frames, main thread \(report)")
        XCTAssertEqual(frames, 0, "display link \(link): frames while idle")
        // CPU 实测 0.03–0.24 ms；tick 每 10 ms 醒一次时约 18 ms。
        XCTAssertTrue(
            windows.contains { $0.ms < 3 && $0.ticks <= 1 },
            "display link \(link): main thread busy while idle (\(report))")

        // 上面的 0 帧要有意义：要一帧时真的画得出来，画完又停下。
        frames = 0
        var request = sotty_effect_s()
        request.tag = SOTTY_EFFECT_REQUEST_FRAME.rawValue
        XCTAssertTrue(controller.handle(effect: request))
        waitUntil("display link \(link): the requested frame", frames, timeout: 2, step: 0.01, once: true) {
            $0 > 0
        }
        _ = CFRunLoopRunInMode(.defaultMode, 0.1, false)
        let drawn = frames
        _ = CFRunLoopRunInMode(.defaultMode, 0.3, false)
        XCTAssertEqual(frames, drawn, "display link \(link): kept drawing after the request")
    }

    /// 只读，不唤醒显示器。没有屏幕时看主显示器。
    func displayIsAsleep(_ screen: NSScreen?) -> Bool {
        let display = (screen?.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?
            .uint32Value ?? CGMainDisplayID()
        return CGDisplayIsAsleep(display) != 0
    }

    /// 屏幕没有 vsync 时 XCTSkip（原因见 FrameLinkTests.noVsyncReason）。
    func requireVsync(on screen: NSScreen?) throws {
        guard let screen else { throw XCTSkip("no screen to drive a display link") }
        if let reason = FrameLinkTests.noVsyncReason(
            displayAsleep: displayIsAsleep(screen),
            session: CGSessionCopyCurrentDictionary() as NSDictionary?)
        {
            throw XCTSkip(reason)
        }
    }

    /// 假 .zshrc 的提示符（行尾的空格在屏幕文字里去掉了）。不用 "%"：zsh 画提示符之前先输出一个
    /// "%" 标记（PROMPT_SP），看到它时提示符还没出来。
    static let prompt = "sotty-idle>"

    /// 上一帧画出来的屏幕上最后一行非空的文字（行尾空格已去掉）。不写日志。
    func lastVisibleLine(_ controller: TerminalWindowController) -> String? {
        guard let win = controller.handle else { return nil }
        let s = sotty_window_visible_text(win)
        defer { sotty_string_free(s) }
        guard let ptr = s.ptr, s.len > 0 else { return nil }
        let text = String(decoding: UnsafeBufferPointer(start: ptr, count: s.len), as: UTF8.self)
        return text.split(separator: "\n").last.map(String.init)
    }

    /// 这个线程用掉的 CPU 时间，毫秒。
    func threadCPU() -> Double {
        Double(clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID)) / 1e6
    }

    /// sotty_app_start 开的 tab 跑真的 zsh。返回恢复环境变量的闭包。open() 之后用这里的资源目录。
    /// - Sotty 自己：HOME、TMPDIR 换到临时目录，配置和状态目录由 open() 指过去。
    /// - tab 里的 zsh：macOS 上默认 shell 经 /usr/bin/login -flp 启动，login 会把 HOME 改回 passwd
    ///   里的真实目录。所以不读用户的 rc、不写用户的历史，靠的不是 HOME，而是 ZDOTDIR：
    ///   - Sotty 把 ZDOTDIR 指到资源目录，那里放的是假 .zshrc（光标不闪）；
    ///   - 假 .zshrc 记下 HISTFILE（/etc/zshrc 设成 ${ZDOTDIR:-$HOME}/.zsh_history），测试断言它在
    ///     临时目录下（assertHistoryIsOurs），然后 unset，这个 zsh 不存历史；
    ///   - 进程的 ZDOTDIR 也指到临时目录里的一份兜底 rc：Sotty 的 ZDOTDIR 要是丢了，zsh 读到的是它
    ///     而不是 ~/.zshrc，它写一个标记就退出，测试当场失败。
    func isolateShell() throws -> () -> Void {
        let fm = FileManager.default
        let zsh = dir.appendingPathComponent("res/shell-integration/zsh")
        let fallback = dir.appendingPathComponent("fallback-zdotdir")
        let config = dir.appendingPathComponent("config")
        let home = dir.appendingPathComponent("home")
        let tmp = dir.appendingPathComponent("tmp")
        for d in [zsh, fallback, config, home, tmp] {
            try fm.createDirectory(at: d, withIntermediateDirectories: true)
        }
        let histfile = dir.appendingPathComponent("histfile").path
        try "print -r -- \"$HISTFILE\" > '\(histfile)'\nunset HISTFILE\nPS1='\(Self.prompt) '\n".write(
            to: zsh.appendingPathComponent(".zshrc"), atomically: true, encoding: .utf8)
        let marker = dir.appendingPathComponent("fell-through").path
        try "unset HISTFILE\n: > '\(marker)'\nexit\n".write(
            to: fallback.appendingPathComponent(".zshrc"), atomically: true, encoding: .utf8)
        try "[cursor]\nblink = false\n".write(
            to: config.appendingPathComponent("config.toml"), atomically: true, encoding: .utf8)
        resourcesDir = dir.appendingPathComponent("res")
        let env = [
            "HOME": home.path,
            "TMPDIR": tmp.path + "/",
            "SHELL": "/bin/zsh",
            "ZDOTDIR": fallback.path,
        ]
        let old = env.keys.map { ($0, ProcessInfo.processInfo.environment[$0]) }
        for (k, v) in env { setenv(k, v, 1) }
        return { [weak self] in
            self?.resourcesDir = nil
            for (k, v) in old {
                if let v { setenv(k, v, 1) } else { unsetenv(k) }
            }
        }
    }

    /// 最近一个 tab 的假 .zshrc 看到的 HISTFILE 在临时目录下（见 isolateShell），读完删掉。
    func assertHistoryIsOurs() throws {
        let url = dir.appendingPathComponent("histfile")
        let seen = try String(contentsOf: url, encoding: .utf8)
            .trimmingCharacters(in: .newlines)
        let ours = dir.appendingPathComponent("res/shell-integration/zsh/.zsh_history")
        XCTAssertEqual(
            URL(fileURLWithPath: seen).resolvingSymlinksInPath().path,
            ours.resolvingSymlinksInPath().path, "HISTFILE is not under the fake ZDOTDIR")
        try FileManager.default.removeItem(at: url)
    }

    /// 等屏幕上最后一行非空的文字变成 line，最多 seconds 秒。
    func waitForLine(_ controller: TerminalWindowController, _ line: String, seconds: TimeInterval)
        -> Bool
    {
        let by = Date(timeIntervalSinceNow: seconds)
        while lastVisibleLine(controller) != line && Date() < by {
            _ = CFRunLoopRunInMode(.defaultMode, 0.05, false)
        }
        return lastVisibleLine(controller) == line
    }

    // MARK: 按键延迟

    /// 按键延迟的输入那一半（G11 B，量法和不包括的部分见 KeyLatency.swift）。默认跳过。tab 里是真的
    /// zsh（isolateShell），先等提示符；量完再按一次 ⌃U 和 asdf，等它画到提示符后面，证明键真的到了
    /// shell。结果写进日志（NSLog），设了 SOTTY_KEYLAT_OUT 时另写一份 JSON。
    /// 出帧：默认和产品一样走 display link，换成 NSScreen 的（窗口隐藏时 view 的不回调，同空闲测试），
    /// 没有 vsync 时跳过；SOTTY_KEYLAT_FRAMES=runloop 走下一轮 run loop 画。
    func testKeyLatencyFromSendEventToTheTerminal() throws {
        try XCTSkipUnless(
            KeyLatency.enabled, "set SOTTY_KEYLAT=1 (TEST_RUNNER_SOTTY_KEYLAT=1 through xcodebuild)")
        let link = KeyLatency.env["SOTTY_KEYLAT_FRAMES"] != "runloop"
        let screen = NSScreen.main
        if link { try requireVsync(on: screen) }
        let saved = (TerminalWindowController.usesDisplayLink, TerminalWindowController.makeDisplayLink)
        defer {
            (TerminalWindowController.usesDisplayLink, TerminalWindowController.makeDisplayLink) = saved
        }
        TerminalWindowController.usesDisplayLink = link
        TerminalWindowController.makeDisplayLink = { view, target, selector in
            screen?.displayLink(target: target, selector: selector)
                ?? view.displayLink(target: target, selector: selector)
        }
        let restore = try isolateShell()
        defer { restore() }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        runtime.terminate = {}
        controller.pushGeometry()
        runtime.start()
        XCTAssertTrue(waitForLine(controller, Self.prompt, seconds: 15), "no prompt on screen")
        let count = max(1, Int(KeyLatency.env["SOTTY_KEYLAT_N"] ?? "") ?? 1000)
        let gap = (Double(KeyLatency.env["SOTTY_KEYLAT_GAP_MS"] ?? "") ?? 10) / 1e3
        let (samples, hadInputContext) = KeyLatency.run(controller, count: count, gap: gap)
        XCTAssertFalse(controller.window.isVisible, "the window stays hidden")
        XCTAssertFalse(controller.window.isKeyWindow, "the window never becomes key")
        XCTAssertEqual(samples.filter { $0.keyCalls != 1 }.count, 0, "each key reaches Rust once")
        _ = KeyLatency.run(controller, count: 4, gap: gap)
        XCTAssertTrue(
            waitForLine(controller, Self.prompt + " asdf", seconds: 5), "the keys did not reach zsh")
        var report = KeyLatency.report(samples, hadInputContext: hadInputContext, gap: gap)
        report["frames"] = link ? "display link (NSScreen)" : "next run loop turn"
        let json = try JSONSerialization.data(withJSONObject: report, options: [.sortedKeys])
        NSLog("keylat %@", String(decoding: json, as: UTF8.self))
        if let out = KeyLatency.env["SOTTY_KEYLAT_OUT"] {
            try json.write(to: URL(fileURLWithPath: out))
        }
        try assertHistoryIsOurs()
    }

    /// REPLY_TERMINATE 的答复也在下一轮做（ok 时 AppKit 接着调 applicationWillTerminate），而且
    /// 要在 modalPanel mode 里跑得到：返回 later 以后 AppKit 在这个 mode 里等答复。
    func testTheTerminateReplyComesOnTheNextTurn() throws {
        let (runtime, _) = try open()
        defer { runtime.shutdown() }
        var replies: [Bool] = []
        runtime.replyToTerminate = { replies.append($0) }
        for ok in [true, false] {
            var effect = sotty_effect_s()
            effect.tag = UInt32(SOTTY_EFFECT_REPLY_TERMINATE.rawValue)
            effect.data.ok = ok
            XCTAssertTrue(runtime.handle(appEffect: effect))
        }
        XCTAssertEqual(replies, [], "not inside the effect dispatch")
        let modalPanel = CFRunLoopMode(RunLoop.Mode.modalPanel.rawValue as CFString)
        waitUntil("two replies in a modal panel", replies, timeout: 2, mode: modalPanel) { $0.count >= 2 }
        XCTAssertEqual(replies, [true, false])
    }

    /// 按着 ⌘ 时 AppKit 不把 keyUp 交给 view：监视器取下来交给 view，吞掉；别的照常走。
    func testCommandKeyUpsAreHandedToTheView() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        func keyUp(_ flags: NSEvent.ModifierFlags) -> NSEvent {
            NSEvent.keyEvent(
                with: .keyUp, location: .zero, modifierFlags: flags, timestamp: 0,
                windowNumber: controller.window.windowNumber, context: nil, characters: "c",
                charactersIgnoringModifiers: "c", isARepeat: false, keyCode: 8)!
        }
        XCTAssertTrue(controller.takeCommandKeyUp(keyUp(.command)))
        XCTAssertFalse(controller.takeCommandKeyUp(keyUp([])), "passed on")
    }

    // MARK: 菜单

    /// 菜单栏的 JSON 来自真库：Swift 解得开、建得出来。终端窗口是 key 时命令走这个窗口
    /// （sotty_window_*），没有 key window 时走 app：窗口的命令灰掉，app 的照常。⌘Q 走命令：Rust 在
    /// 下一次 tick 执行，没有任务时直接发 QUIT，terminate 在之后的一轮调；按住 ⌘Q 的自动重复不执行。
    /// 窗口不真的成为 key window：换掉 MenuKeys.keyWindow。
    func testTheMenuBarComesFromTheLibrary() throws {
        let restore = try isolateShell()
        defer { restore() }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        controller.pushGeometry()
        let spec = try XCTUnwrap(runtime.menuSpec())
        let menu = MenuBar.make(spec, commands: runtime)
        let appMenu = try XCTUnwrap(menu.items.first?.submenu)
        XCTAssertEqual(appMenu.items.last?.title, "Quit \(spec.appName)")
        XCTAssertEqual(appMenu.items.last?.tag, Int(spec.quit.id))
        XCTAssertTrue(spec.menus.contains { $0.role == .window })
        var ids: [String: UInt32] = [:]
        for case let .command(id, title, _, _, _) in spec.appItems + spec.menus.flatMap(\.items) {
            ids[title] = id
        }
        let newTab = try XCTUnwrap(ids["New Tab"])
        let keyWindow = MenuKeys.keyWindow
        defer { MenuKeys.keyWindow = keyWindow }

        // app：有终端窗口但它不是 key，窗口的命令灰掉，app 的照常。
        MenuKeys.keyWindow = { nil }
        XCTAssertNil(runtime.keyTerminal())
        XCTAssertFalse(runtime.validate(newTab).enabled)
        XCTAssertTrue(runtime.validate(spec.quit.id).enabled)

        // 窗口：每一项都问得出来，随状态变的标题拷得出来；不认识的编号不能用、没有标题。
        MenuKeys.keyWindow = { controller.window }
        XCTAssertTrue(runtime.keyTerminal() === controller)
        XCTAssertTrue(runtime.validate(newTab).enabled)
        var titles: [String] = []
        for id in ids.values {
            if let title = runtime.validate(id).title { titles.append(title) }
        }
        XCTAssertTrue(titles.contains("Enter Full Screen"), "\(titles)")
        XCTAssertFalse(runtime.validate(.max).enabled)
        XCTAssertNil(runtime.validate(.max).title)

        // 选中的命令也作用在这个窗口上：New Tab 开出第二个 tab，Show Previous Tab 才能用。
        let previous = try XCTUnwrap(ids["Show Previous Tab"])
        let split = try XCTUnwrap(ids["Split Right"])
        runtime.start()
        waitUntil("the first tab", runtime.validate(split).enabled, tick: { runtime.tick() }) { $0 }
        XCTAssertFalse(runtime.validate(previous).enabled, "one tab")
        runtime.perform(newTab, isRepeat: false)
        waitUntil("New Tab to go to the window", runtime.validate(previous).enabled, tick: { runtime.tick() }) { $0 }

        var quits = 0
        runtime.terminate = { quits += 1 }
        runtime.perform(spec.quit.id, isRepeat: true)
        runtime.tick()
        // 不该退出：转满 0.3 秒，退出了就提前停。
        let still = Date(timeIntervalSinceNow: 0.3)
        while quits == 0 && Date() < still {
            _ = CFRunLoopRunInMode(.defaultMode, 0.05, false)
        }
        XCTAssertEqual(quits, 0, "auto-repeat")
        runtime.perform(spec.quit.id, isRepeat: false)
        XCTAssertEqual(quits, 0, "runs on the next tick")
        runtime.tick()
        waitUntil("the quit", quits, timeout: 2) { $0 > 0 }
        XCTAssertEqual(quits, 1)
    }

    /// 挂在别的窗口上的 sheet：不真的挂上（挂 sheet 要显示窗口），改 sheetParent。
    final class SheetForTest: NSWindow {
        var parentForTest: NSWindow?
        override var sheetParent: NSWindow? { parentForTest }
    }

    /// 菜单命令作用的终端窗口是 key window，终端窗口上挂的 sheet 算它的；别的窗口是 key、没有 key
    /// window 时没有（命令走 app）。终端窗口已经 detach 时命令也走 app。
    func testMenuCommandsGoToTheKeyTerminal() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        let other = NSWindow()
        let sheet = SheetForTest()
        sheet.parentForTest = controller.window
        XCTAssertTrue(Runtime.terminal(for: controller.window, in: runtime.windows) === controller)
        XCTAssertTrue(Runtime.terminal(for: sheet, in: runtime.windows) === controller)
        XCTAssertNil(Runtime.terminal(for: other, in: runtime.windows))
        XCTAssertNil(Runtime.terminal(for: nil, in: runtime.windows))

        // sheet 是 key 时校验走窗口：有终端窗口时 New Tab 只在窗口那条路上能用。
        let spec = try XCTUnwrap(runtime.menuSpec())
        var newTab: UInt32?
        for case let .command(id, title, _, _, _) in spec.menus.flatMap(\.items) where title == "New Tab" {
            newTab = id
        }
        let id = try XCTUnwrap(newTab)
        let keyWindow = MenuKeys.keyWindow
        defer { MenuKeys.keyWindow = keyWindow }
        MenuKeys.keyWindow = { sheet }
        XCTAssertTrue(runtime.validate(id).enabled)
        MenuKeys.keyWindow = { other }
        XCTAssertFalse(runtime.validate(id).enabled)

        // 关窗途中（已经 detach、还在列表里）：校验和命令都走 app，Quit 照样能用、能退出。
        MenuKeys.keyWindow = { controller.window }
        controller.detach()
        XCTAssertTrue(runtime.validate(spec.quit.id).enabled)
        var quits = 0
        runtime.terminate = { quits += 1 }
        runtime.perform(spec.quit.id, isRepeat: false)
        runtime.tick()
        waitUntil("the quit", quits, timeout: 2) { $0 > 0 }
        XCTAssertEqual(quits, 1)
    }

    // MARK: 多窗口

    /// 菜单项的编号，按标题找，子菜单里的也找（Edit 下的 Find 这些）。
    func commandID(_ runtime: Runtime, _ title: String) throws -> UInt32 {
        let spec = try XCTUnwrap(runtime.menuSpec())
        var entries = spec.appItems + spec.menus.flatMap(\.items)
        var found: UInt32?
        while let entry = entries.popLast() {
            switch entry {
            case let .command(id, name, _, _, _) where name == title:
                found = id
            case let .submenu(_, _, items):
                entries += items
            default:
                continue
            }
        }
        return try XCTUnwrap(found, "no \(title) in the menu spec")
    }

    /// 打勾来自真库：View 菜单 Group Tabs 子菜单里勾的是现在的分组方式（默认 None）。终端窗口是 key
    /// 时问窗口，不是时问 app，两条路都要把 checked 带回来。
    func testGroupTabsChecksTheCurrentGrouping() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        controller.pushGeometry()
        let menu = MenuBar.make(try XCTUnwrap(runtime.menuSpec()), commands: runtime)
        let groups = try XCTUnwrap(
            menu.items.compactMap(\.submenu).flatMap(\.items).first { $0.title == "Group Tabs" }?.submenu)
        let keyWindow = MenuKeys.keyWindow
        defer { MenuKeys.keyWindow = keyWindow }
        for key in [controller.window, nil] {
            MenuKeys.keyWindow = { key }
            for item in groups.items { item.state = .mixed }
            groups.update()
            let states = groups.items.filter { !$0.isSeparatorItem }.map { ($0.title, $0.state) }
            XCTAssertEqual(states.filter { $0.1 == .on }.map(\.0), ["None"], "key window: \(key != nil)")
            XCTAssertEqual(states.filter { $0.1 == .mixed }.map(\.0), [], "every item was validated")
        }
    }

    /// New Window：Rust 在 tick 里发 NEW_WINDOW，Swift 不在派发途中建，下一轮 run loop 才建；带着
    /// seed 建，Rust 在第一次 set_titlebar 时开 tab。新窗口错开摆在 key 终端窗口的右下方，显示
    /// （换掉了 present，不真的显示）以后推标题栏几何和尺寸。
    func testNewWindowOpensACascadedWindowOnTheNextTurn() throws {
        let restore = try isolateShell()
        defer { restore() }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        var presented: [NSWindow] = []
        runtime.present = { presented.append($0) }
        controller.window.setFrameTopLeftPoint(NSPoint(x: 200, y: 700))
        controller.pushGeometry()
        runtime.start()
        let keyWindow = MenuKeys.keyWindow
        defer { MenuKeys.keyWindow = keyWindow }
        MenuKeys.keyWindow = { controller.window }
        let newWindow = try commandID(runtime, "New Window")
        let split = try commandID(runtime, "Split Right")
        XCTAssertTrue(runtime.validate(newWindow).enabled)

        runtime.perform(newWindow, isRepeat: false)
        runtime.tick()
        XCTAssertEqual(runtime.windows.count, 1, "not during the dispatch")
        waitUntil("the new window", runtime.windows.count, timeout: 5) { $0 != 1 }
        XCTAssertEqual(runtime.windows.count, 2)
        let second = try XCTUnwrap(runtime.windows.last)
        XCTAssertNotNil(second.handle)
        XCTAssertEqual(presented, [second.window])
        XCTAssertFalse(second.window.isVisible)
        XCTAssertEqual(second.window.contentRect(forFrameRect: second.window.frame).size,
            Runtime.defaultContentSize)
        XCTAssertGreaterThan(second.window.frame.minX, controller.window.frame.minX)
        XCTAssertLessThan(second.window.frame.maxY, controller.window.frame.maxY)

        // 新窗口里有 tab：它是 key 时 Split Right 能用。
        MenuKeys.keyWindow = { second.window }
        waitUntil("the seed to open a tab", runtime.validate(split).enabled, tick: { runtime.tick() }) { $0 }
    }

    /// sotty_window_new 返回 NULL：那个还没显示的窗口关掉（detach），不进列表，不显示。
    func testANewWindowTheLibraryRefusesIsClosed() throws {
        let (runtime, _) = try open()
        defer { runtime.shutdown() }
        var presented: [NSWindow] = []
        runtime.present = { presented.append($0) }
        let windowNew = Runtime.windowNew
        defer { Runtime.windowNew = windowNew }
        var refused: TerminalWindowController?
        Runtime.windowNew = { _, config, ud in
            XCTAssertEqual(config.pointee.seed, 7)
            refused = Unmanaged<TerminalWindowController>.fromOpaque(ud).takeUnretainedValue()
            return nil
        }
        runtime.openNewWindow(seed: 7)
        let window = try XCTUnwrap(refused)
        XCTAssertEqual(runtime.windows.count, 1)
        XCTAssertFalse(runtime.windows.contains { $0 === window })
        XCTAssertNil(window.window.delegate, "detached")
        XCTAssertEqual(presented, [])
    }

    /// 红灯：Rust 决定。没有任务在跑、还有别的窗口时直接发 CLOSE_WINDOW：Swift 先 free 再关，从
    /// 列表里拿掉；它还是 key window 时菜单走 app，Quit 照样能用。最后一个窗口发的是 QUIT。
    func testClosingOneOfTwoWindowsClosesOnlyIt() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        var quits = 0
        runtime.terminate = { quits += 1 }
        let second = try XCTUnwrap(runtime.openWindow(contentSize: NSSize(width: 480, height: 320)))
        XCTAssertEqual(runtime.windows.count, 2)

        XCTAssertFalse(second.windowShouldClose(second.window))
        XCTAssertEqual(runtime.windows.count, 1)
        XCTAssertTrue(runtime.windows.first === controller)
        XCTAssertNil(second.handle)
        XCTAssertNil(second.window.delegate)
        XCTAssertNotNil(controller.handle)
        let keyWindow = MenuKeys.keyWindow
        defer { MenuKeys.keyWindow = keyWindow }
        MenuKeys.keyWindow = { second.window }
        XCTAssertNil(runtime.keyTerminal())
        XCTAssertTrue(runtime.validate(try XCTUnwrap(runtime.menuSpec()).quit.id).enabled)

        XCTAssertFalse(controller.windowShouldClose(controller.window))
        waitUntil("the quit", quits, timeout: 2) { $0 > 0 }
        XCTAssertEqual(quits, 1, "the last window quits")
        XCTAssertEqual(runtime.windows.count, 1)
    }

    /// 关掉的窗口（红灯一路走到 CLOSE_WINDOW）连同它的 NSWindow 都放掉了，没有谁还拿着。
    func testAClosedWindowIsReleased() throws {
        let (runtime, _) = try open()
        defer { runtime.shutdown() }
        weak var closed: TerminalWindowController?
        weak var closedWindow: NSWindow?
        try autoreleasepool {
            let second = try XCTUnwrap(
                runtime.openWindow(contentSize: NSSize(width: 480, height: 320)))
            (closed, closedWindow) = (second, second.window)
            XCTAssertFalse(second.windowShouldClose(second.window))
        }
        _ = CFRunLoopRunInMode(.defaultMode, 0.1, false)
        XCTAssertEqual(runtime.windows.count, 1)
        XCTAssertNil(closed)
        XCTAssertNil(closedWindow)
    }

    /// NEW_WINDOW 排到下一轮以后 app 先 shutdown 了：下一轮不建窗口。
    func testANewWindowQueuedBeforeShutdownIsNotOpened() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        var presented: [NSWindow] = []
        runtime.present = { presented.append($0) }
        let keyWindow = MenuKeys.keyWindow
        defer { MenuKeys.keyWindow = keyWindow }
        MenuKeys.keyWindow = { controller.window }
        runtime.perform(try commandID(runtime, "New Window"), isRepeat: false)
        runtime.tick()
        runtime.shutdown()
        _ = CFRunLoopRunInMode(.defaultMode, 0.3, false)
        XCTAssertEqual(runtime.windows.count, 0)
        XCTAssertEqual(presented, [])
    }

    /// 发出 New Window 的窗口在下一轮之前关了：照样建出新窗口，错开摆在剩下那个窗口的右下方
    /// （从哪个窗口错开在下一轮才定）。
    func testANewWindowFromAWindowThatClosesFirstStillOpens() throws {
        let restore = try isolateShell()
        defer { restore() }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        var presented: [NSWindow] = []
        runtime.present = { presented.append($0) }
        let second = try XCTUnwrap(runtime.openWindow(contentSize: NSSize(width: 480, height: 320)))
        controller.window.setFrameTopLeftPoint(NSPoint(x: 200, y: 700))
        second.window.setFrameTopLeftPoint(NSPoint(x: 400, y: 600))
        let keyWindow = MenuKeys.keyWindow
        defer { MenuKeys.keyWindow = keyWindow }
        MenuKeys.keyWindow = { second.window }
        runtime.perform(try commandID(runtime, "New Window"), isRepeat: false)
        runtime.tick()
        XCTAssertEqual(runtime.windows.count, 2, "not during the dispatch")
        XCTAssertFalse(second.windowShouldClose(second.window))
        XCTAssertEqual(runtime.windows.count, 1)
        MenuKeys.keyWindow = { nil }
        waitUntil("the new window", runtime.windows.count, timeout: 5) { $0 != 1 }
        XCTAssertEqual(runtime.windows.count, 2)
        let opened = try XCTUnwrap(runtime.windows.last)
        XCTAssertFalse(opened === controller)
        XCTAssertNotNil(opened.handle)
        XCTAssertEqual(presented, [opened.window])
        XCTAssertGreaterThan(opened.window.frame.minX, controller.window.frame.minX)
        XCTAssertLessThan(opened.window.frame.minX, 400, "cascaded from the window that is left")
        XCTAssertLessThan(opened.window.frame.maxY, controller.window.frame.maxY)
    }

    /// silence 以后经真库复制：写进测试的剪贴板，用户的 general 不变。
    func testCopyingInATestLeavesTheUsersClipboardAlone() throws {
        // 不用 display link：屏幕文字的缓存靠画帧作废，显示器睡着时 display link 不出帧。
        let saved = TerminalWindowController.usesDisplayLink
        defer { TerminalWindowController.usesDisplayLink = saved }
        TerminalWindowController.usesDisplayLink = false
        let restore = try isolateShell()
        defer { restore() }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        runtime.terminate = {}
        let keyWindow = MenuKeys.keyWindow
        defer { MenuKeys.keyWindow = keyWindow }
        MenuKeys.keyWindow = { controller.window }
        guard !(Clipboard.host === NSPasteboard.general) else {
            return XCTFail("silenceForTests left the user's clipboard in place; not copying")
        }
        let general = NSPasteboard.general.changeCount
        controller.pushGeometry()
        runtime.start()
        waitUntil("the prompt", controller.view.screenText, timeout: 15, tick: { runtime.tick() }) {
            $0.contains(Self.prompt)
        }
        let before = Clipboard.host.changeCount
        runtime.perform(try commandID(runtime, "Select All"), isRepeat: false)
        runtime.perform(try commandID(runtime, "Copy"), isRepeat: false)
        waitUntil("the copy", Clipboard.host.changeCount, timeout: 5, tick: { runtime.tick() }) { $0 != before }
        XCTAssertTrue(
            Clipboard.host.string(forType: .string)?.contains(Self.prompt) ?? false, "copied into the test's board")
        XCTAssertEqual(NSPasteboard.general.changeCount, general, "the user's clipboard")
    }

    /// 手动跑的测量（macos-accessibility.md §7.2）：真库开 50 个 tab、按状态分组，Swift 每次重取 chrome
    /// 付的（a11yChrome()，chrome 没变时字节一样，只取不解码），以及只取、只解码的，各取 50 次里最快的。SOTTY_A11Y_BENCH 给一个文件路径（经 xcodebuild 时写成 TEST_RUNNER_SOTTY_A11Y_BENCH），结果
    /// 追加一行到那里（xctest 的 stdout 不进 xcodebuild 的输出），原样的 JSON 存到 <文件>.json。没给时跳过。
    func testChromeFetchAndDecodeCost() throws {
        guard let out = ProcessInfo.processInfo.environment["SOTTY_A11Y_BENCH"] else {
            throw XCTSkip("set SOTTY_A11Y_BENCH")
        }
        let saved = TerminalWindowController.usesDisplayLink
        defer { TerminalWindowController.usesDisplayLink = saved }
        TerminalWindowController.usesDisplayLink = false
        let restore = try isolateShell()
        defer { restore() }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        runtime.terminate = {}
        // 菜单命令发给 key window。
        let keyWindow = MenuKeys.keyWindow
        defer { MenuKeys.keyWindow = keyWindow }
        MenuKeys.keyWindow = { controller.window }
        controller.pushGeometry()
        runtime.start()
        waitUntil("the first tab", controller.tabs.tabs.count, tick: { runtime.tick() }) { $0 == 1 }
        let newTab = try commandID(runtime, "New Tab")
        for _ in 1..<50 { runtime.perform(newTab, isRepeat: false) }
        waitUntil("50 tabs", controller.tabs.tabs.count, timeout: 60, tick: { runtime.tick() }) { $0 == 50 }
        runtime.perform(try commandID(runtime, "By Status"), isRepeat: false)
        runtime.tick()
        _ = controller.drawFrame(0)
        let handle = try XCTUnwrap(controller.handle)
        let raw = { () -> Data in
            var json = sotty_string_s()
            XCTAssertTrue(sotty_window_a11y_chrome(handle, &json))
            defer { sotty_string_free(json) }
            return Clipboard.data(json)
        }
        let data = raw()
        let decoded = try XCTUnwrap(A11yChrome(json: data))
        XCTAssertEqual(decoded.items.filter { Int32($0.kind) == SOTTY_A11Y_ITEM_TAB }.count, 50)
        XCTAssertTrue(decoded.items.contains { Int32($0.kind) == SOTTY_A11Y_ITEM_GROUP })
        func best(_ body: () -> Void) -> Double {
            var best = UInt64.max
            for _ in 0..<50 {
                let t = DispatchTime.now().uptimeNanoseconds
                body()
                best = min(best, DispatchTime.now().uptimeNanoseconds - t)
            }
            return Double(best) / 1000
        }
        let both = best { _ = controller.a11yChrome() }
        let fetch = best { _ = raw() }
        let decode = best { _ = A11yChrome(json: data) }
        let serialization = best { _ = try? JSONSerialization.jsonObject(with: data) }
        let line = String(
            format: "a11yChrome (unchanged) %.1f us, fetch %.1f us, decode %.1f us, JSONSerialization %.1f us, %d bytes, %d items\n",
            both, fetch, decode, serialization, data.count, decoded.items.count)
        // 原样的 JSON 也存一份（<文件>.json），给 release 构建的解码比较用。
        try data.write(to: URL(fileURLWithPath: out + ".json"))
        let file = try FileHandle(forWritingTo: URL(fileURLWithPath: out))
        defer { try? file.close() }
        try file.seekToEnd()
        try file.write(contentsOf: Data(line.utf8))
    }

    /// 真库的 chrome：字节没变时 a11yChrome() 不再解码，返回上一份；开了新 tab，字节变了，才再解一次。
    func testUnchangedChromeIsNotDecodedAgain() throws {
        let saved = TerminalWindowController.usesDisplayLink
        defer { TerminalWindowController.usesDisplayLink = saved }
        TerminalWindowController.usesDisplayLink = false
        let restore = try isolateShell()
        defer { restore() }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        runtime.terminate = {}
        let keyWindow = MenuKeys.keyWindow
        defer { MenuKeys.keyWindow = keyWindow }
        MenuKeys.keyWindow = { controller.window }
        let decode = TerminalWindowController.decodeChrome
        defer { TerminalWindowController.decodeChrome = decode }
        var decoded = 0
        TerminalWindowController.decodeChrome = {
            decoded += 1
            return decode($0)
        }
        controller.pushGeometry()
        runtime.start()
        waitUntil("the first tab", controller.tabs.tabs.count, tick: { runtime.tick() }) { $0 == 1 }
        _ = controller.drawFrame(0)
        let first = try XCTUnwrap(controller.a11yChrome())
        XCTAssertEqual(decoded, 1)
        _ = controller.drawFrame(0)
        XCTAssertEqual(controller.a11yChrome(), first)
        XCTAssertEqual(controller.a11yChrome(), first)
        XCTAssertEqual(decoded, 1, "the same bytes are not decoded again")

        runtime.perform(try commandID(runtime, "New Tab"), isRepeat: false)
        waitUntil("a second tab", controller.tabs.tabs.count, tick: { runtime.tick() }) { $0 == 2 }
        _ = controller.drawFrame(0)
        let second = try XCTUnwrap(controller.a11yChrome())
        XCTAssertNotEqual(second, first)
        XCTAssertEqual(second.items.filter { Int32($0.kind) == SOTTY_A11Y_ITEM_TAB }.count, 2)
        XCTAssertEqual(decoded, 2)
        XCTAssertEqual(controller.a11yChrome(), second)
        XCTAssertEqual(decoded, 2)
    }

    /// VoiceOver 读的屏幕文字来自真库：等提示符时一直经缓存读，缓存不作废就永远是第一次取的那份；
    /// 画完一帧（drawFrame）、改完尺寸（resize 里 Rust 也画了一帧）都作废。不用 display link，显示器
    /// 睡着也照样出帧。
    func testVoiceOverReadsTheLibrarysScreen() throws {
        let saved = TerminalWindowController.usesDisplayLink
        defer { TerminalWindowController.usesDisplayLink = saved }
        TerminalWindowController.usesDisplayLink = false
        let restore = try isolateShell()
        defer { restore() }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        runtime.terminate = {}
        controller.pushGeometry()
        runtime.start()
        let view = controller.view
        waitUntil("the prompt in the accessibility value", view.screenText, timeout: 15) {
            $0.contains(Self.prompt)
        }
        XCTAssertEqual(view.accessibilityValue() as? String, view.screenText)
        XCTAssertNil(view.accessibilitySelectedText())

        // 快照和查询出自真库：插入点在提示符那一行，那一格有外框，外框中心的点落回插入点。
        let caret = view.accessibilitySelectedTextRange()
        XCTAssertEqual(caret.length, 0)
        XCTAssertLessThanOrEqual(caret.location, view.accessibilityNumberOfCharacters())
        let frame = view.accessibilityFrame(for: caret)
        XCTAssertGreaterThan(frame.width, 0)
        XCTAssertEqual(view.accessibilityRange(for: NSPoint(x: frame.midX, y: frame.midY)).location, caret.location)

        let stale = A11yScreen(A11yView(text: "stale", stamp: 0, cursor: nil, selection: nil))
        view.accessibilityScreen = stale
        _ = controller.drawFrame(0)
        XCTAssertNil(view.accessibilityScreen, "a frame clears the cache")
        view.accessibilityScreen = stale
        controller.resize(size: NSSize(width: 400, height: 300), scale: view.scale)
        XCTAssertNil(view.accessibilityScreen, "a resize draws a frame too")
    }

    /// 在 /private/tmp 下建一个假的 Sotty.app，可执行文件拷 binary（系统自带、已经签好名的程序）。
    /// 返回包和它的 CDHash。用完删 dir。
    func installedBundle(_ binary: String, version: String = "0.1.0") throws -> (URL, Data, URL) {
        let made = URL(fileURLWithPath: "/private/tmp").appendingPathComponent("sotty-rt-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: made, withIntermediateDirectories: false)
        let real = try XCTUnwrap(realpath(made.path, nil))
        defer { free(real) }
        let dir = URL(fileURLWithPath: String(cString: real))
        guard dir.path.hasPrefix("/private/tmp/") else {
            try? FileManager.default.removeItem(at: made)
            throw NSError(domain: "RuntimeTests", code: 1)
        }
        let app = dir.appendingPathComponent("Sotty.app")
        let macos = app.appendingPathComponent("Contents/MacOS")
        try FileManager.default.createDirectory(at: macos, withIntermediateDirectories: true)
        let plist: [String: Any] = ["CFBundleExecutable": "Sotty", "CFBundleShortVersionString": version]
        try PropertyListSerialization.data(fromPropertyList: plist, format: .xml, options: 0)
            .write(to: app.appendingPathComponent("Contents/Info.plist"))
        try FileManager.default.copyItem(
            at: URL(fileURLWithPath: binary), to: macos.appendingPathComponent("Sotty"))
        let own = try XCTUnwrap(BuildIdentity.onDisk(URL(fileURLWithPath: "/usr/bin/true")))
        return (app, own, dir)
    }

    /// 磁盘上的包换了：监视器报的结果交给 set_installed_version，只起一个；自己的 CDHash 取不到时不起。
    func testANewInstalledBuildReachesTheLibrary() throws {
        let (runtime, _) = try open()
        defer { runtime.shutdown() }
        var seen: [InstalledBuild] = []
        runtime.setInstalledVersion = { app, build in
            XCTAssertEqual(app, runtime.app)
            seen.append(build)
        }
        let (app, own, dir) = try installedBundle("/bin/ls")
        defer { try? FileManager.default.removeItem(at: dir) }

        XCTAssertFalse(runtime.watchInstalledBuild(bundle: app, own: nil, ownVersion: "0.1.0", settle: 0.05))
        RunLoop.main.run(until: Date(timeIntervalSinceNow: 0.2))
        XCTAssertEqual(seen, [], "no CDHash of its own: nothing to compare with")

        XCTAssertTrue(runtime.watchInstalledBuild(bundle: app, own: own, ownVersion: "0.1.0", settle: 0.05))
        waitUntil("the report at start", seen) { !$0.isEmpty }
        XCTAssertEqual(seen, [InstalledBuild(change: .newBuild, version: "0.1.0")])
        XCTAssertFalse(
            runtime.watchInstalledBuild(bundle: app, own: own, ownVersion: "0.1.0", settle: 0.05),
            "already watching")

        // 装回自己这个构建：same 也要报，Rust 才收起按钮。
        let stage = dir.appendingPathComponent("stage")
        try FileManager.default.createDirectory(at: stage, withIntermediateDirectories: false)
        let staged = stage.appendingPathComponent("Sotty.app")
        try FileManager.default.copyItem(at: app, to: staged)
        let exe = staged.appendingPathComponent("Contents/MacOS/Sotty")
        try FileManager.default.removeItem(at: exe)
        try FileManager.default.copyItem(at: URL(fileURLWithPath: "/usr/bin/true"), to: exe)
        try FileManager.default.moveItem(at: app, to: stage.appendingPathComponent("old.app"))
        try FileManager.default.moveItem(at: staged, to: app)
        waitUntil("same again", seen) { $0.count == 2 }
        XCTAssertEqual(seen.last, .same)
    }

    /// 用真库：报了新版本以后，侧栏的无障碍项里出现重启按钮（kind 5），tooltip 带着版本号；报 same 以后
    /// 按钮收起来。走的是 setInstalledVersion 的默认实现（withCString 交版本号）。
    func testTheRestartButtonFollowsTheInstalledBuild() throws {
        let saved = TerminalWindowController.usesDisplayLink
        defer { TerminalWindowController.usesDisplayLink = saved }
        TerminalWindowController.usesDisplayLink = false
        let restore = try isolateShell()
        defer { restore() }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        runtime.terminate = {}
        controller.pushGeometry()
        runtime.start()
        let app = try XCTUnwrap(runtime.app)
        func restart() -> A11yChrome.Item? {
            controller.a11yChrome()?.items.first { $0.kind == UInt8(SOTTY_A11Y_ITEM_RESTART) }
        }
        let tick = { _ = controller.drawFrame(0) }

        runtime.setInstalledVersion(app, InstalledBuild(change: .newVersion, version: "9.8.7"))
        waitUntil("the restart button", restart(), tick: tick) { $0 != nil }
        XCTAssertEqual(restart()?.label, "Restart Sotty")
        XCTAssertTrue(restart()?.help?.contains("9.8.7") == true, "\(String(describing: restart()?.help))")

        runtime.setInstalledVersion(app, .same)
        waitUntil("the button gone", restart(), tick: tick) { $0 == nil }
    }

    /// AGENT_NOTIFY 效果：发一条通知，带 tab、kind 和 tab 标题。标题在回调里拷下来
    /// （回调以后改掉原来的字节，通知不变）；kind 不认识的值当 blocked（sotty.h）。
    func testAnAgentNotifyEffectPostsANotice() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        var added: [UNNotificationRequest] = []
        runtime.notifications.authorization = { $0(.authorized) }
        runtime.notifications.add = { added.append($0) }
        func notify(tab: UInt64, kind: UInt8, title: String) {
            var bytes = Array(title.utf8)
            bytes.withUnsafeBufferPointer { buf in
                var effect = sotty_effect_s()
                effect.tag = SOTTY_EFFECT_AGENT_NOTIFY.rawValue
                effect.data.agent_notify = sotty_agent_notify_s(
                    tab: tab, kind: kind, title: sotty_string_s(ptr: buf.baseAddress, len: buf.count))
                XCTAssertTrue(controller.handle(effect: effect))
            }
            for i in bytes.indices { bytes[i] = UInt8(ascii: "x") }
        }
        notify(tab: 7, kind: UInt8(SOTTY_AGENT_NOTIFY_BLOCKED.rawValue), title: "claude ~/src")
        notify(tab: 8, kind: UInt8(SOTTY_AGENT_NOTIFY_DONE.rawValue), title: "codex")
        notify(tab: 9, kind: 200, title: "")

        XCTAssertEqual(added.map(\.identifier), ["agent-7", "agent-8", "agent-9"])
        XCTAssertEqual(added.map(\.content.title), ["claude ~/src", "codex", "Sotty"])
        XCTAssertEqual(
            added.map(\.content.body),
            ["The agent is waiting for you.", "The agent finished.", "The agent is waiting for you."])
        XCTAssertEqual(added.compactMap { AgentNotice.target($0.content.userInfo) }, [7, 8, 9])
    }

    /// TERM_NOTIFY 效果：发一条通知，标题、副标题、正文在回调里拷下来（回调以后改掉原来的字节，
    /// 通知不变）；空字符串（NULL）是空的；silent 不出声。
    func testATermNotifyEffectPostsANotice() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        var added: [UNNotificationRequest] = []
        runtime.notifications.authorization = { $0(.authorized) }
        runtime.notifications.add = { added.append($0) }
        func notify(tab: UInt64, title: String, subtitle: String, body: String, silent: Bool) {
            var bytes = [Array(title.utf8), Array(subtitle.utf8), Array(body.utf8)]
            func string(_ buf: UnsafeBufferPointer<UInt8>) -> sotty_string_s {
                buf.isEmpty ? sotty_string_s(ptr: nil, len: 0) : sotty_string_s(ptr: buf.baseAddress, len: buf.count)
            }
            bytes[0].withUnsafeBufferPointer { t in
                bytes[1].withUnsafeBufferPointer { s in
                    bytes[2].withUnsafeBufferPointer { b in
                        var effect = sotty_effect_s()
                        effect.tag = SOTTY_EFFECT_TERM_NOTIFY.rawValue
                        var notice = sotty_term_notify_s()
                        notice.tab = tab
                        notice.title = string(t)
                        notice.subtitle = string(s)
                        notice.body = string(b)
                        notice.silent = silent
                        withUnsafePointer(to: &notice) { ptr in
                            effect.data.term_notify = ptr
                            XCTAssertTrue(controller.handle(effect: effect))
                        }
                    }
                }
            }
            for k in bytes.indices {
                for i in bytes[k].indices { bytes[k][i] = UInt8(ascii: "x") }
            }
        }
        notify(tab: 7, title: "claude ~/src", subtitle: "Build", body: "Tests passed.", silent: false)
        notify(tab: 8, title: "", subtitle: "", body: "Done.", silent: true)

        XCTAssertEqual(added.map(\.identifier), ["agent-7", "agent-8"])
        XCTAssertEqual(added.map(\.content.title), ["claude ~/src", "Sotty"])
        XCTAssertEqual(added.map(\.content.subtitle), ["Build", ""])
        XCTAssertEqual(added.map(\.content.body), ["Tests passed.", "Done."])
        XCTAssertEqual(added.map { $0.content.sound == nil }, [false, true])
        XCTAssertEqual(added.compactMap { AgentNotice.target($0.content.userInfo) }, [7, 8])
    }

    /// 通知跟着 tab 走（真库；Drawn 的窗口也发 TABS_CHANGED）。点通知（openNotice）：Sotty 到前台，到各个
    /// 窗口的 tab 列表里找那个 tab，切过去，把那个窗口带到前面。tab 关了才清它的通知（下一轮）：关的
    /// 不是窗口里最后一个 tab 时 Rust 发 TABS_CHANGED，关的是最后一个时只发 CLOSE_WINDOW；关了以后点
    /// 只到前台。tab 拖进别的窗口以后点通知在 TabDropTests 的 testATornTabLandsWhereRustSays。
    func testNoticesFollowTheirTab() throws {
        let restore = try isolateShell()
        defer { restore() }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        runtime.terminate = {}
        var calls: [String] = []
        runtime.activate = { calls.append("activate") }
        runtime.present = { window in
            calls.append("present \(runtime.windows.firstIndex { $0.window === window } ?? -1)")
        }
        var removed: [[String]] = []
        runtime.notifications.authorization = { $0(.authorized) }
        runtime.notifications.removeDelivered = { removed.append($0) }
        let keyWindow = MenuKeys.keyWindow
        defer { MenuKeys.keyWindow = keyWindow }
        var key = controller.window
        MenuKeys.keyWindow = { key }
        controller.pushGeometry()
        runtime.start()
        waitUntil("the first tab", controller.tabs.tabs.count) { $0 == 1 }
        let first = try XCTUnwrap(controller.tabs.tabs.first).id
        runtime.perform(try commandID(runtime, "New Tab"), isRepeat: false)
        waitUntil("a second tab, active", (controller.tabs.tabs.count, controller.tabs.active),
            tick: { runtime.tick() }) { $0.0 == 2 && $0.1 != first }
        let second = try XCTUnwrap(controller.tabs.active)

        runtime.notifyAgent(tab: first, kind: .blocked, title: "first")
        runtime.notifyAgent(tab: second, kind: .done, title: "second")
        runtime.openNotice(tab: first)
        waitUntil("the first tab active", controller.tabs.active) { $0 == first }
        XCTAssertEqual(calls, ["activate", "present 0"])

        // 另一个窗口里的 tab：找到那个窗口。
        runtime.perform(try commandID(runtime, "New Window"), isRepeat: false)
        runtime.tick()
        waitUntil("the new window", runtime.windows.count, timeout: 5) { $0 == 2 }
        let other = try XCTUnwrap(runtime.windows.last)
        other.pushGeometry()
        waitUntil("a tab in the new window", other.tabs.tabs.count, tick: { runtime.tick() }) { $0 == 1 }
        let third = try XCTUnwrap(other.tabs.tabs.first).id
        runtime.notifyAgent(tab: third, kind: .done, title: "third")
        calls = []
        runtime.openNotice(tab: third)
        XCTAssertEqual(calls, ["activate", "present 1"])
        // 清不清在下一轮才定：等的是什么都没发生，转满这段时间。
        for _ in 0..<5 { _ = CFRunLoopRunInMode(.defaultMode, 0.05, false) }
        XCTAssertEqual(removed, [], "nothing closed yet")

        // 关第一个窗口的活动 tab（first，还剩 second）。
        runtime.perform(try commandID(runtime, "Close Tab"), isRepeat: false)
        waitUntil("first's notice cleared", removed, tick: { runtime.tick() }) {
            $0 == [[AgentNotice.identifier(first)]]
        }
        calls = []
        runtime.openNotice(tab: first)
        XCTAssertEqual(calls, ["activate"], "a closed tab only brings Sotty forward")

        // 关另一个窗口里唯一的 tab：窗口跟着关。
        key = other.window
        runtime.perform(try commandID(runtime, "Close Tab"), isRepeat: false)
        waitUntil("third's notice cleared", removed, tick: { runtime.tick() }) {
            $0 == [[AgentNotice.identifier(first)], [AgentNotice.identifier(third)]]
        }
        XCTAssertFalse(runtime.windows.contains { $0 === other }, "closing the last tab closed its window")
        calls = []
        runtime.openNotice(tab: second)
        XCTAssertEqual(calls, ["activate", "present 0"], "second is still open")
    }

    /// 右键菜单和改名接上真库：在 Rust 画的 tab 上右键，Rust 发 POPUP_MENU，
    /// 下一轮弹在终端 view 上按下的地方（popUp 换成记录，不真的弹）；选 Rename Tab，Rust 发
    /// BEGIN_INLINE_EDIT，view 上叠一个输入框；打字、回车提交，经 sotty_inline_edit_ended 回到 Rust，
    /// TABS_CHANGED 带回新标题。终端区的右键同样弹在按下的地方。等的都是 TABS_CHANGED、输入框
    /// 这些结果，不比较预填的标题：shell 起来以后标题会变。
    func testTabMenusAndRenameReachTheLibrary() throws {
        let restore = try isolateShell()
        defer { restore() }
        let config = dir.appendingPathComponent("config/config.toml")
        try (String(contentsOf: config, encoding: .utf8) + "[window]\ntab_position = \"top\"\n")
            .write(to: config, atomically: true, encoding: .utf8)
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        runtime.terminate = {}
        var popUps: [(menu: NSMenu, point: NSPoint, view: NSView)] = []
        controller.popUp = { popUps.append(($0, $1, $2)) }
        let view = controller.view
        controller.pushGeometry()
        runtime.start()
        waitUntil("the first tab", controller.tabs.tabs.count, tick: { runtime.tick() }) { $0 == 1 }

        /// 在 view 里 (x, y)（原点在左上角）右键。mouseEvent 给不了按键号（总是 0，算左键）：经 CGEvent
        /// 改成右键再转回来。只在进程里建，不投递。
        func rightClick(x: CGFloat, y: CGFloat) throws {
            let inside = NSPoint(x: x, y: view.bounds.height - y)
            for type in [NSEvent.EventType.rightMouseDown, .rightMouseUp] {
                let made = try XCTUnwrap(
                    NSEvent.mouseEvent(
                        with: type, location: view.convert(inside, to: nil), modifierFlags: [],
                        timestamp: 0, windowNumber: controller.window.windowNumber, context: nil,
                        eventNumber: 0, clickCount: 1, pressure: 1))
                let cg = try XCTUnwrap(made.cgEvent)
                cg.setIntegerValueField(.mouseEventButtonNumber, value: 1)
                let event = try XCTUnwrap(NSEvent(cgEvent: cg))
                XCTAssertEqual(event.buttonNumber, 1)
                if type == .rightMouseDown { view.rightMouseDown(with: event) } else { view.rightMouseUp(with: event) }
            }
        }
        func renameItem(_ menu: NSMenu) -> Int? { menu.items.firstIndex { $0.title.hasPrefix("Rename Tab") } }

        // tab 画在顶上那一条：从红绿灯右边往右找，右键到弹出带 Rename Tab 的菜单为止。
        let titlebar = controller.titlebarMetrics()
        var x = CGFloat(titlebar.buttons.x + titlebar.buttons.w) + 8
        var tabMenu: (menu: NSMenu, point: NSPoint, view: NSView)?
        while tabMenu == nil, x < view.bounds.width {
            let count = popUps.count
            try rightClick(x: x, y: 12)
            waitUntil("a menu at \(x)", popUps.count, tick: { runtime.tick() }) { $0 == count + 1 }
            if let last = popUps.last, renameItem(last.menu) != nil { tabMenu = last }
            x += 24
        }
        let menu = try XCTUnwrap(tabMenu, "a tab in the top strip")
        XCTAssertTrue(menu.view === view)
        XCTAssertEqual(menu.point.y, view.bounds.height - 12, accuracy: 1)
        // 和用户选了这一项一样。
        menu.menu.performActionForItem(at: try XCTUnwrap(renameItem(menu.menu)))
        func field() -> NSTextField? { view.subviews.compactMap { $0 as? NSTextField }.first }
        waitUntil("editing the tab", field() != nil, tick: { runtime.tick() }) { $0 }
        XCTAssertFalse(field()?.stringValue.isEmpty ?? true, "prefilled with the title")
        for (chars, code) in [("x", UInt16(7)), ("\r", InlineFieldTests.returnKey)] {
            controller.window.sendEvent(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                    windowNumber: controller.window.windowNumber, context: nil, characters: chars,
                    charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code)!)
        }
        XCTAssertNil(field(), "Return ends the edit")
        waitUntil("the new title", controller.tabs.tabs.first?.title, tick: { runtime.tick() }) { $0 == "x" }

        // 终端区的右键：弹在终端 view 上按下的地方。
        let count = popUps.count
        try rightClick(x: view.bounds.midX, y: view.bounds.midY)
        waitUntil("the terminal menu", popUps.count, tick: { runtime.tick() }) { $0 == count + 1 }
        XCTAssertTrue(popUps.last?.view === view)
        XCTAssertEqual(popUps.last?.point.x ?? 0, view.bounds.midX, accuracy: 1)
        XCTAssertEqual(popUps.last?.point.y ?? 0, view.bounds.midY, accuracy: 1)
        XCTAssertNil(popUps.last.flatMap { renameItem($0.menu) }, "not the tab menu")
    }

    /// wgpu 画的就是 makeBackingLayer 建的那个 CAMetalLayer：不透明背景时它是 opaque（合成器可以跳过
    /// 混合），透明背景时不是。Rust 侧 surface_layer.rs 测了各种切换，这里只看 Swift 交过去的 layer。
    func testTheMetalLayerIsOpaqueOnlyWithAnOpaqueBackground() throws {
        let config = dir.appendingPathComponent("config")
        try FileManager.default.createDirectory(at: config, withIntermediateDirectories: true)
        // CAMetalLayer 的 isOpaque 默认就是 true（SDK 的 CAMetalLayer.h），起区分作用的是 0.8 那一半，
        // 不能删。
        for (opacity, opaque) in [("1.0", true), ("0.8", false)] {
            try "[window]\nbackground_opacity = \(opacity)\n"
                .write(to: config.appendingPathComponent("config.toml"), atomically: true, encoding: .utf8)
            let (runtime, controller) = try open()
            defer { runtime.shutdown() }
            controller.pushGeometry()
            for _ in 0..<3 {
                _ = controller.drawFrame(0)
                runtime.tick()
            }
            XCTAssertEqual(controller.view.metalLayer.isOpaque, opaque, "background_opacity = \(opacity)")
        }
    }

    /// 标题栏几何在每次 resize 之前推（sotty.h：set_titlebar 在 resize 之前，第一次定下网格），推的就是
    /// titlebarMetrics。全屏：动画开始（WillEnter）时不推，进去以后（DidEnter）才推，几何这时才对，
    /// fullscreen 为 true；出来以后再推。进出失败时按现在的状态重推。全屏换成假的：不显示的窗口进不去。
    func testTheTitlebarIsPushedBeforeEveryResize() throws {
        let saved = (TerminalWindowController.setTitlebar, TerminalWindowController.isFullScreen)
        defer { (TerminalWindowController.setTitlebar, TerminalWindowController.isFullScreen) = saved }
        var pushes: [sotty_titlebar_s] = []
        TerminalWindowController.setTitlebar = {
            pushes.append($1)
            saved.0($0, $1)
        }
        var fullScreen = false
        TerminalWindowController.isFullScreen = { _ in fullScreen }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        let window = controller.window
        pushes = []
        controller.resize(size: NSSize(width: 500, height: 300), scale: 2)
        controller.resize(size: NSSize(width: 520, height: 300), scale: 2)
        XCTAssertEqual(pushes.count, 2, "before every resize")
        let metrics = controller.titlebarMetrics()
        XCTAssertGreaterThan(metrics.height, 0, "the transparent titlebar covers the view")
        XCTAssertTrue(metrics.has_buttons)
        for push in pushes {
            XCTAssertEqual(push.height, metrics.height)
            XCTAssertEqual(push.has_buttons, metrics.has_buttons)
            XCTAssertEqual(push.buttons.x, metrics.buttons.x)
            XCTAssertEqual(push.buttons.w, metrics.buttons.w)
            XCTAssertFalse(push.fullscreen)
        }

        pushes = []
        func note(_ name: Notification.Name) -> Notification { Notification(name: name, object: window) }
        (controller as NSWindowDelegate).windowWillEnterFullScreen?(note(NSWindow.willEnterFullScreenNotification))
        XCTAssertEqual(pushes.count, 0, "not while the animation starts")
        fullScreen = true
        controller.windowDidEnterFullScreen(note(NSWindow.didEnterFullScreenNotification))
        fullScreen = false
        controller.windowDidExitFullScreen(note(NSWindow.didExitFullScreenNotification))
        controller.windowDidFailToEnterFullScreen(window)
        fullScreen = true
        controller.windowDidFailToExitFullScreen(window)
        XCTAssertEqual(pushes.map(\.fullscreen), [true, false, false, true])
    }

    /// 透明背景加模糊：进去以后（windowDidEnterFullScreen）才报全屏，Rust 退回不透明、撤掉模糊；动画
    /// 开始时（WillEnter）还透明。出来、进出失败时按现在的状态重推。全屏换成假的。
    func testAWindowTurnsOpaqueInFullScreen() throws {
        let config = dir.appendingPathComponent("config")
        try FileManager.default.createDirectory(at: config, withIntermediateDirectories: true)
        try "[window]\nbackground_opacity = 0.8\nbackground_blur = true\n"
            .write(to: config.appendingPathComponent("config.toml"), atomically: true, encoding: .utf8)
        let saved = TerminalWindowController.isFullScreen
        defer { TerminalWindowController.isFullScreen = saved }
        var fullScreen = false
        TerminalWindowController.isFullScreen = { _ in fullScreen }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        let window = controller.window
        // 退回不透明分两帧切（sotty-render.md §7.6），多画几帧。
        let frames = {
            for _ in 0..<3 {
                _ = controller.drawFrame(0)
                runtime.tick()
            }
        }
        func note(_ name: Notification.Name) -> Notification { Notification(name: name, object: window) }
        controller.pushGeometry()
        frames()
        XCTAssertFalse(window.isOpaque)
        XCTAssertTrue(controller.container.isBlurred)

        (controller as NSWindowDelegate).windowWillEnterFullScreen?(note(NSWindow.willEnterFullScreenNotification))
        frames()
        XCTAssertFalse(window.isOpaque, "waits for DidEnter")
        fullScreen = true
        controller.windowDidEnterFullScreen(note(NSWindow.didEnterFullScreenNotification))
        frames()
        XCTAssertTrue(window.isOpaque)
        XCTAssertFalse(controller.container.isBlurred)

        fullScreen = false
        controller.windowDidExitFullScreen(note(NSWindow.didExitFullScreenNotification))
        frames()
        XCTAssertFalse(window.isOpaque)
        XCTAssertTrue(controller.container.isBlurred)

        // 出全屏失败：还在全屏里，按它重推。
        fullScreen = true
        controller.windowDidFailToExitFullScreen(window)
        frames()
        XCTAssertTrue(window.isOpaque)
        fullScreen = false
        controller.windowDidFailToEnterFullScreen(window)
        frames()
        XCTAssertFalse(window.isOpaque)
        XCTAssertTrue(controller.container.isBlurred)
    }

    // MARK: 拖放

    /// 路径数组和文字交给真库，Rust 当场拷走。没开 tab（没有 pane），Rust 什么都不粘、返回 false；
    /// 这里看的是 C 数组和字符串的生命周期对不对（debug 构建的 Rust 读坏指针会崩），以及超过上限、
    /// 太长的路径照样交得过去。
    func testDropsReachTheLibrary() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        let at = CGPoint(x: 10, y: 10)
        XCTAssertFalse(controller.dropFiles([URL(fileURLWithPath: "/tmp/a b"), URL(fileURLWithPath: "/tmp/a\nb")], at: at))
        XCTAssertFalse(controller.dropFiles((0..<1100).map { URL(fileURLWithPath: "/tmp/\($0)") }, at: at))
        XCTAssertFalse(controller.dropFiles([URL(fileURLWithPath: "/" + String(repeating: "x", count: 1100))], at: at))
        XCTAssertFalse(controller.dropFiles([], at: .zero))
        XCTAssertFalse(controller.dropText("echo dropped\n", at: at))
        runtime.tick()
        XCTAssertEqual(runtime.windows.count, 1)
    }

    /// 交给 Rust 的路径数组：个数、顺序、每个路径的字节（空格、换行、中文原样交，超过上限的也照交，
    /// 由 Rust 拒收）。换掉 C 函数读回数组，Rust 那边由 sotty-ffi 的测试开 tab 验证。
    func testDropsHandTheLibraryEveryPath() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        let original = TerminalWindowController.dropFilesC
        defer { TerminalWindowController.dropFilesC = original }
        var calls: [(win: sotty_window_t, at: CGPoint, paths: [[UInt8]])] = []
        TerminalWindowController.dropFilesC = { win, x, y, paths, count in
            let bytes = (0..<count).map { i -> [UInt8] in
                guard let p = paths?[i] else { return [] }
                return UnsafeRawBufferPointer(start: p, count: strlen(p)).map { $0 }
            }
            calls.append((win, CGPoint(x: x, y: y), bytes))
            return true
        }
        let paths = ["/tmp/a b", "/tmp/a\nb", "/tmp/测试"]
        XCTAssertTrue(controller.dropFiles(paths.map { URL(fileURLWithPath: $0) }, at: CGPoint(x: 10, y: 20)))
        XCTAssertTrue(controller.dropFiles((0..<1100).map { URL(fileURLWithPath: "/tmp/\($0)") }, at: .zero))
        XCTAssertEqual(calls.count, 2)
        XCTAssertEqual(calls.first?.win, controller.handle)
        XCTAssertEqual(calls.first?.at, CGPoint(x: 10, y: 20))
        XCTAssertEqual(calls.first?.paths, paths.map { Array($0.utf8) })
        XCTAssertEqual(calls.last?.paths.count, 1100)
        XCTAssertEqual(calls.last?.paths.last, Array("/tmp/1099".utf8))
    }
}
