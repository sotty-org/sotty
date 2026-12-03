// 菜单栏：用 sotty_app_menu_spec 的 JSON 建 NSMenu（sotty.h 的"菜单和命令"，docs/design/macos-shell.md
// §3 第四组）。做法照 sotty-platform 的 macos/menu.rs：
// - 主菜单是 SottyMainMenu，匹配 key equivalent 之前暂时清掉三类项的快捷键：和按键只差 Shift 的项
//   （AppKit 不比 Shift，⌘⇧↩ 会连 ⌘↩ 一起拿走）；没在编辑文字时的 Undo、Redo（变灰的项照样吃掉
//   快捷键，终端就收不到 ⌘Z）；正在编辑文字时只带 ⌘ 的方向键项（输入框自己用来移动）。
// - 正在编辑文字（first responder 是 NSText：就地改名、设置窗口的输入框）时，只带 ⌘ 的 C、V、X、A
//   改发 copy: 这些给响应链，不交给 Rust。
// - 变灰的菜单项照样吃掉它的 key equivalent，不带 ⌘ 的快捷键（Shift+PageUp）装上以后连不带 Shift
//   的也会被吃掉：所以 JSON 里只有带 ⌘ 的快捷键，其余的由 sotty_window_key 匹配。

import AppKit

/// 菜单项被选中、能不能用，由 Runtime 回答：终端窗口是 key 时 sotty_window_command、
/// sotty_window_validate_command，其余 sotty_app_command、sotty_app_validate_command。
@MainActor
protocol MenuCommands: AnyObject {
    func perform(_ id: UInt32, isRepeat: Bool)
    /// 能不能用、随状态变的标题（nil 表示用 JSON 里的）、打不打勾。
    func validate(_ id: UInt32) -> (enabled: Bool, title: String?, checked: Bool)
}

/// JSON 里的快捷键。⌘ 总是带着；key 原样设成 keyEquivalent，不转小写（带 Shift 的字母已经是大写）。
struct MenuShortcut: Decodable, Equatable {
    var key: String
    var shift: Bool
    var option: Bool
    var control: Bool

    var mask: NSEvent.ModifierFlags {
        var mask: NSEvent.ModifierFlags = .command
        if shift { mask.insert(.shift) }
        if option { mask.insert(.option) }
        if control { mask.insert(.control) }
        return mask
    }
}

/// 菜单栏和右键菜单里的一项。
enum MenuEntry: Decodable, Equatable {
    /// enabled、checked 只有右键菜单给（弹出时 Rust 已经算好）；菜单栏的由 validate 问。
    case command(id: UInt32, title: String, shortcut: MenuShortcut?, enabled: Bool, checked: Bool)
    case separator
    /// 子菜单，只有一层（sotty.h）。enabled 只有右键菜单给；菜单栏的按子项算（MenuTarget 的
    /// validateMenuItem）。
    case submenu(title: String, enabled: Bool, items: [MenuEntry])
    /// 发给正在编辑文字的输入框（就地改名），不走 sotty_app_command。
    case textEdit(TextAction, title: String, shortcut: MenuShortcut?)

    enum TextAction: String, Decodable {
        case undo, redo

        var selector: Selector {
            switch self {
            case .undo: #selector(DrawnSettingsView.undo(_:))
            case .redo: #selector(DrawnSettingsView.redo(_:))
            }
        }
    }

    private enum Keys: String, CodingKey {
        case kind, id, title, shortcut, enabled, checked, action, items
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        switch try c.decode(String.self, forKey: .kind) {
        case "command":
            self = .command(
                id: try c.decode(UInt32.self, forKey: .id),
                title: try c.decode(String.self, forKey: .title),
                shortcut: try c.decodeIfPresent(MenuShortcut.self, forKey: .shortcut),
                enabled: try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? true,
                checked: try c.decodeIfPresent(Bool.self, forKey: .checked) ?? false)
        case "separator":
            self = .separator
        case "submenu":
            self = .submenu(
                title: try c.decode(String.self, forKey: .title),
                enabled: try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? true,
                items: try c.decode([MenuEntry].self, forKey: .items))
        case "text_edit":
            self = .textEdit(
                try c.decode(TextAction.self, forKey: .action),
                title: try c.decode(String.self, forKey: .title),
                shortcut: try c.decodeIfPresent(MenuShortcut.self, forKey: .shortcut))
        case let kind:
            throw DecodingError.dataCorruptedError(
                forKey: .kind, in: c, debugDescription: "unknown menu item kind \(kind)")
        }
    }
}

