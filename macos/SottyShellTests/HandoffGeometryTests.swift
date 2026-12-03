// 交接时窗口几何的编解码和摆放（HandoffGeometry），以及窗口控制器记下的全屏、zoom 之前的 frame。
// 窗口只建不显示，全屏、zoom 换成假的。

import AppKit
import XCTest

@testable import SottyShell

@MainActor
final class HandoffGeometryTests: XCTestCase {
    private var savedFullScreen: ((NSWindow) -> Bool)!
    private var savedZoomed: ((NSWindow) -> Bool)!

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        savedFullScreen = TerminalWindowController.isFullScreen
        savedZoomed = TerminalWindowController.isZoomed
    }

    override func tearDown() async throws {
        TerminalWindowController.isFullScreen = savedFullScreen
        TerminalWindowController.isZoomed = savedZoomed
    }

    // MARK: 编解码

    func testTheGeometryRoundTrips() {
        let geometry = HandoffGeometry(
            frame: CGRect(x: -1920, y: 0, width: 1920, height: 1080),
            restoreFrame: CGRect(x: -1200.5, y: 80, width: 900, height: 640), fullScreen: true, zoomed: true,
            miniaturized: false, key: true)
        let bytes = geometry.encoded()
        XCTAssertFalse(bytes.isEmpty)
        XCTAssertLessThanOrEqual(bytes.count, HandoffGeometry.maxBytes)
        XCTAssertEqual(HandoffGeometry.decode(bytes), geometry)
        let plain = HandoffGeometry(frame: CGRect(x: 10, y: 20, width: 800, height: 600))
        XCTAssertEqual(HandoffGeometry.decode(plain.encoded()), plain)
    }

    /// 认不了的一律 nil（窗口用默认几何），不崩。
    func testUnreadableBytesDecodeToNil() {
        let good = HandoffGeometry(
            frame: CGRect(x: 0, y: 0, width: 800, height: 600), restoreFrame: CGRect(x: 0, y: 0, width: 700, height: 500)
        ).encoded()
        var json = try! JSONSerialization.jsonObject(with: good) as! [String: Any]
        func bytes(_ change: (inout [String: Any]) -> Void) -> Data {
            var copy = json
            change(&copy)
            return try! JSONSerialization.data(withJSONObject: copy)
        }
        XCTAssertNotNil(HandoffGeometry.decode(bytes { _ in }))
        XCTAssertNil(HandoffGeometry.decode(Data()))
        XCTAssertNil(HandoffGeometry.decode(Data("not json".utf8)))
        XCTAssertNil(HandoffGeometry.decode(Data([0xff, 0x00, 0x7b])))
        XCTAssertNil(HandoffGeometry.decode(bytes { $0["v"] = 2 }), "a version it does not know")
        XCTAssertNil(HandoffGeometry.decode(bytes { $0["v"] = nil }))
        XCTAssertNil(HandoffGeometry.decode(bytes { $0["key"] = nil }))
        XCTAssertNil(HandoffGeometry.decode(bytes { $0["zoomed"] = nil }))
        XCTAssertNil(HandoffGeometry.decode(bytes { $0["frame"] = [[0, 0], [0, 600]] }), "zero width")
        XCTAssertNil(HandoffGeometry.decode(bytes { $0["frame"] = [[0, 0], [800, -1]] }), "negative height")
        XCTAssertNil(HandoffGeometry.decode(bytes { $0["frame"] = "0 0 800 600" }))
        XCTAssertNil(HandoffGeometry.decode(bytes { $0["restoreFrame"] = [[0, 0], [700, 0]] }), "zero restore height")
        XCTAssertNil(
            HandoffGeometry.decode(
                Data(
                    #"{"frame":[[1e999,0],[800,600]],"fullScreen":false,"key":false,"miniaturized":false,"v":1,"zoomed":false}"#
                        .utf8)),
            "a number out of range")
        // 太长：合法的 JSON，只是超过 4 KiB。
        json["pad"] = String(repeating: "x", count: HandoffGeometry.maxBytes)
        let long = try! JSONSerialization.data(withJSONObject: json)
        XCTAssertGreaterThan(long.count, HandoffGeometry.maxBytes)
        XCTAssertNil(HandoffGeometry.decode(long))
    }

    /// 宽、高到 100000 pt 还认，再大就当作坏数据；restoreFrame 也一样。
    func testHugeSizesDecodeToNil() {
        let side = HandoffGeometry.maxSide
        func decode(frame: CGRect, restore: CGRect? = nil) -> HandoffGeometry? {
            HandoffGeometry.decode(HandoffGeometry(frame: frame, restoreFrame: restore).encoded())
        }
        XCTAssertNotNil(decode(frame: CGRect(x: 0, y: 0, width: side, height: side)))
        XCTAssertNil(decode(frame: CGRect(x: 0, y: 0, width: side + 1, height: 600)))
        XCTAssertNil(decode(frame: CGRect(x: 0, y: 0, width: 800, height: side + 1)))
        let frame = CGRect(x: 0, y: 0, width: 800, height: 600)
        XCTAssertNil(decode(frame: frame, restore: CGRect(x: 0, y: 0, width: side + 1, height: 600)))
        XCTAssertNil(decode(frame: frame, restore: CGRect(x: 0, y: 0, width: 800, height: side + 1)))
    }

    /// 多出来的键不管：以后在版本 1 里加可选的字段，旧的读法照样认。
    func testUnknownKeysAreIgnored() throws {
        let geometry = HandoffGeometry(frame: CGRect(x: 10, y: 20, width: 800, height: 600), miniaturized: true)
        var json = try XCTUnwrap(JSONSerialization.jsonObject(with: geometry.encoded()) as? [String: Any])
        json["later"] = ["a": 1]
        XCTAssertEqual(HandoffGeometry.decode(try JSONSerialization.data(withJSONObject: json)), geometry)
    }

    /// frame 里有非有限的数时编不出来，交出去的是空的，那一头当作没给。
    func testANonFiniteFrameEncodesToNothing() {
        let geometry = HandoffGeometry(frame: CGRect(x: CGFloat.nan, y: 0, width: 800, height: 600))
        XCTAssertNil(HandoffGeometry.decode(geometry.encoded()))
    }

    // MARK: 读窗口

    private func makeWindow() -> NSWindow {
        let window = NSWindow(
            contentRect: NSRect(x: 120, y: 90, width: 700, height: 500), styleMask: [.titled, .resizable],
            backing: .buffered, defer: true)
        window.isReleasedWhenClosed = false
        return window
    }

    func testItReadsTheWindow() {
        let window = makeWindow()
        defer { window.close() }
        let normal = CGRect(x: 1, y: 2, width: 300, height: 200)
        TerminalWindowController.isFullScreen = { _ in false }
        TerminalWindowController.isZoomed = { _ in false }
        var geometry = HandoffGeometry(window: window, normalFrame: normal)
        XCTAssertEqual(geometry.frame, window.frame)
        XCTAssertNil(geometry.restoreFrame, "only full screen and zoom carry the earlier frame")
        XCTAssertFalse(geometry.fullScreen)
        XCTAssertFalse(geometry.zoomed)
        XCTAssertFalse(geometry.miniaturized)
        XCTAssertFalse(geometry.key, "a window that is never shown is not key")

        TerminalWindowController.isFullScreen = { $0 === window }
        geometry = HandoffGeometry(window: window, normalFrame: normal)
        XCTAssertTrue(geometry.fullScreen)
        XCTAssertFalse(geometry.zoomed)
        XCTAssertEqual(geometry.restoreFrame, normal)

        TerminalWindowController.isFullScreen = { _ in false }
        TerminalWindowController.isZoomed = { $0 === window }
        geometry = HandoffGeometry(window: window, normalFrame: normal)
        XCTAssertFalse(geometry.fullScreen)
        XCTAssertTrue(geometry.zoomed)
        XCTAssertEqual(geometry.restoreFrame, normal)
        XCTAssertFalse(window.isVisible)
    }

    /// 窗口控制器在进全屏、zoom 之前记下 frame；已经 zoom 了再进全屏、或者取消 zoom 时不改。
    func testTheControllerRemembersTheFrameBeforeFullScreenAndZoom() {
        let controller = TerminalWindowController(contentSize: NSSize(width: 600, height: 400), runtime: nil)
        defer { controller.detach() }
        let window = controller.window
        var zoomed = false
        TerminalWindowController.isZoomed = { _ in zoomed }
        let notice = Notification(name: NSWindow.willEnterFullScreenNotification, object: window)
        XCTAssertNil(controller.normalFrame)

        let first = CGRect(x: 100, y: 100, width: 600, height: 400)
        window.setFrame(first, display: false)
        controller.windowWillEnterFullScreen(notice)
        XCTAssertEqual(controller.normalFrame, first)

        let second = CGRect(x: 200, y: 150, width: 640, height: 420)
        window.setFrame(second, display: false)
        XCTAssertTrue(controller.windowShouldZoom(window, toFrame: CGRect(x: 0, y: 0, width: 1000, height: 800)))
        XCTAssertEqual(controller.normalFrame, second)

        // zoom 以后：再进全屏、取消 zoom 都留着 zoom 之前的。
        zoomed = true
        window.setFrame(CGRect(x: 0, y: 0, width: 1000, height: 800), display: false)
        controller.windowWillEnterFullScreen(notice)
        XCTAssertEqual(controller.normalFrame, second)
        XCTAssertTrue(controller.windowShouldZoom(window, toFrame: second))
        XCTAssertEqual(controller.normalFrame, second)

        TerminalWindowController.isFullScreen = { $0 === window }
        XCTAssertEqual(controller.handoffGeometry.restoreFrame, second)
        XCTAssertFalse(window.isVisible)
    }

    // MARK: 摆放

    let main = HandoffGeometry.Screen(
        frame: CGRect(x: 0, y: 0, width: 1512, height: 982), visibleFrame: CGRect(x: 0, y: 70, width: 1512, height: 879))
    let left = HandoffGeometry.Screen(
        frame: CGRect(x: -1920, y: 0, width: 1920, height: 1080),
        visibleFrame: CGRect(x: -1920, y: 0, width: 1920, height: 1055))
    /// 拖动区的高度（标题栏那么高）。
    let drag: CGFloat = 28

    private func placed(_ frame: CGRect, _ screens: [HandoffGeometry.Screen]) -> CGRect {
        HandoffGeometry.placedFrame(frame, dragHeight: drag, screens: screens)
    }

    func testAFrameOnAScreenStaysPut() {
        let onLeft = CGRect(x: -1500, y: 100, width: 900, height: 600)
        XCTAssertEqual(placed(onLeft, [main, left]), onLeft)
        XCTAssertEqual(placed(onLeft, [left, main]), onLeft)
    }

    /// 拖动区在可见区域里露出 40 pt 宽、1 pt 高就够：用户拖得回来，不替用户挪。
    func testADragStripThatShowsEnoughStaysPut() {
        // 右边只露出 40 pt。
        let right = CGRect(x: main.visibleFrame.maxX - 40, y: 300, width: 900, height: 600)
        XCTAssertEqual(placed(right, [main]), right)
        // 顶在可见区域的底边上，拖动区只有 1 pt 在里面。
        let low = CGRect(x: 100, y: main.visibleFrame.minY + 1 - 600, width: 900, height: 600)
        XCTAssertEqual(placed(low, [main]), low)
    }

    func testADragStripThatShowsTooLittleMoves() {
        let right = CGRect(x: main.visibleFrame.maxX - 39, y: 300, width: 900, height: 600)
        XCTAssertNotEqual(placed(right, [main]), right, "39 pt wide")
        // 拖动区刚好贴着可见区域的底边，没有重叠。
        let low = CGRect(x: 100, y: main.visibleFrame.minY - 600, width: 900, height: 600)
        XCTAssertNotEqual(placed(low, [main]), low, "0 pt high")
        // 窗口下面大半还在屏幕上，只有顶上的拖动区出了上边：拖不到了。
        let high = CGRect(x: 100, y: main.visibleFrame.maxY - 500, width: 900, height: 600)
        XCTAssertTrue(main.visibleFrame.intersects(high))
        XCTAssertNotEqual(placed(high, [main]), high)
    }

    /// 拖动区只落在菜单栏或 Dock 那一条里：在屏幕上，但不在可见区域里，要挪。
    func testADragStripBehindTheMenuBarOrDockMoves() {
        let menuBar = CGRect(x: 100, y: main.frame.maxY - 4 - 600, width: 900, height: 600)
        XCTAssertTrue(main.frame.intersects(menuBar))
        XCTAssertNotEqual(placed(menuBar, [main]), menuBar)
        let dock = CGRect(x: 100, y: main.visibleFrame.minY - 30 - 600 + drag, width: 900, height: 600)
        XCTAssertTrue(main.frame.contains(CGPoint(x: dock.midX, y: dock.maxY - 1)))
        XCTAssertNotEqual(placed(dock, [main]), dock)
    }

    func testAFrameOffEveryScreenMovesToTheMainScreen() {
        let gone = CGRect(x: -1500, y: 100, width: 900, height: 600)
        let placed = placed(gone, [main])
        XCTAssertEqual(placed.size, gone.size)
        XCTAssertEqual(placed.midX, main.visibleFrame.midX)
        XCTAssertEqual(placed.midY, main.visibleFrame.midY)
        XCTAssertTrue(main.visibleFrame.contains(placed))
    }

    /// 多块屏幕时挪到第一块（主屏），不管别的屏幕排在哪。
    func testWithSeveralScreensItMovesToTheFirst() {
        let right = HandoffGeometry.Screen(
            frame: CGRect(x: 1512, y: 0, width: 2560, height: 1440),
            visibleFrame: CGRect(x: 1512, y: 0, width: 2560, height: 1415))
        let gone = CGRect(x: 5000, y: 5000, width: 900, height: 600)
        for screens in [[main, left, right], [main, right, left]] {
            let placed = placed(gone, screens)
            XCTAssertEqual(placed.midX, main.visibleFrame.midX)
            XCTAssertEqual(placed.midY, main.visibleFrame.midY)
        }
    }

    func testAFrameTooBigForTheMainScreenShrinks() {
        let big = CGRect(x: -1920, y: 0, width: 1920, height: 1055)
        XCTAssertEqual(placed(big, [main]), main.visibleFrame)
    }

    func testNoScreensKeepsTheFrame() {
        let frame = CGRect(x: -1500, y: 100, width: 900, height: 600)
        XCTAssertEqual(placed(frame, []), frame)
    }
}
