// 顶部的 tab 条（KELP_CHROME_NATIVE，tab 在顶部时放进 toolbar，docs/design/macos-shell.md §3.6 4a-3）：
// 一格一个 tab，按 TABS_CHANGED 整份替换、按 id 复用格子。点击、×、中键、右键经 TabActions 交给
// Rust，双击就地改名（TabRename.swift，4a-4）。不当第一响应者：点了 tab 以后键盘还在终端里。在格子
// 上按下再拖动：有多个 tab 时拖这个 tab（排序、拖进别的窗口、拖出窗口开新窗口，TabDrag.swift）；只有
// 一个 tab 时拖窗口：格子占满整条，标题栏上没有别处可拖。Ctrl+点击和双击改名的那一下不开始拖。pane
// 和 tab 拖到 tab 条上松手插在那里（4a-6，PaneDrag.swift），插入的位置画一条竖线。

import AppKit

/// 顶部的 tab 条。toolbar 里只给宽度的下限、不给想要的宽度：toolbar 就把它当成能伸缩的 item，填满
/// 红绿灯和 New Tab 之间（【实测】给了想要的宽度时整个被挤进溢出菜单）。格子等宽铺满；每格不到
/// cellMinWidth 时按这个宽度排，横向滚动。
@MainActor
final class TabStrip: NSView {
    /// 格子的最小宽度（点）。
    static let cellMinWidth: CGFloat = 100
    /// 拖动时离两端多近开始自动滚，每次更新滚多少（点）。随手取的值，没有公开的系统值可照；
    /// 手感待用户验证（§5.2）。
    static let autoscrollEdge: CGFloat = 24
    static let autoscrollStep: CGFloat = 8

    var actions = TabActions()
    /// 在格子上按下再拖动时拖窗口，参数是那次按下的事件。测试换成记录调用：真的拖窗口要等真的松开。
    /// 窗口不显示时不拖：用户只能拖显示着的窗口，测试忘了换掉时也不会进拖窗口的跟踪。
    var dragWindow: @MainActor (NSEvent) -> Void = { event in
        guard let window = event.window, window.isVisible else { return }
        window.performDrag(with: event)
    }
    /// 现在的格子，从左到右，和快照的顺序一样。
    private(set) var cells: [TabStripCell] = []
    private(set) var snapshot = TabSnapshot.empty
    let scrollView = TabStripScrollView()
    private let content = TabStripContent()
    /// pane 拖过来时插入的位置。不拖时藏着。
    let dropIndicator = TabStripDropIndicator()
    /// 就地改名。输入框叠在那一格上。
    let rename = TabRename()

