// tab 条和侧栏的 VoiceOver（docs/design/macos-accessibility.md §7.2）：tab 条和侧栏由 Rust 画在 TerminalView
// 里，这里照 sotty_window_a11y_chrome 建元素，动作经 sotty_window_a11y_perform 交回 Rust。窗口的 contentView
// （TerminalContainer）的子元素是 tab 条或侧栏的容器和终端区；终端区的 AX frame 是网格那一块。
// 组的 label 里有组名（按项目分组时是项目的文件夹名），tab 的 label、help 可能带路径，都不写进日志。

import AppKit
import CSotty

/// sotty_window_a11y_chrome 的一份。矩形都是点，原点在 view 左上角，y 向下。
struct A11yChrome: Equatable {
    struct Item: Equatable {
        /// SOTTY_A11Y_ITEM_*。
        var kind: UInt8
        /// tab、组的编号；按钮是 0（sotty_window_a11y_perform 也传 0）。
        var id: UInt64
        var rect: CGRect
        /// 滚出了露出来的区域时 false。按钮一直是 true。
        var visible: Bool
        /// 只有组有：没收起。
        var expanded: Bool?
        /// 组、按钮有；tab 的 label 照 TABS_CHANGED。
        var label: String?
        /// 只有分组按钮有：现在的分组方式。
        var value: String?
        /// 只有重启按钮有：和它的 tooltip 一样，设成 accessibilityHelp。tab 的 help 照 TABS_CHANGED。
        var help: String?

        init(
            kind: UInt8, id: UInt64 = 0, rect: CGRect, visible: Bool = true, expanded: Bool? = nil,
            label: String? = nil, value: String? = nil, help: String? = nil
        ) {
            (self.kind, self.id, self.rect, self.visible) = (kind, id, rect, visible)
            (self.expanded, self.label, self.value, self.help) = (expanded, label, value, help)
        }
    }

    /// tab 在侧栏里（侧栏收起时也是）。
    var vertical: Bool
    /// 整条 tab 栏或侧栏。侧栏收起时 nil。
    var bar: CGRect?
    /// 终端区。
    var grid: CGRect
    var items: [Item]

    init(vertical: Bool, bar: CGRect?, grid: CGRect, items: [Item]) {
        (self.vertical, self.bar, self.grid, self.items) = (vertical, bar, grid, items)
    }

    /// 解码。不是这个形状时 nil，日志只记长度。orientation 不认识的值当水平。
    init?(json: Data) {
        guard let raw = try? JSONDecoder().decode(Raw.self, from: json),
            let grid = Self.rect(raw.grid), raw.bar.map({ Self.rect($0) != nil }) ?? true
        else {
            NSLog("Sotty: the accessibility chrome has malformed JSON (%ld bytes)", json.count)
            return nil
        }
        var items: [Item] = []
        for item in raw.items {
            guard let rect = Self.rect(item.rect) else {
                NSLog("Sotty: the accessibility chrome has malformed JSON (%ld bytes)", json.count)
                return nil
            }
            items.append(
                Item(
                    kind: item.kind, id: item.id ?? 0, rect: rect, visible: item.visible ?? true,
                    expanded: item.expanded, label: item.label, value: item.value, help: item.help))
        }
        self.init(vertical: raw.orientation == "vertical", bar: raw.bar.flatMap(Self.rect), grid: grid, items: items)
    }

    private static func rect(_ r: [Double]) -> CGRect? {
        r.count == 4 ? CGRect(x: r[0], y: r[1], width: r[2], height: r[3]) : nil
    }

    private struct Raw: Decodable {
        var orientation: String
        var bar: [Double]?
        var grid: [Double]
        var items: [RawItem]
    }

    private struct RawItem: Decodable {
        var kind: UInt8
        var id: UInt64?
        var rect: [Double]
        var visible: Bool?
        var expanded: Bool?
        var label: String?
        var value: String?
        var help: String?
    }
}

/// chrome 上一项的元素。按 (kind, id) 复用：tab 换组、挪位置时还是同一个对象，VoiceOver 的光标跟着走。
/// NSAccessibilityElement 不在 MainActor 上，AX 的调用实际都在主线程，用到 view 的地方 assumeIsolated。
final class ChromeElement: NSAccessibilityElement {
    struct Key: Hashable {
        var kind: UInt8
        var id: UInt64
    }

