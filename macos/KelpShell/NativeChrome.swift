// 原生的 tab 栏和侧栏（KELP_CHROME_NATIVE，docs/design/macos-shell.md §3.6 第 4a 阶段）：窗口内容换成
// NSSplitViewController，终端一栏加上左边的 sidebar 或右边的 inspector。tab 在顶部时没有侧栏。
// 侧栏的宽度和折叠以 Rust 的状态文件为准：按 TAB_LAYOUT_CHANGED 设，用户改了才回报
// （kelp_window_sidebar_changed），不设 autosaveName。

import AppKit
import CKelp

/// tab 栏、侧栏和标题栏由谁画（kelp_chrome_e）。建窗口时定，之后不变。
enum WindowChrome {
    /// Rust 画在 TerminalView 里（第 4a 阶段之前）。
    case drawn
    /// Swift 用原生控件画，TerminalView 里只有终端区。
    case native

    var cValue: UInt32 {
        switch self {
        case .drawn: UInt32(KELP_CHROME_DRAWN.rawValue)
        case .native: UInt32(KELP_CHROME_NATIVE.rawValue)
        }
    }

    /// 开发期间默认 Rust 画（第 4a 阶段分几批合进来）。`defaults write <bundle id> KelpNativeChrome
    /// -bool YES` 或启动参数 `-KelpNativeChrome YES` 换成原生。建窗口时读；测试直接改它。
    static var preferred: WindowChrome =
        UserDefaults.standard.bool(forKey: "KelpNativeChrome") ? .native : .drawn
}

/// TAB_LAYOUT_CHANGED 的数据（kelp_tab_layout_s）。
struct TabLayout: Equatable {
    enum Position: Equatable { case top, left, right }

    var position: Position
    /// 侧栏折叠着；position 为 top 时无意义。
    var collapsed: Bool
    var sidebarGlass: Bool
    var width: CGFloat
    var minWidth: CGFloat
    var maxWidth: CGFloat

    init(
        position: Position, collapsed: Bool = false, sidebarGlass: Bool = true, width: CGFloat = 200,
        minWidth: CGFloat = 120, maxWidth: CGFloat = 480
    ) {
        self.position = position
        self.collapsed = collapsed
        self.sidebarGlass = sidebarGlass
        self.width = width
        self.minWidth = minWidth
        self.maxWidth = maxWidth
    }

    init(_ c: kelp_tab_layout_s) {
        // 不认识的位置当顶部。
        let position: Position =
            switch kelp_tab_position_e(rawValue: UInt32(c.position)) {
            case KELP_TAB_POSITION_LEFT: .left
            case KELP_TAB_POSITION_RIGHT: .right
            default: .top
            }
        self.init(
            position: position, collapsed: c.collapsed, sidebarGlass: c.sidebar_glass,
            width: CGFloat(c.width), minWidth: CGFloat(c.min_width), maxWidth: CGFloat(c.max_width))
    }
}

/// 窗口的内容：终端一栏，加上按 TabLayout 摆的侧栏。
@MainActor
final class ChromeController: NSSplitViewController {
    let terminal: TerminalView
    private let terminalItem: NSSplitViewItem
    /// 窗口的 toolbar（Toolbar.swift），item 跟着位置换。由 TerminalWindowController 装到窗口上。
    let toolbar = ChromeToolbar()
    /// 终端上面、标题栏下面那一条（右侧栏和左侧栏时都有）。
    let titlebarStrip = TitlebarStrip()
    /// 主题背景色，带终端的不透明度（SET_BACKGROUND）。条和纯色侧栏用它。
    private var background: NSColor = .clear
    private(set) var sidebarItem: NSSplitViewItem?
    private(set) var layout: TabLayout?
    /// 用户改了侧栏（拖完分隔条、拖到边上折叠或展开、toggleSidebar）：宽度（点）和折叠。
    var sidebarChanged: (CGFloat, Bool) -> Void = { _, _ in }
    /// 最后一份 TABS_CHANGED。位置变了重建侧栏时交给新的那一栏。
    private(set) var tabs = TabSnapshot.empty
    /// 顶部 tab 条和侧栏上的 tab 操作。
    var tabActions = TabActions() {
        didSet {
            toolbar.actions = tabActions
            sidebarTabs?.actions = tabActions
        }
    }
    private var minWidth: NSLayoutConstraint!
    private var minHeight: NSLayoutConstraint!
    /// 侧栏展开时的宽度。折叠以后回报它，不报折叠后的 0。只在按布局设好、用户拖完分隔条时更新：
    /// 折叠动画途中、窗口变窄挤小侧栏这类不是用户改的宽度不记。
    private var expandedWidth: CGFloat = 0
    /// 按下分隔条时侧栏的宽度和折叠，松手时比较。
    private var dragStart: (width: CGFloat, collapsed: Bool)?