    init() {
        super.init(frame: NSRect(x: 0, y: 0, width: 120, height: 28))
        translatesAutoresizingMaskIntoConstraints = false
        NSLayoutConstraint.activate([
            widthAnchor.constraint(greaterThanOrEqualToConstant: 120),
            heightAnchor.constraint(equalToConstant: 28),
        ])
        scrollView.frame = bounds
        scrollView.autoresizingMask = [.width, .height]
        scrollView.drawsBackground = false
        scrollView.hasHorizontalScroller = false
        scrollView.hasVerticalScroller = false
        scrollView.verticalScrollElasticity = .none
        scrollView.documentView = content
        addSubview(scrollView)
        dropIndicator.isHidden = true
        content.addSubview(dropIndicator)
        content.menuRequested = { [weak self] view, point in self?.actions.barContextMenu(view, point) }
        rename.commit = { [weak self] in self?.actions.rename($0, $1, $2) }
        rename.ended = { [weak self] id in self?.cells.first { $0.id == id }?.renaming = false }
        registerForDraggedTypes([PaneDrag.type, TabDrag.type])
        setAccessibilityElement(true)
        setAccessibilityRole(.tabGroup)
        setAccessibilityLabel("Tabs")
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    override func accessibilityChildren() -> [Any]? { cells }

    /// 活动 tab 在快照里的位置。
    private var activeIndex: Int?

    /// TABS_CHANGED：整份替换。同一个 id 的格子留着（悬停、spinner 不断）。活动 tab 换了、或者它的
    /// 位置变了（前面的 tab 关了）时滚进视野；只改了标题、状态时不动，用户手动滚开的视野留着。
    func show(_ new: TabSnapshot) {
        let index = new.tabs.firstIndex { $0.id == new.active }
        let activeMoved = new.active != snapshot.active || index != activeIndex
        rename.follow(old: snapshot, new: new)
        snapshot = new
        activeIndex = index
        let previous = cells
        var old = Dictionary(previous.map { ($0.id, $0) }, uniquingKeysWith: { first, _ in first })
        cells = new.tabs.map { tab in
            let cell = old.removeValue(forKey: tab.id) ?? makeCell(tab.id)
            cell.update(tab, active: tab.id == new.active)
            return cell
        }
        // 按引用找没复用的：快照里 id 重复时，同一个 id 的第二格不在 old 里。
        let kept = Set(cells.map(ObjectIdentifier.init))
        for cell in previous where !kept.contains(ObjectIdentifier(cell)) {
            cell.removeFromSuperview()
        }
        for cell in cells where cell.superview == nil {
            content.addSubview(cell, positioned: .below, relativeTo: dropIndicator)
        }
        needsLayout = true
        if activeMoved { scrollActiveIntoView() }
    }

    private func makeCell(_ id: UInt64) -> TabStripCell {
        TabStripCell(
            id: id,
            select: { [weak self] in self?.actions.select($0) },
            close: { [weak self] in self?.actions.close($0) },
            drag: { [weak self] in self?.drag(id, from: $0) },
            showMenu: { [weak self] in self?.actions.contextMenu($0, $1, $2) },
            rename: { [weak self] in self?.beginRename($0) })
    }

    /// 在这个 tab 上开始就地改名（双击、BEGIN_TAB_RENAME），预填快照里的标题。tab 不在快照里、
    /// 或者挂不上时什么也不做。
    func beginRename(_ id: UInt64) {
        guard let tab = snapshot.tabs.first(where: { $0.id == id }),
            let cell = cells.first(where: { $0.id == id })
        else { return }
        layoutSubtreeIfNeeded()
        cell.scrollToVisible(cell.bounds)
        if rename.begin(tab, in: cell, rect: cell.titleRect, font: cell.title.font ?? .systemFont(ofSize: 0)) {
            cell.renaming = true
        }
    }

    /// 活动 tab 那一格完整地露出来。
    func scrollActiveIntoView() {
        layoutSubtreeIfNeeded()
        revealActive()
    }

    private func revealActive() {
        guard let cell = cells.first(where: \.active) else { return }
        cell.scrollToVisible(cell.bounds)
    }

    /// 上一次排格子时的宽度：变了（窗口变窄）时活动 tab 别被挤到视野外。
    private var laidOutWidth: CGFloat = 0

    override func layout() {
        super.layout()
        let count = CGFloat(cells.count)
        let width = count == 0 ? 0 : max(Self.cellMinWidth, (bounds.width / count).rounded(.down))
        content.frame = NSRect(
            x: 0, y: 0, width: max(bounds.width, width * count), height: bounds.height)
        for (index, cell) in cells.enumerated() {
            cell.frame = NSRect(x: CGFloat(index) * width, y: 0, width: width, height: bounds.height)
        }
        if bounds.width != laidOutWidth {
            laidOutWidth = bounds.width
            revealActive()
        }
        // 格子宽度变了：输入框跟着标题的位置。
        if let id = rename.id, let cell = cells.first(where: { $0.id == id }) {
            cell.layoutSubtreeIfNeeded()
            rename.move(to: cell.titleRect)
        }
    }
}

// MARK: pane、tab 拖进来

extension TabStrip {
    /// 落点插到哪一格（按最后一份快照，0...n）：中线在落点左边的格子有几个。x 是 content 的坐标。
    func dropIndex(at x: CGFloat) -> Int {
        cells.filter { $0.frame.midX < x }.count
    }

    private func dropIndex(_ info: NSDraggingInfo) -> Int {
        dropIndex(at: scrollView.documentView?.convert(info.draggingLocation, from: nil).x ?? 0)
    }

    override func draggingEntered(_ sender: NSDraggingInfo) -> NSDragOperation {
        draggingUpdated(sender)
    }

    override func draggingUpdated(_ sender: NSDraggingInfo) -> NSDragOperation {
        guard TabBarDrop(sender) != nil else {
            dropIndicator.isHidden = true
            return []
        }
        autoscroll(at: scrollView.convert(sender.draggingLocation, from: nil).x)
        showDropIndicator(at: dropIndex(sender))
        return .move
    }

