// tab 的 VoiceOver（docs/design/macos-accessibility.md §1.4、§3）：顶部 tab 条和侧栏共用的 label
// 写法，和 tab 状态变了时的播报。标题、tooltip 可能带路径、主机名，不写进日志。

import AppKit

/// 发给 VoiceOver 的通知都经过这里。测试换成记录的闭包。
@MainActor
enum Accessibility {
    /// NSAccessibility.post。
    static var post: (Any, NSAccessibility.Notification, [NSAccessibility.NotificationUserInfoKey: Any]?) -> Void = {
        NSAccessibility.post(element: $0, notification: $1, userInfo: $2)
    }
    /// VoiceOver 开着没有。关着时不播报。
    static var voiceOverEnabled: () -> Bool = { NSWorkspace.shared.isVoiceOverEnabled }

    /// 改 view 的 label；同一个 tab 的 label 变了时发 .titleChanged（tab 的状态写在 label 里，§3）。
    /// 第一次设（还没有 label）、表格的一格拿去给另一个 tab 用（sameTab 为 false）都不发。
    static func setLabel(_ label: String?, of view: NSView, sameTab: Bool = true) {
        let old = view.accessibilityLabel()
        guard old != label else { return }
        view.setAccessibilityLabel(label)
        if sameTab, old != nil { post(view, .titleChanged, nil) }
    }
}

extension TabItem {
    /// VoiceOver 读的 label：标题，有状态时接上 tooltip 的每一行，用逗号隔开，例如
    /// "claude, Waiting for you, Permissions bypassed"。状态不放 value：radio 的 value 是选没选中，
    /// 表格的行没有文字 value（§3）。
    var accessibilityLabel: String {
        let lines = (tooltip ?? "").split(separator: "\n").map(String.init)
        return ([title] + lines).joined(separator: ", ")
    }
}

/// tab 状态变了时播报（§1.4 的"tab 状态"）：比较前后两份 TABS_CHANGED，按 id 对，变成 blocked、
/// error 时用 High，变成 done 时用 Medium。同一个 tab 2 秒内最多一条，多的丢掉。新出现的 tab 不播。
/// VoiceOver 关着时照样记下快照，只是不播，打开以后不会把关着时的变化补播出来。
@MainActor
final class TabAnnouncer {
    static let interval: TimeInterval = 2
    private var last: [UInt64: TabStatus?] = [:]
    /// 每个 tab 上次播报的时间。
    private var announced: [UInt64: TimeInterval] = [:]
    /// 现在的时间（秒，单调）。测试换成手拨的钟。
    var now: () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }

    func show(_ snapshot: TabSnapshot) {
        let time = now()
        var next: [UInt64: TabStatus?] = [:]
        for tab in snapshot.tabs {
            next[tab.id] = tab.status
            guard let old = last[tab.id], old != tab.status, let priority = Self.priority(tab.status)
            else { continue }
            if let at = announced[tab.id], time - at < Self.interval { continue }
            guard Accessibility.voiceOverEnabled() else { continue }
            announced[tab.id] = time
            Accessibility.post(
                NSApplication.shared, .announcementRequested,
                [.announcement: tab.accessibilityLabel, .priority: priority.rawValue])
        }
        last = next
        announced = announced.filter { next[$0.key] != nil }
    }

    private static func priority(_ status: TabStatus?) -> NSAccessibilityPriorityLevel? {
        switch status {
        case .blocked, .error: return .high
        case .done: return .medium
        case .working, .doneSeen, nil: return nil
        }
    }
}
