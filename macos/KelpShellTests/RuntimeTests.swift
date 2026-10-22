// 链接真的 libkelp_ffi.a：建 app 和窗口，按键和改尺寸走到 Rust 里。配置和状态文件都在临时目录，
// 除了空闲测试都不调 kelp_app_start（不开 tab、不建命令行目录和 socket）；空闲测试开一个真的 zsh，
// 环境和 rc 都换到临时目录（isolateShell）。窗口只建不显示。

import AppKit
import CKelp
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
        let deadline = Date(timeIntervalSinceNow: 2)
        while quits == 0 && Date() < deadline {
            _ = CFRunLoopRunInMode(.defaultMode, 0.05, false)
        }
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
        let deadline = Date(timeIntervalSinceNow: 2)
        while frames < 3 && Date() < deadline {
            _ = CFRunLoopRunInMode(.defaultMode, 0.01, true)
        }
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
        _ = CFRunLoopRunInMode(.defaultMode, 0.1, false)
        XCTAssertEqual(frames, 0, "the next resize draws")
        controller.liveResize(false)
        let deadline = Date(timeIntervalSinceNow: 2)
        while frames == 0 && Date() < deadline {
            _ = CFRunLoopRunInMode(.defaultMode, 0.01, true)
        }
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

    /// 空闲的 tab 不出帧，主线程也几乎不占 CPU：display link 和下一轮 run loop 两种画法各跑一遍，
    /// tab 里是真的 zsh。窗口不显示，display link 不会真的回调，所以比不出两种画法在屏幕上的差别；
    /// 抓的是"没事也在转"：tick 的定时器停不下来、下一轮画帧停不下来。
    func testAnIdleTabCostsNothingInEitherFramePath() throws {
        let saved = TerminalWindowController.usesDisplayLink
        defer { TerminalWindowController.usesDisplayLink = saved }
        let restore = try isolateShell()
        defer { restore() }
        for link in [true, false] {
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
            // 等 shell 起来、提示符画完：连续 1 秒不画帧、主线程几乎不占 CPU（负载高时 zsh 起得慢，
            // 固定等几秒不够）。最多等 15 秒。
            let settleBy = Date(timeIntervalSinceNow: 15)
            var quiet = 0
            while quiet < 4 && Date() < settleBy {
                let (n, ms) = (frames, threadCPU())
                _ = CFRunLoopRunInMode(.defaultMode, 0.25, false)
                quiet = frames == n && threadCPU() - ms < 0.5 ? quiet + 1 : 0
            }
            XCTAssertEqual(quiet, 4, "display link \(link): never settled")
            let fellThrough = dir.appendingPathComponent("fell-through").path
            XCTAssertFalse(
                FileManager.default.fileExists(atPath: fellThrough), "zsh read the fallback rc")

            frames = 0
            let cpu = threadCPU()
            let start = Date()
            while Date().timeIntervalSince(start) < 3 {
                _ = CFRunLoopRunInMode(.defaultMode, 3 - Date().timeIntervalSince(start), false)
            }
            let ms = threadCPU() - cpu
            NSLog("idle 3 s, display link \(link): \(frames) frames, main thread CPU \(ms) ms")
            XCTAssertEqual(frames, 0, "display link \(link): frames while idle")
            // 实测 0.03–0.24 ms；tick 每 10 ms 醒一次时约 18 ms。
            XCTAssertLessThan(ms, 3, "display link \(link): main thread CPU while idle")
        }
    }

    /// 这个线程用掉的 CPU 时间，毫秒。
    func threadCPU() -> Double {
        Double(clock_gettime_nsec_np(CLOCK_THREAD_CPUTIME_ID)) / 1e6
    }

    /// kelp_app_start 开的 tab 跑真的 zsh：HOME、TMPDIR 换到临时目录，zsh 读资源目录里的假 .zshrc
    /// （不读用户的 rc、不存历史，光标不闪）；ZDOTDIR 兜底指到一份写标记就退出的 rc。返回恢复环境
    /// 变量的闭包。open() 之后用这里的资源目录。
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
        try "unset HISTFILE\nPS1='%# '\n".write(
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
        let deadline = Date(timeIntervalSinceNow: 2)
        while replies.count < 2 && Date() < deadline {
            _ = CFRunLoopRunInMode(modalPanel, 0.05, false)
        }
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

    /// 菜单栏的 JSON 来自真库：Swift 解得开、建得出来。⌘Q 走命令：Rust 在下一次 tick 执行，没有
    /// 任务时直接发 QUIT，terminate 在之后的一轮调；按住 ⌘Q 的自动重复不执行。
    func testTheMenuBarComesFromTheLibrary() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        controller.pushGeometry()
        let spec = try XCTUnwrap(runtime.menuSpec())
        let menu = MenuBar.make(spec, commands: runtime)
        let appMenu = try XCTUnwrap(menu.items.first?.submenu)
        XCTAssertEqual(appMenu.items.last?.title, "Quit \(spec.appName)")
        XCTAssertEqual(appMenu.items.last?.tag, Int(spec.quit.id))
        XCTAssertTrue(spec.menus.contains { $0.role == .window })
        // 每一项都问得出来，随状态变的标题拷得出来；不认识的编号不能用、没有标题。
        var titles: [String] = []
        for case let .command(id, _, _, _) in spec.appItems + spec.menus.flatMap(\.items) {
            if let title = runtime.validate(id).title { titles.append(title) }
        }
        XCTAssertTrue(titles.contains("Enter Full Screen"), "\(titles)")
        XCTAssertFalse(runtime.validate(.max).enabled)
        XCTAssertNil(runtime.validate(.max).title)

        var quits = 0
        runtime.terminate = { quits += 1 }
        func spin(_ seconds: TimeInterval) {
            let deadline = Date(timeIntervalSinceNow: seconds)
            while quits == 0 && Date() < deadline {
                _ = CFRunLoopRunInMode(.defaultMode, 0.05, false)
            }
        }
        runtime.perform(spec.quit.id, isRepeat: true)
        runtime.tick()
        spin(0.3)
        XCTAssertEqual(quits, 0, "auto-repeat")
        runtime.perform(spec.quit.id, isRepeat: false)
        XCTAssertEqual(quits, 0, "runs on the next tick")
        runtime.tick()
        spin(2)
        XCTAssertEqual(quits, 1)
    }

    /// 在前面的是终端窗口以外的窗口时，菜单命令告诉 Rust。没有 key window 不算。
    func testOnlyOtherWindowsAreElsewhere() {
        let terminal = NSWindow()
        let other = NSWindow()
        XCTAssertFalse(Runtime.isElsewhere(nil, terminals: [terminal]))
        XCTAssertFalse(Runtime.isElsewhere(terminal, terminals: [terminal]))
        XCTAssertTrue(Runtime.isElsewhere(other, terminals: [terminal]))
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
