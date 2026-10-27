// 交接时窗口几何的编解码和摆放（HandoffGeometry）。窗口只建不显示，全屏换成假的。

import AppKit
import XCTest

@testable import KelpShell

@MainActor
final class HandoffGeometryTests: XCTestCase {
    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
    }

    // MARK: 编解码

    func testTheGeometryRoundTrips() {
        let geometry = HandoffGeometry(
            frame: CGRect(x: -1200.5, y: 80, width: 900, height: 640), fullScreen: true, miniaturized: false,
            key: true)
        let bytes = geometry.encoded()
        XCTAssertFalse(bytes.isEmpty)
        XCTAssertLessThanOrEqual(bytes.count, HandoffGeometry.maxBytes)
        XCTAssertEqual(HandoffGeometry.decode(bytes), geometry)
    }

    /// 认不了的一律 nil（窗口用默认几何），不崩。
    func testUnreadableBytesDecodeToNil() {
        let good = HandoffGeometry(frame: CGRect(x: 0, y: 0, width: 800, height: 600)).encoded()
        var json = try! JSONSerialization.jsonObject(with: good) as! [String: Any]
        func bytes(_ change: (inout [String: Any]) -> Void) -> Data {
            var copy = json
            change(&copy)
            return try! JSONSerialization.data(withJSONObject: copy)
        }
        XCTAssertNil(HandoffGeometry.decode(Data()))
        XCTAssertNil(HandoffGeometry.decode(Data("not json".utf8)))
        XCTAssertNil(HandoffGeometry.decode(Data([0xff, 0x00, 0x7b])))
        XCTAssertNil(HandoffGeometry.decode(bytes { $0["v"] = 2 }), "a version it does not know")
        XCTAssertNil(HandoffGeometry.decode(bytes { $0["v"] = nil }))
        XCTAssertNil(HandoffGeometry.decode(bytes { $0["key"] = nil }))
        XCTAssertNil(HandoffGeometry.decode(bytes { $0["frame"] = [[0, 0], [0, 600]] }), "zero width")
        XCTAssertNil(HandoffGeometry.decode(bytes { $0["frame"] = [[0, 0], [800, -1]] }), "negative height")
        XCTAssertNil(HandoffGeometry.decode(bytes { $0["frame"] = "0 0 800 600" }))
        XCTAssertNil(
            HandoffGeometry.decode(
                Data(#"{"frame":[[1e999,0],[800,600]],"fullScreen":false,"key":false,"miniaturized":false,"v":1}"#.utf8)),
            "a number out of range")
        // 太长：合法的 JSON，只是超过 4 KiB。
        json["pad"] = String(repeating: "x", count: HandoffGeometry.maxBytes)
        let long = try! JSONSerialization.data(withJSONObject: json)
        XCTAssertGreaterThan(long.count, HandoffGeometry.maxBytes)
        XCTAssertNil(HandoffGeometry.decode(long))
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

    func testItReadsTheWindow() {
        let window = NSWindow(
            contentRect: NSRect(x: 120, y: 90, width: 700, height: 500), styleMask: [.titled, .resizable],
            backing: .buffered, defer: true)
        defer { window.close() }
        window.isReleasedWhenClosed = false
        let saved = TerminalWindowController.isFullScreen
        defer { TerminalWindowController.isFullScreen = saved }

        TerminalWindowController.isFullScreen = { _ in false }
        var geometry = HandoffGeometry(window: window)
        XCTAssertEqual(geometry.frame, window.frame)
        XCTAssertFalse(geometry.fullScreen)
        XCTAssertFalse(geometry.miniaturized)
        XCTAssertFalse(geometry.key, "a window that is never shown is not key")

        TerminalWindowController.isFullScreen = { $0 === window }
        geometry = HandoffGeometry(window: window)
        XCTAssertTrue(geometry.fullScreen)
        XCTAssertFalse(window.isVisible)
    }

    // MARK: 摆放

    let main = HandoffGeometry.Screen(
        frame: CGRect(x: 0, y: 0, width: 1512, height: 982), visibleFrame: CGRect(x: 0, y: 70, width: 1512, height: 879))
    let left = HandoffGeometry.Screen(
        frame: CGRect(x: -1920, y: 0, width: 1920, height: 1080),
        visibleFrame: CGRect(x: -1920, y: 0, width: 1920, height: 1055))

    func testAFrameOnAScreenStaysPut() {
        let onLeft = CGRect(x: -1500, y: 100, width: 900, height: 600)
        XCTAssertEqual(HandoffGeometry.placedFrame(onLeft, screens: [main, left]), onLeft)
        // 只露出一角也算在屏幕上：用户自己拖成这样的，不替用户挪。
        let corner = CGRect(x: 1500, y: 900, width: 900, height: 600)
        XCTAssertEqual(HandoffGeometry.placedFrame(corner, screens: [main]), corner)
    }

    func testAFrameOffEveryScreenMovesToTheMainScreen() {
        let onLeft = CGRect(x: -1500, y: 100, width: 900, height: 600)
        let placed = HandoffGeometry.placedFrame(onLeft, screens: [main])
        XCTAssertEqual(placed.size, onLeft.size)
        XCTAssertEqual(placed.midX, main.visibleFrame.midX)
        XCTAssertEqual(placed.midY, main.visibleFrame.midY)
        XCTAssertTrue(main.visibleFrame.contains(placed))
    }

    func testAFrameTooBigForTheMainScreenShrinks() {
        let big = CGRect(x: -1920, y: 0, width: 1920, height: 1055)
        let placed = HandoffGeometry.placedFrame(big, screens: [main])
        XCTAssertEqual(placed, main.visibleFrame)
    }

    func testNoScreensKeepsTheFrame() {
        let frame = CGRect(x: -1500, y: 100, width: 900, height: 600)
        XCTAssertEqual(HandoffGeometry.placedFrame(frame, screens: []), frame)
    }
}