/// sotty_app_menu_spec 的 JSON。
struct MenuBarSpec: Decodable {
    struct Quit: Decodable {
        var id: UInt32
        var shortcut: MenuShortcut?
    }

    struct Menu: Decodable {
        enum Role: String, Decodable { case normal, window }
        var title: String
        var role: Role
        var items: [MenuEntry]
    }

    var appName: String
    var appItems: [MenuEntry]
    var quit: Quit
    /// "Restart Sotty"（ABI 28，普通重启）。Rust 一直给；没有这个键时不加这一项。
    var restart: Quit?
    var menus: [Menu]
    /// 原生文字编辑命令的稳定映射，与用户设置的快捷键无关。
    var nativeEditCommands: [String: UInt32]?

    init?(json: Data) {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        guard let spec = try? decoder.decode(Self.self, from: json) else { return nil }
        self = spec
    }
}

/// 主菜单。target 由它持有：NSMenuItem 对 target 是弱引用。
@MainActor
final class SottyMainMenu: NSMenu {
    let target: MenuTarget

    init(target: MenuTarget) {
        self.target = target
        super.init(title: "")
    }

    @available(*, unavailable)
    required init(coder: NSCoder) { fatalError("not used") }

    /// NSApp 把带 ⌘ 的按键交给主菜单时调。这次不该匹配的项先清掉快捷键，super 匹配完再装回去：
    /// 它们既不会触发，也不会抢在严格匹配的项前面，变灰的 Undo 也不会吃掉 ⌘Z。
    ///
    /// 菜单回调在 super 里同步执行，回调里不能开阻塞的模态（runModal），否则清掉的快捷键要等模态
    /// 结束才装回。Sotty 的对话框都是 sheet，sotty_app_command 只发消息。回调里抛 ObjC 异常时 Swift
    /// 不跑 defer，快捷键就装不回来了：两个回调都不抛（menu.rs 在 Rust 里能装回，这里做不到）。
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        // 输入框的标准编辑键独立于终端改键；即使 ⌘C 被绑定到别的命令，也仍然是复制。
        if event.type == .keyDown,
            let key = event.charactersIgnoringModifiers,
            let action = MenuKeys.standardEditAction(key.lowercased(), event.modifierFlags),
            let responder = MenuKeys.editingResponder(for: event)
        {
            return responder.tryToPerform(action, with: self)
        }
        let hidden = MenuKeys.hide(in: self, for: event)
        defer {
            for (item, key) in hidden { item.keyEquivalent = key }
        }
        return super.performKeyEquivalent(with: event)
    }
}

/// 菜单栏项的 target。命令编号放在 item 的 tag 里。
@MainActor
final class MenuTarget: NSObject, NSMenuItemValidation {
    weak var commands: MenuCommands?
    var nativeEditActions: [UInt32: Selector] = [:]

    init(commands: MenuCommands?) {
        self.commands = commands
    }

    func setNativeEditCommands(_ commands: [String: UInt32]) {
        let actions: [String: Selector] = [
            "copy": #selector(NSText.copy(_:)),
            "paste": #selector(NSText.paste(_:)),
            "select_all": #selector(NSText.selectAll(_:)),
        ]
        nativeEditActions = [:]
        for (name, id) in commands { nativeEditActions[id] = actions[name] }
    }

    @objc func performSottyCommand(_ sender: NSMenuItem) {
        // 从输入框开始沿响应链找（menu.rs 是 sendAction 给 nil target，走的是 key window；编辑
        // 文字的窗口平时就是 key window，两者一样，这样写测试里不显示的窗口也能走到）。
        if let action = MenuKeys.textEditingAction(for: sender),
            let responder = MenuKeys.editingResponder()
        {
            _ = responder.tryToPerform(action, with: sender)
            return
        }
        commands?.perform(UInt32(sender.tag), isRepeat: MenuKeys.currentKeyIsRepeat())
    }

    /// Undo、Redo：undo:、redo: 不是输入框（NSTextView）实现的，是响应链上面的窗口经 undo manager
    /// 实现的（直接发给输入框会抛 unrecognized selector），所以从输入框开始沿响应链找。
    @objc func performTextEdit(_ sender: NSMenuItem) {
        guard let action = MenuEntry.TextAction(tag: sender.tag) else { return }
        _ = MenuKeys.editingResponder()?.tryToPerform(action.selector, with: sender)
    }

    /// 菜单栏里带子菜单的项的 action，什么也不做：AppKit 不问默认的 submenuAction:，子项全不能用时
    /// 父项也亮着（【实测】NSMenu.update()）；换成这个，validateMenuItem 才会问到它。
    @objc func performSubmenu(_ sender: NSMenuItem) {}

