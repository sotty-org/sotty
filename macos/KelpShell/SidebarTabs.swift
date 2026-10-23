// 侧栏里的 tab 列表（第 4a-2 批，docs/design/macos-shell.md §3.6 第 4a 阶段）：按 TABS_CHANGED 的快照
// 整份替换，点 tab 选中，× 和中键关闭；右键或 Ctrl+点击弹菜单，双击就地改名（4a-4，改名见
// TabRename.swift）。+ 在 toolbar 里（4a-3）。
// 拖放（4a-6）：收本进程拖出来的 pane 和 tab，插在两行之间（PaneDrag.swift）；有多个 tab 时一行能
// 拖出去（排序、拖进别的窗口、拖出窗口开新窗口，TabDrag.swift）。Ctrl+点击不开始拖。
// 一行的排法照 kelp-app.md §6.4：标题从左边开始，状态图标在 × 左边、位置固定。

import AppKit

/// 侧栏那一栏的内容。view 是 SidebarBackground（玻璃或纯色，ChromeController 设），列表铺在上面。
@MainActor
final class SidebarTabsController: NSViewController, NSTableViewDataSource, NSTableViewDelegate {
    let table = SidebarTable()
    private let background: SidebarBackground
    private(set) var snapshot = TabSnapshot.empty
    var actions = TabActions()
    /// 正在按快照设选中行：这时的 selectionDidChange 不是用户选的，不调 select。
    private var applying = false
    /// 活动 tab 在快照里的位置。
    private var activeIndex: Int?
    /// 就地改名。输入框叠在表格上（不放进行里：重载时行的 view 可能换掉）。
    let rename = TabRename()

