// 拖动图像换大小（DragGrowth.swift）：曲线、拖动时 run loop 在 eventTracking 模式下照样走、换会话
// 图像的时机。会话换成记录的（DragSeams），换会话图像那一步换成记录大小的，窗口不显示。

import AppKit
import CSotty
import XCTest

@testable import SottyShell

@MainActor
final class DragGrowthTests: XCTestCase {
    /// ease-out：开头快、后面慢，200 ms 到头，之后不再变。
    func testGrowthEasesOutOver200ms() {
        let g = DragGrowth(from: NSSize(width: 100, height: 28), to: NSSize(width: 300, height: 228), start: 10)
        XCTAssertEqual(g.size(at: 10), g.from)
        XCTAssertEqual(g.size(at: 9), g.from, "before the start")
        XCTAssertEqual(g.size(at: 10.2), g.to)
        XCTAssertEqual(g.size(at: 11), g.to, "after the end")
        let half = g.size(at: 10.1)
        // 1 - 0.5³ = 0.875
        XCTAssertEqual(half.width, 100 + 200 * 0.875, accuracy: 1e-9)
        XCTAssertEqual(half.height, 28 + 200 * 0.875, accuracy: 1e-9)
        XCTAssertFalse(g.finished(at: 10.199))
        XCTAssertTrue(g.finished(at: 10.21))
        XCTAssertTrue(DragGrowth.same(NSSize(width: 10, height: 10), NSSize(width: 10.4, height: 9.6)))
        XCTAssertFalse(DragGrowth.same(NSSize(width: 10, height: 10), NSSize(width: 10.5, height: 10)))
    }

    /// 只认 Debug 构建里的 "1"（测试是 Debug 构建）。
    func testDebugSwitchesTakeOnlyOne() {
        XCTAssertTrue(TerminalWindowController.debugFlag("X", ["X": "1"]))
        XCTAssertFalse(TerminalWindowController.debugFlag("X", ["X": "0"]))
        XCTAssertFalse(TerminalWindowController.debugFlag("X", [:]))
    }

