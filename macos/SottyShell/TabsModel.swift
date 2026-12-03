// 窗口的 tab 列表（TABS_CHANGED 的快照，docs/design/macos-shell.md §3.6）。tab 条和侧栏归 Rust 画，
// Swift 用它播报 tab 的状态变化（TabAnnouncer）、点 agent 通知时找 tab 在哪个窗口。

import AppKit

/// tab 上的状态图标（sotty-app.md §6.4）。nil 是 Idle，不显示图标。
enum TabStatus: String {
    case working, blocked, done
    case doneSeen = "done_seen"
    case error
}

/// 快照里的一个 tab。
struct TabItem: Equatable, Identifiable {
    /// TabId，sotty_tab_select 按它。
    let id: UInt64
    /// 已经去掉了 agent 的状态字形，原样显示。可能带路径、主机名，不要写进日志。
    var title: String
    var status: TabStatus?
    /// 状态的说明（VoiceOver 的 label 接上它），可能两行。status 为 nil 时也是 nil。
    var tooltip: String?
    /// 所有 pane 的子进程都退出了：标题用淡色。
    var exited: Bool
    /// 一行补充说明（最多 120 字符，working 时是 nil），VoiceOver 的 help 用，不进 label、不播报。
    /// 可能带路径，不要写进日志。
    var detail: String?

    init(
        id: UInt64, title: String, status: TabStatus? = nil, tooltip: String? = nil,
        exited: Bool = false, detail: String? = nil
    ) {
        self.id = id
        self.title = title
        self.status = status
        self.tooltip = tooltip
        self.exited = exited
        self.detail = detail
    }
}

/// TABS_CHANGED：窗口的整份 tab 列表。收到后整份替换，按 id 对比。
struct TabSnapshot: Equatable {
    /// 活动 tab。没有 tab 时（关窗口途中）是 nil。
    var active: UInt64?
    var tabs: [TabItem]

    static let empty = TabSnapshot(active: nil, tabs: [])

    init(active: UInt64?, tabs: [TabItem]) {
        self.active = active
        self.tabs = tabs
    }

    /// 解码 data.string。不是这个形状时返回 nil，调用方留着旧的。日志只记长度：标题里可能有路径，
    /// 解码错误的描述里也可能带着值。status 不认识的值当 nil（以后 Rust 加的状态）。
    init?(json: Data) {
        guard let raw = try? JSONDecoder().decode(Raw.self, from: json) else {
            NSLog("Sotty: TABS_CHANGED has malformed JSON (%ld bytes)", json.count)
            return nil
        }
        self.init(
            active: raw.active,
            tabs: raw.tabs.map {
                TabItem(
                    id: $0.id, title: $0.title, status: $0.status.flatMap(TabStatus.init(rawValue:)),
                    tooltip: $0.tooltip, exited: $0.exited, detail: $0.detail)
            })
    }

    private struct Raw: Decodable {
        var active: UInt64?
        var tabs: [RawTab]
    }

    private struct RawTab: Decodable {
        var id: UInt64
        var title: String
        var status: String?
        var tooltip: String?
        var exited: Bool
        var detail: String?
    }
}
