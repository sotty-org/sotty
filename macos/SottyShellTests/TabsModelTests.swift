// TABS_CHANGED 的解码（TabsModel.swift）。JSON 的形状照 sotty.h 的 SOTTY_EFFECT_TABS_CHANGED。

import XCTest

@testable import SottyShell

final class TabsModelTests: XCTestCase {
    func snapshot(_ json: String) -> TabSnapshot? {
        TabSnapshot(json: Data(json.utf8))
    }

    func testDecodesTheSnapshot() throws {
        let s = try XCTUnwrap(
            snapshot(
                """
                {"active": 5, "tabs": [
                  {"id": 5, "title": "zsh", "status": null, "tooltip": null, "exited": false},
                  {"id": 7, "title": "claude", "status": "working",
                   "tooltip": "Working\\nPermissions bypassed", "exited": false},
                  {"id": 9, "title": "done", "status": "done_seen", "tooltip": "Done", "exited": true,
                   "detail": "Run /login to authenticate"}
                ]}
                """))
        XCTAssertEqual(
            s,
            TabSnapshot(
                active: 5,
                tabs: [
                    TabItem(id: 5, title: "zsh"),
                    TabItem(
                        id: 7, title: "claude", status: .working,
                        tooltip: "Working\nPermissions bypassed"),
                    TabItem(
                        id: 9, title: "done", status: .doneSeen, tooltip: "Done", exited: true,
                        detail: "Run /login to authenticate"),
                ]))
    }

    /// 每种状态都认得；以后 Rust 加的、Swift 还不认识的当 nil（不显示图标），整份照样解出来。
    func testStatuses() throws {
        let names = ["working", "blocked", "done", "done_seen", "error", "progress"]
        let tabs = names.enumerated().map { i, name in
            #"{"id": \#(i), "title": "t", "status": "\#(name)", "tooltip": "x", "exited": false}"#
        }
        let s = try XCTUnwrap(snapshot(#"{"active": 0, "tabs": [\#(tabs.joined(separator: ","))]}"#))
        XCTAssertEqual(s.tabs.map(\.status), [.working, .blocked, .done, .doneSeen, .error, nil])
    }

    /// 关窗口途中没有 tab：active 是 null。
    func testNoTabs() {
        XCTAssertEqual(snapshot(#"{"active": null, "tabs": []}"#), .empty)
    }

    /// TabId 是 u64：超过 2^53 也不丢精度（不经过 Double）。
    func testLargeIDs() throws {
        let big = UInt64.max - 1
        let s = try XCTUnwrap(
            snapshot(
                #"{"active": \#(big), "tabs": [{"id": \#(big), "title": "a", "status": null, "tooltip": null, "exited": false}]}"#
            ))
        XCTAssertEqual(s.active, big)
        XCTAssertEqual(s.tabs.map(\.id), [big])
    }

    /// 不是这个形状：返回 nil，调用方留着旧的。
    func testMalformed() {
        XCTAssertNil(snapshot("not json"))
        XCTAssertNil(snapshot(#"{"tabs": [{"id": 1}]}"#))
        XCTAssertNil(snapshot(#"{"active": -1, "tabs": []}"#))
        XCTAssertNil(snapshot(#"{"active": 1, "tabs": [{"id": "1", "title": "a", "exited": false}]}"#))
    }
}