    let key: Key
    /// view 里的矩形（原点左上角，y 向下）。屏幕坐标在被问时才换算，窗口挪了也对。
    var rect = CGRect.zero
    private weak var view: TerminalView?

    init(_ key: Key, view: TerminalView, parent: NSAccessibilityElement) {
        self.key = key
        self.view = view
        super.init()
        setAccessibilityParent(parent)
        switch Int32(key.kind) {
        case SOTTY_A11Y_ITEM_TAB:
            setAccessibilityRole(.radioButton)
            setAccessibilityCustomActions([
                NSAccessibilityCustomAction(name: "Close Tab") { [weak self] in
                    self?.perform(SOTTY_A11Y_CLOSE) ?? false
                }
            ])
        case SOTTY_A11Y_ITEM_GROUP_MENU: setAccessibilityRole(.popUpButton)
        default: setAccessibilityRole(.button)
        }
    }

    /// 照 Rust 的这一项和 TABS_CHANGED 里的 tab（只有 tab 有）更新。返回要发的通知：label 变了
    /// .titleChanged，value、展开没有变了 .valueChanged（和 A1 的 tab 条一样）。
    func update(_ item: A11yChrome.Item, tab: TabItem?, active: UInt64?) -> [NSAccessibility.Notification] {
        rect = item.rect
        let label = tab?.accessibilityLabel ?? item.label
        let value: Any? = tab.map { NSNumber(value: $0.id == active ? 1 : 0) } ?? item.value
        var changed: [NSAccessibility.Notification] = []
        if label != accessibilityLabel() {
            setAccessibilityLabel(label)
            changed.append(.titleChanged)
        }
        let valueChanged = !Self.same(value, accessibilityValue())
        if valueChanged { setAccessibilityValue(value) }
        let expandedChanged = item.expanded.map { $0 != isAccessibilityExpanded() } ?? false
        if let expanded = item.expanded { setAccessibilityExpanded(expanded) }
        if valueChanged || expandedChanged { changed.append(.valueChanged) }
        // tab 只用 TABS_CHANGED 的 detail，没有就是没有，不退到这一项的 help；别的项用 help。提示不播报，
        // 变了也不发通知：VoiceOver 读到这一项时再取。
        setAccessibilityHelp(tab.map(\.detail) ?? item.help)
        return changed
    }

    private static func same(_ a: Any?, _ b: Any?) -> Bool {
        switch (a, b) {
        case (nil, nil): return true
        case let (a?, b?): return (a as? NSObject)?.isEqual(b) ?? false
        default: return false
        }
    }

    /// 一帧作废以后先刷新：VoiceOver 可能不再问容器的 children，直接问这一项的 frame。
    override func accessibilityFrame() -> NSRect {
        MainActor.assumeIsolated {
            view?.chromeAccessibility?.refresh()
            return view?.screenRect(rect) ?? .zero
        }
    }

    override func accessibilityPerformPress() -> Bool { perform(SOTTY_A11Y_PRESS) }
    override func accessibilityPerformShowMenu() -> Bool { perform(SOTTY_A11Y_SHOW_MENU) }

    /// 弹菜单只有 tab 和分组按钮有：组上右键弹的是 tab 栏空白处的菜单（§7.4）。
    var showsMenu: Bool { [SOTTY_A11Y_ITEM_TAB, SOTTY_A11Y_ITEM_GROUP_MENU].contains(Int32(key.kind)) }
    /// 滚进可见区只有 tab 和组有：按钮一直看得见。
    var scrolls: Bool { [SOTTY_A11Y_ITEM_TAB, SOTTY_A11Y_ITEM_GROUP].contains(Int32(key.kind)) }

    override func isAccessibilitySelectorAllowed(_ selector: Selector) -> Bool {
        if selector == #selector(accessibilityPerformShowMenu) { return showsMenu }
        return super.isAccessibilitySelectorAllowed(selector)
    }

    // 滚进可见区（AXScrollToVisible）没有对应的 accessibilityPerform 方法，走旧的按名字的接口。
    // 【待验证】VoiceOver 移到滚出去的 tab 上时会不会发它。
    static let scrollToVisible = NSAccessibility.Action(rawValue: "AXScrollToVisible")

    var actionNames: [NSAccessibility.Action] {
        [.press] + (showsMenu ? [.showMenu] : []) + (scrolls ? [Self.scrollToVisible] : [])
    }

    override func accessibilityActionNames() -> [NSAccessibility.Action] { actionNames }

