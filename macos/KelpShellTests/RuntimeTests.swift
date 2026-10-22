// 链接真的 libkelp_ffi.a：建 app 和窗口，按键和改尺寸走到 Rust 里。配置和状态文件都在临时目录，
// 不调 kelp_app_start（不开 tab、不建命令行目录和 socket）。窗口只建不显示。

import AppKit
import CKelp
import XCTest

@testable import KelpShell

@MainActor
final class RuntimeTests: XCTestCase {
    var dir: URL!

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
        let argv = HostPaths.argvJSON(
            bundle: Bundle(for: Self.self),
            configDir: dir.appendingPathComponent("config"),
            stateDir: dir.appendingPathComponent("state"))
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

    // MARK: 拖放

    /// 路径数组和文字交给真库，Rust 当场拷走。没开 tab（没有 pane），Rust 什么都不粘、返回 false；
    /// 这里看的是 C 数组和字符串的生命周期对不对（debug 构建的 Rust 读坏指针会崩），以及超过上限、
    /// 太长、不是 UTF-8 的路径照样交得过去。
    func testDropsReachTheLibrary() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        let at = CGPoint(x: 10, y: 10)
        let latin1: [CChar] = [0x2F, 0x74, 0x6D, 0x70, 0x2F, -0x19, 0]  // "/tmp/" 加 0xE7
        let odd = URL(fileURLWithFileSystemRepresentation: latin1, isDirectory: false, relativeTo: nil)
        XCTAssertFalse(controller.dropFiles([URL(fileURLWithPath: "/tmp/a b"), odd], at: at))
        XCTAssertFalse(controller.dropFiles((0..<1100).map { URL(fileURLWithPath: "/tmp/\($0)") }, at: at))
        XCTAssertFalse(controller.dropFiles([URL(fileURLWithPath: "/" + String(repeating: "x", count: 1100))], at: at))
        XCTAssertFalse(controller.dropFiles([], at: .zero))
        XCTAssertFalse(controller.dropText("echo dropped\n", at: at))
        runtime.tick()
        XCTAssertEqual(runtime.windows.count, 1)
    }
}
