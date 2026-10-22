// tab 的状态图标（TabStatusIcon.swift）：每种状态的图标和颜色、Reduce Motion、tooltip、辅助功能。
// 图标只建不放进窗口。

import AppKit
import XCTest

@testable import KelpShell

@MainActor
final class TabStatusIconTests: XCTestCase {
    var reduceMotion = false
    var saved: (@MainActor () -> Bool)!

    override func setUp() async throws {
        saved = TabStatusIcon.reduceMotion
        TabStatusIcon.reduceMotion = { [unowned self] in reduceMotion }
    }

    override func tearDown() async throws {
        TabStatusIcon.reduceMotion = saved
    }

    func icon(_ status: TabStatus?) -> TabStatusIcon {
        let icon = TabStatusIcon()
        icon.status = status
        return icon
    }

    /// 子树里的 spinner 和 Core Animation 的动画。
    func motion(in view: NSView) -> [String] {
        var found: [String] = []
        if view is NSProgressIndicator { found.append("spinner") }
        found += view.layer?.animationKeys() ?? []
        for sub in view.subviews { found += motion(in: sub) }
        return found
    }

    func shownImage(_ icon: TabStatusIcon) -> NSImage? {
        icon.subviews.compactMap { $0 as? NSImageView }.first { !$0.isHidden }?.image
    }

    /// 每种状态都有系统里真有的 SF Symbol，Idle 没有图标；没有 Sparkles 一类（AGENTS.md）。
    func testEveryStatusHasAPlainSymbol() throws {
        let all: [TabStatus] = [.working, .blocked, .done, .doneSeen, .error]
        for status in all {
            let name = try XCTUnwrap(TabStatusIcon.symbol(for: status), "\(status)")
            XCTAssertNotNil(NSImage(systemSymbolName: name, accessibilityDescription: nil), name)
            XCTAssertFalse(name.contains("sparkle"), name)
            XCTAssertNotNil(TabStatusIcon.tint(for: status), "\(status)")
        }
        XCTAssertNil(TabStatusIcon.symbol(for: nil))
        XCTAssertEqual(TabStatusIcon.tint(for: .blocked), .controlAccentColor)
        XCTAssertNotEqual(TabStatusIcon.tint(for: .done), TabStatusIcon.tint(for: .blocked))

        XCTAssertNil(shownImage(icon(nil)))
        XCTAssertEqual(motion(in: icon(nil)), [])
        for status in all where status != .working {
            XCTAssertNotNil(shownImage(icon(status)), "\(status)")
            XCTAssertEqual(motion(in: icon(status)), [], "\(status)")
        }
    }

    /// working 转 spinner，不显示静态图标；换成别的状态时 spinner 去掉。
    func testWorkingSpins() {
        let icon = icon(.working)
        XCTAssertNotNil(icon.spinner)
        XCTAssertTrue(motion(in: icon).contains("spinner"))
        XCTAssertNil(shownImage(icon))
        icon.status = .done
        XCTAssertNil(icon.spinner)
        XCTAssertEqual(motion(in: icon), [])
        XCTAssertNotNil(shownImage(icon))
    }

    /// 开了 Reduce Motion：working 是静态图标，子树里没有 spinner，也没有任何动画；系统设置中途变了
    /// 也跟着换。
    func testReduceMotionStopsEveryAnimation() {
        reduceMotion = true
        let still = icon(.working)
        XCTAssertNil(still.spinner)
        XCTAssertEqual(motion(in: still), [])
        XCTAssertNotNil(shownImage(still))

        reduceMotion = false
        let spinning = icon(.working)
        XCTAssertNotNil(spinning.spinner)
        reduceMotion = true
        // 和系统设置变了时一样：NSWorkspace 发通知。
        NSWorkspace.shared.notificationCenter.post(
            name: NSWorkspace.accessibilityDisplayOptionsDidChangeNotification, object: nil)
        XCTAssertNil(spinning.spinner)
        XCTAssertEqual(motion(in: spinning), [])
        XCTAssertNotNil(shownImage(spinning))

        reduceMotion = false
        spinning.reduceMotionChanged()
        XCTAssertNotNil(spinning.spinner)
    }

    /// tooltip 挂在图标上；图标自己不是辅助功能元素（VoiceOver 读 tab 那一行）。
    func testTooltipAndAccessibility() {
        let icon = icon(.working)
        icon.tooltip = "Working\nPermissions bypassed"
        XCTAssertEqual(icon.toolTip, "Working\nPermissions bypassed")
        icon.tooltip = nil
        XCTAssertNil(icon.toolTip)
        XCTAssertFalse(icon.isAccessibilityElement())
        for sub in icon.subviews {
            XCTAssertFalse(sub.isAccessibilityElement(), "\(type(of: sub))")
        }
    }
}