    override func accessibilityPerformAction(_ action: NSAccessibility.Action) {
        guard actionNames.contains(action) else { return }
        switch action {
        case .press: perform(SOTTY_A11Y_PRESS)
        case .showMenu: perform(SOTTY_A11Y_SHOW_MENU)
        default: perform(SOTTY_A11Y_SCROLL_TO_VISIBLE)
        }
    }

    /// 交给 Rust（sotty_window_a11y_perform）。项已经不在了时 false。
    @discardableResult
    func perform(_ action: sotty_a11y_action_e) -> Bool {
        let (key, raw) = (key, UInt8(action.rawValue))
        return MainActor.assumeIsolated {
            view?.input?.a11yPerform(kind: key.kind, id: key.id, action: raw) ?? false
        }
    }
}

/// tab 条或侧栏的容器：tab group，label "Tabs"。frame 和 ChromeElement 一样在被问时才换算。
final class ChromeGroup: NSAccessibilityElement {
    /// 整条 tab 栏或侧栏；侧栏收起时是按钮的外框。没有元素时 nil。
    var rect: CGRect?
    private weak var view: TerminalView?

    init(view: TerminalView) {
        self.view = view
        super.init()
        setAccessibilityRole(.tabGroup)
        setAccessibilityLabel("Tabs")
    }

    /// 被问 frame、children 时先刷新（同 ChromeElement）。
    override func accessibilityFrame() -> NSRect {
        MainActor.assumeIsolated {
            view?.chromeAccessibility?.refresh()
            return rect.flatMap { view?.screenRect($0) } ?? .zero
        }
    }

    override func accessibilityChildren() -> [Any]? {
        MainActor.assumeIsolated { _ = view?.chromeAccessibility?.refresh() }
        return super.accessibilityChildren()
    }

    override func accessibilityVisibleChildren() -> [Any]? {
        MainActor.assumeIsolated { _ = view?.chromeAccessibility?.refresh() }
        return super.accessibilityVisibleChildren()
    }
}

/// 一个窗口的 tab 条或侧栏的元素。被问时才向 Rust 取（sotty_window_a11y_chrome），画完一帧作废
/// （invalidate），下次被问时再取；整份和上次一样（连 TABS_CHANGED 也一样）时不动元素、不发通知。
/// 顺序变了（多了、少了、挪了）发 .layoutChanged；已有的元素 label、value 变了发 .titleChanged、.valueChanged；
/// 拿掉的元素发 .uiElementDestroyed。
@MainActor
final class ChromeAccessibility {
    private(set) weak var view: TerminalView?
    let group: ChromeGroup
    private var stale = true
    private var chrome: A11yChrome?
    private var tabs = TabSnapshot.empty
    private var elements: [ChromeElement.Key: ChromeElement] = [:]
    /// 现在的元素，按画的顺序。
    private(set) var children: [ChromeElement] = []

    init(view: TerminalView) {
        self.view = view
        group = ChromeGroup(view: view)
    }

    func invalidate() { stale = true }

    /// 现在的 chrome，作废了就先取一份。取不到（窗口正在关）时 nil。
    @discardableResult
    func refresh() -> A11yChrome? {
        guard stale, let view else { return chrome }
        stale = false
        guard let next = view.input?.a11yChrome() else {
            if chrome != nil { apply(nil, tabs: .empty) }
            return nil
        }
        A11yStats.count(\.chromeFetches)
        let tabs = view.input?.tabs ?? .empty
        if next != chrome || tabs != self.tabs { apply(next, tabs: tabs) }
        return chrome
    }