    /// AppKit 打开菜单、匹配 key equivalent 之前都会问。标题随状态变的项在这里换标题、设勾。带子菜单
    /// 的项：子项里至少一项能用时能用。
    func validateMenuItem(_ item: NSMenuItem) -> Bool {
        if item.action == #selector(performSubmenu(_:)) {
            return item.submenu?.items.contains { !$0.isSeparatorItem && validateMenuItem($0) } ?? false
        }
        if item.action == #selector(performTextEdit(_:)) {
            guard let action = MenuEntry.TextAction(tag: item.tag),
                let undo = MenuKeys.editingResponder()?.undoManager
            else { return false }
            return action == .redo ? undo.canRedo : undo.canUndo
        }
        if MenuKeys.textEditingAction(for: item) != nil { return true }
        guard let commands else { return false }
        let (enabled, title, checked) = commands.validate(UInt32(item.tag))
        if let title, item.title != title { item.title = title }
        item.state = checked ? .on : .off
        return enabled
    }
}

extension MenuEntry.TextAction {
    /// TextEdit 项的 tag：0 是 Undo，1 是 Redo。
    var tag: Int { self == .undo ? 0 : 1 }

    init?(tag: Int) {
        switch tag {
        case 0: self = .undo
        case 1: self = .redo
        default: return nil
        }
    }
}

