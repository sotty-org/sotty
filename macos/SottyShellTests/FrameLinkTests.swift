// FrameLink 的启停：要帧时跑，frame 返回 false 就停，frame 里又要了帧时不停。真的 vsync 用屏幕的
// display link（NSScreen.displayLink），不开窗口；run loop 按 mode 跑，确认 live resize
// （eventTracking）和 sheet（modalPanel）期间照样出帧。显示器睡眠、屏幕锁定时 display link 不给帧，
// 要真 vsync 的测试这时跳过。

import AppKit
import XCTest

@testable import SottyShell

@MainActor
final class FrameLinkTests: XCTestCase {
    var frames: [CFTimeInterval] = []
    var answer: () -> Bool = { false }
    var link: FrameLink!
    var display: CGDirectDisplayID = 0

    static let eventTracking = CFRunLoopMode(RunLoop.Mode.eventTracking.rawValue as CFString)
    static let modalPanel = CFRunLoopMode(RunLoop.Mode.modalPanel.rawValue as CFString)

    override func setUp() async throws {
        // AppKit 建 NSApplication 时才把 eventTracking 和 modalPanel 加进 common modes，和 app 里一样。
        NSApplication.shared.setActivationPolicy(.prohibited)
        guard let screen = NSScreen.main else {
            throw XCTSkip("no screen to drive a display link")
        }
        frames = []
        answer = { false }
        display = (screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber)?
            .uint32Value ?? CGMainDisplayID()
        link = FrameLink(makeLink: { screen.displayLink(target: $0, selector: $1) }) {
            [unowned self] ts in
            frames.append(ts)
            return answer()
        }
    }

    override func tearDown() async throws {
        link?.invalidate()
        link = nil
    }

    /// 现在没有 vsync 的原因，有 vsync 时是 nil。`session` 是 CGSessionCopyCurrentDictionary 的结果。
    /// 【实测】显示器睡眠（CGDisplayIsAsleep 为 1）时 display link 一帧也不给。锁屏和切到别的用户时
    /// 显示器可能还亮着，但没有画面要上屏，【推断】也不给帧，一起跳过。
    nonisolated static func noVsyncReason(displayAsleep: Bool, session: NSDictionary?) -> String? {
        if displayAsleep {
            return "the display is asleep, so the display link gives no frames"
        }
        if session?["CGSSessionScreenIsLocked"] as? Bool == true {
            return "the screen is locked, so the display link gives no frames"
        }
        if session?[kCGSessionOnConsoleKey] as? Bool == false {
            return "this session is not on the console, so the display link gives no frames"
        }
        return nil
    }

    /// 要真 vsync 的测试先调：没有 vsync 时 XCTSkip，有的时候照常断言。
    func requireVsync() throws {
        let session = CGSessionCopyCurrentDictionary() as NSDictionary?
        if let reason = Self.noVsyncReason(
            displayAsleep: CGDisplayIsAsleep(display) != 0, session: session)
        {
            throw XCTSkip(reason)
        }
    }

    func testNoVsyncReasons() {
        XCTAssertNil(Self.noVsyncReason(displayAsleep: false, session: nil))
        XCTAssertNil(
            Self.noVsyncReason(
                displayAsleep: false,
                session: ["CGSSessionScreenIsLocked": false, kCGSessionOnConsoleKey: true]))
        XCTAssertNotNil(Self.noVsyncReason(displayAsleep: true, session: nil))
        XCTAssertNotNil(
            Self.noVsyncReason(displayAsleep: false, session: ["CGSSessionScreenIsLocked": true]))
        XCTAssertNotNil(
            Self.noVsyncReason(displayAsleep: false, session: [kCGSessionOnConsoleKey: false]))
    }

    /// 在 mode 下跑主 run loop，直到画了 count 帧；2 秒还不够就失败。
    func run(_ mode: CFRunLoopMode, until count: Int, line: UInt = #line) {
        waitUntil(
            "\(count) frames in \(mode.rawValue)", frames.count, timeout: 2, mode: mode, step: 0.02, once: true,
            line: line
        ) { $0 >= count }
    }

