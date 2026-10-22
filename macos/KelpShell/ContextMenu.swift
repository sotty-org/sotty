// 右键菜单（POPUP_MENU，kelp.h 的 kelp_popup_menu_s）。项能不能用 Rust 在弹出时已经算好，
// autoenablesItems 关掉，不再问。快捷键只用来显示：菜单弹出期间按键由菜单跟踪处理。

import AppKit

@MainActor
final class ContextMenu: NSMenu {
    /// NSMenuItem 对 target 是弱引用，由菜单持有。
    private let target: Target

    /// json 是 POPUP_MENU 的项数组；不是合法的 JSON 时返回 nil。onSelect 收到选中项的 id。
    init?(json: Data, onSelect: @escaping @MainActor (UInt32) -> Void) {
        guard let entries = try? JSONDecoder().decode([MenuEntry].self, from: json) else {
            return nil
        }
        target = Target(onSelect: onSelect)
        super.init(title: "")
        autoenablesItems = false
        for entry in entries {
            // 右键菜单里没有 Undo、Redo 这类发给输入框的项。
            if case .textEdit = entry { continue }
            addItem(MenuBar.item(for: entry, target: target, action: #selector(Target.performContextCommand(_:))))
        }
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("not used") }

    /// 在 view 上弹出，菜单的左上角放在 (x, y)：点，原点在 view 左上角。菜单关掉以后才返回。
    func popUp(in view: NSView, x: CGFloat, y: CGFloat) {
        popUp(positioning: nil, at: Self.location(in: view, x: x, y: y), in: view)
    }

    /// (x, y)（原点在 view 看得见的左上角）换成 view 的坐标。
    static func location(in view: NSView, x: CGFloat, y: CGFloat) -> NSPoint {
        let b = view.bounds
        return NSPoint(x: b.minX + x, y: view.isFlipped ? b.minY + y : b.maxY - y)
    }

    private final class Target: NSObject {
        let onSelect: @MainActor (UInt32) -> Void

        init(onSelect: @escaping @MainActor (UInt32) -> Void) {
            self.onSelect = onSelect
        }

        @MainActor @objc func performContextCommand(_ sender: NSMenuItem) {
            onSelect(UInt32(sender.tag))
        }
    }
}
