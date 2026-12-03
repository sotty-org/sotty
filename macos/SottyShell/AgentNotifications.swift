// 系统通知。两种来源，Rust 都判断过发不发，Swift 收到就发一条 UNUserNotification：
// - agent 的（S3，docs/design/direction.md）：agent 变成 Blocked 或 Done、Sotty 在后台时，Rust 发
//   AGENT_NOTIFY（规则在 appcore 的 attention.rs）。通知里只放 tab 标题和一句固定的说明，不放终端
//   内容：锁屏上也看得到。
// - 终端里的程序发的（OSC 9、777、99，docs/design/term-notify.md）：Rust 发 TERM_NOTIFY（规则在
//   appcore 的 term_notice.rs），文字是程序给的，已经清理、截断过。
// - 第一次发之前请求权限；用户拒绝了就不再问，之后的通知直接丢掉。
// - 同一个 tab 的新通知替换旧的，两种来源也互相替换（identifier 只按 tab：tab 的编号整个 app 里
//   唯一，挪到别的窗口也一样）。
// - 点通知：到各个窗口里找那个 tab 现在在哪，切过去，把窗口带到前面（Runtime.openNotice）。
// - 点开了、tab 关掉了：从通知中心清掉那一条（Runtime.clearClosedNotices）。
// - Sotty 在前台时到的通知不显示：侧栏的状态图标已经看得到（sotty-f6 定的 app 级规则）。
// 测试不碰 UNUserNotificationCenter：用到它的几步是可替换的闭包，默认实现在不是 .app 的进程里、
// 以及加载了 XCTest 的进程里（xctest，挂在 app 里跑的测试也算）什么也不做。

import AppKit
import CSotty
import UserNotifications

/// 一条系统通知：哪个 tab、标题、副标题、正文，出不出声。
struct SystemNotice: Equatable {
    var tab: UInt64
    var title: String
    var subtitle = ""
    var body: String
    /// 不出声（OSC 99 的 s=silent）。
    var silent = false

    var identifier: String { AgentNotice.identifier(tab) }
}

/// 一条 agent 通知：哪个 tab、为什么、tab 标题。
struct AgentNotice: Equatable {
    enum Kind: Equatable {
        /// 等人处理（权限确认、提问）。
        case blocked
        /// 做完了。
        case done

        /// sotty_agent_notify_s 的 kind：不认识的值当 blocked（sotty.h）。
        init(_ raw: UInt8) {
            self = raw == UInt8(SOTTY_AGENT_NOTIFY_DONE.rawValue) ? .done : .blocked
        }
    }

    var tab: UInt64
    var kind: Kind
    var title: String

    /// 通知的说明（sentence-style，AGENTS.md）。
    var body: String {
        switch kind {
        case .blocked: return "The agent is waiting for you."
        case .done: return "The agent finished."
        }
    }

    /// 通知的 identifier：同一个 tab 的新通知替换还没看的旧通知。
    var identifier: String { Self.identifier(tab) }

    static func identifier(_ tab: UInt64) -> String { "agent-\(tab)" }

    /// 发出去的样子：标题是 tab 标题（空的用 "Sotty"），正文是固定的说明。
    var notice: SystemNotice {
        SystemNotice(tab: tab, title: title.isEmpty ? "Sotty" : title, body: body)
    }

    /// 放进通知的 userInfo，点通知时取回来。
    static func userInfo(_ tab: UInt64) -> [AnyHashable: Any] { ["agentTab": NSNumber(value: tab)] }

    /// 从 userInfo 取回 tab；不是我们发的（缺字段）时 nil。
    static func target(_ userInfo: [AnyHashable: Any]) -> UInt64? {
        (userInfo["agentTab"] as? NSNumber)?.uint64Value
    }
}

@MainActor
final class AgentNotifications: NSObject, UNUserNotificationCenterDelegate {
    /// 进程是不是 .app，并且不是测试：xctest 没有 app bundle，常见的报告是这时调
    /// UNUserNotificationCenter.current() 会抛异常（没在这里试，也不该试）；测试挂在 app 里跑
    /// （TEST_HOST）时 bundle 是 .app，靠 XCTestCase 这个类在不在挡住，不然会真的弹权限询问。默认实现
    /// 都先看它。
    static let inApp =
        Bundle.main.bundleURL.pathExtension == "app" && NSClassFromString("XCTestCase") == nil

