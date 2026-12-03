// 菜单栏（MenuBar.swift）：JSON 解码，用合成的按键走 AppKit 的快捷键匹配，确认命中的是对的命令。
// 用例照 sotty-platform 的 tests/macos_menu.rs。不开窗口；要经过 NSApp 的地方（currentEvent、
// sendEvent）在进程内投递事件，不往系统注入。

import AppKit
import XCTest

@testable import SottyShell

@MainActor
final class MenuBarTests: XCTestCase {
    static let quit: UInt32 = 1
    static let newTab: UInt32 = 2
    static let closeTab: UInt32 = 3
    static let prevTab: UInt32 = 4
    static let copyItem: UInt32 = 5  // validate 说它不可用（没有选区）
    static let reload: UInt32 = 6  // 应用菜单里，⌘⇧,
    static let settings: UInt32 = 7  // 应用菜单里，⌘,
    static let fullScreen: UInt32 = 8  // ⌃⌘F，标题随状态变
    static let zoomPane: UInt32 = 10  // ⌘⇧↩，排在 ⌘↩ 前面
    static let open: UInt32 = 11  // ⌘↩
    static let moveTabLeft: UInt32 = 12  // ⌘⇧←
    static let palette: UInt32 = 13  // ⌘⇧空格，validate 说它不可用
    static let splitRight: UInt32 = 14  // ⌘D
    static let splitDown: UInt32 = 15  // ⌘⇧D，key 写大写 "D"
    static let groups: [UInt32] = [20, 21, 22]  // View 菜单里 Group Tabs 子菜单的三项
    static let find: UInt32 = 30  // Edit 菜单里 Find 子菜单的四项：⌘F
    static let findNext: UInt32 = 31  // ⌘G
    static let findPrevious: UInt32 = 32  // ⌘⇧G，key 写大写 "G"
    static let useSelection: UInt32 = 33  // ⌘E

