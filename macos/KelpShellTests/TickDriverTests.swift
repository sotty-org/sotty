// wakeup 和定时 tick 在非 default 的 run loop mode 下也要跑：live resize 时是 eventTracking，sheet 和
// applicationShouldTerminate 返回 later 之后是 modalPanel。只在 default mode 注册的话，退出确认会
// 卡住。run loop 在测试里直接按 mode 跑，不开窗口。

import AppKit
import XCTest

@testable import KelpShell

final class TickDriverTests: XCTestCase {
    var ticks = 0
    var driver: TickDriver!

    static let eventTracking = CFRunLoopMode(RunLoop.Mode.eventTracking.rawValue as CFString)
    static let modalPanel = CFRunLoopMode(RunLoop.Mode.modalPanel.rawValue as CFString)

    override func setUp() {
        // AppKit 建 NSApplication 时才把 eventTracking 和 modalPanel 加进 common modes，和 app 里一样。
        NSApplication.shared.setActivationPolicy(.prohibited)
        ticks = 0
        driver = TickDriver { [unowned self] in ticks += 1 }
    }

    override func tearDown() {
        driver.invalidate()
    }

    /// 在 mode 下跑主 run loop，直到 tick 过或者超时。
    func runUntilTicked(_ mode: CFRunLoopMode, timeout: TimeInterval = 2) {
        let deadline = Date(timeIntervalSinceNow: timeout)
        while ticks == 0 && Date() < deadline {
            _ = CFRunLoopRunInMode(mode, 0.05, true)
        }
    }

    func testSignalTicksWhileTrackingAndInAModalPanel() {
        for mode in [Self.eventTracking, Self.modalPanel, .defaultMode!] {
            ticks = 0
            driver.signal()
            runUntilTicked(mode)
            XCTAssertEqual(ticks, 1, "\(mode.rawValue)")
        }
    }

    func testSignalFromAnotherThread() {
        DispatchQueue.global().async { [driver] in driver!.signal() }
        runUntilTicked(Self.modalPanel)
        XCTAssertEqual(ticks, 1)
    }

    func testScheduledTickFiresInAModalPanel() {
        driver.schedule(after: 0.01)
        runUntilTicked(Self.modalPanel)
        XCTAssertEqual(ticks, 1)
    }

    /// 对照：不在 common modes 里的 mode 不 tick，信号留着，回到 default mode 再 tick。
    func testAModeOutsideTheCommonModesDoesNotTick() {
        driver.signal()
        _ = CFRunLoopRunInMode(CFRunLoopMode("KelpTestMode" as CFString), 0.1, true)
        XCTAssertEqual(ticks, 0)
        runUntilTicked(.defaultMode!)
        XCTAssertEqual(ticks, 1)
    }

    /// QUIT、REPLY_TERMINATE 和帧请求都推到下一轮：答复 later 时 AppKit 在 modalPanel mode 里等。
    func testNextTurnRunsInAModalPanel() {
        Runtime.nextTurn { [unowned self] in ticks += 1 }
        runUntilTicked(Self.modalPanel)
        XCTAssertEqual(ticks, 1)
    }

    func testNoTickAfterInvalidate() {
        driver.schedule(after: 0)
        driver.signal()
        driver.invalidate()
        _ = CFRunLoopRunInMode(.defaultMode!, 0.1, false)
        XCTAssertEqual(ticks, 0)
    }
}
