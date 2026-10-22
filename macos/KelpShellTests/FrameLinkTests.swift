// FrameLink 的启停：要帧时跑，frame 返回 false 就停，frame 里又要了帧时不停。真的 vsync 用屏幕的
// display link（NSScreen.displayLink），不开窗口；run loop 按 mode 跑，确认 live resize
// （eventTracking）和 sheet（modalPanel）期间照样出帧。

import AppKit
import XCTest

@testable import KelpShell

@MainActor
final class FrameLinkTests: XCTestCase {
    var frames: [CFTimeInterval] = []
    var answer: () -> Bool = { false }
    var link: FrameLink!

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

    /// 在 mode 下跑主 run loop，直到画了 count 帧或者超时。
    func run(_ mode: CFRunLoopMode, until count: Int, timeout: TimeInterval = 2) {
        let deadline = Date(timeIntervalSinceNow: timeout)
        while frames.count < count && Date() < deadline {
            _ = CFRunLoopRunInMode(mode, 0.02, true)
        }
    }

    func testStartsPaused() {
        XCTAssertFalse(link.isRunning)
        run(.defaultMode, until: 1, timeout: 0.2)
        XCTAssertEqual(frames.count, 0)
    }

    func testOneRequestDrawsOneFrameThenPauses() {
        link.resume()
        XCTAssertTrue(link.isRunning)
        run(.defaultMode, until: 1)
        XCTAssertEqual(frames.count, 1)
        XCTAssertFalse(link.isRunning)
        // 停了以后不再回调。
        run(.defaultMode, until: 2, timeout: 0.2)
        XCTAssertEqual(frames.count, 1)
    }

    func testDrawsEveryVsyncWhileFrameWantsMore() {
        answer = { [unowned self] in frames.count < 3 }
        link.resume()
        run(.defaultMode, until: 3)
        XCTAssertEqual(frames.count, 3)
        XCTAssertFalse(link.isRunning)
        // 目标显示时间一帧比一帧晚。
        XCTAssertEqual(frames, frames.sorted())
        XCTAssertEqual(Set(frames).count, 3)
    }

    func testFramesComeWhileTrackingAndInAModalPanel() {
        for (i, mode) in [Self.eventTracking, Self.modalPanel].enumerated() {
            link.resume()
            run(mode, until: i + 1)
            XCTAssertEqual(frames.count, i + 1, "\(mode.rawValue)")
        }
    }

    /// frame 里 Rust 派发了 REQUEST_FRAME（resume），再返回 false：下一个 vsync 照样要画。
    func testARequestDuringTheFrameIsKept() {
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
        run(.defaultMode, until: 1, timeout: 0.2)
        XCTAssertEqual(frames.count, 0)
    }
}