    static let json = #"""
        {
          "app_name": "Sotty",
          "app_items": [
            {"kind": "command", "id": 7, "title": "Settings…", "shortcut": {"key": ",", "shift": false, "option": false, "control": false}},
            {"kind": "command", "id": 6, "title": "Reload Configuration", "shortcut": {"key": "<", "shift": true, "option": false, "control": false}}
          ],
          "quit": {"id": 1, "shortcut": {"key": "q", "shift": false, "option": false, "control": false}},
          "menus": [
            {"title": "Shell", "role": "normal", "items": [
              {"kind": "command", "id": 2, "title": "New Tab", "shortcut": {"key": "t", "shift": false, "option": false, "control": false}},
              {"kind": "command", "id": 3, "title": "Close Tab", "shortcut": {"key": "w", "shift": false, "option": false, "control": false}},
              {"kind": "command", "id": 5, "title": "Copy", "shortcut": {"key": "c", "shift": false, "option": false, "control": false}},
              {"kind": "command", "id": 10, "title": "Zoom Pane", "shortcut": {"key": "\r", "shift": true, "option": false, "control": false}},
              {"kind": "command", "id": 12, "title": "Move Tab Left", "shortcut": {"key": "", "shift": true, "option": false, "control": false}},
              {"kind": "command", "id": 13, "title": "Show Palette", "shortcut": {"key": " ", "shift": true, "option": false, "control": false}},
              {"kind": "command", "id": 14, "title": "Split Right", "shortcut": {"key": "d", "shift": false, "option": false, "control": false}},
              {"kind": "command", "id": 15, "title": "Split Down", "shortcut": {"key": "D", "shift": true, "option": false, "control": false}}
            ]},
            {"title": "Edit", "role": "normal", "items": [
              {"kind": "text_edit", "action": "undo", "title": "Undo", "shortcut": {"key": "z", "shift": false, "option": false, "control": false}},
              {"kind": "text_edit", "action": "redo", "title": "Redo", "shortcut": {"key": "Z", "shift": true, "option": false, "control": false}},
              {"kind": "separator"},
              {"kind": "submenu", "title": "Find", "items": [
                {"kind": "command", "id": 30, "title": "Find…", "shortcut": {"key": "f", "shift": false, "option": false, "control": false}},
                {"kind": "command", "id": 31, "title": "Find Next", "shortcut": {"key": "g", "shift": false, "option": false, "control": false}},
                {"kind": "command", "id": 32, "title": "Find Previous", "shortcut": {"key": "G", "shift": true, "option": false, "control": false}},
                {"kind": "command", "id": 33, "title": "Use Selection for Find", "shortcut": {"key": "e", "shift": false, "option": false, "control": false}}
              ]}
            ]},
            {"title": "View", "role": "normal", "items": [
              {"kind": "command", "id": 11, "title": "Open", "shortcut": {"key": "\r", "shift": false, "option": false, "control": false}},
              {"kind": "command", "id": 8, "title": "Toggle Full Screen", "shortcut": {"key": "f", "shift": false, "option": false, "control": true}},
              {"kind": "submenu", "title": "Group Tabs", "items": [
                {"kind": "command", "id": 20, "title": "None", "shortcut": null},
                {"kind": "separator"},
                {"kind": "command", "id": 21, "title": "By Status", "shortcut": null},
                {"kind": "command", "id": 22, "title": "By Project", "shortcut": null}
              ]}
            ]},
            {"title": "Window", "role": "window", "items": [
              {"kind": "separator"},
              {"kind": "command", "id": 4, "title": "Show Previous Tab", "shortcut": {"key": "{", "shift": true, "option": false, "control": false}}
            ]}
          ]
        }
        """#

    /// 原位热更新包含子菜单、解绑和 Quit / Restart，保留系统管理的 Services / Window 菜单。
    func testShortcutRefreshPreservesMenuObjectsAndUpdatesEveryCommand() throws {
        let commands = Commands()
        var spec = try XCTUnwrap(MenuBarSpec(json: Data(Self.json.utf8)))
        spec.restart = MenuBarSpec.Quit(id: 50, shortcut: nil)
        let menu = MenuBar.make(spec, commands: commands)
        let appMenu = try XCTUnwrap(menu.items.first?.submenu)
        let services = try XCTUnwrap(appMenu.items.first { $0.title == "Services" }?.submenu)
        let windowMenu = try XCTUnwrap(menu.items.last?.submenu)
        let changed = MenuShortcut(key: "B", shift: true, option: false, control: true)
        spec.appItems = [.command(id: 7, title: "Settings…", shortcut: changed, enabled: true, checked: false)]
        spec.menus[0].items = [.command(id: 2, title: "New Tab", shortcut: nil, enabled: true, checked: false)]
        spec.menus[1].items = [.submenu(title: "Find", enabled: true, items: [
            .command(id: 30, title: "Find…", shortcut: changed, enabled: true, checked: false)
        ])]
        spec.quit.shortcut = changed
        spec.restart?.shortcut = changed
        MenuBar.updateShortcuts(spec, in: menu)
        func find(_ id: Int, in section: NSMenu) -> NSMenuItem? {
            for item in section.items {
                if let child = item.submenu, let found = find(id, in: child) { return found }
                if item.action == #selector(MenuTarget.performSottyCommand(_:)), item.tag == id { return item }
            }
            return nil
        }
        XCTAssertEqual(find(2, in: menu)?.keyEquivalent, "")
        for id in [7, 30, 1, 50] {
            XCTAssertEqual(find(id, in: menu)?.keyEquivalent, "B")
            XCTAssertEqual(find(id, in: menu)?.keyEquivalentModifierMask, changed.mask)
        }
        XCTAssertTrue(menu.items.first?.submenu === appMenu)
        XCTAssertTrue(appMenu.items.first { $0.title == "Services" }?.submenu === services)
        XCTAssertTrue(menu.items.last?.submenu === windowMenu)
        XCTAssertEqual(windowMenu.items.first { $0.title == "Minimize" }?.keyEquivalent, "m")
    }

    final class Commands: MenuCommands {
        var fired: [(id: UInt32, isRepeat: Bool)] = []
        var fullScreen = false
        /// Group Tabs 的三项能不能用、勾哪一项。能不能用由 Rust 定；这里的桩用来测子项都不能用时父项变灰。
        var groupsEnabled = true
        var group: UInt32 = 20

        func perform(_ id: UInt32, isRepeat: Bool) {
            fired.append((id, isRepeat))
        }

        func validate(_ id: UInt32) -> (enabled: Bool, title: String?, checked: Bool) {
            if MenuBarTests.groups.contains(id) { return (groupsEnabled, nil, id == group) }
            let enabled = id != MenuBarTests.copyItem && id != MenuBarTests.palette
            guard id == MenuBarTests.fullScreen else { return (enabled, nil, false) }
            return (enabled, fullScreen ? "Exit Full Screen" : "Enter Full Screen", false)
        }
    }

    var commands: Commands!
    var menu: SottyMainMenu!

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        commands = Commands()
        let spec = try XCTUnwrap(MenuBarSpec(json: Data(Self.json.utf8)))
        menu = MenuBar.make(spec, commands: commands)
    }

    static func key(
        _ chars: String, _ ignoring: String, _ flags: NSEvent.ModifierFlags, isARepeat: Bool = false,
        window: NSWindow? = nil
    ) -> NSEvent {
        NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0,
            windowNumber: window?.windowNumber ?? 0, context: nil, characters: chars,
            charactersIgnoringModifiers: ignoring, isARepeat: isARepeat, keyCode: 0)!
    }

    /// 经 NSApp 的队列取出来：这样它就是 currentEvent，和真实派发时一样。
    static func dequeued(_ event: NSEvent) throws -> NSEvent {
        NSApp.postEvent(event, atStart: true)
        return try XCTUnwrap(
            NSApp.nextEvent(matching: .any, until: .distantPast, inMode: .default, dequeue: true))
    }

    static let arrow: NSEvent.ModifierFlags = [.numericPad, .function]

    // MARK: JSON

    func testSpec() throws {
        let spec = try XCTUnwrap(MenuBarSpec(json: Data(Self.json.utf8)))
        XCTAssertEqual(spec.appName, "Sotty")
        XCTAssertEqual(spec.quit.id, Self.quit)
        XCTAssertEqual(spec.menus.map(\.role), [.normal, .normal, .normal, .window])
        XCTAssertEqual(
            spec.menus[0].items[7],
            .command(
                id: Self.splitDown, title: "Split Down",
                shortcut: MenuShortcut(key: "D", shift: true, option: false, control: false),
                enabled: true, checked: false))
        XCTAssertEqual(
            spec.menus[2].items[2],
            .submenu(
                title: "Group Tabs", enabled: true,
                items: [
                    .command(id: 20, title: "None", shortcut: nil, enabled: true, checked: false), .separator,
                    .command(id: 21, title: "By Status", shortcut: nil, enabled: true, checked: false),
                    .command(id: 22, title: "By Project", shortcut: nil, enabled: true, checked: false),
                ]))
        XCTAssertEqual(
            spec.menus[1].items[1],
            .textEdit(
                .redo, title: "Redo",
                shortcut: MenuShortcut(key: "Z", shift: true, option: false, control: false)))
        XCTAssertEqual(spec.menus[1].items[2], .separator)
        for bad in [
            "", "{}", #"{"app_name": "Sotty", "app_items": [], "quit": {"id": 1}, "menus": [{"title": "T", "role": "odd", "items": []}]}"#,
            #"{"app_name": "Sotty", "app_items": [{"kind": "submenu"}], "quit": {"id": 1}, "menus": []}"#,
        ] {
            XCTAssertNil(MenuBarSpec(json: Data(bad.utf8)), bad)
        }
    }

    func testTheShellBuildsTheSystemItems() throws {
        let top = menu.items.compactMap(\.submenu)
        XCTAssertEqual(top.map(\.title), ["Sotty", "Shell", "Edit", "View", "Window"])
        XCTAssertEqual(
            top[0].items.map(\.title),
            [
                "About Sotty", "", "Settings…", "Reload Configuration", "", "Services", "", "Hide Sotty",
                "Hide Others", "Show All", "", "Quit Sotty",
            ])
        // NSApp.servicesMenu 只认第一次设的（实测：再设 getter 还是第一个），每个用例都建一次菜单，
        // 这里不比较。app 里菜单只建一次。
        XCTAssertEqual(top[0].item(withTitle: "Services")?.submenu?.title, "Services")
        XCTAssertEqual(
            top[4].items.map(\.title),
            ["Minimize", "Zoom", "", "", "Show Previous Tab", "", "Bring All to Front"])
        // windowsMenu 每个用例也设一次，不比较是不是这个对象，只看标题。
        XCTAssertEqual(NSApp.windowsMenu?.title, "Window", "windows menu")
        // 快捷键原样设，不转小写。
        let splitDown = try XCTUnwrap(top[1].item(withTag: Int(Self.splitDown)))
        XCTAssertEqual(splitDown.keyEquivalent, "D")
        XCTAssertEqual(splitDown.keyEquivalentModifierMask, [.command, .shift])
    }

    /// app_items 里的分隔线（ABI 30："Share to iPhone…" 自成一组）照原样建成分隔线，前后的项不变。
    func testSeparatorsInTheAppItems() throws {
        var json = try XCTUnwrap(
            JSONSerialization.jsonObject(with: Data(Self.json.utf8)) as? [String: Any])
        var items = try XCTUnwrap(json["app_items"] as? [Any])
        items.append(["kind": "separator"])
        items.append(["kind": "command", "id": 40, "title": "Share to iPhone…", "shortcut": NSNull()])
        json["app_items"] = items
        let spec = try XCTUnwrap(MenuBarSpec(json: try JSONSerialization.data(withJSONObject: json)))
        XCTAssertEqual(spec.appItems.count, 4)
        XCTAssertEqual(spec.appItems[2], .separator)
        XCTAssertEqual(
            spec.appItems[3],
            .command(id: 40, title: "Share to iPhone…", shortcut: nil, enabled: true, checked: false))
        let commands = Commands()
        let app = try XCTUnwrap(MenuBar.make(spec, commands: commands).items.first?.submenu)
        XCTAssertEqual(
            app.items.map(\.title),
            [
                "About Sotty", "", "Settings…", "Reload Configuration", "", "Share to iPhone…", "",
                "Services", "", "Hide Sotty", "Hide Others", "Show All", "", "Quit Sotty",
            ])
        XCTAssertEqual(app.items.map(\.isSeparatorItem).filter { $0 }.count, 5)
        let share = try XCTUnwrap(app.item(withTag: 40))
        XCTAssertEqual(share.keyEquivalent, "")
    }

    // MARK: 快捷键匹配

    func testKeyEquivalents() {
        let cases: [(String, String, NSEvent.ModifierFlags, UInt32?, String)] = [
            ("t", "t", .command, Self.newTab, "⌘T"),
            ("q", "q", .command, Self.quit, "⌘Q goes through the command path"),
            // 美式键盘上 Shift+, 的 charactersIgnoringModifiers 是 "<"（不忽略 Shift）。
            ("<", "<", [.command, .shift], Self.reload, "⌘⇧,"),
            (",", ",", .command, Self.settings, "⌘,"),
            // ⌃⌘F：characters 是控制字符 ^F，charactersIgnoringModifiers 是 "f"。
            ("\u{6}", "f", [.command, .control], Self.fullScreen, "⌃⌘F"),
            ("f", "f", .command, Self.find, "⌘F is Find, not full screen"),
            ("{", "{", [.command, .shift], Self.prevTab, "⌘⇧["),
            // 修饰键要严格相等：AppKit 自己匹配时不看 Shift，⌘↩ 会触发排在前面的 ⌘⇧↩。
            ("\r", "\r", .command, Self.open, "⌘↩"),
            ("\r", "\r", [.command, .shift], Self.zoomPane, "⌘⇧↩"),
            // 方向键的事件带数字键盘和功能键位，比较修饰键时不算。
            ("\u{F702}", "\u{F702}", Self.arrow.union(.command), nil, "⌘←"),
            ("\u{F702}", "\u{F702}", Self.arrow.union([.command, .shift]), Self.moveTabLeft, "⌘⇧←"),
            // 变灰的项本来会吃掉按键，只差 Shift 时不能吃。
            (" ", " ", .command, nil, "⌘Space"),
            ("d", "d", .command, Self.splitRight, "⌘D"),
            ("D", "D", [.command, .shift], Self.splitDown, "⌘⇧D"),
            // Caps Lock 开着：没按 Shift 就不会是 Split Down。
            ("d", "d", [.command, .capsLock], Self.splitRight, "⌘D caps"),
            ("D", "d", [.command, .capsLock], Self.splitRight, "⌘D caps, ignoring lowercase"),
            ("D", "D", [.command, .capsLock], Self.splitRight, "⌘D caps, ignoring uppercase"),
            ("D", "D", [.command, .shift, .capsLock], Self.splitDown, "⌘⇧D caps"),
            // 子菜单里的项同样严格匹配（Find 在 Edit 的子菜单里）。
            ("g", "g", .command, Self.findNext, "⌘G"),
            ("G", "G", [.command, .shift], Self.findPrevious, "⌘⇧G"),
            ("G", "G", [.command, .capsLock], Self.findNext, "⌘G caps, ignoring uppercase"),
            ("G", "g", [.command, .capsLock], Self.findNext, "⌘G caps, ignoring lowercase"),
            ("G", "G", [.command, .shift, .capsLock], Self.findPrevious, "⌘⇧G caps"),
            ("e", "e", .command, Self.useSelection, "⌘E"),
            // 没在编辑文字：Undo、Redo 的快捷键藏起来，⌘Z 落到终端。
            ("z", "z", .command, nil, "⌘Z"),
            ("Z", "Z", [.command, .shift], nil, "⌘⇧Z"),
            // 终端要收到的组合键不能被菜单吃掉。
            ("\u{3}", "c", .control, nil, "⌃C"),
            ("t", "t", [], nil, "t"),
        ]
        for (chars, ignoring, flags, expected, name) in cases {
            commands.fired.removeAll()
            let handled = menu.performKeyEquivalent(with: Self.key(chars, ignoring, flags))
            XCTAssertEqual(commands.fired.map(\.id), expected.map { [$0] } ?? [], name)
            XCTAssertEqual(handled, expected != nil, name)
        }
        assertEveryKeyEquivalentIsBack()
    }

    /// restart 键（ABI 28）：有它时在 Quit 上面加 "Restart Sotty"，中间没有分隔线，没有快捷键，选中照常
    /// 交给 Rust；没有它（存根）时不加。
    func testTheRestartItemSitsAboveQuit() throws {
        let top = { (menu: NSMenu) in try XCTUnwrap(menu.items.first?.submenu) }
        XCTAssertNil(try top(menu).items.first { $0.title.hasPrefix("Restart") })

        let json = Self.json.replacingOccurrences(
            of: #""quit": {"#, with: #""restart": {"id": 50, "shortcut": null}, "quit": {"#)
        let spec = try XCTUnwrap(MenuBarSpec(json: Data(json.utf8)))
        XCTAssertEqual(spec.restart?.id, 50)
        menu = MenuBar.make(spec, commands: commands)
        let app = try top(menu)
        XCTAssertEqual(Array(app.items.map(\.title).suffix(4)), ["Show All", "", "Restart Sotty", "Quit Sotty"])
        let restart = try XCTUnwrap(app.item(withTag: 50))
        XCTAssertEqual(restart.keyEquivalent, "")
        app.update()
        XCTAssertTrue(restart.isEnabled)
        XCTAssertTrue(NSApp.sendAction(try XCTUnwrap(restart.action), to: restart.target, from: restart))
        XCTAssertEqual(commands.fired.map(\.id), [50])
    }

    /// Sotty 建的子菜单里的项也严格匹配：只差 Shift 时 AppKit 会把 ⌘↩ 交给排在前面的 ⌘⇧↩（字母键
    /// 区分大小写，⌘G 和 ⌘⇧G 本来就不会串，【实测】所以这里用 ↩）。
    func testSubmenuItemsMatchStrictly() throws {
        let json = #"""
            {
              "app_name": "Sotty", "app_items": [],
              "quit": {"id": 1, "shortcut": {"key": "q", "shift": false, "option": false, "control": false}},
              "menus": [
                {"title": "View", "role": "normal", "items": [
                  {"kind": "submenu", "title": "Pane", "items": [
                    {"kind": "command", "id": 40, "title": "Zoom Pane", "shortcut": {"key": "\r", "shift": true, "option": false, "control": false}},
                    {"kind": "command", "id": 41, "title": "Open", "shortcut": {"key": "\r", "shift": false, "option": false, "control": false}}
                  ]}
                ]}
              ]
            }
            """#
        let spec = try XCTUnwrap(MenuBarSpec(json: Data(json.utf8)))
        menu = MenuBar.make(spec, commands: commands)
        XCTAssertTrue(menu.performKeyEquivalent(with: Self.key("\r", "\r", .command)))
        XCTAssertEqual(commands.fired.map(\.id), [41])
        XCTAssertTrue(menu.performKeyEquivalent(with: Self.key("\r", "\r", [.command, .shift])))
        XCTAssertEqual(commands.fired.map(\.id), [41, 40])
        let pane = menu.items.compactMap(\.submenu).flatMap(\.items).first { $0.title == "Pane" }?.submenu
        XCTAssertEqual(pane?.items.map(\.keyEquivalent), ["\r", "\r"], "the keys are put back")
    }

    /// 变灰的项照样吃掉它的 key equivalent：返回 true，命令不执行，按键也不会再到 view。所以
    /// "不可用时交给终端"的命令不能装 key equivalent。AppKit 改了这个行为时要重看。
    func testDisabledItemsStillTakeTheirKeys() {
        XCTAssertTrue(menu.performKeyEquivalent(with: Self.key("c", "c", .command)))
        XCTAssertTrue(menu.performKeyEquivalent(with: Self.key(" ", " ", [.command, .shift])))
        XCTAssertTrue(commands.fired.isEmpty)
    }

    /// 自动重复：菜单在重复时也会触发，Rust 要能区分（按住 ⌘W 不能把 tab 一个个全关掉）。
    func testRepeatComesFromTheCurrentEvent() throws {
        for isRepeat in [false, true] {
            commands.fired.removeAll()
            let event = try Self.dequeued(Self.key("w", "w", .command, isARepeat: isRepeat))
            XCTAssertTrue(menu.performKeyEquivalent(with: event))
            XCTAssertEqual(commands.fired.map(\.id), [Self.closeTab])
            XCTAssertEqual(commands.fired.map(\.isRepeat), [isRepeat])
        }
    }

    /// 真实的派发路径：NSApp.sendEvent 把带 ⌘ 的按键交给主菜单的 performKeyEquivalent，也就是
    /// SottyMainMenu 的：只有经过它，排在前面的 ⌘⇧↩ 才不会抢先。没有窗口，事件不会到别处。
    func testNSAppSendsCommandKeysToTheMainMenu() {
        let previous = NSApp.mainMenu
        NSApp.mainMenu = menu
        defer { NSApp.mainMenu = previous }
        NSApp.sendEvent(Self.key("\r", "\r", .command))
        XCTAssertEqual(commands.fired.map(\.id), [Self.open])
    }

    /// 随状态变的标题：菜单打开前 AppKit 会 validate（update 代替打开）。validate 给 nil 的项
    /// 保持 JSON 里的标题。
    func testTitlesFollowTheState() throws {
        let view = try XCTUnwrap(menu.items.compactMap(\.submenu).first { $0.title == "View" })
        for (state, title) in [(false, "Enter Full Screen"), (true, "Exit Full Screen")] {
            commands.fullScreen = state
            view.update()
            XCTAssertEqual(view.item(withTag: Int(Self.fullScreen))?.title, title)
            XCTAssertEqual(view.item(withTag: Int(Self.open))?.title, "Open")
        }
    }

    /// Group Tabs 子菜单：父项的 action 换成 performSubmenu，AppKit 才会问它；子项里至少一项能用时
    /// 父项能用，否则变灰。子项照常问 Rust 能不能用，勾上 validate 说的那一项。选中子项照常执行。
    func testSubmenusFollowTheirItems() throws {
        let view = try XCTUnwrap(menu.items.compactMap(\.submenu).first { $0.title == "View" })
        let parent = try XCTUnwrap(view.item(withTitle: "Group Tabs"))
        let groups = try XCTUnwrap(parent.submenu)
        XCTAssertEqual(parent.action, #selector(MenuTarget.performSubmenu(_:)))
        XCTAssertTrue(groups.autoenablesItems)
        XCTAssertEqual(groups.items.map(\.title), ["None", "", "By Status", "By Project"])

        commands.groupsEnabled = false
        view.update()
        XCTAssertFalse(parent.isEnabled, "nothing inside can be used")
        commands.groupsEnabled = true
        commands.group = 21
        view.update()
        XCTAssertTrue(parent.isEnabled)
        groups.update()
        XCTAssertEqual(groups.items.map(\.isEnabled), [true, false, true, true])
        XCTAssertEqual(groups.items.map(\.state), [.off, .off, .on, .off])
        commands.group = 22
        groups.update()
        XCTAssertEqual(groups.items.map(\.state), [.off, .off, .off, .on], "the check follows Rust")

        groups.performActionForItem(at: 3)
        XCTAssertEqual(commands.fired.map(\.id), [22])
        // 父项被点到时什么也不做。
        view.performActionForItem(at: view.index(of: parent))
        XCTAssertEqual(commands.fired.map(\.id), [22])
    }

    func testClicksReportNoRepeat() throws {
        let shell = try XCTUnwrap(menu.items.compactMap(\.submenu).first { $0.title == "Shell" })
        let index = shell.indexOfItem(withTag: Int(Self.newTab))
        shell.performActionForItem(at: index)
        XCTAssertEqual(commands.fired.map(\.id), [Self.newTab])
        XCTAssertEqual(commands.fired.map(\.isRepeat), [false])
    }

    // MARK: 判断规则

    func testShiftOnlyMismatch() {
        let m = MenuKeys.shiftOnlyMismatch
        XCTAssertTrue(m("\r", [.command, .shift], "\r", .command))
        XCTAssertTrue(m("\r", .command, "\r", [.command, .shift]))
        XCTAssertFalse(m("\r", [.command, .shift], "\r", [.command, .shift]))
        let pad: NSEvent.ModifierFlags = [.numericPad, .function, .capsLock]
        XCTAssertFalse(m("\u{F702}", .command, "\u{F702}", pad.union(.command)))
        XCTAssertTrue(m("\u{F702}", [.command, .shift], "\u{F702}", pad.union(.command)))
        // 差的不只是 Shift，或者键不同，AppKit 自己就不会匹配。
        XCTAssertFalse(m("k", [.command, .option, .shift], "k", .command))
        XCTAssertFalse(m("D", [.command, .shift], "d", .command))
        XCTAssertFalse(m("", [.command, .shift], "", .command))
    }

    func testTextNavigationKeys() {
        let n = MenuKeys.textNavigationKey
        XCTAssertTrue(n("\u{F700}", .command))
        XCTAssertTrue(n("\u{F703}", [.command, .shift]))
        XCTAssertFalse(n("\u{F700}", [.command, .option]))
        XCTAssertFalse(n("\u{F700}", [.command, .control]))
        XCTAssertFalse(n("\u{F700}", .shift))
        XCTAssertFalse(n("\t", .command))
    }

    func testStandardEditActions() {
        let a = MenuKeys.standardEditAction
        XCTAssertEqual(a("v", .command), #selector(NSText.paste(_:)))
        XCTAssertEqual(a("a", .command), #selector(NSText.selectAll(_:)))
        XCTAssertNil(a("t", .command))
        XCTAssertNil(a("v", [.command, .shift]))
    }

    /// 上面跑完，每一项的快捷键和修饰键都和 JSON 一样：藏起来的都装回了。系统项也一样。
    func assertEveryKeyEquivalentIsBack(file: StaticString = #filePath, line: UInt = #line) {
        let spec = MenuBarSpec(json: Data(Self.json.utf8))!
        let top = menu.items.compactMap(\.submenu)
        let quit = MenuEntry.command(
            id: spec.quit.id, title: "Quit Sotty", shortcut: spec.quit.shortcut, enabled: true, checked: false)
        var groups = [(top[0], spec.appItems + [quit])] + zip(top.dropFirst(), spec.menus.map(\.items))
        var i = 0
        while i < groups.count {
            let (submenu, entries) = groups[i]
            i += 1
            for entry in entries {
                switch entry {
                case let .command(id, _, shortcut, _, _):
                    // 标题可能被 validate 换过，按 tag 找。
                    let item = submenu.item(withTag: Int(id))
                    XCTAssertEqual(item?.keyEquivalent, shortcut?.key ?? "", "\(id)", file: file, line: line)
                    // 没有快捷键的项不设 mask，AppKit 的默认是 ⌘。
                    XCTAssertEqual(
                        item?.keyEquivalentModifierMask, shortcut?.mask ?? .command, "\(id)", file: file,
                        line: line)
                case let .textEdit(_, title, shortcut):
                    let item = submenu.item(withTitle: title)
                    XCTAssertEqual(item?.keyEquivalent, shortcut?.key ?? "", title, file: file, line: line)
                    XCTAssertEqual(
                        item?.keyEquivalentModifierMask, shortcut?.mask, title, file: file, line: line)
                case let .submenu(title, _, items):
                    let inner = submenu.item(withTitle: title)?.submenu
                    XCTAssertNotNil(inner, title, file: file, line: line)
                    if let inner { groups.append((inner, items)) }
                case .separator:
                    continue
                }
            }
        }
        XCTAssertEqual(top[0].item(withTitle: "Hide Sotty")?.keyEquivalent, "h", file: file, line: line)
        XCTAssertEqual(top[4].item(withTitle: "Minimize")?.keyEquivalent, "m", file: file, line: line)
    }
}