@MainActor
enum MenuBar {
    /// 建主菜单，并设好 NSApp 的 servicesMenu 和 windowsMenu（不设 mainMenu，由调用方设）。
    /// 热更新调用 updateShortcuts，保留 Services 与系统维护的窗口列表。
    static func make(_ spec: MenuBarSpec, commands: MenuCommands?) -> SottyMainMenu {
        let target = MenuTarget(commands: commands)
        target.setNativeEditCommands(spec.nativeEditCommands ?? [:])
        let main = SottyMainMenu(target: target)
        main.addItem(submenuItem(appMenu(spec, target: target)))
        for menu in spec.menus {
            let submenu = NSMenu(title: menu.title)
            if menu.role == .window {
                submenu.addItem(
                    item("Minimize", #selector(NSWindow.performMiniaturize(_:)), "m", .command))
                submenu.addItem(item("Zoom", #selector(NSWindow.performZoom(_:))))
                submenu.addItem(.separator())
            }
            for entry in menu.items {
                submenu.addItem(item(for: entry, target: target))
            }
            if menu.role == .window {
                submenu.addItem(.separator())
                submenu.addItem(
                    item("Bring All to Front", #selector(NSApplication.arrangeInFront(_:))))
                // 系统在这个菜单末尾维护窗口列表。
                NSApp.windowsMenu = submenu
            }
            main.addItem(submenuItem(submenu))
        }
        return main
    }

    /// 命令集合在进程中不变，配置只改组合。原位更新避免替换 Services 或系统窗口列表。
    static func updateShortcuts(_ spec: MenuBarSpec, in menu: SottyMainMenu) {
        var shortcuts: [UInt32: MenuShortcut] = [:]
        var ids: Set<UInt32> = []
        func collect(_ entries: [MenuEntry]) {
            for entry in entries {
                switch entry {
                case let .command(id, _, shortcut, _, _):
                    ids.insert(id)
                    shortcuts[id] = shortcut
                case let .submenu(_, _, items): collect(items)
                default: break
                }
            }
        }
        collect(spec.appItems)
        for section in spec.menus { collect(section.items) }
        ids.insert(spec.quit.id)
        shortcuts[spec.quit.id] = spec.quit.shortcut
        if let restart = spec.restart {
            ids.insert(restart.id)
            shortcuts[restart.id] = restart.shortcut
        }
        func update(_ section: NSMenu) {
            for item in section.items {
                if let submenu = item.submenu { update(submenu) }
                guard item.target === menu.target,
                    item.action == #selector(MenuTarget.performSottyCommand(_:)),
                    let id = UInt32(exactly: item.tag), ids.contains(id)
                else { continue }
                item.keyEquivalent = shortcuts[id]?.key ?? ""
                item.keyEquivalentModifierMask = shortcuts[id]?.mask ?? .command
            }
        }
        menu.target.setNativeEditCommands(spec.nativeEditCommands ?? [:])
        update(menu)
    }

    private static func appMenu(_ spec: MenuBarSpec, target: MenuTarget) -> NSMenu {
        let name = spec.appName
        let menu = NSMenu(title: name)
        menu.addItem(
            item("About \(name)", #selector(NSApplication.orderFrontStandardAboutPanel(_:))))
        menu.addItem(.separator())
        if !spec.appItems.isEmpty {
            for entry in spec.appItems {
                menu.addItem(item(for: entry, target: target))
            }
            menu.addItem(.separator())
        }
        let services = NSMenu(title: "Services")
        let servicesItem = item("Services", nil)
        servicesItem.submenu = services
        NSApp.servicesMenu = services
        menu.addItem(servicesItem)
        menu.addItem(.separator())
        menu.addItem(item("Hide \(name)", #selector(NSApplication.hide(_:)), "h", .command))
        menu.addItem(
            item(
                "Hide Others", #selector(NSApplication.hideOtherApplications(_:)), "h",
                [.command, .option]))
        menu.addItem(item("Show All", #selector(NSApplication.unhideAllApplications(_:))))
        menu.addItem(.separator())
        // 紧挨着 Quit，中间不加分隔线（sotty.h）。能不能用照常问 Rust（正在交接时不能用）。
        if let restart = spec.restart {
            let entry = MenuEntry.command(
                id: restart.id, title: "Restart \(name)", shortcut: restart.shortcut, enabled: true,
                checked: false)
            menu.addItem(item(for: entry, target: target))
        }
        let quit = MenuEntry.command(
            id: spec.quit.id, title: "Quit \(name)", shortcut: spec.quit.shortcut, enabled: true,
            checked: false)
        menu.addItem(item(for: quit, target: target))
        return menu
    }

    /// JSON 里的一项。右键菜单也用（target、action 不同，见 ContextMenu）：给了 action 的是右键菜单，
    /// 能不能用、打不打勾都照 JSON，子菜单不自动启用。
    static func item(for entry: MenuEntry, target: NSObject, action: Selector? = nil)
        -> NSMenuItem
    {
        switch entry {
        case .separator:
            return .separator()
        case let .command(id, title, shortcut, enabled, checked):
            let item = item(
                title, action ?? #selector(MenuTarget.performSottyCommand(_:)),
                shortcut?.key ?? "", shortcut?.mask ?? [])
            item.tag = Int(id)
            item.target = target
            item.isEnabled = enabled
            item.state = checked ? .on : .off
            return item
        case let .submenu(title, enabled, entries):
            let menu = NSMenu(title: title)
            menu.autoenablesItems = action == nil
            for entry in entries {
                menu.addItem(Self.item(for: entry, target: target, action: action))
            }
            // 先设 action 再设 submenu：设 submenu 不会换掉已有的 action（【实测】）。
            let item = item(title, action == nil ? #selector(MenuTarget.performSubmenu(_:)) : nil)
            if action == nil { item.target = target }
            item.submenu = menu
            item.isEnabled = enabled
            return item
        case let .textEdit(action, title, shortcut):
            let item = item(
                title, #selector(MenuTarget.performTextEdit(_:)), shortcut?.key ?? "",
                shortcut?.mask ?? [])
            item.tag = action.tag
            item.target = target
            return item
        }
    }

    private static func item(
        _ title: String, _ action: Selector?, _ key: String = "",
        _ mask: NSEvent.ModifierFlags = []
    ) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: action, keyEquivalent: key)
        if !key.isEmpty { item.keyEquivalentModifierMask = mask }
        return item
    }

    private static func submenuItem(_ menu: NSMenu) -> NSMenuItem {
        let item = NSMenuItem()
        item.submenu = menu
        return item
    }
}

/// 快捷键匹配和"正在编辑文字"的判断。
@MainActor
enum MenuKeys {
    static let relevant: NSEvent.ModifierFlags = [.command, .shift, .option, .control]

    /// 把这次不该匹配的项的快捷键清掉，返回清掉的项和原来的 key。Sotty 建的子菜单（Edit 下的 Find
    /// 这些，父项的 action 是 performSubmenu）里的项也看；Services 不是 Sotty 建的，不动。
    static func hide(in menubar: NSMenu, for event: NSEvent) -> [(NSMenuItem, String)] {
        // 菜单里的项都带 ⌘，不带 ⌘ 的按键（平时打字）不用看。
        guard event.type == .keyDown, event.modifierFlags.contains(.command),
            let key = event.charactersIgnoringModifiers
        else { return [] }
        var editing: Bool?
        func isEditing() -> Bool {
            if let editing { return editing }
            let value = editingResponder(for: event) != nil
            editing = value
            return value
        }
        var hidden: [(NSMenuItem, String)] = []
        var menus = menubar.items.compactMap(\.submenu)
        while let menu = menus.popLast() {
            menus += menu.items.filter { $0.action == #selector(MenuTarget.performSubmenu(_:)) }
                .compactMap(\.submenu)
            for item in menu.items where !item.hasSubmenu && !item.keyEquivalent.isEmpty {
                let itemKey = item.keyEquivalent
                let mask = item.keyEquivalentModifierMask
                let hide =
                    if item.action == #selector(MenuTarget.performTextEdit(_:)) {
                        !isEditing()
                    } else if textNavigationKey(itemKey, mask) {
                        isEditing()
                    } else {
                        shiftOnlyMismatch(itemKey, mask, key, event.modifierFlags)
                    }
                if hide {
                    item.keyEquivalent = ""
                    hidden.append((item, itemKey))
                }
            }
        }
        return hidden
    }

    /// 输入框自己用的 ⌘ 加方向键或退格（带 Shift 的方向键连带选中）：不能被终端改键拿走。
    /// 带 Option、Control 的组合照常执行菜单命令。
    static func textNavigationKey(_ key: String, _ mask: NSEvent.ModifierFlags) -> Bool {
        let arrows: Set<String> = ["\u{F700}", "\u{F701}", "\u{F702}", "\u{F703}"]
        return (arrows.contains(key) || key == "\u{7F}") && mask.contains(.command)
            && mask.isDisjoint(with: [.option, .control])
    }

    /// 菜单项的快捷键和按键是不是只差 Shift：AppKit 会当成匹配，Sotty 不要。键要逐字相等，⌘、⌥、⌃
    /// 要相同；事件里的 Caps Lock、数字键盘、功能键这些位不算。
    static func shiftOnlyMismatch(
        _ itemKey: String, _ itemMask: NSEvent.ModifierFlags, _ eventKey: String,
        _ eventFlags: NSEvent.ModifierFlags
    ) -> Bool {
        !itemKey.isEmpty && itemKey == eventKey
            && itemMask.intersection(relevant).symmetricDifference(eventFlags.intersection(relevant))
                == .shift
    }

    /// 只带 ⌘ 的 C、V、X、A 对应的标准编辑方法。
    static func standardEditAction(_ key: String, _ mask: NSEvent.ModifierFlags) -> Selector? {
        guard mask.intersection(relevant) == .command else { return nil }
        switch key {
        case "c": return #selector(NSText.copy(_:))
        case "v": return #selector(NSText.paste(_:))
        case "x": return #selector(NSText.cut(_:))
        case "a": return #selector(NSText.selectAll(_:))
        default: return nil
        }
    }

    /// 正在编辑文字时，按命令身份决定 Copy / Paste / Select All，不用当前组合键猜。
    /// 其他命令返回 nil，照常走 Rust。
    static func textEditingAction(for item: NSMenuItem) -> Selector? {
        guard let id = UInt32(exactly: item.tag),
            let target = item.target as? MenuTarget,
            let action = target.nativeEditActions[id], editingResponder() != nil
        else { return nil }
        return action
    }

    /// 正在编辑文字的输入框（first responder 是 NSText）。窗口取按键所在的窗口：传进来的事件，或者
    /// NSApp 正在派发的 keyDown。不是按键时取 key window：用鼠标点菜单时，当前事件是菜单跟踪的鼠标
    /// 事件，它的窗口不是正在编辑的那个，按它找的话 Edit > Paste 会粘进终端（afb 复查）。按事件
    /// 取，测试里不显示的窗口也能走到。
    static func editingResponder(for event: NSEvent? = nil) -> NSResponder? {
        let key = NSApp.currentEvent.flatMap { $0.type == .keyDown ? $0 : nil }
        guard
            let window = event?.window ?? key?.window ?? keyWindow(),
            let responder = window.firstResponder
        else { return nil }
        if responder is NSText { return responder }
        if let drawn = responder as? DrawnSettingsView, drawn.editor.id != nil { return drawn }
        return nil
    }

    /// key window（Runtime 判断 key window 是不是终端窗口也用它）。测试里窗口不能成为 key
    /// window，换成要当 key window 的那个。
    static var keyWindow: @MainActor () -> NSWindow? = { NSApp.keyWindow }

    /// 正在派发的事件是不是按键的自动重复。用鼠标点菜单时当前事件不是按键，isARepeat 只能对按键
    /// 调（否则抛异常），所以先看类型。
    static func currentKeyIsRepeat() -> Bool {
        guard let event = NSApp.currentEvent, event.type == .keyDown else { return false }
        return event.isARepeat
    }
}