    /// 在 mode 下跑满 seconds 秒主 run loop：用来确认不再有帧，帧数由调用方断言。
    func idle(_ mode: CFRunLoopMode, for seconds: TimeInterval) {
        let deadline = Date(timeIntervalSinceNow: seconds)
        while Date() < deadline {
            _ = CFRunLoopRunInMode(mode, 0.02, true)
        }
    }

    func testStartsPaused() {
        XCTAssertFalse(link.isRunning)
        idle(.defaultMode, for: 0.2)
        XCTAssertEqual(frames.count, 0)
    }

    func testOneRequestDrawsOneFrameThenPauses() throws {
        try requireVsync()
        link.resume()
        XCTAssertTrue(link.isRunning)
        run(.defaultMode, until: 1)
        XCTAssertEqual(frames.count, 1)
        XCTAssertFalse(link.isRunning)
        // 停了以后不再回调。
        idle(.defaultMode, for: 0.2)
        XCTAssertEqual(frames.count, 1)
    }

    func testDrawsEveryVsyncWhileFrameWantsMore() throws {
        try requireVsync()
        answer = { [unowned self] in frames.count < 3 }
        link.resume()
        run(.defaultMode, until: 3)
        XCTAssertEqual(frames.count, 3)
        XCTAssertFalse(link.isRunning)
        // 目标显示时间一帧比一帧晚。
        XCTAssertEqual(frames, frames.sorted())
        XCTAssertEqual(Set(frames).count, 3)
    }

    func testFramesComeWhileTrackingAndInAModalPanel() throws {
        try requireVsync()
        for (i, mode) in [Self.eventTracking, Self.modalPanel].enumerated() {
            link.resume()
            run(mode, until: i + 1)
            XCTAssertEqual(frames.count, i + 1, "\(mode.rawValue)")
        }
    }

    /// frame 里 Rust 派发了 REQUEST_FRAME（resume），再返回 false：下一个 vsync 照样要画。
    func testARequestDuringTheFrameIsKept() throws {
        try requireVsync()
        answer = { [unowned self] in
            if frames.count == 1 { link.resume() }
            return false
        }
        link.resume()
        run(.defaultMode, until: 2)
        XCTAssertEqual(frames.count, 2)
        XCTAssertFalse(link.isRunning)
    }

    /// 不靠真的 vsync，直接调 step：暂停只看最后一次 frame 和其间的 resume。
    func testStepPausesUnlessWanted() {
        link.resume()
        answer = { true }
        link.step(targetTimestamp: 1)
        XCTAssertTrue(link.isRunning)
        answer = { false }
        link.step(targetTimestamp: 2)
        XCTAssertFalse(link.isRunning)
    }

    func testInvalidateStops() {
        link.resume()
        link.invalidate()
        XCTAssertFalse(link.isRunning)
        idle(.defaultMode, for: 0.2)
        XCTAssertEqual(frames.count, 0)
    }
}

/// SottyDisplayLink 的几种写法：没写时开；`defaults write -bool` 的数字和启动参数进来的字符串都能关掉。
/// 只用注册域（内存里），不往 ~/Library 写。
@MainActor
final class DisplayLinkSettingTests: XCTestCase {
    func setting(_ value: Any?) -> Bool {
        let defaults = UserDefaults(suiteName: "sotty.tests.\(UUID().uuidString)")!
        if let value {
            defaults.register(defaults: ["SottyDisplayLink": value])
        }
        return TerminalWindowController.displayLinkSetting(defaults)
    }

    func testTheSettingReadsNumbersAndLaunchArgumentStrings() {
        XCTAssertTrue(setting(nil))
        XCTAssertFalse(setting(false))
        XCTAssertTrue(setting(true))
        for off in ["NO", "0", "false"] {
            XCTAssertFalse(setting(off), off)
        }
        XCTAssertTrue(setting("YES"))
    }
}