    init(background: SidebarBackground) {
        self.background = background
        super.init(nibName: nil, bundle: nil)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    override func loadView() {
        let column = NSTableColumn(identifier: SidebarTabCell.identifier)
        column.resizingMask = .autoresizingMask
        table.addTableColumn(column)
        table.headerView = nil
        table.style = .sourceList
        table.rowHeight = 28
        table.allowsEmptySelection = true
        table.columnAutoresizingStyle = .uniformColumnAutoresizingStyle
        table.dataSource = self
        table.delegate = self
        table.tabAt = { [weak self] row in
            guard let tabs = self?.snapshot.tabs, tabs.indices.contains(row) else { return nil }
            return tabs[row].id
        }
        table.middleClicked = { [weak self] id in self?.actions.close(id) }
        table.menuRequested = { [weak self] id, view, point in
            guard let self else { return }
            if let id {
                self.actions.contextMenu(id, view, point)
            } else {
                self.actions.barContextMenu(view, point)
            }
        }
        table.target = self
        table.doubleAction = #selector(doubleClicked)
        rename.commit = { [weak self] in self?.actions.rename($0, $1, $2) }
        rename.ended = { [weak self] _ in self?.markRenaming() }
        table.registerForDraggedTypes([PaneDrag.type, TabDrag.type])
        table.setDraggingSourceOperationMask(.move, forLocal: true)
        table.setDraggingSourceOperationMask([], forLocal: false)
        table.setAccessibilityLabel("Tabs")

        let scroll = NSScrollView()
        scroll.documentView = table
        scroll.drawsBackground = false
        scroll.hasVerticalScroller = true
        scroll.autohidesScrollers = true
        scroll.translatesAutoresizingMaskIntoConstraints = false
        background.addSubview(scroll)
        NSLayoutConstraint.activate([
            scroll.leadingAnchor.constraint(equalTo: background.leadingAnchor),
            scroll.trailingAnchor.constraint(equalTo: background.trailingAnchor),
            scroll.topAnchor.constraint(equalTo: background.topAnchor),
            scroll.bottomAnchor.constraint(equalTo: background.bottomAnchor),
        ])
        view = background
    }

    /// TABS_CHANGED：整份替换。id 和顺序都没变时只重载变了的行，working 的 spinner 不会每次重来。
    /// 活动 tab 换了、或者它的位置变了（前面的 tab 关了）时滚进视野；只改了标题、状态时不动，用户
    /// 手动滚开的视野留着（和顶部 tab 条一样）。
    func show(_ new: TabSnapshot) {
        loadViewIfNeeded()
        let old = snapshot
        snapshot = new
        rename.follow(old: old, new: new)
        let active = new.active.flatMap { id in new.tabs.firstIndex { $0.id == id } }
        let activeMoved = new.active != old.active || active != activeIndex
        activeIndex = active
        applying = true
        defer { applying = false }
        if old.tabs.map(\.id) == new.tabs.map(\.id) {
            let changed = IndexSet(new.tabs.indices.filter { new.tabs[$0] != old.tabs[$0] })
            if !changed.isEmpty {
                table.reloadData(forRowIndexes: changed, columnIndexes: IndexSet(integer: 0))
            }
        } else {
            table.reloadData()
        }
        selectActive()
        for row in 0..<table.numberOfRows {
            (table.view(atColumn: 0, row: row, makeIfNecessary: false) as? SidebarTabCell)?
                .isActive = row == active
        }
        if activeMoved, let active { table.scrollRowToVisible(active) }
        markRenaming()
        followRename()
    }

    /// 侧栏宽度变了：输入框跟着标题的位置（顶部 tab 条在 layout 里做同样的事）。
    override func viewDidLayout() {
        super.viewDidLayout()
        followRename()
    }

    /// 输入框挪到正在改名的那一行现在的标题上。
    private func followRename() {
        if let id = rename.id, let row = snapshot.tabs.firstIndex(where: { $0.id == id }) {
            rename.move(to: titleRect(row))
        }
    }

    /// 在这个 tab 上开始就地改名（双击、BEGIN_TAB_RENAME），预填快照里的标题。tab 不在快照里、
    /// 或者挂不上时什么也不做。
    func beginRename(_ id: UInt64) {
        loadViewIfNeeded()
        guard let row = snapshot.tabs.firstIndex(where: { $0.id == id }) else { return }
        table.scrollRowToVisible(row)
        let cell = table.view(atColumn: 0, row: row, makeIfNecessary: true) as? SidebarTabCell
        let font = cell?.title.font ?? .systemFont(ofSize: NSFont.systemFontSize)
        if rename.begin(snapshot.tabs[row], in: table, rect: titleRect(row), font: font) {
            markRenaming()
        }
    }

    @objc private func doubleClicked() {
        renameRow(table.clickedRow)
    }

    /// 双击了第 row 行：改那一行的 tab。双击空白处（clickedRow 是 -1）什么也不做。
    func renameRow(_ row: Int) {
        guard snapshot.tabs.indices.contains(row) else { return }
        beginRename(snapshot.tabs[row].id)
    }

    /// 改名时输入框放在哪里：标题的左边到 × 的左边，整行高（表格的坐标，原点在左上角）。
    private func titleRect(_ row: Int) -> NSRect {
        let r = table.rect(ofRow: row)
        let left = r.minX + SidebarTabCell.titleInset
        let right = r.maxX - SidebarTabCell.closeInset - SidebarTabCell.closeSide - 4
        return NSRect(x: left, y: r.minY, width: max(0, right - left), height: r.height)
    }

    /// 正在改名的那一行藏起标题，其余的显示。
    private func markRenaming() {
        for row in 0..<table.numberOfRows {
            guard let cell = table.view(atColumn: 0, row: row, makeIfNecessary: false) as? SidebarTabCell
            else { continue }
            cell.renaming = cell.tab?.id != nil && cell.tab?.id == rename.id
        }
    }

    /// 选中行设回快照里的活动 tab（没有时清空），不算用户选的。
    private func selectActive() {
        let rows = activeIndex.map { IndexSet(integer: $0) } ?? IndexSet()
        guard table.selectedRowIndexes != rows else { return }
        let was = applying
        applying = true
        defer { applying = was }
        table.selectRowIndexes(rows, byExtendingSelection: false)
    }

    // MARK: NSTableViewDataSource, NSTableViewDelegate

    func numberOfRows(in tableView: NSTableView) -> Int { snapshot.tabs.count }

    func tableView(_ tableView: NSTableView, viewFor tableColumn: NSTableColumn?, row: Int) -> NSView? {
        let cell =
            tableView.makeView(withIdentifier: SidebarTabCell.identifier, owner: nil) as? SidebarTabCell
            ?? SidebarTabCell()
        let tab = snapshot.tabs[row]
        cell.tab = tab
        cell.isActive = tab.id == snapshot.active
        cell.renaming = tab.id == rename.id
        cell.closeClicked = { [weak self] id in self?.actions.close(id) }
        return cell
    }

    /// 点了一行：交给 Rust，Rust 在 select 返回前回发快照，active 就是它。活动 tab 没变（Rust 没切
    /// 过去）、或者选中行被清掉了（⌘ 点选中的那一行）时，选中行回到活动 tab。
    func tableViewSelectionDidChange(_ notification: Notification) {
        guard !applying else { return }
        let row = table.selectedRow
        if snapshot.tabs.indices.contains(row) {
            let id = snapshot.tabs[row].id
            actions.select(id)
            if snapshot.active == id { return }
        }
        selectActive()
    }
}

/// 侧栏的表格：中键点一行关闭那个 tab，松开时还在按下的那一行才算（和顶部 tab 条一样）。和 Drawn
/// 模式的 tab 栏（在 TerminalView 里）一样：不当第一响应者，点一行切 tab 以后键盘还在终端里；窗口不在
/// 前面时第一下就切。
final class SidebarTable: NSTableView {
    /// 第几行是哪个 tab，行号不对时 nil。
    var tabAt: (Int) -> UInt64? = { _ in nil }
    var middleClicked: (UInt64) -> Void = { _ in }
    /// 右键或 Ctrl+点击：那一行的 tab（空白处是 nil），和右键的 view、点（view 的坐标）。
    var menuRequested: (UInt64?, NSView, NSPoint) -> Void = { _, _, _ in }
    /// 中键按下时那一行的 tab。记 id 不记行号：按下和松开之间列表可能变了（比如别的 tab 退出关掉了），
    /// 行号会指到另一个 tab 上（同 Drawn 模式 session.rs 的 release_click）。
    private var middlePressed: UInt64?
    /// 左键按下的屏幕坐标：拖 tab 的起点（TabDrag.swift 的 willBeginAt）。每次左键按下都更新；拖动会话
    /// 只在一次按下的跟踪里开，所以 willBeginAt 读到的就是这次按下的点。
    private(set) var pressedAt: NSPoint?

