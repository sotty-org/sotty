// tab 的 VoiceOver（TabAccessibility.swift）：label 的写法和 tab 状态的播报。通知不真的发，换成记录的
// 闭包；VoiceOver 开没开也由测试定。

import AppKit
import XCTest

@testable import KelpShell

/// 换掉 Accessibility.post 和 voiceOverEnabled，记下发了什么；restore() 换回去。
@MainActor
final class Posts {
    struct Post: Equatable {
        var element: ObjectIdentifier
        var notification: NSAccessibility.Notification
        var announcement: String?
        var priority: Int?
    }

    private(set) var all: [Post] = []
    var voiceOver = true
    private let post = Accessibility.post
    private let enabled = Accessibility.voiceOverEnabled

    init() {
        Accessibility.post = { [unowned self] element, notification, info in
            all.append(
                Post(
                    element: ObjectIdentifier(element as AnyObject), notification: notification,
                    announcement: info?[.announcement] as? String, priority: info?[.priority] as? Int))
        }
        Accessibility.voiceOverEnabled = { [unowned self] in voiceOver }
    }

    func restore() {
        Accessibility.post = post
        Accessibility.voiceOverEnabled = enabled
    }

    /// 发给 element 的 .titleChanged 有几条。
    func titleChanges(_ element: AnyObject) -> Int {
        all.filter { $0.element == ObjectIdentifier(element) && $0.notification == .titleChanged }.count
    }

    /// 播报，一条一行："优先级 文字"。
    var announcements: [String] {
        all.filter { $0.notification == .announcementRequested }.map {
            "\($0.priority.map(String.init) ?? "-") \($0.announcement ?? "-")"
        }
    }

    func clear() { all = [] }
}

@MainActor
final class TabAccessibilityTests: XCTestCase {
    var posts: Posts!
    var announcer: TabAnnouncer!
    var clock: TimeInterval = 100

    override func setUp() async throws {
        posts = Posts()
        announcer = TabAnnouncer()
        announcer.now = { [unowned self] in clock }
    }

    override func tearDown() async throws {
        posts.restore()
    }

    static let high = NSAccessibilityPriorityLevel.high.rawValue
    static let medium = NSAccessibilityPriorityLevel.medium.rawValue

    func snapshot(_ tabs: (UInt64, TabStatus?, String?)...) -> TabSnapshot {
        TabSnapshot(
            active: tabs.first?.0,
            tabs: tabs.map { TabItem(id: $0.0, title: "claude \($0.0)", status: $0.1, tooltip: $0.2) })
    }

    /// 标题，有状态时接上 tooltip 的每一行。
    func testTheLabelCarriesTheStatus() {
        XCTAssertEqual(TabItem(id: 1, title: "zsh").accessibilityLabel, "zsh")
        XCTAssertEqual(
            TabItem(id: 1, title: "claude", status: .blocked, tooltip: "Waiting for you")
                .accessibilityLabel, "claude, Waiting for you")
        XCTAssertEqual(
            TabItem(id: 1, title: "claude", status: .working, tooltip: "Working\nPermissions bypassed")
                .accessibilityLabel, "claude, Working, Permissions bypassed")
    }

    /// 变成 blocked、error 用 High，变成 done 用 Medium；working、done_seen、变回 Idle 不播。第一份
    /// 快照和新出现的 tab 不播。播报发给 application 元素。
    func testStatusChangesAreAnnounced() {
        announcer.show(snapshot((1, .blocked, "Waiting for you")))
        XCTAssertEqual(posts.announcements, [], "the first snapshot")
        clock += 5
        announcer.show(snapshot((1, .working, "Working"), (2, .error, "Error")))
        clock += 5
        announcer.show(snapshot((1, .blocked, "Waiting for you"), (2, .error, "Error")))
        clock += 5
        announcer.show(snapshot((1, .done, "Done"), (2, .working, "Working")))
        clock += 5
        announcer.show(snapshot((1, .doneSeen, nil), (2, .error, "Exit 1")))
        clock += 5
        announcer.show(snapshot((1, nil, nil), (2, nil, nil)))
        XCTAssertEqual(
            posts.announcements,
            [
                "\(Self.high) claude 1, Waiting for you",
                "\(Self.medium) claude 1, Done",
                "\(Self.high) claude 2, Exit 1",
            ])
        XCTAssertTrue(posts.all.allSatisfy { $0.element == ObjectIdentifier(NSApplication.shared) })
    }

    /// 同一个 tab 2 秒内最多一条，别的 tab 不受影响。
    func testOneAnnouncementPerTabEveryTwoSeconds() {
        announcer.show(snapshot((1, .working, nil), (2, .working, nil)))
        announcer.show(snapshot((1, .blocked, "Waiting for you"), (2, .working, nil)))
        clock += 1
        announcer.show(snapshot((1, .working, nil), (2, .working, nil)))
        clock += 0.5
        announcer.show(snapshot((1, .done, "Done"), (2, .blocked, "Waiting for you")))
        XCTAssertEqual(
            posts.announcements,
            ["\(Self.high) claude 1, Waiting for you", "\(Self.high) claude 2, Waiting for you"])
        clock += 0.5
        announcer.show(snapshot((1, .working, nil), (2, .working, nil)))
        announcer.show(snapshot((1, .blocked, "Waiting for you"), (2, .working, nil)))
        XCTAssertEqual(posts.announcements.count, 3, "two seconds later")
    }

    /// VoiceOver 关着时不播，但照样记下状态：打开以后不补播关着时的变化，也不占 2 秒的名额。
    func testNothingIsAnnouncedWithoutVoiceOver() {
        posts.voiceOver = false
        announcer.show(snapshot((1, .working, nil)))
        announcer.show(snapshot((1, .blocked, "Waiting for you")))
        XCTAssertEqual(posts.all, [])
        posts.voiceOver = true
        announcer.show(snapshot((1, .blocked, "Waiting for you")))
        XCTAssertEqual(posts.all, [], "no catching up")
        announcer.show(snapshot((1, .error, "Error")))
        XCTAssertEqual(posts.announcements, ["\(Self.high) claude 1, Error"])
    }

    /// 关掉的 tab 不留着：同一个 id 再出现时算新的，不播。
    func testAClosedTabIsForgotten() {
        announcer.show(snapshot((1, .working, nil)))
        announcer.show(snapshot())
        announcer.show(snapshot((1, .blocked, "Waiting for you")))
        XCTAssertEqual(posts.all, [])
    }

    /// label 变了才发 .titleChanged；第一次设、换了 tab 都不发。
    func testTitleChangedOnlyForTheSameTab() {
        let view = NSView()
        Accessibility.setLabel("zsh", of: view)
        Accessibility.setLabel("zsh", of: view)
        XCTAssertEqual(posts.titleChanges(view), 0)
        Accessibility.setLabel("zsh, Working", of: view)
        XCTAssertEqual(posts.titleChanges(view), 1)
        Accessibility.setLabel("vim", of: view, sameTab: false)
        XCTAssertEqual(posts.titleChanges(view), 1)
        XCTAssertEqual(view.accessibilityLabel(), "vim")
    }
}
