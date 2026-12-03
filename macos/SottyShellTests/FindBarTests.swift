// 查找栏（FindBar.swift）：计数的文字、摆放、输入交给 Rust、按效果显示和收起。不连真库：交给 Rust 的
// 换成记录的。窗口只建不显示，按键在进程内合成，经 NSWindow.sendEvent 交给自己的窗口（AGENTS.md）。

import AppKit
import CSotty
import XCTest

@testable import SottyShell

@MainActor
final class FindBarTests: XCTestCase {
    var window: NSWindow!
    var view: TerminalView!
    var recorder: Recorder!
    /// 交给 Rust 的，按顺序一行一条。
    var sent: [String] = []
    var announced: [String] = []
    var modifiers: NSEvent.ModifierFlags = []
    private let saved = (FindBar.modifiers, FindBar.announce)

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 800, height: 500), styleMask: [.titled, .resizable],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        view = TerminalView(frame: NSRect(x: 0, y: 0, width: 800, height: 500))
        window.contentView = view
        XCTAssertTrue(window.makeFirstResponder(view))
        recorder = Recorder()
        view.input = recorder
        FindBar.modifiers = { [unowned self] in modifiers }
        FindBar.announce = { [unowned self] in announced.append($0) }
    }

    override func tearDown() async throws {
        (FindBar.modifiers, FindBar.announce) = saved
        view.input = nil
        XCTAssertFalse(window.isVisible, "the tests never show a window")
        window.close()
    }

    var actions: FindBar.Actions {
        FindBar.Actions(
            query: { [unowned self] in sent.append("query \($0) \($1)") },
            step: { [unowned self] in sent.append($0 ? "previous" : "next") },
            close: { [unowned self] in sent.append("close") },
            placed: { [unowned self] in
                sent.append("placed \(Int($0.minX)),\(Int($0.minY)) \(Int($0.width))x\(Int($0.height))")
            })
    }

    func open(_ query: String = "", focus: Bool = true) -> FindBar {
        let bar = FindBar(actions: actions)
        view.addSubview(bar)
        bar.show(query: query, caseSensitive: false, focus: focus)
        return bar
    }

    var editor: NSTextView? { window.firstResponder as? NSTextView }

    func key(_ chars: String, _ code: UInt16) {
        window.sendEvent(
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: modifiers, timestamp: 0,
                windowNumber: window.windowNumber, context: nil, characters: chars,
                charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code)!)
    }

    func take() -> [String] {
        defer { sent = [] }
        return sent
    }

    // MARK: 计数

    /// sotty.h 的表：title-style，数字按英文千分位，current 显示时加 1。
    func testCountLabels() {
        let searching = SOTTY_FIND_SEARCHING.rawValue
        let capped = SOTTY_FIND_CAPPED.rawValue
        func label(_ total: UInt32, _ current: UInt32?, _ flags: UInt32 = 0, empty: Bool = false) -> String? {
            FindStatus(total: total, current: current, flags: flags).label(queryEmpty: empty)
        }
        XCTAssertNil(label(3, 0, empty: true), "an empty query")
        XCTAssertEqual(label(0, nil, SOTTY_FIND_TOO_LONG.rawValue), "Text Too Long")
        XCTAssertNil(label(0, nil, searching), "still searching, nothing current yet")
        XCTAssertNil(label(5, nil, searching))
        XCTAssertEqual(label(120, 2, searching), "3 of 120+")
        XCTAssertEqual(label(1000, 2, capped), "3 of 1,000+")
        XCTAssertEqual(label(1000, 999, capped | SOTTY_FIND_STEPPED.rawValue), "1,000 of 1,000+")
        XCTAssertEqual(label(0, nil), "No Matches")
        XCTAssertEqual(label(120, 2), "3 of 120")
        XCTAssertEqual(FindStatus(sotty_find_status_s(total: 4, current: UInt32.max, flags: 0)).current, nil)
        XCTAssertEqual(FindStatus(sotty_find_status_s(total: 4, current: 1, flags: 0)).current, 1)
    }

    /// FIND_STATUS 换计数；查询串为空时不显示。带 STEPPED 时播报显示的文字一次，不带时不播报；计数
    /// 不显示时（还在扫、没有当前项，或者查询串为空）带 STEPPED 也不播报。
    func testStatusShowsAndIsAnnouncedAfterAStep() {
        let bar = open("ls")
        XCTAssertTrue(bar.count.isHidden, "nothing until the first status")
        bar.update(FindStatus(total: 120, current: 2))
        XCTAssertEqual(bar.count.stringValue, "3 of 120")
        XCTAssertFalse(bar.count.isHidden)
        XCTAssertEqual(announced, [])
        bar.update(FindStatus(total: 120, current: 3, flags: SOTTY_FIND_STEPPED.rawValue))
        XCTAssertEqual(announced, ["4 of 120"])
        bar.update(FindStatus(total: 0, current: nil, flags: SOTTY_FIND_STEPPED.rawValue))
        XCTAssertEqual(announced, ["4 of 120", "No Matches"])
        let searching = SOTTY_FIND_SEARCHING.rawValue | SOTTY_FIND_STEPPED.rawValue
        bar.update(FindStatus(total: 5, current: nil, flags: searching))
        XCTAssertTrue(bar.count.isHidden)
        XCTAssertEqual(announced.count, 2, "a hidden count is not announced")
        bar.show(query: "", caseSensitive: false, focus: false)
        XCTAssertTrue(bar.count.isHidden, "an empty query shows no count")
        bar.update(FindStatus(total: 120, current: 3, flags: SOTTY_FIND_STEPPED.rawValue))
        XCTAssertTrue(bar.count.isHidden)
        XCTAssertEqual(announced.count, 2, "a hidden count is not announced")
    }

    // MARK: 摆放

    /// 区域的右上角，离上边、右边 8 pt；宽度在 240 到 360 之间。区域太窄时右边照样对齐、往左伸出，
    /// 不超出 view。
    func testFramesSitInTheTopRightCorner() {
        func frame(_ x: CGFloat, _ y: CGFloat, _ w: CGFloat, view: CGFloat = 800) -> CGRect {
            FindBar.frame(in: CGRect(x: x, y: y, width: w, height: 300), viewWidth: view)
        }
        XCTAssertEqual(frame(400, 30, 400), CGRect(x: 432, y: 38, width: 360, height: 32))
        XCTAssertEqual(frame(0, 30, 300), CGRect(x: 8, y: 38, width: 284, height: 32), "narrower than preferred")
        XCTAssertEqual(frame(300, 0, 100), CGRect(x: 152, y: 8, width: 240, height: 32), "sticks out to the left")
        XCTAssertEqual(frame(0, 0, 100), CGRect(x: 0, y: 8, width: 240, height: 32), "not past the view's left")
        XCTAssertEqual(frame(0, 0, 100, view: 200), CGRect(x: 0, y: 8, width: 200, height: 32), "a tiny view")
    }

    /// place 换成 view 的坐标（不翻转），报的是原点在左上角的矩形。
    func testPlacingReportsTheRect() {
        let bar = open()
        _ = take()
        bar.place(in: CGRect(x: 400, y: 30, width: 400, height: 470))
        XCTAssertEqual(take(), ["placed 432,38 360x32"])
        XCTAssertEqual(bar.frame, NSRect(x: 432, y: 500 - 38 - 32, width: 360, height: 32))
    }

    // MARK: 输入

    /// 打开时输入框是第一响应者、全选。每次编辑交一次文字和开关；Match Case 开关也交。
    func testEditsAndTheCaseSwitchGoToRust() {
        let bar = open("old")
        XCTAssertTrue(editor?.delegate === bar.field, "the field has the focus")
        XCTAssertEqual(editor?.selectedRange(), NSRange(location: 0, length: 3))
        XCTAssertEqual(take(), [], "the program's text is not reported back")
        key("x", 7)
        XCTAssertEqual(take(), ["query x false"])
        bar.matchCase.performClick(nil)
        XCTAssertEqual(take(), ["query x true"])
        key("y", 16)
        XCTAssertEqual(take(), ["query xy true"])
        bar.matchCase.performClick(nil)
        XCTAssertEqual(take(), ["query xy false"])
    }

    /// 有没确认的字时不交（文字变了的通知来了也不交），确认以后交一次。
    func testMarkedTextWaitsForTheCommit() throws {
        let bar = open()
        let editor = try XCTUnwrap(editor)
        editor.setMarkedText("ni", selectedRange: NSRange(location: 2, length: 0), replacementRange: NSRange(location: NSNotFound, length: 0))
        XCTAssertTrue(editor.hasMarkedText())
        bar.controlTextDidChange(Notification(name: NSControl.textDidChangeNotification, object: bar.field))
        XCTAssertEqual(take(), [])
        editor.insertText("你", replacementRange: NSRange(location: NSNotFound, length: 0))
        XCTAssertEqual(take(), ["query 你 false"])
    }

    /// FIND_SHOW 换文字时先丢掉没确认的字；focus 为 false 时焦点不动。
    func testShowingDropsMarkedText() throws {
        let bar = open()
        let editor = try XCTUnwrap(editor)
        editor.setMarkedText("ni", selectedRange: NSRange(location: 2, length: 0), replacementRange: NSRange(location: NSNotFound, length: 0))
        bar.show(query: "grep", caseSensitive: true, focus: false)
        XCTAssertFalse(editor.hasMarkedText())
        XCTAssertEqual(editor.string, "grep")
        XCTAssertEqual(bar.matchCase.state, .on)
        XCTAssertEqual(take(), [])
        window.makeFirstResponder(view)
        bar.show(query: "make", caseSensitive: false, focus: false)
        XCTAssertTrue(window.firstResponder === view, "focus false leaves the focus alone")
        bar.show(query: "make", caseSensitive: false, focus: true)
        XCTAssertTrue(self.editor?.delegate === bar.field)
        XCTAssertEqual(self.editor?.selectedRange(), NSRange(location: 0, length: 4))
        self.editor?.setSelectedRange(NSRange(location: 2, length: 0))
        bar.show(query: "make", caseSensitive: false, focus: true)
        XCTAssertEqual(self.editor?.selectedRange(), NSRange(location: 0, length: 4), "⌘F again selects all")
    }

    /// Return 下一个，Shift-Return 上一个，Esc 关；按钮一样。查找栏自己不收起，等 FIND_HIDE。
    func testReturnStepsAndEscapeCloses() {
        let bar = open("ls")
        key("\r", 36)
        modifiers = .shift
        key("\r", 36)
        modifiers = []
        key("\u{1b}", 53)
        XCTAssertEqual(take(), ["next", "previous", "close"])
        XCTAssertTrue(bar.superview === view, "still there until FIND_HIDE")
        bar.next.performClick(nil)
        bar.previous.performClick(nil)
        bar.closeButton.performClick(nil)
        XCTAssertEqual(take(), ["next", "previous", "close"])
        XCTAssertEqual(bar.closeButton.toolTip, "Close")
        XCTAssertEqual(bar.matchCase.accessibilityLabel(), "Match Case")
        XCTAssertEqual(bar.field.placeholderString, "Find")
    }

    /// 按钮不接焦点：点它们时焦点留在输入框，Esc、Return 照样归查找栏。窗口处理点击时先问被点的
    /// view 肯不肯当第一响应者（acceptsFirstResponder），这里看的就是它。窗口不显示时 AppKit 处理
    /// 点击不移焦点，makeFirstResponder 又不问 acceptsFirstResponder（【实测】），都代替不了真的
    /// 点击；真窗口里点按钮见 macos-shell.md §5.2。
    func testButtonsLeaveTheFocusInTheField() {
        let bar = open("ls")
        for button in [bar.matchCase, bar.previous, bar.next, bar.closeButton] {
            XCTAssertFalse(button.acceptsFirstResponder, button.toolTip ?? "")
        }
        bar.matchCase.performClick(nil)
        XCTAssertTrue(editor?.delegate === bar.field)
        key("\u{1b}", 53)
        XCTAssertEqual(take().last, "close")
    }

    /// 收起时焦点在输入框里就还给终端；在别处就不动。
    func testDismissGivesTheFocusBack() {
        var bar = open("ls")
        bar.dismiss(focusTo: view)
        XCTAssertNil(bar.superview)
        XCTAssertTrue(window.firstResponder === view)
        bar = open("ls", focus: false)
        let other = NSTextField(frame: NSRect(x: 0, y: 0, width: 50, height: 20))
        view.addSubview(other)
        window.makeFirstResponder(other)
        bar.dismiss(focusTo: view)
        XCTAssertTrue(editor?.delegate === other, "the focus stays where it was")
    }

    // MARK: 鼠标

    /// 指针移到查找栏上报一次离开、不报移动；移回终端再照常报。离开 view 以后再回到查找栏上，又报
    /// 一次离开。点在查找栏的空白处不落到终端上。
    func testThePointerOverTheBarLeavesTheTerminal() {
        let bar = open()
        bar.place(in: CGRect(x: 0, y: 0, width: 800, height: 500))
        func move(_ p: NSPoint) {
            view.mouseMoved(
                with: NSEvent.mouseEvent(
                    with: .mouseMoved, location: p, modifierFlags: [], timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 0, pressure: 0)!)
        }
        let onBar = NSPoint(x: bar.frame.midX, y: bar.frame.midY)
        move(onBar)
        move(NSPoint(x: onBar.x + 1, y: onBar.y))
        XCTAssertEqual(recorder.exits, 1)
        XCTAssertEqual(recorder.moves, [])
        move(NSPoint(x: 10, y: 10))
        XCTAssertEqual(recorder.moves, [CGPoint(x: 10, y: 490)])
        move(onBar)
        XCTAssertEqual(recorder.exits, 2)
        view.mouseExited(
            with: NSEvent.enterExitEvent(
                with: .mouseExited, location: .zero, modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, trackingNumber: 0,
                userData: nil)!)
        XCTAssertEqual(recorder.exits, 3)
        move(onBar)
        XCTAssertEqual(recorder.exits, 4, "a new visit to the bar leaves the terminal again")

        bar.mouseDown(
            with: NSEvent.mouseEvent(
                with: .leftMouseDown, location: onBar, modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!)
        XCTAssertTrue(recorder.buttons.isEmpty)
    }

    // MARK: 窗口控制器

    /// FIND_SHOW 建查找栏、FIND_FRAME 摆放并报矩形、FIND_STATUS 换计数、FIND_HIDE 收起并还焦点。
    /// 不连真库：runtime 是 nil，交给 Rust 的换成记录的。
    func testTheControllerRunsTheBarFromEffects() {
        let controller = TerminalWindowController(contentSize: NSSize(width: 800, height: 500), runtime: nil)
        defer { controller.detach() }
        controller.findActions = actions
        func send(_ fill: (inout sotty_effect_s) -> Void) {
            var effect = sotty_effect_s()
            fill(&effect)
            XCTAssertTrue(controller.handle(effect: effect))
        }
        func show(_ query: String, focus: Bool) {
            let bytes = Array(query.utf8)
            bytes.withUnsafeBufferPointer { buf in
                send {
                    $0.tag = SOTTY_EFFECT_FIND_SHOW.rawValue
                    $0.data.find_bar = sotty_find_bar_s(
                        query: sotty_string_s(ptr: buf.baseAddress, len: buf.count), case_sensitive: false, focus: focus)
                }
            }
        }

        send { $0.tag = SOTTY_EFFECT_FIND_HIDE.rawValue }
        XCTAssertNil(controller.findBar, "hiding a closed bar does nothing")
        show("ls", focus: true)
        let bar = controller.findBar
        XCTAssertTrue(bar?.superview === controller.view)
        XCTAssertEqual(bar?.field.stringValue, "ls")
        send {
            $0.tag = SOTTY_EFFECT_FIND_FRAME.rawValue
            $0.data.rect = sotty_rect_s(x: 400, y: 30, w: 400, h: 470)
        }
        XCTAssertEqual(take().last, "placed 432,38 360x32")
        send {
            $0.tag = SOTTY_EFFECT_FIND_STATUS.rawValue
            $0.data.find_status = sotty_find_status_s(total: 7, current: 0, flags: 0)
        }
        XCTAssertEqual(bar?.count.stringValue, "1 of 7")
        show("make", focus: false)
        XCTAssertTrue(controller.findBar === bar, "the same bar")
        XCTAssertEqual(bar?.field.stringValue, "make")
        XCTAssertEqual(take(), [], "nothing reported back")
        send { $0.tag = SOTTY_EFFECT_FIND_HIDE.rawValue }
        XCTAssertNil(controller.findBar)
        XCTAssertNil(bar?.superview)
        XCTAssertTrue(controller.window.firstResponder === controller.view, "the focus goes back")
        XCTAssertFalse(controller.window.isVisible)
    }
}

