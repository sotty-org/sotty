// tab 条和侧栏的 VoiceOver（ChromeAccessibility.swift）：照 sotty_window_a11y_chrome 建元素，动作交回 Rust。
// Rust 换成 Recorder（TerminalViewTests.swift），通知换成记录的（Posts）。窗口只建不显示。

import AppKit
import CSotty
import XCTest

@testable import SottyShell

@MainActor
final class ChromeAccessibilityTests: XCTestCase {
    var window: NSWindow!
    var view: TerminalView!
    var container: TerminalContainer!
    var recorder: Recorder!
    var posts: Posts!

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 800, height: 600),
            styleMask: [.titled, .resizable, .fullSizeContentView], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        view = TerminalView(frame: NSRect(x: 0, y: 0, width: 800, height: 600))
        container = TerminalContainer(terminal: view, frame: view.frame)
        window.contentView = container
        recorder = Recorder()
        view.input = recorder
        posts = Posts()
        // 选区检查的定时器不建（TerminalViewTests 测它）。
        posts.voiceOver = false
        XCTAssertFalse(window.isVisible)
    }

    override func tearDown() async throws {
        posts.restore()
    }

    nonisolated static let sottyH = """
        {"orientation": "vertical", "bar": [0, 0, 200, 600], "grid": [200, 0, 600, 600],
         "items": [
           {"kind": 3, "rect": [8, 8, 20, 20], "label": "Hide Sidebar"},
           {"kind": 2, "rect": [172, 8, 20, 20], "label": "New Tab"},
           {"kind": 4, "rect": [150, 40, 40, 20], "label": "Group Tabs", "value": "By Status"},
           {"kind": 1, "id": 3, "rect": [0, 64, 200, 24], "visible": true, "expanded": false,
            "label": "Needs Attention, 3 tabs, Waiting for you"},
           {"kind": 0, "id": 5, "rect": [0, 88, 200, 28], "visible": true},
           {"kind": 0, "id": 6, "rect": [0, 900, 200, 28], "visible": false},
           {"kind": 9, "id": 1, "rect": [0, 0, 1, 1]}]}
        """

    func chrome(_ json: String = sottyH) throws -> A11yChrome {
        try XCTUnwrap(A11yChrome(json: Data(json.utf8)))
    }

    /// TABS_CHANGED 里的 tab 5、6：5 是当前 tab，6 带补充说明。
    func useTabs() {
        recorder.tabs = TabSnapshot(
            active: 5,
            tabs: [
                TabItem(id: 5, title: "zsh"),
                TabItem(
                    id: 6, title: "claude", status: .blocked, tooltip: "Waiting for you",
                    detail: "Run /login to authenticate"),
            ])
    }

    var elements: [ChromeElement] { view.chrome.children }

    /// VoiceOver 关着、没人问 AX：画多少帧都不取 chrome，也不建元素。
    func testFramesAloneFetchNothing() {
        recorder.chrome = try? chrome()
        for _ in 0..<5 { view.accessibilityFrameDrawn() }
        XCTAssertEqual(recorder.chromeAsked, 0)
        XCTAssertNil(view.chromeAccessibility)
    }

    /// JSON 照 sotty.h：kind 是数字，按钮没有 id、visible；矩形不是 4 个数、缺字段时整份不要。
    func testDecodesSottyH() throws {
        let c = try chrome()
        XCTAssertTrue(c.vertical)
        XCTAssertEqual(c.bar, CGRect(x: 0, y: 0, width: 200, height: 600))
        XCTAssertEqual(c.grid, CGRect(x: 200, y: 0, width: 600, height: 600))
        XCTAssertEqual(c.items.count, 7)
        XCTAssertEqual(
            c.items[2],
            A11yChrome.Item(
                kind: 4, rect: CGRect(x: 150, y: 40, width: 40, height: 20), label: "Group Tabs",
                value: "By Status"))
        XCTAssertEqual(c.items[3].expanded, false)
        XCTAssertEqual(c.items[5].visible, false)
        XCTAssertFalse(try chrome(#"{"orientation": "sideways", "bar": null, "grid": [0,0,1,1], "items": []}"#).vertical)
        XCTAssertNil(A11yChrome(json: Data(#"{"orientation": "vertical", "bar": null, "grid": [0, 0, 1], "items": []}"#.utf8)))
        XCTAssertNil(A11yChrome(json: Data(#"{"orientation": "vertical", "grid": [0, 0, 1, 1], "items": [{"kind": 0}]}"#.utf8)))
        XCTAssertNil(A11yChrome(json: Data("[]".utf8)))
        XCTAssertNil(A11yChrome(json: Data(#"{"orientation": "vertical", "bar": "x", "grid": [0, 0, 1, 1], "items": []}"#.utf8)))
        XCTAssertNil(A11yChrome(json: Data(#"{"orientation": "vertical", "grid": [0, 0, 1, 1], "items": [{"kind": 300, "rect": [0, 0, 1, 1]}]}"#.utf8)))
        XCTAssertNil(A11yChrome(json: Data(#"{"orientation": "vertical", "grid": [0, 0, 1, 1], "items": [{"kind": 0.5, "rect": [0, 0, 1, 1]}]}"#.utf8)))
    }

    /// 窗口的子元素：tab 条或侧栏的容器在前，然后是终端区。容器里按画的顺序；不认识的种类、TABS_CHANGED
    /// 里还没有的 tab 跳过；滚出去的 tab 在子元素里，不在可见的子元素里。
    func testTheSidebarBecomesATabGroup() throws {
        useTabs()
        recorder.chrome = try chrome()
        let children = try XCTUnwrap(container.accessibilityChildren())
        XCTAssertEqual(children.count, 2)
        let group = try XCTUnwrap(children.first as? NSAccessibilityElement)
        XCTAssertTrue(children.last as AnyObject === view)
        XCTAssertEqual(group.accessibilityRole(), .tabGroup)
        XCTAssertEqual(group.accessibilityLabel(), "Tabs")
        XCTAssertEqual(group.accessibilityOrientation(), .vertical)
        XCTAssertEqual(
            elements.map { "\($0.accessibilityRole()!.rawValue) \($0.accessibilityLabel() ?? "-")" },
            [
                "AXButton Hide Sidebar", "AXButton New Tab", "AXPopUpButton Group Tabs",
                "AXButton Needs Attention, 3 tabs, Waiting for you", "AXRadioButton zsh",
                "AXRadioButton claude, Waiting for you",
            ])
        XCTAssertEqual(elements[2].accessibilityValue() as? String, "By Status")
        XCTAssertEqual(elements[3].isAccessibilityExpanded(), false)
        XCTAssertEqual(elements[4].accessibilityValue() as? NSNumber, 1, "the active tab")
        XCTAssertEqual(elements[5].accessibilityValue() as? NSNumber, 0)
        XCTAssertNil(elements[4].accessibilityHelp())
        XCTAssertEqual(elements[5].accessibilityHelp(), "Run /login to authenticate")
        XCTAssertEqual(group.accessibilityVisibleChildren()?.count, 5, "the scrolled-out tab is not visible")
        XCTAssertEqual(group.accessibilityTabs()?.count, 2)
        XCTAssertTrue(elements.allSatisfy { $0.accessibilityParent() as AnyObject === group })

        // 坐标：原点在 view 左上角、y 向下，换成屏幕坐标。终端区的 AX frame 是网格那一块。
        let local = { (r: NSRect) in self.view.convert(self.window.convertFromScreen(r), from: nil) }
        XCTAssertEqual(local(elements[4].accessibilityFrame()), NSRect(x: 0, y: 600 - 116, width: 200, height: 28))
        XCTAssertEqual(local(group.accessibilityFrame()), NSRect(x: 0, y: 0, width: 200, height: 600))
        XCTAssertEqual(local(view.accessibilityFrame()), NSRect(x: 200, y: 0, width: 600, height: 600))
        // 指针落在一项上时给那一项，落在网格上时是终端区。
        let screen = { (p: NSPoint) in self.window.convertPoint(toScreen: self.view.convert(p, to: nil)) }
        XCTAssertTrue(view.accessibilityHitTest(screen(NSPoint(x: 50, y: 600 - 100))) as AnyObject === elements[4])
        XCTAssertTrue(container.accessibilityHitTest(screen(NSPoint(x: 50, y: 600 - 100))) as AnyObject === elements[4])
        XCTAssertTrue(view.accessibilityHitTest(screen(NSPoint(x: 500, y: 300))) as AnyObject === view)

        // chrome 里有、TABS_CHANGED 里还没有的 tab（效果回调里问的时候）：跳过，下一次作废再取。
        recorder.tabs.tabs.removeLast()
        view.chromeAccessibility?.invalidate()
        _ = container.accessibilityChildren()
        XCTAssertEqual(elements.map(\.key.id), [0, 0, 0, 3, 5])
    }

    /// 侧栏收起时没有 bar：容器的 frame 是按钮的外框。窗口正在关（取不到）时只有终端区。
    func testACollapsedSidebarKeepsItsButtons() throws {
        recorder.chrome = try chrome(
            """
            {"orientation": "vertical", "bar": null, "grid": [0, 40, 800, 560],
             "items": [{"kind": 3, "rect": [8, 8, 20, 20], "label": "Show Sidebar"},
                       {"kind": 2, "rect": [36, 8, 20, 20], "label": "New Tab"}]}
            """)
        let local = { (r: NSRect) in self.view.convert(self.window.convertFromScreen(r), from: nil) }
        XCTAssertEqual(local(view.chrome.group.accessibilityFrame()), NSRect(x: 8, y: 600 - 28, width: 48, height: 20))
        XCTAssertEqual(container.accessibilityChildren()?.count, 2)
        recorder.chrome = nil
        view.accessibilityFrameDrawn()
        XCTAssertEqual(container.accessibilityChildren()?.count, 1)
        XCTAssertTrue(view.chrome.children.isEmpty)
        XCTAssertEqual(view.accessibilityFrame(), view.window!.convertToScreen(view.convert(view.bounds, to: nil)))
    }

    /// 被问时才取，画完一帧作废；整份一样时不动元素、不发通知；同一个 tab 一直是同一个对象，顺序变了
    /// 发 .layoutChanged。TABS_CHANGED 变了（标题、当前 tab）也重建。
    func testElementsLastAcrossFrames() throws {
        useTabs()
        XCTAssertEqual(recorder.chromeAsked, 0, "nothing is fetched up front")
        recorder.chrome = try chrome()
        _ = container.accessibilityChildren()
        let before = elements
        _ = container.accessibilityChildren()
        XCTAssertEqual(recorder.chromeAsked, 1, "kept until a frame")
        view.accessibilityFrameDrawn()
        _ = container.accessibilityChildren()
        XCTAssertEqual(recorder.chromeAsked, 2)
        XCTAssertTrue(zip(before, elements).allSatisfy { $0 === $1 })
        XCTAssertTrue(posts.all.isEmpty, "nothing changed")

        // tab 6 挪到组前面：还是那个对象，发 .layoutChanged。
        var c = try chrome()
        c.items.swapAt(3, 5)
        recorder.chrome = c
        view.accessibilityFrameDrawn()
        _ = container.accessibilityChildren()
        XCTAssertTrue(elements[3] === before[5])
        XCTAssertEqual(posts.all.map(\.notification), [.layoutChanged])
        XCTAssertEqual(posts.all.first?.element, ObjectIdentifier(view.chrome.group))

        // tab 6 关了：它的元素发 .uiElementDestroyed，别的不发。
        posts.clear()
        var closed = c
        closed.items.removeAll { $0.kind == 0 && $0.id == 6 }
        recorder.chrome = closed
        view.accessibilityFrameDrawn()
        _ = container.accessibilityChildren()
        XCTAssertFalse(elements.contains { $0 === before[5] })
        XCTAssertEqual(
            posts.all.filter { $0.notification == .uiElementDestroyed }.map(\.element),
            [ObjectIdentifier(before[5])])
        recorder.chrome = c
        view.accessibilityFrameDrawn()
        _ = container.accessibilityChildren()

        // 改名、换当前 tab：同一份 chrome，TABS_CHANGED 变了。顺序没变，不发 .layoutChanged；改了名的
        // 发 .titleChanged，选中变了的两个发 .valueChanged。
        posts.clear()
        recorder.tabs.tabs[0].title = "vim"
        recorder.tabs.active = 6
        view.chromeAccessibility?.invalidate()
        _ = container.accessibilityChildren()
        let zsh = try XCTUnwrap(elements.first { $0.key.id == 5 })
        let claude = try XCTUnwrap(elements.first { $0.key.id == 6 })
        XCTAssertEqual(zsh.accessibilityLabel(), "vim")
        XCTAssertEqual(zsh.accessibilityValue() as? NSNumber, 0)
        XCTAssertEqual(posts.titleChanges(zsh), 1)
        XCTAssertEqual(posts.valueChanges(zsh), 1)
        XCTAssertEqual(posts.valueChanges(claude), 1)
        XCTAssertEqual(posts.titleChanges(claude), 0)
        XCTAssertEqual(posts.all.count, 3)

        // 组展开：.valueChanged（展开没有）和 .titleChanged（label 去掉了状态那一段）。
        posts.clear()
        var collapsed = c
        let at = try XCTUnwrap(collapsed.items.firstIndex { $0.kind == 1 })
        collapsed.items[at].expanded = true
        collapsed.items[at].label = "Needs Attention, 3 tabs"
        recorder.chrome = collapsed
        view.accessibilityFrameDrawn()
        _ = container.accessibilityChildren()
        let group = try XCTUnwrap(elements.first { $0.key.kind == 1 })
        XCTAssertEqual(posts.valueChanges(group), 1)
        XCTAssertEqual(posts.titleChanges(group), 1)
        XCTAssertEqual(group.isAccessibilityExpanded(), true)

        // 窗口正在关（取不到）：所有元素都发 .uiElementDestroyed。
        posts.clear()
        let all = elements.map { ObjectIdentifier($0) }
        recorder.chrome = nil
        view.accessibilityFrameDrawn()
        _ = container.accessibilityChildren()
        XCTAssertEqual(
            Set(posts.all.filter { $0.notification == .uiElementDestroyed }.map(\.element)), Set(all))
    }

    /// 改名的输入框盖在 tab 上：指针落在输入框上时给输入框，不给下面的 tab。
    func testTheRenameFieldWinsTheHitTest() throws {
        useTabs()
        recorder.chrome = try chrome()
        let screen = { (p: NSPoint) in self.window.convertPoint(toScreen: self.view.convert(p, to: nil)) }
        let onTab = screen(NSPoint(x: 50, y: 600 - 100))
        XCTAssertTrue(container.accessibilityHitTest(onTab) as AnyObject === elements[4])
        let field = NSTextField(frame: NSRect(x: 0, y: 600 - 116, width: 200, height: 28))
        view.addSubview(field)
        for hit in [container.accessibilityHitTest(onTab), view.accessibilityHitTest(onTab)] {
            XCTAssertFalse(hit as AnyObject === elements[4])
            let object = hit as AnyObject
            XCTAssertTrue(object === field || object === field.cell, "\(String(describing: hit))")
        }
        // 藏起来的不算；移走以后又是 tab。
        field.isHidden = true
        XCTAssertTrue(view.accessibilityHitTest(onTab) as AnyObject === elements[4])
        field.removeFromSuperview()
        XCTAssertTrue(container.accessibilityHitTest(onTab) as AnyObject === elements[4])
    }

    /// 动作交回 Rust：tab 的 press、Close Tab、弹菜单、滚进可见区；组只有 press 和滚进可见区；分组按钮
    /// press 和弹菜单；Rust 说项不在了时 false。
    func testActionsGoBackToRust() throws {
        useTabs()
        recorder.chrome = try chrome()
        _ = container.accessibilityChildren()
        let (toggle, menu, group, tab) = (elements[0], elements[2], elements[3], elements[4])
        XCTAssertTrue(tab.accessibilityPerformPress())
        XCTAssertEqual(tab.accessibilityCustomActions()?.map(\.name), ["Close Tab"])
        XCTAssertTrue(tab.accessibilityCustomActions()?.first?.handler?() ?? false)
        XCTAssertTrue(tab.accessibilityPerformShowMenu())
        tab.accessibilityPerformAction(ChromeElement.scrollToVisible)
        XCTAssertEqual(recorder.performed, ["0 5 0", "0 5 1", "0 5 2", "0 5 3"])

        recorder.performed = []
        XCTAssertTrue(group.isAccessibilitySelectorAllowed(#selector(ChromeElement.accessibilityPerformPress)))
        XCTAssertFalse(group.isAccessibilitySelectorAllowed(#selector(ChromeElement.accessibilityPerformShowMenu)))
        XCTAssertEqual(group.accessibilityActionNames(), [.press, ChromeElement.scrollToVisible])
        group.accessibilityPerformAction(.showMenu)
        XCTAssertTrue(group.accessibilityPerformPress())
        XCTAssertTrue(menu.isAccessibilitySelectorAllowed(#selector(ChromeElement.accessibilityPerformShowMenu)))
        XCTAssertEqual(menu.accessibilityActionNames(), [.press, .showMenu])
        menu.accessibilityPerformAction(.showMenu)
        toggle.accessibilityPerformAction(ChromeElement.scrollToVisible)
        XCTAssertEqual(toggle.accessibilityActionNames(), [.press])
        XCTAssertNil(toggle.accessibilityCustomActions())
        XCTAssertEqual(recorder.performed, ["1 3 0", "4 0 2"], "unsupported actions don't reach Rust")

        recorder.performTakes = false
        XCTAssertFalse(toggle.accessibilityPerformPress())
        XCTAssertEqual(recorder.performed.last, "3 0 0")
    }

    func testTakeControlButtonUsesPaneIDAndRemoteHelp() throws {
        recorder.chrome = try chrome("""
            {"orientation":"horizontal","bar":[0,0,800,32],"grid":[0,32,800,568],
             "items":[{"kind":6,"id":42,"rect":[400,300,180,28],
             "label":"Take Back Control","help":"Phone is controlling this terminal."}]}
            """)
        _ = container.accessibilityChildren()
        let button = try XCTUnwrap(elements.first)
        XCTAssertEqual(button.accessibilityRole(), .button)
        XCTAssertEqual(button.accessibilityLabel(), "Take Back Control")
        XCTAssertEqual(button.accessibilityHelp(), "Phone is controlling this terminal.")
        XCTAssertEqual(button.accessibilityActionNames(), [.press])
        XCTAssertTrue(button.accessibilityPerformPress())
        XCTAssertEqual(recorder.performed, ["6 42 0"])
        XCTAssertEqual(view.chrome.group.rect, CGRect(x: 0, y: 0, width: 800, height: 328))
        XCTAssertFalse(window.isVisible)
    }

    // MARK: 重启按钮

    nonisolated static let installed = "Sotty 1.2 is installed. Restart to use it."
    nonisolated static let newBuild = "A new build of Sotty is installed. Restart to use it."

    /// tab 在上方、1000 pt 宽的窗口：两个 tab、加号、最后是重启按钮；还有一项以后才有的种类 99。
    nonisolated static func withRestart(help: String? = installed) -> String {
        let restart =
            help.map {
                #", {"kind": 5, "rect": [964.0, 4.0, 28.0, 24.0], "label": "Restart Sotty", "help": "\#($0)"}"#
            } ?? ""
        return """
            {"orientation": "horizontal", "bar": [0, 0, 1000, 32], "grid": [0, 32, 1000, 568],
             "items": [
               {"kind": 0, "id": 5, "rect": [0, 4, 200, 24], "visible": true},
               {"kind": 0, "id": 6, "rect": [200, 4, 200, 24], "visible": true},
               {"kind": 2, "rect": [930, 4, 28, 24], "label": "New Tab"},
               {"kind": 99, "rect": [0, 0, 1, 1], "label": "Later"}\(restart)]}
            """
    }

    /// 重启按钮照 sotty.h：没有 id 和 visible，带 help；侧栏展开时在侧栏底下那一条里。
    func testDecodesTheRestartButton() throws {
        let c = try chrome(Self.withRestart())
        XCTAssertEqual(
            c.items.last,
            A11yChrome.Item(
                kind: 5, rect: CGRect(x: 964, y: 4, width: 28, height: 24), label: "Restart Sotty",
                help: Self.installed))
        let sidebar = try chrome(
            #"{"orientation": "vertical", "bar": [0, 0, 220, 640], "grid": [220, 0, 780, 640], "items": ["#
                + #"{"kind": 5, "rect": [186.0, 614.0, 28.0, 24.0], "label": "Restart Sotty", "help": "\#(Self.newBuild)"}]}"#)
        XCTAssertEqual(sidebar.items.first?.rect, CGRect(x: 186, y: 614, width: 28, height: 24))
        XCTAssertEqual(sidebar.items.first?.help, Self.newBuild)
        XCTAssertEqual(sidebar.items.first?.id, 0)
        XCTAssertEqual(sidebar.items.first?.visible, true)
        XCTAssertNil(try chrome().items.first?.help, "only the restart button carries help")
    }

    /// 是个按钮：label 和 help 照 Rust；只能按，按了交给 Rust；以后才有的种类照样跳过。
    func testTheRestartButtonIsAButton() throws {
        useTabs()
        recorder.chrome = try chrome(Self.withRestart())
        _ = container.accessibilityChildren()
        XCTAssertEqual(elements.map(\.key.kind), [0, 0, 2, 5], "kind 99 is skipped")
        let restart = try XCTUnwrap(elements.last)
        XCTAssertEqual(restart.accessibilityRole(), .button)
        XCTAssertEqual(restart.accessibilityLabel(), "Restart Sotty")
        XCTAssertEqual(restart.accessibilityHelp(), Self.installed)
        XCTAssertEqual(restart.accessibilityActionNames(), [.press])
        XCTAssertFalse(restart.isAccessibilitySelectorAllowed(#selector(ChromeElement.accessibilityPerformShowMenu)))
        XCTAssertNil(restart.accessibilityCustomActions())
        XCTAssertTrue(restart.accessibilityPerformPress())
        restart.accessibilityPerformAction(.showMenu)
        restart.accessibilityPerformAction(ChromeElement.scrollToVisible)
        XCTAssertEqual(recorder.performed, ["5 0 0"])
    }

    /// 角落里的共享图标（种类 7）也是按钮：label 和 help 照 Rust，按了交给 Rust，不弹菜单。
    func testTheShareIconIsAButton() throws {
        useTabs()
        let help = "Sharing with iPhone. No iPhone is connected."
        // withRestart() 以 "]}" 结尾：把共享图标接在重启按钮后面。
        let base = Self.withRestart()
        XCTAssertTrue(base.hasSuffix("]}"))
        recorder.chrome = try chrome(
            String(base.dropLast(2))
                + #", {"kind": 7, "rect": [966.0, 4.0, 28.0, 24.0], "label": "Share to iPhone", "help": "\#(help)"}]}"#)
        _ = container.accessibilityChildren()
        XCTAssertEqual(elements.map(\.key.kind), [0, 0, 2, 5, 7])
        let share = try XCTUnwrap(elements.last)
        XCTAssertEqual(share.accessibilityRole(), .button)
        XCTAssertEqual(share.accessibilityLabel(), "Share to iPhone")
        XCTAssertEqual(share.accessibilityHelp(), help)
        XCTAssertEqual(share.accessibilityActionNames(), [.press])
        XCTAssertTrue(share.accessibilityPerformPress())
        share.accessibilityPerformAction(.showMenu)
        XCTAssertEqual(recorder.performed, ["7 0 0"])
    }

    /// tab 的 help 只照 TABS_CHANGED 的 detail：没有 detail 的 tab 没有 help，拿不到重启按钮的。
    func testATabWithoutDetailHasNoHelp() throws {
        useTabs()
        recorder.chrome = try chrome(Self.withRestart())
        _ = container.accessibilityChildren()
        let tabs = elements.filter { $0.key.kind == 0 }
        XCTAssertEqual(tabs.map(\.key.id), [5, 6])
        XCTAssertNil(tabs[0].accessibilityHelp())
        XCTAssertEqual(tabs[1].accessibilityHelp(), "Run /login to authenticate")
        // 别的按钮也没有。
        XCTAssertNil(elements.first { $0.key.kind == 2 }?.accessibilityHelp())
        // tab 那一项就算带了 help（sotty.h 说不会），也不用。
        recorder.chrome = try chrome(
            Self.withRestart().replacingOccurrences(
                of: #""id": 5, "rect": [0, 4, 200, 24], "visible": true"#,
                with: #""id": 5, "rect": [0, 4, 200, 24], "visible": true, "help": "Stray""#))
        view.accessibilityFrameDrawn()
        _ = container.accessibilityChildren()
        XCTAssertEqual(recorder.chrome?.items.first?.help, "Stray")
        XCTAssertNil(elements.first { $0.key == ChromeElement.Key(kind: 0, id: 5) }?.accessibilityHelp())
    }

    /// 文案换了（装的从新版本变成新构建）：还是同一个元素，help 跟着变，不发通知。装回同一个构建
    /// （侧栏收起也一样）时这一项没了：发 .uiElementDestroyed。
    func testTheRestartButtonUpdatesInPlaceAndGoes() throws {
        useTabs()
        recorder.chrome = try chrome(Self.withRestart())
        _ = container.accessibilityChildren()
        let before = try XCTUnwrap(elements.last)

        posts.clear()
        recorder.chrome = try chrome(Self.withRestart(help: Self.newBuild))
        view.accessibilityFrameDrawn()
        _ = container.accessibilityChildren()
        let after = try XCTUnwrap(elements.last)
        XCTAssertTrue(after === before, "the same element across the text change")
        XCTAssertEqual(after.accessibilityHelp(), Self.newBuild)
        XCTAssertEqual(posts.titleChanges(after), 0)
        XCTAssertEqual(posts.valueChanges(after), 0)

        posts.clear()
        recorder.chrome = try chrome(Self.withRestart(help: nil))
        view.accessibilityFrameDrawn()
        _ = container.accessibilityChildren()
        XCTAssertFalse(elements.contains { $0 === before })
        XCTAssertEqual(
            posts.all.filter { $0.notification == .uiElementDestroyed }.map(\.element), [ObjectIdentifier(before)])
    }

    /// 编号和 sotty.h 一致（Rust 那边由 constants_match_the_header 核对）。
    func testItemKindsMatchSottyH() {
        XCTAssertEqual(
            [SOTTY_A11Y_ITEM_TAB, SOTTY_A11Y_ITEM_GROUP, SOTTY_A11Y_ITEM_NEW_TAB, SOTTY_A11Y_ITEM_SIDEBAR_TOGGLE,
             SOTTY_A11Y_ITEM_GROUP_MENU, SOTTY_A11Y_ITEM_RESTART, SOTTY_A11Y_ITEM_TAKE_CONTROL,
             SOTTY_A11Y_ITEM_SHARE], [0, 1, 2, 3, 4, 5, 6, 7])
        XCTAssertEqual(
            [SOTTY_A11Y_PRESS, SOTTY_A11Y_CLOSE, SOTTY_A11Y_SHOW_MENU, SOTTY_A11Y_SCROLL_TO_VISIBLE].map(\.rawValue),
            [0, 1, 2, 3])
    }
}
