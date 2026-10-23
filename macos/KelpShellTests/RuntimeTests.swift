// 链接真的 libkelp_ffi.a：建 app 和窗口，按键和改尺寸走到 Rust 里。配置和状态文件都在临时目录，
// 除了空闲测试都不调 kelp_app_start（不开 tab、不建命令行目录和 socket）；空闲测试开一个真的 zsh，
// rc 和历史文件都换到临时目录（isolateShell）。窗口只建不显示。

import AppKit
import CKelp
import UserNotifications
import XCTest

@testable import KelpShell

@MainActor
final class RuntimeTests: XCTestCase {
    var dir: URL!
    /// isolateShell 设的资源目录，open() 用它。
    var resourcesDir: URL?

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("kelp-runtime-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    }

    override func tearDown() async throws {
        try? FileManager.default.removeItem(at: dir)
    }

    func testTheLibraryMatchesTheHeader() {
        XCTAssertEqual(kelp_abi_version(), UInt32(KELP_ABI_VERSION))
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
        // kelp_window_new 返回前已经派发了背景色：窗口背景不再是系统默认的。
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
        var request = kelp_effect_s()
        request.tag = KELP_EFFECT_REQUEST_FRAME.rawValue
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
        var request = kelp_effect_s()
        request.tag = KELP_EFFECT_REQUEST_FRAME.rawValue
        // kelp_window_frame 返回 true（侧栏还在滑）时接着在下一轮画，返回 false 就停。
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
        var calls: [(win: kelp_window_t, active: Bool)] = []
        TerminalWindowController.liveResizeC = { calls.append(($0, $1)) }
        controller.windowDidEndLiveResize(
            Notification(name: NSWindow.didEndLiveResizeNotification, object: controller.window))
        XCTAssertEqual(calls.count, 1)
        XCTAssertEqual(calls.first?.win, controller.handle)
        XCTAssertEqual(calls.first?.active, false)
    }

    /// 空闲的 tab 不出帧，主线程也几乎不占 CPU：下一轮 run loop 和 display link 两种画法各跑一遍，
    /// tab 里是真的 zsh。窗口不显示，view 的 display link 不回调，所以换成 NSScreen 的：有真的
    /// vsync，没事也要帧就会真的画出来。抓的是"没事也在转"：tick 的定时器停不下来、下一轮画帧或
    /// display link 停不下来。没有 vsync（显示器睡眠、锁屏）时 display link 那一遍跳过。
    func testAnIdleTabCostsNothingInEitherFramePath() throws {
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
        for link in [false, true] {
            if link { try requireVsync(on: screen) }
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
            var request = kelp_effect_s()
            request.tag = KELP_EFFECT_REQUEST_FRAME.rawValue
            XCTAssertTrue(controller.handle(effect: request))
            waitUntil("display link \(link): the requested frame", frames, timeout: 2, step: 0.01, once: true) {
                $0 > 0
            }
            _ = CFRunLoopRunInMode(.defaultMode, 0.1, false)
            let drawn = frames
            _ = CFRunLoopRunInMode(.defaultMode, 0.3, false)
            XCTAssertEqual(frames, drawn, "display link \(link): kept drawing after the request")
        }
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
    static let prompt = "kelp-idle>"

    /// 上一帧画出来的屏幕上最后一行非空的文字（行尾空格已去掉）。不写日志。
    func lastVisibleLine(_ controller: TerminalWindowController) -> String? {
        guard let win = controller.handle else { return nil }
        let s = kelp_window_visible_text(win)
        defer { kelp_string_free(s) }
        guard let ptr = s.ptr, s.len > 0 else { return nil }
        let text = String(decoding: UnsafeBufferPointer(start: ptr, count: s.len), as: UTF8.self)
        return text.split(separator: "\n").last.map(String.init)
    }

    /// 这个线程用掉的 CPU 时间，毫秒。
    func threadCPU() -> Double {
        Double(clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID)) / 1e6
    }

    /// kelp_app_start 开的 tab 跑真的 zsh。返回恢复环境变量的闭包。open() 之后用这里的资源目录。
    /// - Kelp 自己：HOME、TMPDIR 换到临时目录，配置和状态目录由 open() 指过去。
    /// - tab 里的 zsh：macOS 上默认 shell 经 /usr/bin/login -flp 启动，login 会把 HOME 改回 passwd
    ///   里的真实目录。所以不读用户的 rc、不写用户的历史，靠的不是 HOME，而是 ZDOTDIR：
    ///   - Kelp 把 ZDOTDIR 指到资源目录，那里放的是假 .zshrc（光标不闪）；
    ///   - 假 .zshrc 记下 HISTFILE（/etc/zshrc 设成 ${ZDOTDIR:-$HOME}/.zsh_history），测试断言它在
    ///     临时目录下（assertHistoryIsOurs），然后 unset，这个 zsh 不存历史；
    ///   - 进程的 ZDOTDIR 也指到临时目录里的一份兜底 rc：Kelp 的 ZDOTDIR 要是丢了，zsh 读到的是它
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
    /// shell。结果写进日志（NSLog），设了 KELP_KEYLAT_OUT 时另写一份 JSON。
    /// 出帧：默认和产品一样走 display link，换成 NSScreen 的（窗口隐藏时 view 的不回调，同空闲测试），
    /// 没有 vsync 时跳过；KELP_KEYLAT_FRAMES=runloop 走下一轮 run loop 画。
    func testKeyLatencyFromSendEventToTheTerminal() throws {
        try XCTSkipUnless(
            KeyLatency.enabled, "set KELP_KEYLAT=1 (TEST_RUNNER_KELP_KEYLAT=1 through xcodebuild)")
        let link = KeyLatency.env["KELP_KEYLAT_FRAMES"] != "runloop"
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
        let count = max(1, Int(KeyLatency.env["KELP_KEYLAT_N"] ?? "") ?? 1000)
        let gap = (Double(KeyLatency.env["KELP_KEYLAT_GAP_MS"] ?? "") ?? 10) / 1e3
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
        if let out = KeyLatency.env["KELP_KEYLAT_OUT"] {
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
            var effect = kelp_effect_s()
            effect.tag = UInt32(KELP_EFFECT_REPLY_TERMINATE.rawValue)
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
    /// （kelp_window_*），没有 key window 时走 app：窗口的命令灰掉，app 的照常。⌘Q 走命令：Rust 在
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
        for case let .command(id, title, _, _) in spec.appItems + spec.menus.flatMap(\.items) {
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
        for case let .command(id, title, _, _) in spec.menus.flatMap(\.items) where title == "New Tab" {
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

    /// 菜单项的编号，按标题找。
    func commandID(_ runtime: Runtime, _ title: String) throws -> UInt32 {
        let spec = try XCTUnwrap(runtime.menuSpec())
        var found: UInt32?
        for case let .command(id, name, _, _) in spec.appItems + spec.menus.flatMap(\.items)
        where name == title {
            found = id
        }
        return try XCTUnwrap(found, "no \(title) in the menu spec")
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

    /// kelp_window_new 返回 NULL：那个还没显示的窗口关掉（detach），不进列表，不显示。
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

    // MARK: pane 拖进 tab（4a-6）

    /// 真库，Native：分屏以后指针移到 pane 顶边的抓手上，光标变成张开的手；按下时 Rust 发
    /// BEGIN_PANE_DRAG，Swift 用这次按下开拖动会话（换掉了，不真的拖）：pasteboard 里是 pane 编号，
    /// 来源是这个窗口，图像在指针下面。拖动结束时报一次移动，光标回到箭头。放到同一个窗口的 tab
    /// 条上：pane 变成新 tab，窗口不用再成为 key；放到另一个窗口：那个窗口成为 key。最后一个 pane
    /// 也挪走以后原来的窗口空了，收到 CLOSE_WINDOW 关掉；这之后拖动才结束也不出事。
    func testAPaneDraggedOntoATabStripBecomesATab() throws {
        let restore = try isolateShell()
        defer { restore() }
        let preferred = WindowChrome.preferred
        defer { WindowChrome.preferred = preferred }
        WindowChrome.preferred = .native
        let (runtime, a) = try open()
        defer { runtime.shutdown() }
        var presented: [NSWindow] = []
        runtime.present = { presented.append($0) }
        let saved = (
            TerminalWindowController.currentEvent, TerminalWindowController.beginDraggingSession,
            TerminalWindowController.windowNumberAt
        )
        defer {
            (
                TerminalWindowController.currentEvent, TerminalWindowController.beginDraggingSession,
                TerminalWindowController.windowNumberAt
            ) = saved
        }
        // 落点最上面的窗口：默认是 a，测试盖住它的情况时换成别的号。
        var top: Int?
        TerminalWindowController.windowNumberAt = { _ in top ?? a.window.windowNumber }
        var press: NSEvent?
        var stray: NSEvent?
        TerminalWindowController.currentEvent = { stray ?? press }
        var drags: [(items: [NSDraggingItem], event: NSEvent, source: NSDraggingSource)] = []
        TerminalWindowController.beginDraggingSession = { _, items, event, source in
            drags.append((items, event, source))
            return true
        }
        a.pushGeometry()
        runtime.start()
        let keyWindow = MenuKeys.keyWindow
        defer { MenuKeys.keyWindow = keyWindow }
        MenuKeys.keyWindow = { a.window }
        let split = try commandID(runtime, "Split Right")
        waitUntil("Split Right to be enabled", runtime.validate(split).enabled, tick: { runtime.tick() }) { $0 }
        runtime.perform(split, isRepeat: false)

        // 在 x 处 pane 顶边的抓手上按下再松开，返回拖动会话里的 pane 编号。
        let size = a.view.bounds.size
        func grab(_ x: CGFloat) -> UInt64? {
            drags = []
            a.mouseMove(at: CGPoint(x: x, y: size.height / 2), mods: 0)
            a.mouseMove(at: CGPoint(x: x, y: 2), mods: 0)
            press = NSEvent.mouseEvent(
                with: .leftMouseDown, location: a.view.convert(NSPoint(x: x, y: size.height - 2), to: nil),
                modifierFlags: [], timestamp: 0, windowNumber: a.window.windowNumber, context: nil,
                eventNumber: 0, clickCount: 1, pressure: 1)
            a.mouseButton(press: true, button: 0, mods: 0, at: CGPoint(x: x, y: 2), clickCount: 1)
            a.mouseButton(press: false, button: 0, mods: 0, at: CGPoint(x: x, y: 2), clickCount: 1)
            let item = drags.first?.items.first?.item as? NSPasteboardItem
            return item?.string(forType: PaneDrag.type).flatMap { UInt64($0) }
        }
        waitUntil("a grip on the right pane", grab(size.width * 3 / 4), tick: { runtime.tick() }) { $0 != nil }
        let right = try XCTUnwrap(grab(size.width * 3 / 4), "no grip on the right pane")
        XCTAssertTrue(runtime.dragSource === a, "kept until the drag ends")
        XCTAssertEqual(NSCursor.current, NSCursor.openHand)
        let drag = try XCTUnwrap(drags.first)
        XCTAssertEqual(drag.items.count, 1)
        XCTAssertTrue(drag.event === press)
        XCTAssertTrue(drag.source === a)
        XCTAssertEqual(
            drag.items[0].draggingFrame.midX, size.width * 3 / 4, accuracy: 0.5, "under the pointer")
        // 当前事件不是这个窗口里的左键按下：不开拖动会话。
        runtime.dragSource = nil
        for (type, number) in [
            (NSEvent.EventType.leftMouseDown, 0), (.rightMouseDown, a.window.windowNumber),
        ] {
            stray = NSEvent.mouseEvent(
                with: type, location: press?.locationInWindow ?? .zero, modifierFlags: [],
                timestamp: 0, windowNumber: number, context: nil, eventNumber: 0, clickCount: 1,
                pressure: 1)
            XCTAssertNil(grab(size.width * 3 / 4), "\(type) in window \(number)")
        }
        stray = nil
        XCTAssertNil(runtime.dragSource)
        let left = try XCTUnwrap(grab(size.width / 4), "no grip on the left pane")
        XCTAssertNotEqual(left, right)
        XCTAssertEqual(TerminalWindowController.dragOperations(.withinApplication), .move)
        XCTAssertEqual(TerminalWindowController.dragOperations(.outsideApplication), [])
        // 拖动结束时在 view 里：按那一点报移动。落在分隔线上，光标是左右拖的。
        // view 里 (x, y) 的屏幕坐标，y 从顶边往下量。按现在的 bounds 翻：Native 的标题栏布好以后
        // view 比开头量的 size 矮。
        func screen(_ x: CGFloat, _ y: CGFloat) -> NSPoint {
            let point = NSPoint(x: x, y: a.view.bounds.height - y)
            return a.window.convertPoint(toScreen: a.view.convert(point, to: nil))
        }
        a.dragEnded(at: screen(size.width / 2, size.height / 2))
        XCTAssertEqual(NSCursor.current, NSCursor.resizeLeftRight, "a move to the divider")
        XCTAssertNil(runtime.dragSource, "let go when the drag ends")
        // 同一点上面盖着别的窗口：报离开，不按 a 的分隔线改光标。
        _ = grab(size.width / 4)
        top = a.window.windowNumber + 1
        a.dragEnded(at: screen(size.width / 2, size.height / 2))
        XCTAssertEqual(NSCursor.current, NSCursor.arrow, "covered by another window")
        top = nil
        // 盖着的是另一个终端窗口 b：a 报离开，b 按那一点报移动。落在 b 的分隔线上，光标当场是
        // 左右拖的。
        let b = try XCTUnwrap(runtime.openWindow(contentSize: NSSize(width: 480, height: 320)))
        b.pushGeometry()
        MenuKeys.keyWindow = { b.window }
        waitUntil("Split Right to be enabled", runtime.validate(split).enabled, tick: { runtime.tick() }) { $0 }
        runtime.perform(split, isRepeat: false)
        MenuKeys.keyWindow = { a.window }
        let bDivider = CGPoint(x: b.view.bounds.midX, y: b.view.bounds.midY)
        // 报一次移动就够：分屏在这次移动之后才布好时，Rust 每帧按停着的指针重算光标（3d1f1dc7）。
        b.mouseMove(at: bDivider, mods: 0)
        waitUntil("the resize cursor on b's divider", NSCursor.current, tick: { runtime.tick() }) {
            $0 == NSCursor.resizeLeftRight
        }
        b.mouseExit()
        _ = grab(size.width / 4)
        top = b.window.windowNumber
        a.dragEnded(
            at: b.window.convertPoint(toScreen: b.view.convert(bDivider, to: nil)))
        XCTAssertEqual(NSCursor.current, NSCursor.resizeLeftRight, "the move goes to b")
        top = nil
        // 在 view 顶边上面 2 pt 结束：在 view 外，报离开。报移动的话 Rust 还算在抓手上（命中区
        // 伸出顶边 3 pt），光标停在张开的手上。
        _ = grab(size.width / 4)
        a.dragEnded(at: screen(size.width / 4, -2))
        XCTAssertEqual(NSCursor.current, NSCursor.arrow, "an exit just above the grip")
        // 不在 view 里：报离开，光标回到箭头。
        _ = grab(size.width / 4)
        XCTAssertEqual(NSCursor.current, NSCursor.openHand)
        a.dragEnded(at: screen(-50, size.height / 2))
        XCTAssertEqual(NSCursor.current, NSCursor.arrow, "an exit")
        let middle = screen(size.width / 4, size.height / 2)
        // 拖着左边的 pane 时，窗口被拆空关掉（见最后）。
        _ = grab(size.width / 4)

        // 同一个窗口：右边的 pane 放到 tab 条最后，变成第二个 tab。
        let chrome = try XCTUnwrap(a.chromeController)
        XCTAssertEqual(chrome.tabs.tabs.count, 1)
        a.tabActions.movePane(right, 1, a.window)
        XCTAssertEqual(chrome.tabs.tabs.count, 2)
        XCTAssertEqual(presented, [])

        // 别的窗口：b 成为 key。a 的两个 pane 都挪走以后 a 空了，关掉。
        b.tabActions.movePane(left, 0, a.window)
        XCTAssertEqual(presented, [b.window])
        XCTAssertNotNil(a.handle)
        b.tabActions.movePane(right, 99, a.window)
        XCTAssertEqual(presented, [b.window, b.window])
        XCTAssertNil(a.handle, "a got CLOSE_WINDOW")
        XCTAssertFalse(runtime.windows.contains { $0 === a })
        XCTAssertGreaterThanOrEqual(b.chromeController?.tabs.tabs.count ?? 0, 2, "both panes are tabs in b")
        XCTAssertTrue(runtime.dragSource === a, "kept after its window closed")
        a.dragEnded(at: middle)
        XCTAssertNil(runtime.dragSource)
    }

    /// ABI 13 接真库（Native）：tab 在同一个窗口里排序（活动 tab 不变，不设 key）、拖进另一个窗口
    /// （成为那里的活动 tab，那个窗口设成 key）、拖出所有窗口开新窗口（按落点摆、大小照源窗口，
    /// 设成 key）；按 Esc 取消、放下了、落在终端窗口里都不开。源窗口被拖空关掉以后拖动才结束也不出事。
    /// 不真的拖：直接调 tabActions 和拖动开始、结束的处理。
    func testATabMovesBetweenWindowsAndOutToANewOne() throws {
        let screen = try XCTUnwrap(NSScreen.screens.first, "needs a screen to place the new window")
        let restore = try isolateShell()
        defer { restore() }
        let preferred = WindowChrome.preferred
        defer { WindowChrome.preferred = preferred }
        WindowChrome.preferred = .native
        let (runtime, a) = try open()
        defer { runtime.shutdown() }
        var presented: [NSWindow] = []
        runtime.present = { presented.append($0) }
        let saved = (
            TerminalWindowController.currentEvent, TerminalWindowController.windowNumberAt,
            TerminalWindowController.isOnScreen, TerminalWindowController.topWindowOwner
        )
        defer {
            (
                TerminalWindowController.currentEvent, TerminalWindowController.windowNumberAt,
                TerminalWindowController.isOnScreen, TerminalWindowController.topWindowOwner
            ) = saved
        }
        var current: NSEvent?
        TerminalWindowController.currentEvent = { current }
        // 落点上最上面的窗口号（拖动结束时补报指针用）和它的进程号：0、nil 是桌面。
        var top = 0
        TerminalWindowController.windowNumberAt = { _ in top }
        var owner = TerminalWindowController.TopWindow.nothing
        TerminalWindowController.topWindowOwner = { _ in owner }
        var onScreen: [NSWindow] = []
        TerminalWindowController.isOnScreen = { window in onScreen.contains { $0 === window } }
        a.pushGeometry()
        runtime.start()
        func ids(_ controller: TerminalWindowController) -> [UInt64] {
            controller.chromeController?.tabs.tabs.map(\.id) ?? []
        }
        waitUntil("a's first tab", ids(a), tick: { runtime.tick() }) { $0.count == 1 }
        a.tabActions.new()
        a.tabActions.new()
        waitUntil("three tabs in a", ids(a), tick: { runtime.tick() }) { $0.count == 3 }
        let first = ids(a)
        XCTAssertEqual(first.count, 3)
        let (t1, t2, t3) = (first[0], first[1], first[2])

        // 同一个窗口：t1 放到最后（按挪之前的快照，3 是最后）。
        let active = a.chromeController?.tabs.active
        a.tabActions.moveTab(t1, 3)
        waitUntil("t1 at the end", ids(a), tick: { runtime.tick() }) { $0 == [t2, t3, t1] }
        XCTAssertEqual(a.chromeController?.tabs.active, active, "a reorder keeps the active tab")
        XCTAssertEqual(presented, [])

        // 另一个窗口：t3 放到 b 的最前面，成为 b 的活动 tab，b 设成 key。
        let b = try XCTUnwrap(runtime.openWindow(contentSize: NSSize(width: 480, height: 320)))
        b.pushGeometry()
        waitUntil("b's first tab", ids(b), tick: { runtime.tick() }) { $0.count == 1 }
        b.tabActions.moveTab(t3, 0)
        waitUntil("t3 first in b", ids(b), tick: { runtime.tick() }) { $0.first == t3 }
        XCTAssertEqual(ids(b).count, 2)
        XCTAssertEqual(b.chromeController?.tabs.active, t3)
        XCTAssertEqual(ids(a), [t2, t1])
        XCTAssertEqual(presented, [b.window])

        // a 摆到屏幕右下角，落点就在 a 里面。
        a.window.setFrameOrigin(
            NSPoint(x: screen.visibleFrame.maxX - a.window.frame.width, y: screen.visibleFrame.minY))
        // 拖出窗口：按下的点在 a 左上角往右 40、往下 20。
        let grab = NSPoint(x: a.window.frame.minX + 40, y: a.window.frame.maxY - 20)
        // 落在屏幕右下角附近（a 里面）：照抓的位置摆，窗口会露出屏幕，要收回来。
        let drop = NSPoint(x: screen.visibleFrame.maxX - 10, y: screen.visibleFrame.minY + 10)
        XCTAssertTrue(a.window.frame.contains(drop))
        let up = NSEvent.mouseEvent(
            with: .leftMouseUp, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0,
            context: nil, eventNumber: 0, clickCount: 1, pressure: 0)
        let escape = NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0,
            context: nil, characters: "\u{1b}", charactersIgnoringModifiers: "\u{1b}", isARepeat: false,
            keyCode: 53)
        func tearOff(_ tab: UInt64, at point: NSPoint, dropped: Bool) {
            a.tabDragBegan(at: grab)
            XCTAssertTrue(runtime.dragSource === a, "kept until the drag ends")
            XCTAssertEqual(a.tabGrab, NSSize(width: 40, height: 20))
            a.tabDragEnded(tab, at: point, dropped: dropped)
            XCTAssertNil(runtime.dragSource)
            XCTAssertNil(a.tabGrab)
            XCTAssertNil(runtime.newWindowFrame)
        }
        current = escape
        tearOff(t2, at: drop, dropped: false)
        current = up
        tearOff(t2, at: drop, dropped: true)
        onScreen = [a.window, b.window]
        (top, owner) = (b.window.windowNumber, .kelp)
        tearOff(t2, at: NSPoint(x: b.window.frame.midX, y: b.window.frame.midY), dropped: false)
        // 落在 a 里，最上面是本进程的别的窗口（比如拖动图像还没撤）：照样按 frame 算落在 Kelp 上。
        (top, owner) = (999_999, .kelp)
        tearOff(t2, at: drop, dropped: false)
        (top, owner) = (0, .nothing)
        // t3 不在 a 里：Rust 不发 NEW_WINDOW，存下的 frame 照样清掉（不留给之后的 ⌘N）。
        tearOff(t3, at: drop, dropped: false)
        let quiet = Date(timeIntervalSinceNow: 0.5)
        while Date() < quiet { _ = CFRunLoopRunInMode(.defaultMode, 0.05, false) }
        XCTAssertEqual(
            runtime.windows.count, 2, "Esc, a drop, two drops on Kelp windows and a refusal open nothing")

        // 松在所有窗口外面：开新窗口 c，按下的那一点落在松手的地方，大小照 a，收进屏幕。
        let size = a.window.frame.size
        let expected = TerminalWindowController.fit(
            TerminalWindowController.tornOffFrame(size: size, grab: NSSize(width: 40, height: 20), drop: drop),
            in: screen.visibleFrame)
        XCTAssertGreaterThan(expected.maxY, drop.y + 20, "the frame had to be moved onto the screen")
        // 落在 a 里，可上面盖着别的 app 的窗口：算拖出。
        (top, owner) = (424_242, .otherApp)
        tearOff(t2, at: drop, dropped: false)
        waitUntil("the new window c", runtime.windows.count, tick: { runtime.tick() }) { $0 == 3 }
        let c = try XCTUnwrap(runtime.windows.last)
        XCTAssertFalse(c === a || c === b)
        XCTAssertEqual(c.window.frame.minX, expected.minX, accuracy: 1)
        XCTAssertEqual(c.window.frame.maxY, expected.maxY, accuracy: 1)
        XCTAssertEqual(c.window.frame.size.width, size.width, accuracy: 1)
        XCTAssertEqual(c.window.frame.size.height, size.height, accuracy: 1)
        XCTAssertEqual(presented.last, c.window)
        waitUntil("t2 to move into the new window", ids(c), tick: { runtime.tick() }) { $0 == [t2] }
        XCTAssertEqual(ids(a), [t1])

        // a 剩下的唯一一个 tab 拖进 b：a 拆空关掉。拖动在那之后才结束，handle 是 nil，不开窗口。
        a.tabDragBegan(at: grab)
        b.tabActions.moveTab(t1, 99)
        waitUntil("CLOSE_WINDOW for a", a.handle, tick: { runtime.tick() }) { $0 == nil }
        XCTAssertFalse(runtime.windows.contains { $0 === a })
        XCTAssertEqual(ids(b).last, t1)
        XCTAssertTrue(runtime.dragSource === a, "kept after its window closed")
        current = up
        a.tabDragEnded(t1, at: drop, dropped: false)
        XCTAssertNil(runtime.dragSource)
        XCTAssertEqual(runtime.windows.count, 2)
    }

    // MARK: Native chrome

    /// Native 的窗口：kelp_window_new 返回前 Rust 已经发了布局，Swift 按它摆好 split view；推标题栏
    /// （只报全屏）和尺寸、回报侧栏都走得通。别的用例都是 Drawn 的窗口。
    func testANativeWindowGetsItsLayoutFromTheLibrary() throws {
        let preferred = WindowChrome.preferred
        defer { WindowChrome.preferred = preferred }
        WindowChrome.preferred = .native
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        XCTAssertEqual(controller.chrome, .native)
        let chrome = try XCTUnwrap(controller.chromeController)
        let layout = try XCTUnwrap(chrome.layout, "TAB_LAYOUT_CHANGED before kelp_window_new returned")
        XCTAssertEqual(chrome.toolbar.position, layout.position)
        XCTAssertFalse(controller.window.toolbar?.items.isEmpty ?? true, "the toolbar has its items")
        XCTAssertGreaterThan(layout.maxWidth, layout.minWidth)
        controller.pushGeometry()
        controller.sidebarChanged(layout.width, true)
        runtime.tick()
        XCTAssertEqual(runtime.windows.count, 1)
    }

    /// Native 的侧栏接上真的 Rust：开窗口后侧栏列出那一个 tab；新建、选中、关闭经 kelp_tab_* 回到
    /// Rust，Rust 在调用返回前发回新的 TABS_CHANGED，侧栏跟着变。
    func testTheNativeSidebarListsTheLibrarysTabs() throws {
        let preferred = WindowChrome.preferred
        defer { WindowChrome.preferred = preferred }
        WindowChrome.preferred = .native
        let restore = try isolateShell()
        defer { restore() }
        try "[cursor]\nblink = false\n[window]\ntab_position = \"left\"\n".write(
            to: dir.appendingPathComponent("config/config.toml"), atomically: true, encoding: .utf8)
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        runtime.terminate = {}
        controller.pushGeometry()
        // 第一个 tab 是 kelp_app_start 开的。
        runtime.start()
        let sidebar = try XCTUnwrap(controller.chromeController?.sidebarTabs, "tabs on the left")
        let first = try XCTUnwrap(sidebar.snapshot.tabs.first)
        XCTAssertEqual(sidebar.snapshot.tabs.count, 1)
        XCTAssertEqual(sidebar.snapshot.active, first.id)
        XCTAssertEqual(sidebar.table.numberOfRows, 1)

        controller.tabActions.new()
        XCTAssertEqual(sidebar.snapshot.tabs.count, 2)
        let second = sidebar.snapshot.tabs[1]
        XCTAssertEqual(sidebar.snapshot.active, second.id)
        XCTAssertEqual(sidebar.table.selectedRow, 1)

        // 和用户点了第一行一样。
        sidebar.table.selectRowIndexes(IndexSet(integer: 0), byExtendingSelection: false)
        XCTAssertEqual(sidebar.snapshot.active, first.id)

        controller.tabActions.close(second.id)
        XCTAssertEqual(sidebar.snapshot.tabs.map(\.id), [first.id])
        XCTAssertEqual(sidebar.table.numberOfRows, 1)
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

        view.accessibilityText = "stale"
        _ = controller.drawFrame(0)
        XCTAssertNil(view.accessibilityText, "a frame clears the cache")
        view.accessibilityText = "stale"
        controller.resize(size: NSSize(width: 400, height: 300), scale: view.scale)
        XCTAssertNil(view.accessibilityText, "a resize draws a frame too")
    }

    /// 顶部的 tab 条接上真库：开第一个 tab、New Tab、点 tab、点 × 都经 TABS_CHANGED 回到 tab 条。
    func testTheTopStripFollowsTheLibrary() throws {
        let preferred = WindowChrome.preferred
        defer { WindowChrome.preferred = preferred }
        WindowChrome.preferred = .native
        let restore = try isolateShell()
        defer { restore() }
        let config = dir.appendingPathComponent("config/config.toml")
        try (String(contentsOf: config, encoding: .utf8) + "[window]\ntab_position = \"top\"\n")
            .write(to: config, atomically: true, encoding: .utf8)
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        runtime.terminate = {}
        let chrome = try XCTUnwrap(controller.chromeController)
        XCTAssertEqual(chrome.layout?.position, .top)
        let strip = chrome.toolbar.tabStrip
        controller.pushGeometry()
        runtime.start()
        func wait(_ what: String, line: UInt = #line, _ done: () -> Bool) {
            waitUntil(what, strip.cells.map { "\($0.id)\($0.active ? "*" : "")" }, line: line) { _ in done() }
        }
        wait("the first tab") { strip.cells.count == 1 }
        let first = try XCTUnwrap(strip.cells.first)
        XCTAssertTrue(first.active)
        controller.tabActions.new()
        wait("a second tab, active") { strip.cells.count == 2 && strip.cells[1].active }
        XCTAssertTrue(strip.cells[0] === first)
        let press = NSEvent.mouseEvent(
            with: .leftMouseDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: controller.window.windowNumber, context: nil, eventNumber: 0, clickCount: 1,
            pressure: 1)!
        first.mouseDown(with: press)
        wait("the first tab active again") { first.active }
        strip.cells[1].closeButton.performClick(nil)
        wait("back to one tab") { strip.cells.count == 1 }
        XCTAssertTrue(strip.cells[0] === first)
    }

    /// AGENT_NOTIFY 效果：发一条通知，带 tab、kind 和 tab 标题。标题在回调里拷下来
    /// （回调以后改掉原来的字节，通知不变）；kind 不认识的值当 blocked（kelp.h）。
    func testAnAgentNotifyEffectPostsANotice() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        var added: [UNNotificationRequest] = []
        runtime.notifications.authorization = { $0(.authorized) }
        runtime.notifications.add = { added.append($0) }
        func notify(tab: UInt64, kind: UInt8, title: String) {
            var bytes = Array(title.utf8)
            bytes.withUnsafeBufferPointer { buf in
                var effect = kelp_effect_s()
                effect.tag = KELP_EFFECT_AGENT_NOTIFY.rawValue
                effect.data.agent_notify = kelp_agent_notify_s(
                    tab: tab, kind: kind, title: kelp_string_s(ptr: buf.baseAddress, len: buf.count))
                XCTAssertTrue(controller.handle(effect: effect))
            }
            for i in bytes.indices { bytes[i] = UInt8(ascii: "x") }
        }
        notify(tab: 7, kind: UInt8(KELP_AGENT_NOTIFY_BLOCKED.rawValue), title: "claude ~/src")
        notify(tab: 8, kind: UInt8(KELP_AGENT_NOTIFY_DONE.rawValue), title: "codex")
        notify(tab: 9, kind: 200, title: "")

        XCTAssertEqual(added.map(\.identifier), ["agent-7", "agent-8", "agent-9"])
        XCTAssertEqual(added.map(\.content.title), ["claude ~/src", "codex", "Kelp"])
        XCTAssertEqual(
            added.map(\.content.body),
            ["The agent is waiting for you.", "The agent finished.", "The agent is waiting for you."])
        XCTAssertEqual(added.compactMap { AgentNotice.target($0.content.userInfo) }, [7, 8, 9])
    }

    /// 通知跟着 tab 走（真库，Native：只有原生 tab 栏发 TABS_CHANGED）。点通知（openNotice）：Kelp 到
    /// 前台，到各个窗口里找那个 tab 现在在哪，切过去，把那个窗口带到前面；tab 挪到别的窗口以后也找得到。
    /// tab 挪到别的窗口、拖出来开新窗口都不清它的通知；关了才清（下一轮；这里关的是窗口里最后一个
    /// tab，Rust 只发 CLOSE_WINDOW），关了以后点只到前台。
    func testNoticesFollowTheirTab() throws {
        let preferred = WindowChrome.preferred
        defer { WindowChrome.preferred = preferred }
        WindowChrome.preferred = .native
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
        let chrome = try XCTUnwrap(controller.chromeController)
        controller.pushGeometry()
        runtime.start()
        waitUntil("the first tab", chrome.tabs.tabs.count) { $0 == 1 }
        let first = try XCTUnwrap(chrome.tabs.tabs.first).id
        controller.tabActions.new()
        waitUntil("a second tab, active", (chrome.tabs.tabs.count, chrome.tabs.active)) {
            $0.0 == 2 && $0.1 != first
        }
        let second = try XCTUnwrap(chrome.tabs.active)

        runtime.notifyAgent(tab: first, kind: .blocked, title: "first")
        runtime.notifyAgent(tab: second, kind: .done, title: "second")
        runtime.openNotice(tab: first)
        waitUntil("the first tab active", chrome.tabs.active) { $0 == first }
        XCTAssertEqual(calls, ["activate", "present 0"])

        // 开第二个窗口，把第一个 tab 挪过去。
        let keyWindow = MenuKeys.keyWindow
        defer { MenuKeys.keyWindow = keyWindow }
        MenuKeys.keyWindow = { controller.window }
        runtime.perform(try commandID(runtime, "New Window"), isRepeat: false)
        runtime.tick()
        waitUntil("the new window", runtime.windows.count, timeout: 5) { $0 == 2 }
        let other = try XCTUnwrap(runtime.windows.last)
        let otherChrome = try XCTUnwrap(other.chromeController)
        other.pushGeometry()
        waitUntil("a tab in the new window", otherChrome.tabs.tabs.count, tick: { runtime.tick() }) { $0 == 1 }
        other.tabActions.moveTab(first, 0)
        waitUntil("the first tab moved", (chrome.tabs.tabs.map(\.id), otherChrome.tabs.tabs.map(\.id))) {
            !$0.0.contains(first) && $0.1.contains(first)
        }
        // 清不清在下一轮才定：等的是什么都没发生，转满这段时间。
        for _ in 0..<5 { _ = CFRunLoopRunInMode(.defaultMode, 0.05, false) }
        XCTAssertEqual(removed, [], "a moved tab keeps its notice")

        calls = []
        runtime.openNotice(tab: first)
        waitUntil("the moved tab active", otherChrome.tabs.active) { $0 == first }
        XCTAssertEqual(calls, ["activate", "present 1"])

        // 拖出来开新窗口：走拖 tab 结束的处理（tabDragEnded），和 testATabMovesBetweenWindowsAndOutToANewOne
        // 一样换掉当前事件和落点上的窗口：松开鼠标、落在桌面上、没有显示着的终端窗口。新窗口下一轮才建。
        // 【实测】通知照样留着：检查的时候 tab 一直在某个窗口的列表里。
        let screen = try XCTUnwrap(NSScreen.screens.first, "needs a screen to place the new window")
        let saved = (
            TerminalWindowController.currentEvent, TerminalWindowController.windowNumberAt,
            TerminalWindowController.isOnScreen, TerminalWindowController.topWindowOwner
        )
        defer {
            (
                TerminalWindowController.currentEvent, TerminalWindowController.windowNumberAt,
                TerminalWindowController.isOnScreen, TerminalWindowController.topWindowOwner
            ) = saved
        }
        let up = NSEvent.mouseEvent(
            with: .leftMouseUp, location: .zero, modifierFlags: [], timestamp: 0, windowNumber: 0,
            context: nil, eventNumber: 0, clickCount: 1, pressure: 0)
        TerminalWindowController.currentEvent = { up }
        TerminalWindowController.windowNumberAt = { _ in 0 }
        TerminalWindowController.isOnScreen = { _ in false }
        TerminalWindowController.topWindowOwner = { _ in .nothing }
        let drop = NSPoint(x: screen.visibleFrame.midX, y: screen.visibleFrame.midY)
        other.tabDragBegan(at: NSPoint(x: other.window.frame.minX + 40, y: other.window.frame.maxY - 20))
        other.tabDragEnded(first, at: drop, dropped: false)
        waitUntil("the torn-off window", runtime.windows.count, timeout: 5) { $0 == 3 }
        let torn = try XCTUnwrap(runtime.windows.last)
        waitUntil("the tab in the torn-off window", torn.chromeController?.tabs.tabs.map(\.id) ?? [],
            tick: { runtime.tick() }) { $0 == [first] }
        // 等的是什么都没发生，转满这段时间。
        let quiet = Date(timeIntervalSinceNow: 1)
        while Date() < quiet { _ = CFRunLoopRunInMode(.defaultMode, 0.05, false) }
        XCTAssertEqual(removed, [], "a torn-off tab keeps its notice")
        calls = []
        runtime.openNotice(tab: first)
        XCTAssertEqual(calls, ["activate", "present 2"])

        controller.tabActions.close(second)
        waitUntil("the closed tab's notice cleared", removed) { $0 == [[AgentNotice.identifier(second)]] }
        XCTAssertFalse(runtime.windows.contains { $0 === controller }, "closing the last tab closed its window")
        calls = []
        runtime.openNotice(tab: second)
        XCTAssertEqual(calls, ["activate"], "a closed tab only brings Kelp forward")
    }

    /// Drawn 窗口不发 TABS_CHANGED，不知道它有哪些 tab：有 Drawn 窗口时不清通知，点通知只到前台。
    func testDrawnWindowsKeepNotices() throws {
        let preferred = WindowChrome.preferred
        defer { WindowChrome.preferred = preferred }
        WindowChrome.preferred = .drawn
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        XCTAssertNil(controller.chromeController)
        var calls: [String] = []
        runtime.activate = { calls.append("activate") }
        runtime.present = { _ in calls.append("present") }
        var removed: [[String]] = []
        runtime.notifications.authorization = { $0(.authorized) }
        runtime.notifications.removeDelivered = { removed.append($0) }
        runtime.notifyAgent(tab: 7, kind: .blocked, title: "claude")
        runtime.agentTabsChanged()
        // 清不清在下一轮才定：等的是什么都没发生，转满这段时间。
        for _ in 0..<5 { _ = CFRunLoopRunInMode(.defaultMode, 0.05, false) }
        XCTAssertEqual(removed, [])
        XCTAssertEqual(runtime.notifications.posted, [7])
        runtime.openNotice(tab: 7)
        XCTAssertEqual(calls, ["activate"])
    }

    /// 原生 tab 栏的右键菜单和改名接上真库：右键 tab，Rust 发 anchor 为 SAVED 的 POPUP_MENU，下一轮
    /// 弹在右键的格子和点上（popUp 换成记录，不真的弹）；选菜单里的 Rename Tab，Rust 发
    /// BEGIN_TAB_RENAME，那一格进入编辑；提交以后 TABS_CHANGED 带回新标题。空白处的菜单同样弹在记下
    /// 的位置。
    func testTabMenusAndRenameReachTheLibrary() throws {
        let preferred = WindowChrome.preferred
        defer { WindowChrome.preferred = preferred }
        WindowChrome.preferred = .native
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
        let strip = try XCTUnwrap(controller.chromeController).toolbar.tabStrip
        controller.pushGeometry()
        runtime.start()
        waitUntil("the first tab", strip.cells.count) { $0 == 1 }
        let cell = try XCTUnwrap(strip.cells.first)

        controller.tabActions.contextMenu(cell.id, cell, NSPoint(x: 12, y: 3))
        XCTAssertTrue(popUps.isEmpty, "not inside the dispatch")
        XCTAssertNil(controller.menuAnchor, "kept only during the call")
        waitUntil("the tab menu", popUps.count) { $0 == 1 }
        let menu = try XCTUnwrap(popUps.first)
        XCTAssertTrue(menu.view === cell)
        XCTAssertEqual(menu.point, NSPoint(x: 12, y: 3))
        let rename = try XCTUnwrap(menu.menu.items.firstIndex { $0.title == "Rename Tab" })
        // 和用户选了这一项一样。
        menu.menu.performActionForItem(at: rename)
        waitUntil("editing the tab", strip.rename.id) { $0 == cell.id }
        let field = try XCTUnwrap(cell.subviews.compactMap { $0 as? NSTextField }.first { $0 !== cell.title })
        // shell 起来以后标题会变（比如变成目录）：预填的是开始编辑时快照里的标题。
        XCTAssertEqual(field.stringValue, strip.snapshot.tabs.first?.title)
        XCTAssertTrue(cell.title.isHidden)
        controller.window.sendEvent(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                windowNumber: controller.window.windowNumber, context: nil, characters: "x",
                charactersIgnoringModifiers: "x", isARepeat: false, keyCode: 7)!)
        strip.rename.commitNow()
        waitUntil("the new title", cell.title.stringValue) { $0 == "x" }
        XCTAssertFalse(cell.title.isHidden)
        XCTAssertNil(field.superview)

        controller.tabActions.barContextMenu(strip, NSPoint(x: 300, y: 4))
        waitUntil("the tab bar menu", popUps.count) { $0 == 2 }
        XCTAssertTrue(popUps[1].view === strip)
        XCTAssertEqual(popUps[1].point, NSPoint(x: 300, y: 4))
        XCTAssertFalse(popUps[1].menu.items.isEmpty)

        // SAVED 却没有记下位置（不经 tabActions 调的）：不弹。等的就是什么都没发生，转满这段时间。
        kelp_tab_context_menu(try XCTUnwrap(controller.handle), cell.id)
        for _ in 0..<5 { _ = CFRunLoopRunInMode(.defaultMode, 0.05, false) }
        XCTAssertEqual(popUps.count, 2)

        // 终端区的右键（anchor 为 VIEW）：弹在终端 view 上按下的地方。
        let view = controller.view
        let inside = NSPoint(x: view.bounds.midX, y: view.bounds.midY)
        for type in [NSEvent.EventType.rightMouseDown, .rightMouseUp] {
            let made = try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: view.convert(inside, to: nil), modifierFlags: [],
                    timestamp: 0, windowNumber: controller.window.windowNumber, context: nil,
                    eventNumber: 0, clickCount: 1, pressure: 1))
            // mouseEvent 给不了按键号（总是 0，算左键）：经 CGEvent 改成右键再转回来。只在进程里建，
            // 不投递。
            let cg = try XCTUnwrap(made.cgEvent)
            cg.setIntegerValueField(.mouseEventButtonNumber, value: 1)
            let event = try XCTUnwrap(NSEvent(cgEvent: cg))
            XCTAssertEqual(event.buttonNumber, 1)
            if type == .rightMouseDown { view.rightMouseDown(with: event) } else { view.rightMouseUp(with: event) }
        }
        waitUntil("the terminal menu", popUps.count) { $0 == 3 }
        XCTAssertTrue(popUps.last?.view === view)
        XCTAssertEqual(popUps.last?.point.x ?? 0, inside.x, accuracy: 1)
        XCTAssertEqual(popUps.last?.point.y ?? 0, inside.y, accuracy: 1)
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

    /// 透明背景加模糊：Native 在进全屏的动画一开始（windowWillEnterFullScreen）就报全屏，Rust 退回
    /// 不透明、撤掉模糊；Drawn 要等进去以后。进出全屏失败时按 styleMask 重推。
    func testANativeWindowTurnsOpaqueAsFullScreenBegins() throws {
        let config = dir.appendingPathComponent("config")
        try FileManager.default.createDirectory(at: config, withIntermediateDirectories: true)
        try "[window]\nbackground_opacity = 0.8\nbackground_blur = true\n"
            .write(to: config.appendingPathComponent("config.toml"), atomically: true, encoding: .utf8)
        let preferred = WindowChrome.preferred
        defer { WindowChrome.preferred = preferred }
        for chrome in [WindowChrome.native, .drawn] {
            WindowChrome.preferred = chrome
            let (runtime, controller) = try open()
            defer { runtime.shutdown() }
            // 退回不透明分两帧切（kelp-render.md §7.6），多画几帧。
            let frames = {
                for _ in 0..<3 {
                    _ = controller.drawFrame(0)
                    runtime.tick()
                }
            }
            controller.pushGeometry()
            frames()
            XCTAssertFalse(controller.window.isOpaque)
            XCTAssertTrue(controller.container.isBlurred)
            if let strip = controller.chromeController?.titlebarStrip {
                XCTAssertEqual(strip.color.alphaComponent, 0.8, accuracy: 0.01)
            }

            controller.windowWillEnterFullScreen(
                Notification(name: NSWindow.willEnterFullScreenNotification, object: controller.window))
            frames()
            switch chrome {
            case .native:
                XCTAssertTrue(controller.window.isOpaque)
                XCTAssertFalse(controller.container.isBlurred)
                XCTAssertEqual(controller.chromeController?.titlebarStrip.color.alphaComponent, 1)
            case .drawn:
                XCTAssertFalse(controller.window.isOpaque, "drawn waits for DidEnter")
                XCTAssertTrue(controller.container.isBlurred)
            }

            // 进出全屏失败：按 styleMask（这里不在全屏）重推，恢复透明。
            controller.windowDidFailToEnterFullScreen(controller.window)
            frames()
            XCTAssertFalse(controller.window.isOpaque)
            XCTAssertTrue(controller.container.isBlurred)
            controller.windowWillEnterFullScreen(
                Notification(name: NSWindow.willEnterFullScreenNotification, object: controller.window))
            frames()
            XCTAssertEqual(controller.window.isOpaque, chrome == .native)
            controller.windowDidFailToExitFullScreen(controller.window)
            frames()
            XCTAssertFalse(controller.window.isOpaque)
            XCTAssertTrue(controller.container.isBlurred)
        }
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
    /// 由 Rust 拒收）。换掉 C 函数读回数组，Rust 那边由 kelp-ffi 的测试开 tab 验证。
    func testDropsHandTheLibraryEveryPath() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        let original = TerminalWindowController.dropFilesC
        defer { TerminalWindowController.dropFilesC = original }
        var calls: [(win: kelp_window_t, at: CGPoint, paths: [[UInt8]])] = []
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
