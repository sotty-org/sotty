// 系统通知（AgentNotifications.swift）：权限只问一次、拒绝了不发、通知的内容、点通知切 tab。
// 不碰 UNUserNotificationCenter：授权和发送都换成记录的闭包（xctest 不是 app，默认实现什么也不做）。

import AppKit
import CSotty
import UserNotifications
import XCTest

@testable import SottyShell

@MainActor
final class AgentNotificationsTests: XCTestCase {
    var notifications: AgentNotifications!
    var status = UNAuthorizationStatus.notDetermined
    /// 用户怎么答权限询问。
    var grant = true
    var asked = 0
    var added: [UNNotificationRequest] = []
    var removed: [[String]] = []

    override func setUp() async throws {
        notifications = AgentNotifications()
        notifications.authorization = { [unowned self] in $0(status) }
        notifications.requestAuthorization = { [unowned self] done in
            asked += 1
            status = grant ? .authorized : .denied
            done(grant)
        }
        notifications.add = { [unowned self] in added.append($0) }
        notifications.removeDelivered = { [unowned self] in removed.append($0) }
    }

    let blocked = AgentNotice(tab: 7, kind: .blocked, title: "claude")

    /// 测试进程不是 .app：默认实现不碰通知中心。inApp 是 true 时不往下走：默认实现会真的去问权限。
    func testTheDefaultsStayAwayFromTheCenterInTests() {
        guard !AgentNotifications.inApp else {
            XCTFail("the test process counts as an app; the defaults would reach the notification center")
            return
        }
        let defaults = AgentNotifications()
        defaults.install()
        defaults.post(blocked)
        defaults.respond(action: UNNotificationDefaultActionIdentifier, target: 7)
        _ = CFRunLoopRunInMode(.defaultMode, 0.05, false)
    }

    /// 第一次发之前问权限，给了就发；之后不再问。
    func testAsksOnceThenPosts() throws {
        notifications.post(blocked)
        XCTAssertEqual(asked, 1)
        XCTAssertEqual(added.count, 1)
        notifications.post(AgentNotice(tab: 8, kind: .done, title: "codex"))
        XCTAssertEqual(asked, 1)
        XCTAssertEqual(added.map(\.identifier), ["agent-7", "agent-8"])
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

    /// 内容：标题是 tab 标题（空的用 "Sotty"），说明是 sentence-style 的一句，带 tab 好点回去；
    /// 同一个 tab 的 identifier 相同（新的替换旧的），只看 tab。
    func testTheContent() throws {
        status = .authorized
        notifications.post(blocked)
        notifications.post(AgentNotice(tab: 7, kind: .done, title: ""))
        let (first, second) = (added[0].content, added[1].content)
        XCTAssertEqual(first.title, "claude")
        XCTAssertEqual(first.body, "The agent is waiting for you.")
        XCTAssertEqual(second.title, "Sotty")
        XCTAssertEqual(second.body, "The agent finished.")
        XCTAssertEqual(added[0].identifier, added[1].identifier)
        XCTAssertEqual(first.threadIdentifier, "agent-7")
        XCTAssertNil(added[0].trigger, "delivered right away")
        XCTAssertEqual(AgentNotice.target(first.userInfo), 7)
        XCTAssertNil(AgentNotice.target(["tab": NSNumber(value: 7)]), "not ours")
    }

    /// 终端程序的通知：标题、副标题、正文照给的放；silent 的不出声；和 agent 通知用同一个
    /// identifier（同一个 tab 的互相替换），点了一样切 tab。
    func testATerminalNotice() throws {
        status = .authorized
        notifications.post(
            SystemNotice(tab: 7, title: "claude", subtitle: "Build", body: "Tests passed.", silent: false))
        notifications.post(SystemNotice(tab: 7, title: "", body: "Done.", silent: true))
        notifications.post(blocked)
        let (loud, quiet) = (added[0].content, added[1].content)
        XCTAssertEqual(loud.title, "claude")
        XCTAssertEqual(loud.subtitle, "Build")
        XCTAssertEqual(loud.body, "Tests passed.")
        XCTAssertNotNil(loud.sound)
        XCTAssertEqual(quiet.title, "Sotty")
        XCTAssertEqual(quiet.subtitle, "")
        XCTAssertEqual(quiet.body, "Done.")
        XCTAssertNil(quiet.sound, "silent")
        XCTAssertNotNil(added[2].content.sound, "agent notices make a sound")
        XCTAssertEqual(added.map(\.identifier), ["agent-7", "agent-7", "agent-7"])
        XCTAssertEqual(loud.threadIdentifier, "agent-7")
        XCTAssertEqual(AgentNotice.target(quiet.userInfo), 7)
        XCTAssertEqual(notifications.posted, [7])
    }

    /// 点通知：清掉这一条，交给 open；关掉通知（dismiss）不算。不是这次运行发的（posted 里没有）也清。
    func testClickingOpensTheTab() {
        status = .authorized
        var opened: [UInt64] = []
        notifications.open = { opened.append($0) }
        notifications.post(blocked)
        notifications.respond(action: UNNotificationDismissActionIdentifier, target: 7)
        notifications.respond(action: UNNotificationDefaultActionIdentifier, target: nil)
        XCTAssertEqual(opened, [])
        XCTAssertEqual(removed, [])
        notifications.respond(action: UNNotificationDefaultActionIdentifier, target: 7)
        XCTAssertEqual(opened, [7])
        XCTAssertEqual(removed, [["agent-7"]])
        XCTAssertEqual(notifications.posted, [])
        notifications.respond(action: UNNotificationDefaultActionIdentifier, target: 9)
        XCTAssertEqual(opened, [7, 9])
        XCTAssertEqual(removed, [["agent-7"], ["agent-9"]])
    }

    /// clear 只清发过、还没清的；一个都没有时不调。
    func testClearingOnlyTouchesPostedNotices() {
        status = .authorized
        notifications.post(blocked)
        notifications.post(AgentNotice(tab: 8, kind: .done, title: "codex"))
        notifications.clear([3])
        XCTAssertEqual(removed, [])
        notifications.clear([8, 3, 7])
        XCTAssertEqual(removed, [["agent-7", "agent-8"]])
        XCTAssertEqual(notifications.posted, [])
        notifications.clear([7])
        XCTAssertEqual(removed.count, 1)
    }
}
