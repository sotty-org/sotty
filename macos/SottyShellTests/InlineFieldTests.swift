// 就地改名的输入框（InlineField.swift）。用例照 sotty-platform 的 tests/macos_inline_field.rs：结束
// 方式、焦点还给谁、和 tab 标题对齐，以及编辑时菜单的 Undo、Redo、⌘ 方向键。窗口只建不显示，
// 按键用 window.sendEvent 交给自己的窗口。不测 ⌘C、⌘X、⌘V：它们会写系统剪贴板。

import AppKit
import CSotty
import XCTest

@testable import SottyShell

@MainActor
final class InlineFieldTests: XCTestCase {
    /// 和终端的 view 一样接受第一响应者。refuses 为 true 时不肯成为第一响应者。
    final class TestView: NSView {
        var wantsFlipped = false
        var refuses = false
        override var isFlipped: Bool { wantsFlipped }
        override var acceptsFirstResponder: Bool { true }
        override func becomeFirstResponder() -> Bool { !refuses }
    }

    static let title = NSRect(x: 120, y: 6, width: 90, height: 16)
    static let font = NSFont.systemFont(ofSize: 12, weight: .medium)

    var window: NSWindow!
    var view: TestView!
    var ended: [InlineField.Outcome] = []

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        makeWindow(flipped: false)
    }

    override func tearDown() async throws {
        XCTAssertFalse(window.isVisible, "the tests never show a window")
        window.close()
    }

    func makeWindow(flipped: Bool) {
        window?.close()
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 600, height: 400),
            styleMask: [.titled, .resizable], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        view = TestView(frame: NSRect(x: 0, y: 0, width: 600, height: 400))
        view.wantsFlipped = flipped
        window.contentView = view
        window.makeFirstResponder(view)
        ended = []
    }

    func start(_ text: String, in host: NSView? = nil) throws -> InlineField {
        try XCTUnwrap(
            InlineField.begin(in: host ?? view, rect: Self.title, font: Self.font, text: text) {
                [unowned self] in ended.append($0)
            })
    }

    var field: NSTextField? { view.subviews.compactMap { $0 as? NSTextField }.first }
    var editorText: String? { field?.currentEditor()?.string }

    func keyEvent(_ chars: String, _ code: UInt16, _ flags: NSEvent.ModifierFlags = [])
        -> NSEvent
    {
        NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0,
            windowNumber: window.windowNumber, context: nil, characters: chars,
            charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code)!
    }

    func key(_ chars: String, _ code: UInt16) {
        window.sendEvent(keyEvent(chars, code))
    }

    func take() -> [InlineField.Outcome] {
        defer { ended = [] }
        return ended
    }

    func assertGone(focusBack: Bool = true, file: StaticString = #filePath, line: UInt = #line) {
        XCTAssertNil(field, "field still there", file: file, line: line)
        if focusBack {
            XCTAssertTrue(window.firstResponder === view, "focus not back", file: file, line: line)
        }
    }

    static let returnKey: UInt16 = 36
    static let tabKey: UInt16 = 48
    static let escapeKey: UInt16 = 53
    static let deleteKey: UInt16 = 51

    // MARK: 结束方式

    func testStartsWithEverythingSelected() throws {
        let edit = try start("zsh")
        XCTAssertEqual(editorText, "zsh")
        XCTAssertEqual(field?.accessibilityLabel(), "Tab Name")
        XCTAssertEqual((field?.currentEditor() as? NSTextView)?.selectedRange(), NSRange(location: 0, length: 3))
        XCTAssertTrue(edit.isEditing)
    }

    func testTypingThenReturnCommits() throws {
        let edit = try start("zsh")
        key("x", 7)
        XCTAssertEqual(editorText, "x")
        key("\r", Self.returnKey)
        XCTAssertEqual(take(), [.commit("x")])
        assertGone()
        XCTAssertFalse(edit.isEditing)
        // 结束以后再按键不会再回调。
        key("y", 16)
        XCTAssertEqual(take(), [])
    }

    func testTabCommits() throws {
        _ = try start("zsh")
        key("\t", Self.tabKey)
        XCTAssertEqual(take(), [.commit("zsh")])
        assertGone()
    }

    func testEscapeCancels() throws {
        _ = try start("zsh")
        key("x", 7)
        key("\u{1b}", Self.escapeKey)
        XCTAssertEqual(take(), [.cancel])
        assertGone()
    }

    func testClearingCommitsAnEmptyTitle() throws {
        _ = try start("zsh")
        key("\u{7f}", Self.deleteKey)
        key("\r", Self.returnKey)
        XCTAssertEqual(take(), [.commit("")])
    }

    func testLosingFocusCommits() throws {
        _ = try start("zsh")
        window.makeFirstResponder(view)
        XCTAssertEqual(take(), [.commit("zsh")])
        assertGone()
    }

    func testProgramCommitAndCancel() throws {
        let edit = try start("zsh")
        edit.commit()
        edit.commit()
        edit.cancel()
        XCTAssertEqual(take(), [.commit("zsh")], "only once")
        assertGone()
        let other = try start("vim")
        other.cancel()
        XCTAssertEqual(take(), [.cancel])
        assertGone()
    }

    func testAbandonRemovesWithoutACallback() throws {
        let edit = try start("zsh")
        edit.abandon()
        XCTAssertEqual(take(), [])
        assertGone()
        edit.commit()
        XCTAssertEqual(take(), [], "nothing after abandon")
    }

    func testAViewWithoutAWindowCancelsAtOnce() {
        let loose = TestView(frame: NSRect(x: 0, y: 0, width: 100, height: 100))
        let edit = InlineField.begin(in: loose, rect: Self.title, font: Self.font, text: "zsh") {
            [unowned self] in ended.append($0)
        }
        XCTAssertNil(edit)
        XCTAssertEqual(take(), [.cancel])
    }

    // MARK: 位置

    /// 文字区域的左边是标题的左边，垂直中线和标题的中线重合；翻转不翻转、bounds 原点不是 0 都一样。
    func testTextLinesUpWithTheTitle() throws {
        for flipped in [false, true] {
            makeWindow(flipped: flipped)
            view.bounds.origin = NSPoint(x: 3, y: 5)
            let edit = try start("zsh")
            let field = try XCTUnwrap(self.field)
            let text = view.convert(try XCTUnwrap(field.cell?.titleRect(forBounds: field.bounds)), from: field)
            let b = view.bounds
            let top = flipped ? text.minY - b.minY : b.maxY - text.maxY
            XCTAssertEqual(text.minX - b.minX, Self.title.minX, accuracy: 0.5, "flipped \(flipped)")
            XCTAssertEqual(top + text.height / 2, Self.title.midY, accuracy: 0.5, "flipped \(flipped)")
            edit.abandon()
        }
    }

    // MARK: 焦点

    /// 焦点原来在另一个 view 上：结束后回到那个 view；它中途离开了窗口，就回到叠输入框的 view。
    func testFocusGoesBackToWhereItWas() throws {
        let other = TestView(frame: NSRect(x: 0, y: 0, width: 50, height: 50))
        view.addSubview(other)
        window.makeFirstResponder(other)
        try start("zsh").commit()
        XCTAssertTrue(window.firstResponder === other)

        let edit = try start("zsh")
        other.removeFromSuperview()
        edit.commit()
        XCTAssertTrue(window.firstResponder === view)
    }

    /// 焦点原来在另一个正在编辑的输入框上（第一响应者是共用的 field editor）：结束后那个输入框接着
    /// 编辑，焦点不落到窗口上。
    func testFocusGoesBackToAnotherField() throws {
        let container = NSView(frame: NSRect(x: 0, y: 200, width: 300, height: 40))
        let other = NSTextField(frame: NSRect(x: 0, y: 0, width: 200, height: 24))
        container.addSubview(other)
        view.addSubview(container)
        window.makeFirstResponder(other)
        XCTAssertNotNil(other.currentEditor())
        try start("zsh").commit()
        XCTAssertNotNil(other.currentEditor(), "the other field is editing again")
        XCTAssertFalse(window.firstResponder === window)
    }

    /// 原来的第一响应者结束时不肯再接焦点：给叠输入框的 view，不落到窗口上。
    func testFocusGoesToTheViewWhenRefused() throws {
        let other = TestView(frame: NSRect(x: 0, y: 0, width: 50, height: 50))
        view.addSubview(other)
        window.makeFirstResponder(other)
        let edit = try start("zsh")
        other.refuses = true
        edit.commit()
        XCTAssertTrue(window.firstResponder === view)
    }

    // MARK: 和菜单一起

    final class Commands: MenuCommands {
        var fired: [UInt32] = []
        func perform(_ id: UInt32, isRepeat: Bool) { fired.append(id) }
        func validate(_ id: UInt32) -> (enabled: Bool, title: String?, checked: Bool) { (true, nil, false) }
    }

    func menu(_ items: String, commands: Commands) throws -> SottyMainMenu {
        let json = #"{"app_name": "Sotty", "native_edit_commands": {"copy": 5, "paste": 7, "select_all": 6}, "app_items": [], "quit": {"id": 99}, "menus": [{"title": "Edit", "role": "normal", "items": \#(items)}]}"#
        return MenuBar.make(try XCTUnwrap(MenuBarSpec(json: Data(json.utf8))), commands: commands)
    }

    /// 带 ⌘ 的按键交给菜单，返回吃没吃掉。事件经 NSApp 的队列取出来，它就是 currentEvent。
    func menuKey(_ menu: NSMenu, _ chars: String, _ code: UInt16, _ flags: NSEvent.ModifierFlags)
        throws -> Bool
    {
        menu.performKeyEquivalent(with: try MenuBarTests.dequeued(keyEvent(chars, code, flags)))
    }

    /// Edit 菜单的 Undo、Redo 只对输入框起作用：编辑时 ⌘Z 撤销、⌘⇧Z 重做；没在编辑时变灰，
    /// ⌘Z 也不被菜单吃掉，落到终端。
    func testUndoAndRedoThroughTheMenu() throws {
        let menu = try menu(
            #"""
            [{"kind": "text_edit", "action": "undo", "title": "Undo", "shortcut": {"key": "z", "shift": false, "option": false, "control": false}},
             {"kind": "text_edit", "action": "redo", "title": "Redo", "shortcut": {"key": "Z", "shift": true, "option": false, "control": false}}]
            """#, commands: Commands())
        let edit = try XCTUnwrap(menu.items.compactMap(\.submenu).first { $0.title == "Edit" })
        func enabled(_ title: String) -> Bool {
            edit.update()
            return edit.item(withTitle: title)?.isEnabled ?? false
        }
        XCTAssertFalse(try menuKey(menu, "z", 6, .command), "⌘Z went to the menu while not editing")
        XCTAssertFalse(enabled("Undo"))

        let first = try start("zsh")
        key("x", 7)
        XCTAssertTrue(enabled("Undo"))
        XCTAssertTrue(try menuKey(menu, "z", 6, .command))
        XCTAssertEqual(editorText, "zsh")
        XCTAssertTrue(enabled("Redo"))
        XCTAssertTrue(try menuKey(menu, "Z", 6, [.command, .shift]))
        XCTAssertEqual(editorText, "x")
        first.commit()
        XCTAssertEqual(take(), [.commit("x")])
        XCTAssertFalse(try menuKey(menu, "z", 6, .command), "⌘Z went to the menu after editing")

        // 改完一个接着改下一个：上一次打的字撤销不回来。
        let second = try start("vim")
        XCTAssertFalse(enabled("Undo"), "undo carried over from the last edit")
        key("y", 16)
        XCTAssertTrue(enabled("Undo"))
        second.commit()
        XCTAssertEqual(take(), [.commit("y")])
    }

    /// 编辑时 ⌘↑ 是输入框的（移到开头），不被菜单的 Scroll to Top 拿走；⌥⌘↑ 照常交给菜单。
    func testCommandArrowsStayInTheField() throws {
        let commands = Commands()
        let menu = try menu(
            #"""
            [{"kind": "command", "id": 1, "title": "Scroll to Top", "shortcut": {"key": "", "shift": false, "option": false, "control": false}},
             {"kind": "command", "id": 2, "title": "Select Pane Above", "shortcut": {"key": "", "shift": false, "option": true, "control": false}}]
            """#, commands: commands)
        let cmd = MenuBarTests.arrow.union(.command)
        let up: UInt16 = 126
        XCTAssertTrue(try menuKey(menu, "\u{F700}", up, cmd))
        XCTAssertEqual(commands.fired, [1])

        let edit = try start("zsh")
        XCTAssertFalse(try menuKey(menu, "\u{F700}", up, cmd), "⌘↑ went to the menu while editing")
        // 菜单不要，按键落到输入框：光标移到开头，不再全选。
        window.sendEvent(keyEvent("\u{F700}", up, cmd))
        XCTAssertEqual((field?.currentEditor() as? NSTextView)?.selectedRange(), NSRange(location: 0, length: 0))
        XCTAssertTrue(try menuKey(menu, "\u{F700}", up, cmd.union(.option)))
        XCTAssertEqual(commands.fired, [1, 2])

        edit.commit()
        XCTAssertEqual(take(), [.commit("zsh")])
        XCTAssertTrue(try menuKey(menu, "\u{F700}", up, cmd))
        XCTAssertEqual(commands.fired, [1, 2, 1])
    }

    /// 用鼠标点 Edit 菜单：当前事件是菜单跟踪的鼠标事件，它的窗口不是正在编辑的那个。要按 key
    /// window 找输入框，否则 Paste 会交给 Rust、粘进终端（afb 复查）。测试里窗口不能成为 key
    /// window，key window 换成正在编辑的窗口。不执行 paste:，只看分给谁。
    func testMenuClicksFindTheFieldInTheKeyWindow() throws {
        let commands = Commands()
        let menu = try menu(
            #"""
            [{"kind": "command", "id": 7, "title": "Paste", "shortcut": {"key": "v", "shift": false, "option": false, "control": false}}]
            """#, commands: commands)
        _ = try start("zsh")
        let other = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 200, height: 100), styleMask: [.titled],
            backing: .buffered, defer: false)
        other.isReleasedWhenClosed = false
        defer { other.close() }
        let keyWindow = MenuKeys.keyWindow
        MenuKeys.keyWindow = { [unowned self] in window }
        defer { MenuKeys.keyWindow = keyWindow }
        let click = NSEvent.mouseEvent(
            with: .leftMouseUp, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: other.windowNumber, context: nil, eventNumber: 0, clickCount: 1,
            pressure: 0)!
        XCTAssertEqual(try MenuBarTests.dequeued(click).window, other)
        let paste = try XCTUnwrap(
            menu.items.compactMap(\.submenu).first { $0.title == "Edit" }?.item(withTag: 7))
        XCTAssertEqual(MenuKeys.textEditingAction(for: paste), #selector(NSText.paste(_:)))
        XCTAssertTrue(MenuKeys.editingResponder() === field?.currentEditor())
    }

    /// 菜单按命令身份编辑原生输入框，快捷键重绑不改变 Copy / Paste 的含义。
    func testRemappedEditCommandsKeepTheirNativeActions() throws {
        let commands = Commands()
        let menu = try menu(
            #"""
            [{"kind": "command", "id": 5, "title": "Copy", "shortcut": {"key": "b", "shift": false, "option": false, "control": false}},
             {"kind": "command", "id": 6, "title": "Select All", "shortcut": null},
             {"kind": "command", "id": 7, "title": "Paste", "shortcut": {"key": "a", "shift": false, "option": false, "control": false}},
             {"kind": "command", "id": 8, "title": "New Tab", "shortcut": {"key": "c", "shift": false, "option": false, "control": false}}]
            """#, commands: commands)
        let edit = try start("zsh")
        let saved = MenuKeys.keyWindow
        MenuKeys.keyWindow = { [unowned self] in window }
        defer { MenuKeys.keyWindow = saved }
        let section = try XCTUnwrap(menu.items.compactMap(\.submenu).first { $0.title == "Edit" })
        XCTAssertEqual(MenuKeys.textEditingAction(for: try XCTUnwrap(section.item(withTag: 5))), #selector(NSText.copy(_:)))
        XCTAssertEqual(MenuKeys.textEditingAction(for: try XCTUnwrap(section.item(withTag: 7))), #selector(NSText.paste(_:)))
        XCTAssertNil(MenuKeys.textEditingAction(for: try XCTUnwrap(section.item(withTag: 8))))
        let editor = try XCTUnwrap(field?.currentEditor() as? NSTextView)
        editor.setSelectedRange(NSRange(location: 1, length: 0))
        // ⌘A 仍然全选，不能因终端 Paste 被改为 ⌘A 就向输入框粘贴。
        XCTAssertTrue(try menuKey(menu, "a", 0, .command))
        XCTAssertEqual(editor.selectedRange(), NSRange(location: 0, length: 3))
        XCTAssertTrue(commands.fired.isEmpty)
        edit.commit()
    }

    /// 编辑时只带 ⌘ 的 A 发 selectAll: 给输入框，不交给 Rust。⌘C 这些同样改路，只核对选的方法
    /// （真的执行会写系统剪贴板）。
    func testStandardEditKeysGoToTheField() throws {
        let commands = Commands()
        let menu = try menu(
            #"""
            [{"kind": "command", "id": 5, "title": "Copy", "shortcut": {"key": "c", "shift": false, "option": false, "control": false}},
             {"kind": "command", "id": 6, "title": "Select All", "shortcut": {"key": "a", "shift": false, "option": false, "control": false}}]
            """#, commands: commands)
        let edit = try start("zsh")
        let editor = try XCTUnwrap(field?.currentEditor() as? NSTextView)
        editor.setSelectedRange(NSRange(location: 1, length: 0))
        XCTAssertTrue(try menuKey(menu, "a", 0, .command))
        XCTAssertEqual(editor.selectedRange(), NSRange(location: 0, length: 3))
        let copy = try XCTUnwrap(
            menu.items.compactMap(\.submenu).first { $0.title == "Edit" }?.item(withTag: 5))
        _ = try MenuBarTests.dequeued(keyEvent("c", 8, .command))
        XCTAssertEqual(MenuKeys.textEditingAction(for: copy), #selector(NSText.copy(_:)))
        XCTAssertTrue(commands.fired.isEmpty, "nothing went to Rust while editing")
        edit.commit()
        XCTAssertTrue(try menuKey(menu, "a", 0, .command))
        XCTAssertEqual(commands.fired, [6])
    }

    // MARK: 窗口控制器

    /// BEGIN_INLINE_EDIT、END_INLINE_EDIT 经窗口控制器开始和结束编辑，回报编号和文字。不连真库：
    /// runtime 是 nil，回报换成记录的闭包。
    func testTheControllerRunsInlineEditsFromEffects() {
        let controller = TerminalWindowController(
            contentSize: NSSize(width: 600, height: 400), runtime: nil)
        var reports: [String] = []
        controller.inlineEditEnded = { reports.append("\($0) \($1 ?? "nil")") }
        func fields() -> [String] {
            controller.view.subviews.compactMap { ($0 as? NSTextField)?.stringValue }
        }
        func begin(_ id: UInt64, _ text: String) {
            let bytes = Array(text.utf8)
            bytes.withUnsafeBufferPointer { buf in
                var edit = sotty_inline_edit_s(
                    id: id, rect: sotty_rect_s(x: 120, y: 6, w: 90, h: 16), font_size: 12,
                    font_weight: 0.23, text: sotty_string_s(ptr: buf.baseAddress, len: buf.count))
                withUnsafePointer(to: &edit) {
                    var effect = sotty_effect_s()
                    effect.tag = SOTTY_EFFECT_BEGIN_INLINE_EDIT.rawValue
                    effect.data.inline_edit = $0
                    XCTAssertTrue(controller.handle(effect: effect))
                }
            }
        }
        func end(_ id: UInt64, keep: Bool) {
            var effect = sotty_effect_s()
            effect.tag = SOTTY_EFFECT_END_INLINE_EDIT.rawValue
            effect.data.inline_edit_end = sotty_inline_edit_end_s(id: id, keep: keep)
            XCTAssertTrue(controller.handle(effect: effect))
        }
        func key(_ chars: String, _ code: UInt16) {
            controller.window.sendEvent(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                    windowNumber: controller.window.windowNumber, context: nil, characters: chars,
                    charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code)!)
        }

        begin(1, "zsh")
        XCTAssertEqual(fields(), ["zsh"])
        let font = controller.view.subviews.compactMap { ($0 as? NSTextField)?.font }.first
        XCTAssertEqual(font?.pointSize, 12)
        end(2, keep: true)
        XCTAssertEqual(fields(), ["zsh"], "another id")
        // keep：照常提交，回报一次。
        end(1, keep: true)
        XCTAssertEqual(fields(), [])
        XCTAssertEqual(reports, ["1 zsh"])
        end(1, keep: true)
        XCTAssertEqual(reports, ["1 zsh"], "already over")
        XCTAssertTrue(controller.window.firstResponder === controller.view)

        // 上一个还在时又开始：旧的移走，按取消回报。
        begin(2, "vim")
        begin(3, "top")
        XCTAssertEqual(fields(), ["top"])
        XCTAssertEqual(reports, ["1 zsh", "2 nil"])
        // keep 为 false（tab 被关了）：移走，不回报。
        end(3, keep: false)
        XCTAssertEqual(fields(), [])
        XCTAssertEqual(reports, ["1 zsh", "2 nil"])

        // 输入框自己结束（Return、Esc）也回报。
        begin(4, "htop")
        key("x", 7)
        key("\r", Self.returnKey)
        begin(5, "less")
        key("\u{1b}", Self.escapeKey)
        XCTAssertEqual(reports, ["1 zsh", "2 nil", "4 x", "5 nil"])
        // 结束以后 END 不再回报。
        end(4, keep: true)
        end(5, keep: true)
        XCTAssertEqual(reports.count, 4)

        // 窗口释放时还在编辑：移走，不回报（Rust 那边窗口已经没了）。
        begin(6, "man")
        controller.detach()
        XCTAssertEqual(fields(), [])
        XCTAssertEqual(reports.count, 4)
        XCTAssertFalse(controller.window.isVisible)
    }
}