    /// 拖到两端时往那边滚：x 是滚动区的坐标，离左边或右边不到 autoscrollEdge 就滚一步。指针停着不动
    /// 时 AppKit 也定时调 draggingUpdated（wantsPeriodicDraggingUpdates 默认是 true），所以停在边上
    /// 会一直滚到头。先滚再算落点：竖线和马上松手时的落点都按滚过的位置算，两者一致（复查 ac9：
    /// 先算再滚时，滚一步以后马上松手，tab 落在竖线右边一格）。松手时不用上次显示的格子：中间可能
    /// 来了新快照。
    func autoscroll(at x: CGFloat) {
        let width = scrollView.contentView.bounds.width
        if x < Self.autoscrollEdge {
            scrollView.scroll(byX: -Self.autoscrollStep)
        } else if x > width - Self.autoscrollEdge {
            scrollView.scroll(byX: Self.autoscrollStep)
        }
    }

    override func draggingExited(_ sender: NSDraggingInfo?) {
        dropIndicator.isHidden = true
    }

    override func performDragOperation(_ sender: NSDraggingInfo) -> Bool {
        dropIndicator.isHidden = true
        guard let drop = TabBarDrop(sender) else { return false }
        drop.perform(actions, at: dropIndex(sender))
        return true
    }

    override func concludeDragOperation(_ sender: NSDraggingInfo?) {
        dropIndicator.isHidden = true
    }

    /// 竖线画在第 index 格的左边，index 是格数时画在最后一格的右边。
    func showDropIndicator(at index: Int) {
        let x =
            index < cells.count ? cells[index].frame.minX : (cells.last?.frame.maxX ?? 0)
        let width = TabStripDropIndicator.width
        dropIndicator.frame = NSRect(
            x: x - width / 2, y: 4, width: width, height: max(0, bounds.height - 8))
        dropIndicator.isHidden = false
    }
}

/// 插入位置的竖线。
final class TabStripDropIndicator: NSView {
    static let width: CGFloat = 2

    override func draw(_ dirtyRect: NSRect) {
        NSColor.controlAccentColor.setFill()
        NSBezierPath(roundedRect: bounds, xRadius: Self.width / 2, yRadius: Self.width / 2).fill()
    }
}

/// tab 条的滚动区。滚轮（不是触控板）上下滚也横着滚：鼠标没有横向滚轮。
@MainActor
final class TabStripScrollView: NSScrollView {
    override func scrollWheel(with event: NSEvent) {
        guard !event.hasPreciseScrollingDeltas, event.scrollingDeltaX == 0, event.scrollingDeltaY != 0,
            documentView != nil
        else {
            super.scrollWheel(with: event)
            return
        }
        // 一格滚轮按一行算（和 NSScrollView 默认的 verticalLineScroll 一样）。
        scroll(byX: -event.scrollingDeltaY * lineScroll)
    }

    /// 横着滚 dx 点，停在两头。
    func scroll(byX dx: CGFloat) {
        guard let document = documentView else { return }
        let maxX = max(0, document.frame.width - contentView.bounds.width)
        var origin = contentView.bounds.origin
        origin.x = min(maxX, max(0, origin.x + dx))
        contentView.scroll(to: origin)
        reflectScrolledClipView(contentView)
    }
}

/// 格子的容器（滚动区的 document view）。原点在左上角；空的地方可以拖窗口，右键或 Ctrl+点击弹
/// tab 栏的菜单（格子自己接住格子上的）。
final class TabStripContent: NSView {
    /// 右键的 view 和点（view 的坐标）。
    var menuRequested: @MainActor (NSView, NSPoint) -> Void = { _, _ in }

    override var isFlipped: Bool { true }
    override var mouseDownCanMoveWindow: Bool { true }

    override func rightMouseDown(with event: NSEvent) {
        menuRequested(self, convert(event.locationInWindow, from: nil))
    }