    /// 开一个拖 tab 的会话（记录的），rect 比缩略图小。返回控制器、记下的每次换会话图像时的大小。
    private func startDrag(
        _ seams: DragSeams, rect: CGRect = CGRect(x: 100, y: 100, width: 120, height: 28)
    ) throws -> (TerminalWindowController, CGImage) {
        let controller = TerminalWindowController(contentSize: NSSize(width: 800, height: 600), runtime: nil)
        let view = controller.view
        let pointer = view.topLeft(CGPoint(x: rect.minX + 30, y: rect.minY + 7))
        seams.current = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseDragged, location: view.convert(pointer, to: nil), modifierFlags: [],
                timestamp: 0, windowNumber: controller.window.windowNumber, context: nil, eventNumber: 0,
                clickCount: 1, pressure: 1))
        let pixels = [UInt8](repeating: 255, count: 400 * 4 * 300)
        let thumb = try XCTUnwrap(
            pixels.withUnsafeBufferPointer {
                DragImage.thumbnail($0.baseAddress, width: 400, height: 300, stride: 1600)
            })
        return (controller, thumb)
    }

    /// 拖动会话期间 run loop 跑在 eventTracking 模式：定时器照样一帧帧走，从 rect 的大小长到缩略图的
    /// 大小，越来越大，到了就停。只在这个模式下转 run loop。
    func testTheImageGrowsWhileTheDragTracksEvents() throws {
        let seams = DragSeams()
        defer { seams.restore() }
        let saved = (TerminalWindowController.replaceSessionImage, TerminalWindowController.snapsDragImage)
        defer { (TerminalWindowController.replaceSessionImage, TerminalWindowController.snapsDragImage) = saved }
        TerminalWindowController.snapsDragImage = false
        var sizes: [NSSize] = []
        TerminalWindowController.replaceSessionImage = { sizes.append($0.dragImage!.size) }
        let rect = CGRect(x: 100, y: 100, width: 120, height: 28)
        let (controller, thumb) = try startDrag(seams, rect: rect)
        defer { controller.detach() }

        controller.beginTabDrag(TabDrag.Start(tab: 5, rect: rect, title: "t", thumb: thumb))
        XCTAssertNotNil(controller.growthTimer)
        let scale = controller.window.backingScaleFactor
        let target = NSSize(width: 400 / scale, height: 300 / scale)
        waitUntil(
            "the image to grow", controller.growthTimer == nil, timeout: 2,
            mode: CFRunLoopMode(RunLoop.Mode.eventTracking.rawValue as CFString)
        ) { $0 }

        XCTAssertEqual(sizes.first, rect.size, "starts at the rect")
        XCTAssertEqual(sizes.last, target)
        XCTAssertEqual(controller.dragImage?.size, target)
        XCTAssertGreaterThan(sizes.count, 4, "frame by frame")
        XCTAssertTrue(zip(sizes, sizes.dropFirst()).allSatisfy { $0.width <= $1.width && $0.height <= $1.height })
        XCTAssertNil(controller.dragGrowth)
        controller.sessionEnded(at: .zero, operation: .move)
    }

    /// 什么时候换会话的图像（时间换成手调的，一帧一帧走）：图像藏着时只记成待换，放回时换成当时的
    /// 大小；长到一半来了新图，从当时的大小接着长；会话结束以后不再换，定时器停。
    func testGrowthReplacesTheSessionImageOnlyWhileItShows() throws {
        let seams = DragSeams()
        defer { seams.restore() }
        let saved = (
            TerminalWindowController.replaceSessionImage, TerminalWindowController.snapsDragImage,
            TerminalWindowController.now
        )
        defer {
            (
                TerminalWindowController.replaceSessionImage, TerminalWindowController.snapsDragImage,
                TerminalWindowController.now
            ) = saved
        }
        TerminalWindowController.snapsDragImage = false
        var clock: CFTimeInterval = 100
        TerminalWindowController.now = { clock }
        var sizes: [NSSize] = []
        TerminalWindowController.replaceSessionImage = { sizes.append($0.dragImage!.size) }
        let rect = CGRect(x: 100, y: 100, width: 120, height: 28)
        let (controller, thumb) = try startDrag(seams, rect: rect)
        defer { controller.detach() }
        let scale = controller.window.backingScaleFactor
        let target = NSSize(width: 400 / scale, height: 300 / scale)

        // 标题图开的会话：rect 就是标题图的大小，不长。
        controller.beginTabDrag(TabDrag.Start(tab: 5, rect: rect, title: "t"))
        XCTAssertNil(controller.growthTimer)
        XCTAssertEqual(sizes, [])

        // 缩略图到了：马上按原来的大小换上新图，然后一帧帧长。
        controller.useDragImage(thumb, kind: UInt8(SOTTY_DROP_TAB), id: 5)
        XCTAssertEqual(sizes, [rect.size])
        XCTAssertNotNil(controller.growthTimer)
        clock += 0.1
        controller.growthTick()
        let half = DragGrowth(from: rect.size, to: target, start: 100).size(at: 100.1)
        XCTAssertEqual(sizes.last, half)

        // 藏着时只记下，放回时换成那时的大小。
        controller.view.dragImageHidden = true
        clock += 0.05
        controller.growthTick()
        XCTAssertEqual(sizes.count, 2, "not while hidden")
        XCTAssertTrue(controller.sessionImageStale)
        controller.view.dragImageHidden = false
        controller.flushSessionImage()
        XCTAssertEqual(sizes.count, 3)
        XCTAssertEqual(sizes.last, controller.dragImage?.size)
        let midway = try XCTUnwrap(controller.dragImage?.size)

        // 长到一半又来一张：从当时的大小开始，重新走 200 ms。
        controller.useDragImage(thumb, kind: UInt8(SOTTY_DROP_TAB), id: 5)
        XCTAssertEqual(controller.dragGrowth, DragGrowth(from: midway, to: target, start: clock))
        XCTAssertEqual(sizes.last, midway, "no jump")

        // 会话结束：定时器停，之后的帧、晚到的图都不再换。
        let count = sizes.count
        controller.sessionEnded(at: .zero, operation: .move)
        XCTAssertNil(controller.growthTimer)
        XCTAssertNil(controller.dragGrowth)
        clock += 0.05
        controller.growthTick()
        controller.useDragImage(thumb, kind: UInt8(SOTTY_DROP_TAB), id: 5)
        XCTAssertEqual(sizes.count, count)
    }

    /// 拖出时 Rust 已经把它画成缩略图那么大：摆在 rect 上就是了，不起定时器、不再换图。
    func testAThumbnailAlreadyAtItsSizeDoesNotGrow() throws {
        let seams = DragSeams()
        defer { seams.restore() }
        let saved = (TerminalWindowController.replaceSessionImage, TerminalWindowController.snapsDragImage)
        defer { (TerminalWindowController.replaceSessionImage, TerminalWindowController.snapsDragImage) = saved }
        TerminalWindowController.snapsDragImage = false
        var replaced = 0
        TerminalWindowController.replaceSessionImage = { _ in replaced += 1 }
        let probe = TerminalWindowController(contentSize: NSSize(width: 10, height: 10), runtime: nil)
        let scale = probe.window.backingScaleFactor
        probe.detach()
        let rect = CGRect(x: 100, y: 100, width: 400 / scale, height: 300 / scale)
        let (controller, thumb) = try startDrag(seams, rect: rect)
        defer { controller.detach() }

        controller.beginTabDrag(TabDrag.Start(tab: 5, rect: rect, title: "t", thumb: thumb))
        XCTAssertEqual(seams.sessions.first?.items.first?.draggingFrame, controller.topLeft(rect))
        XCTAssertNil(controller.growthTimer)
        XCTAssertEqual(replaced, 0)
        XCTAssertEqual(controller.dragImage?.size, rect.size)
        controller.sessionEnded(at: .zero, operation: .move)
    }

    /// 起的定时器换成只记下、不加进 run loop 的，一帧由测试调它的 body。
    @MainActor private final class Timers {
        var made: [(timer: Timer, body: @MainActor (Timer) -> Void)] = []
        let saved = (
            TerminalWindowController.scheduleGrowthTimer, TerminalWindowController.replaceSessionImage,
            TerminalWindowController.snapsDragImage, TerminalWindowController.now
        )

        init() {
            TerminalWindowController.scheduleGrowthTimer = { [unowned self] body in
                let timer = Timer(timeInterval: 1, repeats: true) { _ in }
                made.append((timer, body))
                return timer
            }
            TerminalWindowController.replaceSessionImage = { _ in }
            TerminalWindowController.snapsDragImage = false
        }

        func restore() {
            (
                TerminalWindowController.scheduleGrowthTimer, TerminalWindowController.replaceSessionImage,
                TerminalWindowController.snapsDragImage, TerminalWindowController.now
            ) = saved
        }
    }

    /// 长到一半又来新图只用原来那个定时器，不另起一个（另起的话旧的没人停，在 run loop 里一直空转）；
    /// 定时器的 body 让图长一帧；会话结束、晚到的图都不再起新的，起过的都停了。
    func testOneTimerPerGrowthAndItStopsWithTheSession() throws {
        let seams = DragSeams()
        defer { seams.restore() }
        let timers = Timers()
        defer { timers.restore() }
        var clock: CFTimeInterval = 100
        TerminalWindowController.now = { clock }
        let rect = CGRect(x: 100, y: 100, width: 120, height: 28)
        let (controller, thumb) = try startDrag(seams, rect: rect)
        defer { controller.detach() }

        controller.beginTabDrag(TabDrag.Start(tab: 5, rect: rect, title: "t"))
        controller.useDragImage(thumb, kind: UInt8(SOTTY_DROP_TAB), id: 5)
        XCTAssertEqual(timers.made.count, 1)
        let first = try XCTUnwrap(timers.made.first)
        clock += 0.1
        first.body(first.timer)
        XCTAssertGreaterThan(try XCTUnwrap(controller.dragImage?.size.height), rect.height, "the body grows it")

        controller.useDragImage(thumb, kind: UInt8(SOTTY_DROP_TAB), id: 5)
        XCTAssertEqual(timers.made.count, 1, "a new image keeps the timer")
        XCTAssertTrue(first.timer.isValid)

        controller.sessionEnded(at: .zero, operation: .move)
        controller.useDragImage(thumb, kind: UInt8(SOTTY_DROP_TAB), id: 5)
        XCTAssertEqual(timers.made.count, 1)
        XCTAssertFalse(timers.made.contains { $0.timer.isValid }, "every timer stopped")
    }

    /// 长到一半窗口 detach（关窗口、退出）：定时器停，不留到窗口没了以后。
    func testDetachStopsTheGrowth() throws {
        let seams = DragSeams()
        defer { seams.restore() }
        let timers = Timers()
        defer { timers.restore() }
        let rect = CGRect(x: 100, y: 100, width: 120, height: 28)
        let (controller, thumb) = try startDrag(seams, rect: rect)

        controller.beginTabDrag(TabDrag.Start(tab: 5, rect: rect, title: "t", thumb: thumb))
        let timer = try XCTUnwrap(timers.made.first?.timer)
        controller.detach()
        XCTAssertFalse(timer.isValid)
        XCTAssertNil(controller.growthTimer)
        XCTAssertNil(controller.dragGrowth)
    }

    /// 控制器已经释放了（body 里 weak 的 self 是 nil）：定时器自己停。
    func testTheTimerStopsItselfWithoutAController() {
        let timer = Timer(timeInterval: 1, repeats: true) { _ in }
        TerminalWindowController.growthStep(nil, timer)
        XCTAssertFalse(timer.isValid)
    }

    /// SOTTY_DRAG_IMAGE_SNAP：一下子换成缩略图的大小，不起定时器。
    func testSnappingSwapsTheSizeAtOnce() throws {
        let seams = DragSeams()
        defer { seams.restore() }
        let saved = (TerminalWindowController.replaceSessionImage, TerminalWindowController.snapsDragImage)
        defer { (TerminalWindowController.replaceSessionImage, TerminalWindowController.snapsDragImage) = saved }
        TerminalWindowController.snapsDragImage = true
        var sizes: [NSSize] = []
        TerminalWindowController.replaceSessionImage = { sizes.append($0.dragImage!.size) }
        let rect = CGRect(x: 100, y: 100, width: 120, height: 28)
        let (controller, thumb) = try startDrag(seams, rect: rect)
        defer { controller.detach() }
        let scale = controller.window.backingScaleFactor

        controller.beginTabDrag(TabDrag.Start(tab: 5, rect: rect, title: "t", thumb: thumb))
        XCTAssertEqual(seams.sessions.first?.items.first?.draggingFrame, controller.topLeft(rect), "the rect first")
        XCTAssertEqual(sizes, [NSSize(width: 400 / scale, height: 300 / scale)])
        XCTAssertNil(controller.growthTimer)
        controller.sessionEnded(at: .zero, operation: .move)
    }
}
