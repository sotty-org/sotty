// agent 的系统通知（S3，docs/design/direction.md）：agent 变成 Blocked 或 Done、Kelp 在后台时，Rust
// 发 AGENT_NOTIFY（规则在 appcore 的 attention.rs，Swift 不再判断），这里发一条 UNUserNotification。
// - 第一次发之前请求权限；用户拒绝了就不再问，之后的通知直接丢掉。
// - 通知里只放 tab 标题和一句固定的说明，不放终端内容：锁屏上也看得到。同一个 tab 的新通知替换旧的。
// - 点通知：切到那个 tab，把窗口带到前面（Runtime.openNotice）。
// - Kelp 在前台时到的通知不显示：侧栏的状态图标已经看得到（kelp-f6 定的 app 级规则）。
// 测试不碰 UNUserNotificationCenter：用到它的几步是可替换的闭包，默认实现在不是 .app 的进程里
// （xctest）什么也不做。

import AppKit
import CKelp
import UserNotifications

/// 一条 agent 通知：哪个窗口（NSWindow.windowNumber）的哪个 tab、为什么、tab 标题。
struct AgentNotice: Equatable {
    enum Kind: Equatable {
        /// 等人处理（权限确认、提问）。
        case blocked
        /// 做完了。
        case done

        /// kelp_agent_notify_s 的 kind：不认识的值当 blocked（kelp.h）。
        init(_ raw: UInt8) {
            self = raw == UInt8(KELP_AGENT_NOTIFY_DONE.rawValue) ? .done : .blocked
        }
    }

    var window: Int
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
    var identifier: String { "agent-\(window)-\(tab)" }

    /// 放进通知的 userInfo，点通知时取回来。
    var userInfo: [AnyHashable: Any] { ["window": window, "tab": NSNumber(value: tab)] }

    /// 从 userInfo 取回窗口和 tab；不是我们发的（缺字段）时 nil。
    static func target(_ userInfo: [AnyHashable: Any]) -> (window: Int, tab: UInt64)? {
        guard let window = userInfo["window"] as? Int, let tab = userInfo["tab"] as? NSNumber else {
            return nil
        }
        return (window, tab.uint64Value)
    }
}

@MainActor
final class AgentNotifications: NSObject, UNUserNotificationCenterDelegate {
    /// 进程是不是 .app：xctest 没有 app bundle，常见的报告是这时调 UNUserNotificationCenter.current()
    /// 会抛异常（没在这里试，也不该试），默认实现都先看它。
    static let inApp = Bundle.main.bundleURL.pathExtension == "app"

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
    /// 点了通知：窗口号、tab。Runtime 接上。
    var open: @MainActor (Int, UInt64) -> Void = { _, _ in }

    /// 成为通知中心的 delegate（点通知、前台时不显示要靠它）。只在 app 里调，越早越好。
    func install() {
        guard Self.inApp else { return }
        UNUserNotificationCenter.current().delegate = self
    }

    /// 发一条。还没决定过权限时先问；拒绝了就丢掉，不再问。每次都查一次状态：用户可能在系统设置
    /// 里改过，查状态不会弹询问。
    func post(_ notice: AgentNotice) {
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

    private func deliver(_ notice: AgentNotice) {
        let content = UNMutableNotificationContent()
        content.title = notice.title.isEmpty ? "Kelp" : notice.title
        content.body = notice.body
        content.sound = .default
        content.threadIdentifier = notice.identifier
        content.userInfo = notice.userInfo
        add(UNNotificationRequest(identifier: notice.identifier, content: content, trigger: nil))
    }

    /// 点了通知（不是关掉）：交给 open。target 是从 userInfo 取回的（AgentNotice.target）。
    func respond(action: String, target: (window: Int, tab: UInt64)?) {
        guard action == UNNotificationDefaultActionIdentifier, let target else { return }
        open(target.window, target.tab)
    }

    // MARK: UNUserNotificationCenterDelegate

    /// Kelp 在前台时不显示（侧栏、tab 条的状态图标看得到）。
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