    override func mouseDown(with event: NSEvent) {
        guard event.modifierFlags.contains(.control) else { return super.mouseDown(with: event) }
        menuRequested(self, convert(event.locationInWindow, from: nil))
    }
}

/// tab 条上的一格：× 在左边（悬停和活动时显示），状态图标加标题居中，Idle 时没有图标、标题用那块
/// 地方。VoiceOver 读整格：label 是标题加状态（TabAccessibility.swift），value 是选没选中。
@MainActor
final class TabStripCell: NSView {
    static let closeSide: CGFloat = 16
    /// 左右各留的宽度：左边放 ×，右边空出同样宽，标题才是真的居中。
    static let inset: CGFloat = 6 + closeSide + 4
    static let iconGap: CGFloat = 4
    /// 按下以后移动超过这么远（点）才拖窗口，点击时手抖不算。【推断】AppKit 没有公开的拖动阈值，
    /// 取 4 点。
    static let dragThreshold: CGFloat = 4

    let id: UInt64
    let icon = TabStatusIcon()
    let title = NSTextField(labelWithString: "")
    let closeButton: NSButton
    private(set) var active = false
    private(set) var exited = false
    private(set) var hovering = false {
        didSet { if hovering != oldValue { refresh() } }
    }
    private let select: @MainActor (UInt64) -> Void
    private let close: @MainActor (UInt64) -> Void
    private let drag: @MainActor (NSEvent) -> Void
    private let showMenu: @MainActor (UInt64, NSView, NSPoint) -> Void
    private let rename: @MainActor (UInt64) -> Void
    /// 正在就地改名：标题藏起来，输入框叠在它的位置上。
    var renaming = false {
        didSet { title.isHidden = renaming }
    }
    private var tracking: NSTrackingArea?
    /// 这次按下的事件，拖窗口时交出去；拖过一次或者松开以后清掉。
    private var pressed: NSEvent?