// MARK: 接真库

extension RuntimeTests {
    /// 查找栏接真库：tab 里是真的 zsh（isolateShell），屏幕上有一行提示符。Find… 打开查找栏、输入框
    /// 拿到焦点；输入提示符里的字，Rust 扫完报 "1 of 1"；Return 跳一步、播报一次；查不到时
    /// "No Matches"；Esc 收起、焦点回到终端，当前项成了选区；关着时 Find Next 用记着的查询串再打开。
    /// 窗口只建不显示，按键在进程内合成，经 NSWindow.sendEvent 交给自己的窗口。隐藏的窗口 view 的
    /// display link 不回调，所以下一轮 run loop 画。
    func testTheFindBarSearchesTheScreen() throws {
        let savedLink = TerminalWindowController.usesDisplayLink
        TerminalWindowController.usesDisplayLink = false
        defer { TerminalWindowController.usesDisplayLink = savedLink }
        let restore = try isolateShell()
        defer { restore() }
        let saved = FindBar.announce
        var announced: [String] = []
        FindBar.announce = { announced.append($0) }
        defer { FindBar.announce = saved }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        runtime.terminate = {}
        controller.pushGeometry()
        runtime.start()
        XCTAssertTrue(waitForLine(controller, Self.prompt, seconds: 15), "no prompt on screen")
        let window = controller.window
        let keyWindow = MenuKeys.keyWindow
        MenuKeys.keyWindow = { window }
        defer { MenuKeys.keyWindow = keyWindow }
        func key(_ chars: String, _ code: UInt16) {
            window.sendEvent(
                NSEvent.keyEvent(
                    with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                    windowNumber: window.windowNumber, context: nil, characters: chars,
                    charactersIgnoringModifiers: chars, isARepeat: false, keyCode: code)!)
        }
        func type(_ text: String) {
            for c in text { key(String(c), 0) }
        }
        func count() -> String? {
            guard let bar = controller.findBar, !bar.count.isHidden else { return nil }
            return bar.count.stringValue
        }

        runtime.perform(try commandID(runtime, "Find…"), isRepeat: false)
        waitUntil("the find bar", controller.findBar != nil, tick: { runtime.tick() }) { $0 }
        let bar = try XCTUnwrap(controller.findBar)
        XCTAssertTrue((window.firstResponder as? NSText)?.delegate === bar.field, "the field has the focus")
        XCTAssertEqual(bar.frame.maxX, controller.view.bounds.width - FindBar.margin, "the top right corner")
        type("sotty-idle")
        waitUntil("one match", count(), tick: { runtime.tick() }) { $0 == "1 of 1" }
        key("\r", 36)
        waitUntil("a step announced", announced, tick: { runtime.tick() }) { $0 == ["1 of 1"] }
        type("zq")
        waitUntil("no match", count(), tick: { runtime.tick() }) { $0 == "No Matches" }
        for _ in 0..<2 { key("\u{7f}", 51) }
        waitUntil("the match again", count(), tick: { runtime.tick() }) { $0 == "1 of 1" }

        key("\u{1b}", 53)
        waitUntil("the bar closed", controller.findBar == nil, tick: { runtime.tick() }) { $0 }
        XCTAssertTrue(window.firstResponder === controller.view, "the focus goes back")
        XCTAssertEqual(controller.selectionText(), "sotty-idle", "the match becomes the selection")

        runtime.perform(try commandID(runtime, "Find Next"), isRepeat: false)
        waitUntil("the bar again", controller.findBar?.field.stringValue, tick: { runtime.tick() }) {
            $0 == "sotty-idle"
        }
        XCTAssertFalse(window.isVisible)
        try assertHistoryIsOurs()
    }
}

