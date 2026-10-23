// agent 的系统通知（AgentNotifications.swift）：权限只问一次、拒绝了不发、通知的内容、点通知切 tab。
// 不碰 UNUserNotificationCenter：授权和发送都换成记录的闭包（xctest 不是 app，默认实现什么也不做）。

import AppKit
import CKelp
import UserNotifications
import XCTest

@testable import KelpShell

@MainActor
final class AgentNotificationsTests: XCTestCase {
    var notifications: AgentNotifications!
    var status = UNAuthorizationStatus.notDetermined
    /// 用户怎么答权限询问。
    var grant = true
    var asked = 0
    var added: [UNNotificationRequest] = []

    override func setUp() async throws {
        notifications = AgentNotifications()
        notifications.authorization = { [unowned self] in $0(status) }
        notifications.requestAuthorization = { [unowned self] done in
            asked += 1
            status = grant ? .authorized : .denied
            done(grant)
        }
        notifications.add = { [unowned self] in added.append($0) }
    }

    let blocked = AgentNotice(window: 12, tab: 7, kind: .blocked, title: "claude")

    /// 测试进程不是 .app：默认实现不碰通知中心。
    func testTheDefaultsStayAwayFromTheCenterInTests() {
        XCTAssertFalse(AgentNotifications.inApp)
        let defaults = AgentNotifications()
        defaults.install()
        defaults.post(blocked)
        _ = CFRunLoopRunInMode(.defaultMode, 0.05, false)
    }

    /// 第一次发之前问权限，给了就发；之后不再问。
    func testAsksOnceThenPosts() throws {
        notifications.post(blocked)
        XCTAssertEqual(asked, 1)
        XCTAssertEqual(added.count, 1)
        notifications.post(AgentNotice(window: 12, tab: 8, kind: .done, title: "codex"))
        XCTAssertEqual(asked, 1)
        XCTAssertEqual(added.map(\.identifier), ["agent-12-7", "agent-12-8"])
    }

    /// 拒绝了：这一条不发，之后的也不发、不再问。
    func testADeniedRequestIsNotAskedAgain() {
        grant = false
        notifications.post(blocked)
        notifications.post(blocked)
        XCTAssertEqual(asked, 1)
        XCTAssertEqual(added, [])
    }

    /// 用户之后在系统设置里打开了：每次发之前查状态，接着就能发。
    func testPermissionTurnedOnLaterIsFollowed() {
        status = .denied
        notifications.post(blocked)
        status = .provisional
        notifications.post(blocked)
        XCTAssertEqual(asked, 0)
        XCTAssertEqual(added.count, 1)
    }

    /// 内容：标题是 tab 标题（空的用 "Kelp"），说明是 sentence-style 的一句，带窗口和 tab 好点回去；
    /// 同一个 tab 的 identifier 相同（新的替换旧的）。
    func testTheContent() throws {
        status = .authorized
        notifications.post(blocked)
        notifications.post(AgentNotice(window: 12, tab: 7, kind: .done, title: ""))
        let (first, second) = (added[0].content, added[1].content)
        XCTAssertEqual(first.title, "claude")
        XCTAssertEqual(first.body, "The agent is waiting for you.")
        XCTAssertEqual(second.title, "Kelp")
        XCTAssertEqual(second.body, "The agent finished.")
        XCTAssertEqual(added[0].identifier, added[1].identifier)
        XCTAssertEqual(first.threadIdentifier, "agent-12-7")
        XCTAssertNil(added[0].trigger, "delivered right away")
        let target = try XCTUnwrap(AgentNotice.target(first.userInfo))
        XCTAssertEqual(target.window, 12)
        XCTAssertEqual(target.tab, 7)
        XCTAssertNil(AgentNotice.target(["tab": NSNumber(value: 7)]), "not ours")
    }

    /// 点通知交给 open；关掉通知（dismiss）不算。
    func testClickingOpensTheTab() {
        var opened: [String] = []
        notifications.open = { opened.append("\($0) \($1)") }
        notifications.respond(action: UNNotificationDismissActionIdentifier, target: (12, 7))
        notifications.respond(action: UNNotificationDefaultActionIdentifier, target: nil)
        notifications.respond(action: UNNotificationDefaultActionIdentifier, target: (12, 7))
        XCTAssertEqual(opened, ["12 7"])
    }
}