    init(
        id: UInt64, select: @escaping @MainActor (UInt64) -> Void,
        close: @escaping @MainActor (UInt64) -> Void, drag: @escaping @MainActor (NSEvent) -> Void,
        showMenu: @escaping @MainActor (UInt64, NSView, NSPoint) -> Void = { _, _, _ in },
        rename: @escaping @MainActor (UInt64) -> Void = { _ in }
    ) {
        self.id = id
        self.select = select
        self.close = close
        self.drag = drag
        self.showMenu = showMenu
        self.rename = rename
        let image = NSImage(systemSymbolName: "xmark", accessibilityDescription: "Close Tab")?
            .withSymbolConfiguration(.init(pointSize: 9, weight: .semibold))
        closeButton = NSButton(image: image ?? NSImage(), target: nil, action: nil)
        super.init(frame: NSRect(x: 0, y: 0, width: 160, height: 28))
        closeButton.target = self
        closeButton.action = #selector(closeClicked(_:))
        closeButton.isBordered = false
        closeButton.refusesFirstResponder = true
        closeButton.toolTip = "Close Tab"
        closeButton.setAccessibilityLabel("Close Tab")
        closeButton.contentTintColor = .secondaryLabelColor
        title.lineBreakMode = .byTruncatingTail
        title.font = .systemFont(ofSize: NSFont.systemFontSize(for: .small))
        title.alignment = .center
        title.setAccessibilityElement(false)
        for view in [icon, title, closeButton] as [NSView] {
            addSubview(view)
        }
        setAccessibilityElement(true)
        setAccessibilityRole(.radioButton)
        setAccessibilitySubrole(.tabButtonSubrole)
        setAccessibilityCustomActions([
            NSAccessibilityCustomAction(name: "Close Tab") { [weak self] in
                guard let self else { return false }
                self.close(self.id)
                return true
            }
        ])
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    func update(_ tab: TabItem, active: Bool) {
        self.active = active
        exited = tab.exited
        title.stringValue = tab.title
        icon.status = tab.status
        icon.tooltip = tab.tooltip
        icon.isHidden = tab.status == nil
        // 状态接在 label 后面（TabAccessibility.swift）；value 是 radio 的选中状态，NSNumber 的 YES、NO
        // （NSAccessibilityRadioButton 要求的），变了发 .valueChanged，第一次设不发。
        Accessibility.setLabel(tab.accessibilityLabel, of: self)
        setAccessibilitySelected(active)
        let selected = NSNumber(value: active)
        let old = accessibilityValue() as? NSNumber
        if old != selected {
            setAccessibilityValue(selected)
            if old != nil { Accessibility.post(self, .valueChanged, nil) }
        }
        refresh()
    }

    private func refresh() {
        closeButton.isHidden = !(hovering || active)
        title.textColor =
            exited ? .tertiaryLabelColor : active ? .labelColor : .secondaryLabelColor
        needsLayout = true
        needsDisplay = true
    }

    override func layout() {
        super.layout()
        let side = Self.closeSide
        closeButton.frame = NSRect(x: 6, y: (bounds.height - side) / 2, width: side, height: side)
        let room = max(0, bounds.width - 2 * Self.inset)
        let iconWidth = icon.isHidden ? 0 : TabStatusIcon.side + Self.iconGap
        let titleWidth = min(title.intrinsicContentSize.width, max(0, room - iconWidth))
        let titleHeight = title.intrinsicContentSize.height
        var x = Self.inset + (room - iconWidth - titleWidth) / 2
        icon.frame = NSRect(
            x: x, y: (bounds.height - TabStatusIcon.side) / 2, width: TabStatusIcon.side,
            height: TabStatusIcon.side)
        x += iconWidth
        title.frame = NSRect(
            x: x, y: (bounds.height - titleHeight) / 2, width: titleWidth, height: titleHeight)
    }

    override func draw(_ dirtyRect: NSRect) {
        let fill: NSColor? =
            active ? .quaternaryLabelColor : hovering ? .quaternaryLabelColor.withAlphaComponent(0.5) : nil
        guard let fill else { return }
        fill.setFill()
        NSBezierPath(roundedRect: bounds.insetBy(dx: 1, dy: 2), xRadius: 6, yRadius: 6).fill()
    }

    // MARK: 鼠标

    override var mouseDownCanMoveWindow: Bool { false }
    override var acceptsFirstResponder: Bool { false }
    /// 窗口不在前面时点 tab 也直接切过去。
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    /// 改名时输入框放在哪里：× 和右边对称的空白之间，整格高（点，原点在左上角）。
    var titleRect: NSRect {
        NSRect(x: Self.inset, y: 0, width: max(0, bounds.width - 2 * Self.inset), height: bounds.height)
    }

    /// 按下就选 tab。双击改名，不缩放窗口；Ctrl+点击和右键一样弹菜单，不选 tab。
    override func mouseDown(with event: NSEvent) {
        if event.modifierFlags.contains(.control) {
            openMenu(event)
            return
        }
        pressed = event
        select(id)
        if event.clickCount == 2 {
            // 第二下按下就开始编辑，接着拖动不拖窗口。
            pressed = nil
            rename(id)
        }
    }

    /// 右键：菜单作用在这个 tab 上，不切过去（和 Safari 一样）。
    override func rightMouseDown(with event: NSEvent) {
        openMenu(event)
    }

    private func openMenu(_ event: NSEvent) {
        pressed = nil
        showMenu(id, self, convert(event.locationInWindow, from: nil))
    }

    /// 拖过阈值时拖窗口，交出按下时的事件：窗口从按下的那一点跟着指针走。
    override func mouseDragged(with event: NSEvent) {
        guard let pressed,
            hypot(
                event.locationInWindow.x - pressed.locationInWindow.x,
                event.locationInWindow.y - pressed.locationInWindow.y) >= Self.dragThreshold
        else { return }
        self.pressed = nil
        drag(pressed)
    }

    override func mouseUp(with event: NSEvent) {
        pressed = nil
    }

    /// 中键关 tab，松开时在这一格里才算。
    override func otherMouseUp(with event: NSEvent) {
        guard event.buttonNumber == 2, bounds.contains(convert(event.locationInWindow, from: nil))
        else {
            super.otherMouseUp(with: event)
            return
        }
        close(id)
    }

    override func otherMouseDown(with event: NSEvent) {
        if event.buttonNumber != 2 { super.otherMouseDown(with: event) }
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking { removeTrackingArea(tracking) }
        let area = NSTrackingArea(
            rect: .zero, options: [.mouseEnteredAndExited, .activeAlways, .inVisibleRect], owner: self)
        addTrackingArea(area)
        tracking = area
    }

    override func mouseEntered(with event: NSEvent) { hovering = true }
    override func mouseExited(with event: NSEvent) { hovering = false }

    override func accessibilityPerformPress() -> Bool {
        select(id)
        return true
    }

    @objc private func closeClicked(_ sender: Any?) {
        close(id)
    }
}