    /// 现在的授权状态。回调在主线程上。
    var authorization: (@escaping @MainActor (UNAuthorizationStatus) -> Void) -> Void = { done in
        guard inApp else { return }
        UNUserNotificationCenter.current().getNotificationSettings { settings in
            let status = settings.authorizationStatus
            DispatchQueue.main.async { MainActor.assumeIsolated { done(status) } }
        }
    }
    /// 请求权限：系统只在还没决定（notDetermined）时弹一次询问。回调在主线程上，参数是给没给。
    var requestAuthorization: (@escaping @MainActor (Bool) -> Void) -> Void = { done in
        guard inApp else { return }
        UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound]) { granted, _ in
            DispatchQueue.main.async { MainActor.assumeIsolated { done(granted) } }
        }
    }
    /// 交给通知中心。
    var add: @MainActor (UNNotificationRequest) -> Void = { request in
        guard inApp else { return }
        UNUserNotificationCenter.current().add(request)
    }
    /// 从通知中心清掉已经送达的几条（按 identifier）。
    var removeDelivered: @MainActor ([String]) -> Void = { identifiers in
        guard inApp else { return }
        UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: identifiers)
    }
    /// 点了通知：tab。Runtime 接上。
    var open: @MainActor (UInt64) -> Void = { _ in }

    /// 发出去、还没清掉的通知是哪些 tab 的。
    private(set) var posted: Set<UInt64> = []

    /// 成为通知中心的 delegate（点通知、前台时不显示要靠它）。只在 app 里调，越早越好。
    func install() {
        guard Self.inApp else { return }
        UNUserNotificationCenter.current().delegate = self
    }

    /// 发一条 agent 通知（见 post(_: SystemNotice)）。
    func post(_ notice: AgentNotice) {
        post(notice.notice)
    }

    /// 发一条。还没决定过权限时先问；拒绝了就丢掉，不再问。每次都查一次状态：用户可能在系统设置
    /// 里改过，查状态不会弹询问。
    func post(_ notice: SystemNotice) {
        authorization { [weak self] status in
            switch status {
            case .authorized, .provisional:
                self?.deliver(notice)
            case .notDetermined:
                self?.requestAuthorization { granted in
                    if granted { self?.deliver(notice) }
                }
            default:
                // denied，以及以后新加的状态：不发、不问。
                break
            }
        }
    }

    private func deliver(_ notice: SystemNotice) {
        let content = UNMutableNotificationContent()
        content.title = notice.title.isEmpty ? "Sotty" : notice.title
        content.subtitle = notice.subtitle
        content.body = notice.body
        content.sound = notice.silent ? nil : .default
        content.threadIdentifier = notice.identifier
        content.userInfo = AgentNotice.userInfo(notice.tab)
        add(UNNotificationRequest(identifier: notice.identifier, content: content, trigger: nil))
        posted.insert(notice.tab)
    }

    /// 清掉这几个 tab 的通知（没发过的跳过）。
    func clear(_ tabs: some Sequence<UInt64>) {
        let gone = posted.intersection(tabs)
        guard !gone.isEmpty else { return }
        posted.subtract(gone)
        removeDelivered(gone.sorted().map(AgentNotice.identifier))
    }

    /// 点了通知（不是关掉）：清掉这一条，交给 open。target 是从 userInfo 取回的 tab
    /// （AgentNotice.target）。不在 posted 里也清：可能是 Sotty 上次运行时发的。
    func respond(action: String, target: UInt64?) {
        guard action == UNNotificationDefaultActionIdentifier, let target else { return }
        posted.remove(target)
        removeDelivered([AgentNotice.identifier(target)])
        open(target)
    }

    // MARK: UNUserNotificationCenterDelegate

    /// Sotty 在前台时不显示（侧栏、tab 条的状态图标看得到）。
    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler([])
    }

    nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        // 先取成值再交给主线程：response 不跨线程传。
        let action = response.actionIdentifier
        let target = AgentNotice.target(response.notification.request.content.userInfo)
        DispatchQueue.main.async {
            MainActor.assumeIsolated { self.respond(action: action, target: target) }
            completionHandler()
        }
    }
}
