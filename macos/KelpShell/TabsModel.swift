// 原生 tab 栏的数据（KELP_CHROME_NATIVE，docs/design/macos-shell.md §3.6 第 4a 阶段第 2、3 节）：
// TABS_CHANGED 的快照，和 Swift 调回 Rust 的 kelp_tab_*。侧栏（4a-2）和顶部 tab 条（4a-3）共用。

import AppKit

/// tab 上的状态图标（kelp-app.md §6.4）。nil 是 Idle，不显示图标。
enum TabStatus: String {
    case working, blocked, done
    case doneSeen = "done_seen"
    case error
}

/// 快照里的一个 tab。
struct TabItem: Equatable, Identifiable {
    /// TabId，之后的 kelp_tab_* 都按它。
    let id: UInt64
    /// 已经去掉了 agent 的状态字形，原样显示。可能带路径、主机名，不要写进日志。
    var title: String
    var status: TabStatus?
    /// 状态图标上的 tooltip（只挂在图标上），可能两行。status 为 nil 时也是 nil。
    var tooltip: String?
    /// 所有 pane 的子进程都退出了：标题用淡色。
    var exited: Bool

    init(
        id: UInt64, title: String, status: TabStatus? = nil, tooltip: String? = nil,
        exited: Bool = false
    ) {
        self.id = id
        self.title = title
        self.status = status
        self.tooltip = tooltip
        self.exited = exited
    }
}

/// TABS_CHANGED：窗口的整份 tab 列表。收到后整份替换，按 id 对比；悬停、拖动中、就地编辑中这些
/// 状态在 Swift 那边，不在快照里。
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
            NSLog("Kelp: TABS_CHANGED has malformed JSON (%ld bytes)", json.count)
            return nil
        }
        self.init(
            active: raw.active,
            tabs: raw.tabs.map {
                TabItem(
                    id: $0.id, title: $0.title, status: $0.status.flatMap(TabStatus.init(rawValue:)),
                    tooltip: $0.tooltip, exited: $0.exited)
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
    }
}

/// Swift 调回 Rust 的 tab 操作（kelp_tab_*，都在主线程）。TerminalWindowController 接到它的窗口上，
/// 测试换成记录调用的闭包。
struct TabActions {
    /// 点了 tab：kelp_tab_select。
    var select: @MainActor (UInt64) -> Void = { _ in }
    /// 点了 ×、中键：kelp_tab_close（里面有任务在跑时 Rust 先确认）。
    var close: @MainActor (UInt64) -> Void = { _ in }
    /// +：kelp_tab_new。
    var new: @MainActor () -> Void = {}
    /// pane 拖到 tab 栏上松手：kelp_pane_move_to_tab。参数是 pane、插到哪一格（按最后一份快照，
    /// 0...n）、从哪个窗口拖来的。
    var movePane: @MainActor (UInt64, Int, NSWindow) -> Void = { _, _, _ in }
    /// tab 拖到 tab 栏上松手：kelp_tab_move_to_window。参数是 tab、插到哪一格（按最后一份快照，
    /// 0...n）。tab 可以在别的窗口里，同一个窗口里就是排序。
    var moveTab: @MainActor (UInt64, Int) -> Void = { _, _ in }
    /// 开始拖 tab：参数是按下那一点的屏幕坐标。
    var tabDragBegan: @MainActor (NSPoint) -> Void = { _ in }
    /// 拖 tab 结束：参数是 tab、松手的屏幕坐标、放下了没有（operation 不是 none）。没放下时可能开
    /// 新窗口放它（kelp_tab_move_to_new_window，TabDrag.swift）。
    var tabDragEnded: @MainActor (UInt64, NSPoint, Bool) -> Void = { _, _, _ in }
    /// 就地改名提交：kelp_tab_rename。参数是 tab、输入框里的文字、进入编辑时预填的标题。取消不调。
    var rename: @MainActor (UInt64, String, String) -> Void = { _, _, _ in }
    /// 右键或 Ctrl+点击 tab：kelp_tab_context_menu。view 和点（view 的坐标）是菜单弹出的地方：Rust
    /// 发的 POPUP_MENU 不带位置（anchor 为 SAVED），窗口只在这次调用期间记着它们。不要在效果回调里
    /// 调：那时 POPUP_MENU 要等这次派发返回以后才发，位置已经清掉了，菜单不弹。
    var contextMenu: @MainActor (UInt64, NSView, NSPoint) -> Void = { _, _, _ in }
    /// 右键 tab 栏的空白处：kelp_tab_bar_context_menu。view 和点同上。
    var barContextMenu: @MainActor (NSView, NSPoint) -> Void = { _, _ in }
}