extension RuntimeTests {
    /// 焦点在终端上时的 Esc（接真库）：查找栏开着时 Esc 关查找栏，不交给程序；关着时照常交给程序。
    /// tab 里跑 cat -v，它把收到的 Esc 显示成 "^["。点终端会让终端 view 成为第一响应者，隐藏的窗口
    /// 处理点击时不移焦点，所以这里直接 makeFirstResponder。收起时焦点不在输入框，FIND_HIDE 不动焦点。
    func testEscapeInTheTerminalClosesTheFindBar() throws {
        let savedLink = TerminalWindowController.usesDisplayLink
        TerminalWindowController.usesDisplayLink = false
        defer { TerminalWindowController.usesDisplayLink = savedLink }
        let restore = try isolateShell()
        defer { restore() }
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        runtime.terminate = {}
        controller.pushGeometry()
        runtime.start()
        XCTAssertTrue(waitForLine(controller, Self.prompt, seconds: 15), "no prompt on screen")
        let window = controller.window
        let keyWindow = MenuKeys.keyWindow
        MenuKeys.keyWindow = { window }
        defer { MenuKeys.keyWindow = keyWindow }
        // 美式键盘的键码。
        let codes: [Character: UInt16] = [
            "c": 8, "a": 0, "t": 17, " ": 49, "-": 27, "v": 9, "o": 31, "k": 40, "2": 19,
            "\r": 36, "\u{1b}": 53,
        ]
        func type(_ text: String) {
            for c in text {
                window.sendEvent(
                    NSEvent.keyEvent(
                        with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
                        windowNumber: window.windowNumber, context: nil, characters: String(c),
                        charactersIgnoringModifiers: String(c), isARepeat: false, keyCode: codes[c]!)!)
            }
        }
        type("cat -v\r")
        XCTAssertTrue(waitForLine(controller, Self.prompt + " cat -v", seconds: 5), "cat did not start")
        runtime.perform(try commandID(runtime, "Find…"), isRepeat: false)
        waitUntil("the find bar", controller.findBar != nil, tick: { runtime.tick() }) { $0 }
        window.makeFirstResponder(controller.view)

        type("\u{1b}")
        XCTAssertNil(controller.findBar, "Esc in the terminal closes the find bar at once")
        XCTAssertTrue(window.firstResponder === controller.view, "the focus stays in the terminal")
        type("ok\r")
        XCTAssertTrue(waitForLine(controller, "ok", seconds: 5), "cat got the Esc: \(lastVisibleLine(controller) ?? "")")

        type("\u{1b}ok2\r")
        XCTAssertTrue(
            waitForLine(controller, "^[ok2", seconds: 5),
            "with the bar closed cat gets the Esc: \(lastVisibleLine(controller) ?? "")")
        try assertHistoryIsOurs()
    }
}
