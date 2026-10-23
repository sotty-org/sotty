// Native 时窗口的 toolbar（KELP_CHROME_NATIVE，docs/design/macos-shell.md §3.6 第 4a 阶段 4a-3）：tab 在
// 顶部时放 tab 条；侧栏在左、右时放系统的 toggle 和跟着分隔条走的 separator；哪个位置都有 New Tab。
// 样式默认 unifiedCompact（标题栏高 40，unified 是 52），给终端多留地方（kelp-f6 定）。

import AppKit

extension NSToolbarItem.Identifier {
    static let tabStrip = Self("KelpTabStrip")
    static let newTab = Self("KelpNewTab")
}

/// 窗口的 toolbar 和它的 delegate。item 跟着 TAB_LAYOUT_CHANGED 的位置换。
@MainActor
final class ChromeToolbar: NSObject, NSToolbarDelegate {
    /// 每个窗口一个 identifier：同一个 identifier 的 toolbar 由 AppKit 互相同步，别的窗口插 item 时
    /// 这里也跟着插，再按位置插就重复了（【实测】抛 NSInternalInconsistencyException）。不让用户
    /// 自定义、不存配置，identifier 不用固定。
    let toolbar = NSToolbar(identifier: "KelpWindow-\(UUID().uuidString)")
    /// 顶部的 tab 条。tab 在顶部时放进 toolbar。
    let tabStrip = TabStrip()
    /// New Tab 和 tab 条上的操作（kelp_tab_*）。
    var actions = TabActions() {
        didSet { tabStrip.actions = actions }
    }
    private(set) var position: TabLayout.Position?

    /// 默认 unifiedCompact。`-KelpToolbarUnified YES` 或 `defaults write` 换成 unified，用户对比两种
    /// 高度用（§5.2）。建窗口时读；测试直接改它。
    static var style: NSWindow.ToolbarStyle =
        UserDefaults.standard.bool(forKey: "KelpToolbarUnified") ? .unified : .unifiedCompact

    override init() {
        super.init()
        toolbar.delegate = self
        toolbar.displayMode = .iconOnly
        toolbar.allowsUserCustomization = false
    }

    /// 换位置（ChromeController.apply 只在位置变了时调）：先全部移走，再按新位置插回去。
    func setPosition(_ new: TabLayout.Position) {
        position = new
        while !toolbar.items.isEmpty {
            toolbar.removeItem(at: 0)
        }
        for (index, id) in Self.items(for: new).enumerated() {
            toolbar.insertItem(withItemIdentifier: id, at: index)
        }
    }

    /// 这个位置下 toolbar 里的 item，从左到右。separator 让它前面的 item 待在侧栏上面。
    static func items(for position: TabLayout.Position) -> [NSToolbarItem.Identifier] {
        switch position {
        case .top: [.tabStrip, .newTab]
        case .left: [.toggleSidebar, .sidebarTrackingSeparator, .flexibleSpace, .newTab]
        case .right: [.flexibleSpace, .newTab, .inspectorTrackingSeparator, .toggleInspector]
        }
    }

    // MARK: NSToolbarDelegate

    func toolbar(
        _ toolbar: NSToolbar, itemForItemIdentifier id: NSToolbarItem.Identifier,
        willBeInsertedIntoToolbar flag: Bool
    ) -> NSToolbarItem? {
        let item = NSToolbarItem(itemIdentifier: id)
        switch id {
        case .tabStrip:
            item.view = tabStrip
            item.label = "Tabs"
            // 【实测，macOS 27.0.1】自定义 view 的 item 默认被套进玻璃胶囊（NSToolbarPlatterView 里的
            // NSGlassEffectView），isBordered 为 false 时不套。头文件说 bordered 只管没有自定义 view 的
            // item，靠的是没写进文档的行为：NativeChromeTests 守着，26.x 待验证（§3.6）。
            item.isBordered = false
        case .newTab:
            item.image = NSImage(systemSymbolName: "plus", accessibilityDescription: "New Tab")
            item.label = "New Tab"
            item.toolTip = "New Tab"
            item.target = self
            item.action = #selector(newTabClicked(_:))
        default:
            return nil
        }
        return item
    }

    func toolbarDefaultItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        position.map(Self.items(for:)) ?? []
    }

    func toolbarAllowedItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        [
            .tabStrip, .newTab, .toggleSidebar, .sidebarTrackingSeparator, .toggleInspector,
            .inspectorTrackingSeparator, .flexibleSpace,
        ]
    }

    @objc private func newTabClicked(_ sender: Any?) {
        actions.new()
    }
}