    private func apply(_ next: A11yChrome?, tabs: TabSnapshot) {
        let before = children.map(\.key)
        var kept: [ChromeElement.Key: ChromeElement] = [:]
        var ordered: [ChromeElement] = []
        var visible: [ChromeElement] = []
        var notices: [(ChromeElement, NSAccessibility.Notification)] = []
        let known = SOTTY_A11Y_ITEM_TAB...SOTTY_A11Y_ITEM_SHARE
        for item in next?.items ?? [] where known.contains(Int32(item.kind)) {
            var tab: TabItem?
            if Int32(item.kind) == SOTTY_A11Y_ITEM_TAB {
                // 效果回调里问时同一批的 TABS_CHANGED 可能还没到：先跳过，等下一次作废再取（sotty.h）。
                guard let found = tabs.tabs.first(where: { $0.id == item.id }) else { continue }
                tab = found
            }
            let key = ChromeElement.Key(kind: item.kind, id: item.id)
            guard kept[key] == nil, let view else { continue }
            let old = elements[key]
            let element = old ?? ChromeElement(key, view: view, parent: group)
            let changed = element.update(item, tab: tab, active: tabs.active)
            // 新建的不发：VoiceOver 还没见过它。
            if old != nil { notices += changed.map { (element, $0) } }
            kept[key] = element
            ordered.append(element)
            if item.visible { visible.append(element) }
        }
        // 拿掉的项（tab 关了、组没了、按钮藏起来了）：告诉 VoiceOver，光标不停在没了的元素上。
        let destroyed = elements.filter { kept[$0.key] == nil }.map(\.value)
        (chrome, self.tabs, elements, children) = (next, tabs, kept, ordered)
        group.setAccessibilityChildren(ordered)
        group.setAccessibilityVisibleChildren(visible)
        group.setAccessibilityTabs(ordered.filter { Int32($0.key.kind) == SOTTY_A11Y_ITEM_TAB })
        group.setAccessibilityOrientation(next?.vertical == true ? .vertical : .horizontal)
        group.rect = visible.map(\.rect).reduce(next?.bar) { $0?.union($1) ?? $1 }
        if let view { group.setAccessibilityParent(view.superview ?? view) }
        for element in destroyed { Accessibility.post(element, .uiElementDestroyed, nil) }
        for (element, notification) in notices { Accessibility.post(element, notification, nil) }
        if ordered.map(\.key) != before, !before.isEmpty {
            Accessibility.post(group, .layoutChanged, nil)
        }
    }

    /// 网格那一块（屏幕坐标）。还没取到时 nil。
    var gridFrame: NSRect? {
        guard let chrome = refresh(), let view else { return nil }
        return view.screenRect(chrome.grid)
    }

    /// 屏幕上的一点落在哪一项上。
    func element(at point: NSPoint) -> ChromeElement? {
        refresh()
        return children.first { $0.accessibilityFrame().contains(point) }
    }

}

extension TerminalView {
    /// 原点在左上角、y 向下的矩形换成屏幕坐标。不在窗口里时 .zero。
    func screenRect(_ rect: CGRect) -> NSRect {
        guard let window else { return .zero }
        // view 不翻转。
        let local = NSRect(x: rect.minX, y: bounds.height - rect.maxY, width: rect.width, height: rect.height)
        return window.convertToScreen(convert(local, to: nil))
    }

    /// 这个窗口的 chrome 元素，第一次被问时才建：VoiceOver 没开过时不建。
    var chrome: ChromeAccessibility {
        if let chromeAccessibility { return chromeAccessibility }
        let chrome = ChromeAccessibility(view: self)
        chromeAccessibility = chrome
        return chrome
    }

    /// 终端区的 AX frame 是网格那一块，不含 tab 条、侧栏。
    override func accessibilityFrame() -> NSRect {
        chrome.gridFrame ?? super.accessibilityFrame()
    }

    /// 指针（VoiceOver 的"跟随鼠标"）落在 tab 条、侧栏的一项上时给那一项。盖在上面的控件（改名的
    /// 输入框、查找栏）优先：它们是这个 view 的 subview，画在 chrome 上面。这个 view 自己是元素，
    /// 默认的 hit test 不往 subview 里找，所以交给最上面那个盖住这一点的。
    override func accessibilityHitTest(_ point: NSPoint) -> Any? {
        if let window {
            let local = convert(window.convertPoint(fromScreen: point), from: nil)
            if let top = subviews.last(where: { !$0.isHidden && $0.frame.contains(local) }) {
                return top.accessibilityHitTest(point)
            }
        }
        return chrome.element(at: point) ?? super.accessibilityHitTest(point)
    }
}

extension TerminalContainer {
    /// tab 条或侧栏的容器在前（画在上方或左边），然后是终端区。都没有（窗口正在关）时只有终端区。
    override func accessibilityChildren() -> [Any]? {
        let chrome = terminal.chrome
        chrome.refresh()
        return chrome.children.isEmpty ? [terminal] : [chrome.group, terminal]
    }

    /// 终端区（连同画在里面的 chrome）交给 TerminalView 判断。
    override func accessibilityHitTest(_ point: NSPoint) -> Any? {
        guard let window, terminal.frame.contains(convert(window.convertPoint(fromScreen: point), from: nil))
        else { return super.accessibilityHitTest(point) }
        return terminal.accessibilityHitTest(point)
    }
}
