// 右键菜单（ContextMenu.swift）：POPUP_MENU 的 JSON、能不能用、选中的回报、弹出位置的换算。
// 不调 popUp：它会进菜单跟踪、真的显示出来，弹出要手动验收。

import AppKit
import XCTest

@testable import SottyShell

@MainActor
final class ContextMenuTests: XCTestCase {
    /// performActionForItem 经 NSApp 发 action：NSApp 还没建的话什么也不发。
    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
    }

    static let json = Data(
        #"""
        [
          {"kind": "command", "id": 3, "title": "Copy", "shortcut": {"key": "c", "shift": false, "option": false, "control": false}, "enabled": false},
          {"kind": "command", "id": 4, "title": "Paste", "shortcut": null, "enabled": true},
          {"kind": "separator"},
          {"kind": "command", "id": 9, "title": "Rename Tab…", "shortcut": null, "enabled": true}
        ]
        """#.utf8)

    func testItemsAndEnabledState() throws {
        let menu = try XCTUnwrap(ContextMenu(json: Self.json) { _ in })
        XCTAssertFalse(menu.autoenablesItems, "Rust already decided what is enabled")
        XCTAssertEqual(menu.items.map(\.title), ["Copy", "Paste", "", "Rename Tab…"])
        // 分隔线本来就是 disabled。
        XCTAssertEqual(menu.items.map(\.isEnabled), [false, true, false, true])
        XCTAssertEqual(menu.items[0].keyEquivalent, "c")
        XCTAssertEqual(menu.items[0].keyEquivalentModifierMask, .command)
        XCTAssertTrue(menu.items[2].isSeparatorItem)
        // update 不会改掉 Rust 给的状态。
        menu.update()
        XCTAssertEqual(menu.items.map(\.isEnabled), [false, true, false, true])
    }

    func testChoosingAnItemReportsItsID() throws {
        var chosen: [UInt32] = []
        let menu = try XCTUnwrap(ContextMenu(json: Self.json) { chosen.append($0) })
        menu.performActionForItem(at: 3)
        menu.performActionForItem(at: 1)
        XCTAssertEqual(chosen, [9, 4])
    }

    /// 勾选和子菜单照 JSON：子菜单只有一层，不自动启用，enabled 是 Rust 算好的。选中子项回报它的 id。
    func testChecksAndSubmenus() throws {
        let json = Data(
            #"""
            [
              {"kind": "submenu", "title": "Group Tabs", "enabled": true, "items": [
                {"kind": "command", "id": 20, "title": "None", "shortcut": null, "enabled": true, "checked": false},
                {"kind": "separator"},
                {"kind": "command", "id": 21, "title": "By Status", "shortcut": null, "enabled": true, "checked": true}
              ]},
              {"kind": "submenu", "title": "Edit", "enabled": false, "items": [
                {"kind": "command", "id": 3, "title": "Copy", "shortcut": null, "enabled": false, "checked": false}
              ]},
              {"kind": "command", "id": 4, "title": "Paste", "shortcut": null, "enabled": true, "checked": true}
            ]
            """#.utf8)
        var chosen: [UInt32] = []
        let menu = try XCTUnwrap(ContextMenu(json: json) { chosen.append($0) })
        XCTAssertEqual(menu.items.map(\.title), ["Group Tabs", "Edit", "Paste"])
        XCTAssertEqual(menu.items.map(\.isEnabled), [true, false, true])
        XCTAssertEqual(menu.items[2].state, .on)
        let groups = try XCTUnwrap(menu.items[0].submenu)
        XCTAssertFalse(groups.autoenablesItems)
        XCTAssertEqual(groups.items.map(\.title), ["None", "", "By Status"])
        XCTAssertEqual(groups.items.map(\.state), [.off, .off, .on])
        menu.update()
        groups.update()
        XCTAssertEqual(menu.items.map(\.isEnabled), [true, false, true], "update keeps Rust's answer")
        XCTAssertEqual(groups.items.map(\.isEnabled), [true, false, true])
        XCTAssertEqual(menu.items[1].submenu?.items.map(\.isEnabled), [false])
        groups.performActionForItem(at: 2)
        XCTAssertEqual(chosen, [21])
    }

    func testMalformedJSON() {
        for bad in ["", "{}", #"[{"kind": "command", "id": 1}]"#, #"[{"kind": "submenu"}]"#] {
            XCTAssertNil(ContextMenu(json: Data(bad.utf8)) { _ in }, bad)
        }
    }

    /// (x, y) 的原点在 view 看得见的左上角；view 翻不翻转、bounds 原点是不是 0 都一样。
    func testLocation() {
        let view = NSView(frame: NSRect(x: 0, y: 0, width: 400, height: 300))
        XCTAssertEqual(ContextMenu.location(in: view, x: 10, y: 20), NSPoint(x: 10, y: 280))
        view.bounds.origin = NSPoint(x: 5, y: 7)
        XCTAssertEqual(ContextMenu.location(in: view, x: 10, y: 20), NSPoint(x: 15, y: 287))
        let flipped = FlippedView(frame: NSRect(x: 0, y: 0, width: 400, height: 300))
        flipped.bounds.origin = NSPoint(x: 5, y: 7)
        XCTAssertEqual(ContextMenu.location(in: flipped, x: 10, y: 20), NSPoint(x: 15, y: 27))
    }
}

final class FlippedView: NSView {
    override var isFlipped: Bool { true }
}