    override var acceptsFirstResponder: Bool { false }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    /// 右键不改选中行，也不画表格自带的右键高亮框：菜单作用在那一行的 tab 上，不切过去。
    override func rightMouseDown(with event: NSEvent) {
        requestMenu(event)
    }

    /// Ctrl+点击和右键一样弹菜单：不选行，也不交给表格（不开始拖动）。
    override func mouseDown(with event: NSEvent) {
        if event.modifierFlags.contains(.control) { return requestMenu(event) }
        pressedAt = window?.convertPoint(toScreen: event.locationInWindow)
        super.mouseDown(with: event)
    }

    private func requestMenu(_ event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        menuRequested(tabAt(row(at: point)), self, point)
    }

    override func otherMouseDown(with event: NSEvent) {
        guard event.buttonNumber == 2 else { return super.otherMouseDown(with: event) }
        middlePressed = tabAt(row(at: convert(event.locationInWindow, from: nil)))
    }

    override func otherMouseUp(with event: NSEvent) {
        guard event.buttonNumber == 2 else { return super.otherMouseUp(with: event) }
        defer { middlePressed = nil }
        let released = tabAt(row(at: convert(event.locationInWindow, from: nil)))
        if let id = middlePressed, id == released { middleClicked(id) }
    }
}

/// 侧栏的一行：标题、状态图标、×。× 只在悬停和选中时显示，位置不变，图标也不跟着挪。
@MainActor
final class SidebarTabCell: NSTableCellView {
    static let identifier = NSUserInterfaceItemIdentifier("SidebarTab")
    /// 标题离左边、× 离右边的距离（点）。改名的输入框按它们摆。
    static let titleInset: CGFloat = 10
    static let closeInset: CGFloat = 6
    static let closeSide: CGFloat = 16

    let title = NSTextField(labelWithString: "")
    let icon = TabStatusIcon()
    let close = NSButton()
    var closeClicked: (UInt64) -> Void = { _ in }

    var tab: TabItem? {
        didSet { update(sameTab: tab?.id == oldValue?.id) }
    }

    /// 正在就地改名：标题藏起来，输入框（叠在表格上）在它的位置。
    var renaming = false {
        didSet { title.isHidden = renaming }
    }

    /// 活动 tab：× 一直显示。
    var isActive = false {
        didSet { updateClose() }
    }

    private(set) var hovered = false {
        didSet { updateClose() }
    }

