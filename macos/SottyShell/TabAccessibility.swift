// tab 的 VoiceOver（docs/design/macos-accessibility.md §1.4、§3）：tab 的 label 写法，和 tab 状态
// 变了时的播报。Drawn 下给每个 tab 建无障碍元素在 A2b（macos-shell.md "回到 Drawn" 第 2 步的"还没有的"）。标题、tooltip 可能带路径、主机名，不写进日志。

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
    /// delay 秒以后在主线程调 body，返回取消用的闭包。开着菜单、拖动的时候也照样到点。测试换成手动
    /// 触发的。
    static var schedule: (TimeInterval, @escaping @MainActor () -> Void) -> () -> Void = { delay, body in
        let timer = Timer(timeInterval: delay, repeats: false) { _ in MainActor.assumeIsolated(body) }
        RunLoop.main.add(timer, forMode: .common)
        return { timer.invalidate() }
    }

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
/// error 时用 High，变成 done 时用 Medium。新出现的 tab 不播。
/// 同一个 tab 2 秒内最多播一条。窗口内来的不丢：排着，只留最新的一条，窗口到了再播（last wins），
/// blocked 之后马上 done，"Done" 照样听得到。排着的和上一条播过的状态一样（blocked → working →
/// blocked）、窗口里已经变回不用播的状态（working、Idle）也不播；tab 关掉了，排着的丢掉。VoiceOver
/// 关着时照样记下快照，只是不播也不排、不建定时器，打开以后不会补播关着时的变化。
@MainActor
final class TabAnnouncer {
    static let interval: TimeInterval = 2

    private struct Announcement {
        var status: TabStatus?
        var label: String
        var priority: NSAccessibilityPriorityLevel
    }

    private var last: [UInt64: TabStatus?] = [:]
    /// 每个 tab 上次播报的时间和状态。
    private var announced: [UInt64: (time: TimeInterval, status: TabStatus?)] = [:]
    /// 窗口内来的，每个 tab 最多排一条。
    private var pending: [UInt64: Announcement] = [:]
    /// 排着的那条的定时器，调了就取消。和 pending 的 key 一样。
    private var timers: [UInt64: () -> Void] = [:]
    /// 现在的时间（秒，单调）。测试换成手拨的钟。
    var now: () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }
    /// delay 秒以后在主线程调 body，返回取消用的闭包。测试换成手动触发的。
    var schedule = Accessibility.schedule

    func show(_ snapshot: TabSnapshot) {
        var next: [UInt64: TabStatus?] = [:]
        for tab in snapshot.tabs {
            next[tab.id] = tab.status
            guard let old = last[tab.id], old != tab.status, let priority = Self.priority(tab.status),
                Accessibility.voiceOverEnabled()
            else { continue }
            request(tab.id, Announcement(status: tab.status, label: tab.accessibilityLabel, priority: priority))
        }
        last = next
        announced = announced.filter { next[$0.key] != nil }
        for id in pending.keys where next[id] == nil { drop(id) }
    }

    /// 窗口关了（TWC.detach）：排着的都不播，定时器都取消。
    func cancel() {
        for id in pending.keys { drop(id) }
    }

    private func drop(_ id: UInt64) {
        pending[id] = nil
        timers.removeValue(forKey: id)?()
    }

    private func request(_ id: UInt64, _ announcement: Announcement) {
        let time = now()
        guard let at = announced[id]?.time, time - at < Self.interval else {
            return post(id, announcement, at: time)
        }
        // 已经排着一条时定时器也已经有了，换掉内容就行：文字和优先级都用最新的。
        if pending.updateValue(announcement, forKey: id) == nil {
            timers[id] = schedule(at + Self.interval - time) { [weak self] in self?.flush(id) }
        }
    }

    /// 窗口到了：播排着的那条。按现在的状态再看一次：已经不是它了（变回 working、Idle）就不播。
    private func flush(_ id: UInt64) {
        timers[id] = nil
        guard let announcement = pending.removeValue(forKey: id), last[id] == .some(announcement.status),
            announcement.status != announced[id]?.status, Accessibility.voiceOverEnabled()
        else { return }
        post(id, announcement, at: now())
    }

    private func post(_ id: UInt64, _ announcement: Announcement, at time: TimeInterval) {
        announced[id] = (time, announcement.status)
        Accessibility.post(
            NSApplication.shared, .announcementRequested,
            [.announcement: announcement.label, .priority: announcement.priority.rawValue])
    }

    private static func priority(_ status: TabStatus?) -> NSAccessibilityPriorityLevel? {
        switch status {
        case .blocked, .error: return .high
        case .done: return .medium
        case .working, .doneSeen, nil: return nil
        }
    }
}