    init(container: TerminalContainer, size: NSSize) {
        terminal = container.terminal
        let pane = NSViewController()
        container.frame = NSRect(origin: .zero, size: size)
        pane.view = container
        terminalItem = NSSplitViewItem(viewController: pane)
        super.init(nibName: nil, bundle: nil)
        let split = ChromeSplitView()
        split.isVertical = true
        split.dividerStyle = .thin
        split.dragBegan = { [weak self] in self?.dragStart = self?.sidebarState }
        split.dragEnded = { [weak self] in self?.endDrag() }
        splitView = split
        // 终端顶到标题栏下面（safe area）：右侧栏时上面那条是终端背景色，拖动和双击交给系统
        // （right-sidebar-titlebar.md 的 A2）；左侧栏时侧栏铺满窗口高度，红绿灯在侧栏上。
        terminal.translatesAutoresizingMaskIntoConstraints = false
        titlebarStrip.translatesAutoresizingMaskIntoConstraints = false
        pane.view.addSubview(titlebarStrip, positioned: .below, relativeTo: terminal)
        minWidth = terminal.widthAnchor.constraint(greaterThanOrEqualToConstant: 0)
        minHeight = terminal.heightAnchor.constraint(greaterThanOrEqualToConstant: 0)
        // 不用 required：全屏时窗口尺寸固定，字号很大时满足不了，AppKit 会报 unsatisfiable。999 仍然
        // 高于拖窗口边缘的优先级（dragThatCanResizeWindow），照样挡住用户把窗口拖小。
        minWidth.priority = .init(999)
        minHeight.priority = .init(999)
        NSLayoutConstraint.activate([
            terminal.leadingAnchor.constraint(equalTo: pane.view.leadingAnchor),
            terminal.trailingAnchor.constraint(equalTo: pane.view.trailingAnchor),
            terminal.topAnchor.constraint(equalTo: pane.view.safeAreaLayoutGuide.topAnchor),
            terminal.bottomAnchor.constraint(equalTo: pane.view.bottomAnchor),
            titlebarStrip.leadingAnchor.constraint(equalTo: pane.view.leadingAnchor),
            titlebarStrip.trailingAnchor.constraint(equalTo: pane.view.trailingAnchor),
            titlebarStrip.topAnchor.constraint(equalTo: pane.view.topAnchor),
            titlebarStrip.bottomAnchor.constraint(equalTo: terminal.topAnchor),
            minWidth, minHeight,
        ])
        addSplitViewItem(terminalItem)
        view.frame = NSRect(origin: .zero, size: size)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    /// SET_MIN_SIZE：终端区的最小尺寸。窗口的最小尺寸由 AppKit 按约束合出来（加上侧栏的
    /// minimumThickness 和标题栏）。
    func setTerminalMinSize(_ size: NSSize) {
        minWidth.constant = size.width
        minHeight.constant = size.height
    }

    /// SET_BACKGROUND：主题背景色，alpha 是终端的不透明度。
    func setBackground(_ color: NSColor) {
        background = color
        titlebarStrip.color = color
        (sidebarItem?.viewController.view as? SidebarBackground)?.color = color
    }

    /// TAB_LAYOUT_CHANGED。位置变了重建侧栏那一项。按它设好以后不回报。animate 为 false 时
    /// 折叠不做动画（建窗口时、位置刚换）。
    func apply(_ new: TabLayout, animate: Bool) {
        let old = layout
        layout = new
        if old?.position != new.position {
            // 正在改名的那一栏要换掉了：先提交（TabRename.swift）。
            toolbar.tabStrip.rename.commitNow()
            sidebarTabs?.rename.commitNow()
            if let sidebarItem { removeSplitViewItem(sidebarItem) }
            sidebarItem = makeSidebarItem(new.position)
            if let sidebarItem {
                // 左侧栏在终端前面；addSplitViewItem 总是加在最后。
                if new.position == .left {
                    insertSplitViewItem(sidebarItem, at: 0)
                } else {
                    addSplitViewItem(sidebarItem)
                }
            }
            // 侧栏那一项在 split view 里以后再换：separator 要跟着它的分隔条。
            toolbar.setPosition(new.position)
        }
        guard let sidebarItem else { return }
        // 宽度由 split view 按 minimumThickness、maximumThickness 夹，不另外夹。
        sidebarItem.minimumThickness = new.minWidth
        sidebarItem.maximumThickness = new.maxWidth
        expandedWidth = new.width
        setSidebarBackground(new.sidebarGlass)
        if !new.collapsed {
            // 先展开再定位置：折叠着的那一栏 setPosition 不生效。
            sidebarItem.isCollapsed = false
            view.layoutSubtreeIfNeeded()
            setSidebarWidth(new.width)
            // 记实际的宽度（夹过的）：之后回报的是它。
            expandedWidth = sidebarWidth
        } else if sidebarItem.isCollapsed != new.collapsed {
            // 收起以后输入框看不见，打的字会进到看不见的地方：先提交。带动画收起时输入框什么时候
            // 失焦说不准，所以不靠失焦提交。变异测不出这一行：测试里收起侧栏，输入框当场失焦，
            // 照样提交了。
            sidebarTabs?.rename.commitNow()
            if animate && old?.position == new.position {
                sidebarItem.animator().isCollapsed = true
            } else {
                sidebarItem.isCollapsed = true
            }
        }
    }

    /// TABS_CHANGED：存下来，转给顶部的 tab 条和现在的侧栏（tab 在顶部时没有侧栏列表）。
    func showTabs(_ snapshot: TabSnapshot) {
        tabs = snapshot
        toolbar.tabStrip.show(snapshot)
        sidebarTabs?.show(snapshot)
    }

    /// BEGIN_TAB_RENAME：在 tab 现在所在的那一栏（顶部 tab 条或侧栏）开始就地改名。侧栏收起时
    /// 不开始：输入框看不见（和 Drawn 模式 Rust 的 begin_rename 一样）。
    func beginRename(_ id: UInt64) {
        if let sidebarTabs {
            guard sidebarItem?.isCollapsed == false else { return }
            sidebarTabs.beginRename(id)
        } else {
            toolbar.tabStrip.beginRename(id)
        }
    }

    /// 窗口要关了：移走改名的输入框，不提交（Rust 那边窗口已经没了）。不移走的话 InlineField
    /// 一直留着自己，连带格子和窗口都放不掉。
    func abandonRename() {
        toolbar.tabStrip.rename.abandon()
        sidebarTabs?.rename.abandon()
    }

    /// 侧栏里的 tab 列表。tab 在顶部时 nil。
    var sidebarTabs: SidebarTabsController? {
        sidebarItem?.viewController as? SidebarTabsController
    }

    /// 侧栏现在的宽度（点）。折叠时是 0。
    var sidebarWidth: CGFloat {
        guard let sidebarItem, !sidebarItem.isCollapsed else { return 0 }
        return sidebarItem.viewController.view.frame.width
    }

    private func makeSidebarItem(_ position: TabLayout.Position) -> NSSplitViewItem? {
        guard position != .top else { return nil }
        let background = SidebarBackground()
        background.color = self.background
        let content = SidebarTabsController(background: background)
        content.actions = tabActions
        content.show(tabs)
        let item: NSSplitViewItem
        switch position {
        case .top:
            return nil
        case .left:
            item = NSSplitViewItem(sidebarWithViewController: content)
        case .right:
            item = NSSplitViewItem(inspectorWithViewController: content)
        }
        item.canCollapse = true
        item.holdingPriority = .defaultLow + 10
        return item
    }

    private func setSidebarWidth(_ width: CGFloat) {
        guard let sidebarItem,
            let index = splitViewItems.firstIndex(of: sidebarItem)
        else { return }
        switch index {
        case 0:
            splitView.setPosition(width, ofDividerAt: 0)
        default:
            // 分隔条占的宽度按实际的算：thin 的分隔条在这里不占位置，dividerThickness 却是 1。
            let total = splitView.bounds.width
            let gap = total - splitView.arrangedSubviews.reduce(0) { $0 + $1.frame.width }
            splitView.setPosition(total - width - gap, ofDividerAt: index - 1)
        }
    }

    /// sidebar_glass：true 用系统 sidebar 的材质（26+ 是玻璃，14/15 是 NSVisualEffectView），false 用
    /// 主题背景色（SET_BACKGROUND，带终端的不透明度）盖住。
    private func setSidebarBackground(_ glass: Bool) {
        (sidebarItem?.viewController.view as? SidebarBackground)?.solid = !glass
    }

    // MARK: 用户改了侧栏

    /// toolbar 上系统的 toggleSidebar（左侧栏）。
    override func toggleSidebar(_ sender: Any?) {
        super.toggleSidebar(sender)
        commitHiddenRename()
        reportSidebar()
    }

    /// 右侧栏（inspector）的 toggle。
    override func toggleInspector(_ sender: Any?) {
        super.toggleInspector(sender)
        commitHiddenRename()
        reportSidebar()
    }

    /// 用户把侧栏收起了（toolbar 的按钮、拖分隔条）：正在侧栏里改名的话提交，和 apply 一样。
    private func commitHiddenRename() {
        if sidebarItem?.isCollapsed == true { sidebarTabs?.rename.commitNow() }
    }

    private var sidebarState: (width: CGFloat, collapsed: Bool)? {
        sidebarItem.map { (sidebarWidth, $0.isCollapsed) }
    }

    /// 松手：侧栏和按下时比变了才回报。点在分隔条以外（事件沿响应链交到 split view）、只点不拖
    /// 都不报。拖到折叠时报的是拖之前展开的宽度。
    private func endDrag() {
        defer { dragStart = nil }
        guard let start = dragStart, let now = sidebarState, now != start else { return }
        commitHiddenRename()
        if !now.collapsed { expandedWidth = now.width }
        reportSidebar()
    }

    private func reportSidebar() {
        guard let sidebarItem else { return }
        sidebarChanged(expandedWidth, sidebarItem.isCollapsed)
    }
}

/// 分隔条的拖动在 mouseDown 里跟踪到松手才返回。按下前后各通知一次，由 ChromeController 判断
/// 侧栏变了没有。
final class ChromeSplitView: NSSplitView {
    var dragBegan: () -> Void = {}
    var dragEnded: () -> Void = {}

    override func mouseDown(with event: NSEvent) {
        dragBegan()
        super.mouseDown(with: event)
        dragEnded()
    }
}

/// 侧栏的内容 view。solid 时用主题背景色画满，盖住系统 sidebar 的材质。不透明度小于 1 时下面的材质
/// 透出来一些。
final class SidebarBackground: NSView {
    var solid = false {
        didSet { needsDisplay = true }
    }
    var color: NSColor = .clear {
        didSet { needsDisplay = true }
    }

    override var isOpaque: Bool { solid && color.alphaComponent >= 1 }

    override func draw(_ dirtyRect: NSRect) {
        guard solid else { return }
        color.setFill()
        dirtyRect.fill()
    }
}

/// 终端上面那一条，画终端的背景色（right-sidebar-titlebar.md 的 A2）。拖动和双击交给系统：
/// mouseDownCanMoveWindow 为 YES。
final class TitlebarStrip: NSView {
    var color: NSColor = .clear {
        didSet { needsDisplay = true }
    }

    override var mouseDownCanMoveWindow: Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        color.setFill()
        dirtyRect.fill()
    }
}