    /// 标题的右边：有图标时到图标左边，没有时到 × 左边。
    private var titleToIcon: NSLayoutConstraint!
    private var titleToClose: NSLayoutConstraint!

    init() {
        super.init(frame: NSRect(x: 0, y: 0, width: 200, height: 28))
        identifier = Self.identifier
        title.lineBreakMode = .byTruncatingTail
        title.cell?.truncatesLastVisibleLine = true
        title.setContentCompressionResistancePriority(.defaultLow, for: .horizontal)
        // VoiceOver 读整格（label 是标题加状态），不再单独读标题。
        title.setAccessibilityElement(false)
        textField = title

        close.bezelStyle = .accessoryBarAction
        close.isBordered = false
        close.image = NSImage(systemSymbolName: "xmark", accessibilityDescription: nil)?
            .withSymbolConfiguration(.init(pointSize: 9, weight: .semibold))
        close.imagePosition = .imageOnly
        close.contentTintColor = .secondaryLabelColor
        close.setAccessibilityLabel("Close Tab")
        close.toolTip = "Close Tab"
        close.target = self
        close.action = #selector(closePressed)

        for view in [title, icon, close] as [NSView] {
            view.translatesAutoresizingMaskIntoConstraints = false
            addSubview(view)
        }
        titleToIcon = title.trailingAnchor.constraint(lessThanOrEqualTo: icon.leadingAnchor, constant: -4)
        titleToClose = title.trailingAnchor.constraint(
            lessThanOrEqualTo: close.leadingAnchor, constant: -4)
        NSLayoutConstraint.activate([
            title.leadingAnchor.constraint(equalTo: leadingAnchor, constant: Self.titleInset),
            title.centerYAnchor.constraint(equalTo: centerYAnchor),
            close.trailingAnchor.constraint(equalTo: trailingAnchor, constant: -Self.closeInset),
            close.centerYAnchor.constraint(equalTo: centerYAnchor),
            close.widthAnchor.constraint(equalToConstant: Self.closeSide),
            close.heightAnchor.constraint(equalToConstant: Self.closeSide),
            icon.trailingAnchor.constraint(equalTo: close.leadingAnchor, constant: -4),
            icon.centerYAnchor.constraint(equalTo: centerYAnchor),
            icon.widthAnchor.constraint(equalToConstant: TabStatusIcon.side),
            icon.heightAnchor.constraint(equalToConstant: TabStatusIcon.side),
            titleToClose,
        ])
        // 表格里的一格，不是按钮：选中和切 tab 靠表格的选中行（source list 的习惯），关 tab 是自定义
        // 动作，和顶部 tab 条一样（docs/design/macos-accessibility.md §3）。
        setAccessibilityElement(true)
        setAccessibilityRole(.cell)
        setAccessibilityCustomActions([
            NSAccessibilityCustomAction(name: "Close Tab") { [weak self] in
                guard let self, let tab = self.tab else { return false }
                self.closeClicked(tab.id)
                return true
            }
        ])
        update()
        updateClose()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    private func update(sameTab: Bool = false) {
        title.stringValue = tab?.title ?? ""
        title.textColor = tab?.exited == true ? .tertiaryLabelColor : .labelColor
        icon.status = tab?.status
        icon.tooltip = tab?.tooltip
        icon.isHidden = tab?.status == nil
        // 有图标时标题截到图标左边；没有时可以用图标的位置，一直到 × 左边。
        titleToIcon.isActive = !icon.isHidden
        titleToClose.isActive = icon.isHidden
        Accessibility.setLabel(tab?.accessibilityLabel, of: self, sameTab: sameTab)
    }

    private func updateClose() {
        close.isHidden = !(isActive || hovered)
    }

    @objc private func closePressed() {
        if let tab { closeClicked(tab.id) }
    }

    // MARK: 悬停

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        for area in trackingAreas where area.owner === self { removeTrackingArea(area) }
        addTrackingArea(
            NSTrackingArea(
                rect: .zero, options: [.mouseEnteredAndExited, .activeInActiveApp, .inVisibleRect],
                owner: self))
    }

    override func mouseEntered(with event: NSEvent) { hovered = true }
    override func mouseExited(with event: NSEvent) { hovered = false }

    override func prepareForReuse() {
        super.prepareForReuse()
        hovered = false
        renaming = false
    }
}
