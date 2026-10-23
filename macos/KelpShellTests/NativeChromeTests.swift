// Native chrome 的窗口结构（NativeChrome.swift）：split view 按 TAB_LAYOUT_CHANGED 摆侧栏，用户改了
// 侧栏才回报，最小尺寸只管终端区。窗口只建不显示，没有 Rust 的窗口（效果直接交给窗口控制器）；
// 拖分隔条的事件在进程内合成，投递给自己的 NSApp（AGENTS.md）。

import AppKit
import CKelp
import XCTest

@testable import KelpShell

@MainActor
final class NativeChromeTests: XCTestCase {
    var controller: TerminalWindowController!
    var chrome: ChromeController!
    var reported: [String] = []

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        // 拖分隔条的测试从 NSApp 的事件队列取事件：别的测试漏下的先清掉。
        while NSApp.nextEvent(matching: .any, until: nil, inMode: .default, dequeue: true) != nil {}
        controller = TerminalWindowController(
            contentSize: NSSize(width: 800, height: 400), runtime: nil, chrome: .native)
        chrome = try XCTUnwrap(controller.chromeController)
        controller.sidebarChanged = { [unowned self] width, collapsed in
            reported.append("\(Int(width)) \(collapsed ? "collapsed" : "expanded")")
        }
    }

    override func tearDown() async throws {
        controller.detach()
        XCTAssertFalse(controller.window.isVisible, "the tests never show a window")
        // XCTest 留着每个测试实例直到整套跑完：放掉窗口，免得它在后面的测试里还占主线程。
        controller = nil
        chrome = nil
    }

    /// 经窗口控制器派发 TAB_LAYOUT_CHANGED，和 Rust 发来的一样。
    func layout(_ position: kelp_tab_position_e, collapsed: Bool = false, glass: Bool = true, width: Float = 220) {
        var effect = kelp_effect_s()
        effect.tag = KELP_EFFECT_TAB_LAYOUT_CHANGED.rawValue
        effect.data.tab_layout = kelp_tab_layout_s(
            position: UInt8(position.rawValue), collapsed: collapsed, sidebar_glass: glass, width: width,
            min_width: 140, max_width: 400)
        XCTAssertTrue(controller.handle(effect: effect))
        controller.window.layoutIfNeeded()
    }

    /// 每一栏的 behavior，失败信息里看得出是哪一种。
    var behaviors: [String] {
        chrome.splitViewItems.map {
            switch $0.behavior {
            case .sidebar: "sidebar"
            case .inspector: "inspector"
            case .default: "default"
            default: "\($0.behavior.rawValue)"
            }
        }
    }

    /// 终端一栏在 split view 里，顶到标题栏下面；view 还是第一响应者。
    func testTheTerminalSitsBelowTheTitlebar() {
        let window = controller.window
        XCTAssertTrue(window.contentViewController === chrome)
        XCTAssertTrue(controller.view.window === window)
        XCTAssertTrue(window.firstResponder === controller.view)
        XCTAssertEqual(behaviors, ["default"])
        // kelp_window_new 读的是这时的尺寸：建好就已经布局过。
        XCTAssertEqual(
            controller.view.frame.maxY, chrome.view.convert(window.contentLayoutRect, from: nil).maxY,
            accuracy: 0.5, "laid out before kelp_window_new")
        XCTAssertLessThan(controller.view.frame.height, 400, "the titlebar is not part of the grid")
        window.layoutIfNeeded()
        let frame = controller.view.convert(controller.view.bounds, to: nil)
        let layout = window.contentLayoutRect
        XCTAssertEqual(frame.maxY, layout.maxY, accuracy: 0.5, "top edge at the titlebar")
        XCTAssertEqual(frame.minY, 0, accuracy: 0.5)
        XCTAssertEqual(frame.width, 800, accuracy: 0.5)
    }

    /// 左边是 sidebar、右边是 inspector、顶部没有侧栏；宽度夹到范围里；换位置时 view 不换。
    func testLayoutsPlaceTheSidebar() {
        layout(KELP_TAB_POSITION_LEFT)
        XCTAssertEqual(behaviors, ["sidebar", "default"])
        XCTAssertEqual(chrome.sidebarWidth, 220, accuracy: 0.5)
        XCTAssertEqual(chrome.sidebarItem?.minimumThickness, 140)
        XCTAssertEqual(chrome.sidebarItem?.maximumThickness, 400)

        layout(KELP_TAB_POSITION_RIGHT, width: 300)
        XCTAssertEqual(behaviors, ["default", "inspector"])
        XCTAssertEqual(chrome.sidebarWidth, 300, accuracy: 0.5)
        layout(KELP_TAB_POSITION_RIGHT, width: 1000)
        XCTAssertEqual(chrome.sidebarWidth, 400, accuracy: 0.5, "clamped to max_width")
        let sidebar = chrome.sidebarItem!.viewController.view.convert(
            chrome.sidebarItem!.viewController.view.bounds, to: nil)
        XCTAssertEqual(sidebar.maxX, 800, accuracy: 0.5)

        layout(KELP_TAB_POSITION_TOP)
        XCTAssertEqual(behaviors, ["default"])
        XCTAssertEqual(chrome.sidebarWidth, 0)
        XCTAssertTrue(controller.view.window === controller.window)
        XCTAssertTrue(controller.window.firstResponder === controller.view)
        // 不认识的位置当顶部。
        layout(kelp_tab_position_e(rawValue: 9))
        XCTAssertEqual(behaviors, ["default"])
        XCTAssertEqual(reported, [], "applying a layout is not reported back")
    }

    /// 折叠、展开照 TAB_LAYOUT_CHANGED；展开回到给的宽度。sidebar_glass 为 false 时用纯色盖住。
    func testCollapseAndGlassFollowTheLayout() {
        layout(KELP_TAB_POSITION_LEFT, collapsed: true)
        XCTAssertEqual(chrome.sidebarItem?.isCollapsed, true)
        XCTAssertEqual(chrome.sidebarWidth, 0)
        layout(KELP_TAB_POSITION_LEFT, collapsed: false, width: 260)
        XCTAssertEqual(chrome.sidebarItem?.isCollapsed, false)
        XCTAssertEqual(chrome.sidebarWidth, 260, accuracy: 0.5)
        let background = chrome.sidebarItem?.viewController.view as? SidebarBackground
        XCTAssertEqual(background?.solid, false)
        layout(KELP_TAB_POSITION_LEFT, glass: false, width: 260)
        XCTAssertEqual(background?.solid, true)
        XCTAssertEqual(reported, [])
    }

    // MARK: toolbar

    /// toolbar 跟着位置换 item，位置没变时不重建；样式是 unifiedCompact。
    func testTheToolbarFollowsThePosition() throws {
        let window = controller.window
        let toolbar = try XCTUnwrap(window.toolbar)
        XCTAssertTrue(toolbar === chrome.toolbar.toolbar)
        XCTAssertEqual(window.toolbarStyle, .unifiedCompact)
        let ids = { toolbar.items.map(\.itemIdentifier) }
        layout(KELP_TAB_POSITION_TOP)
        XCTAssertEqual(ids(), [.tabStrip, .newTab])
        let strip = toolbar.items[0]
        layout(KELP_TAB_POSITION_TOP, width: 300)
        XCTAssertTrue(toolbar.items[0] === strip, "same position, same items")
        layout(KELP_TAB_POSITION_LEFT)
        XCTAssertEqual(ids(), [.toggleSidebar, .sidebarTrackingSeparator, .flexibleSpace, .newTab])
        layout(KELP_TAB_POSITION_RIGHT)
        XCTAssertEqual(ids(), [.flexibleSpace, .newTab, .inspectorTrackingSeparator, .toggleInspector])
        layout(KELP_TAB_POSITION_TOP)
        XCTAssertEqual(ids(), [.tabStrip, .newTab])
    }

    /// 两个窗口的 toolbar 互不影响：identifier 一样时 AppKit 会互相同步，插 item 时抛异常。
    func testTwoWindowsHaveTheirOwnToolbars() throws {
        let other = TerminalWindowController(
            contentSize: NSSize(width: 800, height: 400), runtime: nil, chrome: .native)
        defer { other.detach() }
        let otherChrome = try XCTUnwrap(other.chromeController)
        layout(KELP_TAB_POSITION_TOP)
        otherChrome.apply(TabLayout(position: .left), animate: false)
        XCTAssertEqual(controller.window.toolbar?.items.map(\.itemIdentifier), [.tabStrip, .newTab])
        XCTAssertEqual(other.window.toolbar?.items.count, 4)
        XCTAssertNotEqual(controller.window.toolbar?.identifier, other.window.toolbar?.identifier)
    }

    /// 【实测，macOS 27.0.1】tab 条不在玻璃胶囊里：靠的是 isBordered = false 对自定义 view 也起作用，
    /// 头文件里没写（Toolbar.swift）。系统改了这里就会失败；26.x 待验证。tab 条填满红绿灯和
    /// New Tab 之间，跟着窗口伸缩。
    func testTheTabStripIsNotInAGlassCapsule() {
        layout(KELP_TAB_POSITION_TOP)
        let strip = chrome.toolbar.tabStrip
        XCTAssertTrue(strip.window === controller.window)
        var ancestors: [String] = []
        var view = strip.superview
        while let v = view {
            ancestors.append(String(describing: type(of: v)))
            view = v.superview
        }
        XCTAssertTrue(ancestors.contains("NSToolbarView"), "\(ancestors)")
        XCTAssertFalse(ancestors.contains("NSGlassEffectView"), "\(ancestors)")
        XCTAssertFalse(ancestors.contains("NSToolbarPlatterView"), "\(ancestors)")
        XCTAssertGreaterThan(strip.frame.width, 500, "fills the toolbar of an 800 pt window")
        controller.window.setContentSize(NSSize(width: 500, height: 400))
        controller.window.layoutIfNeeded()
        XCTAssertLessThan(strip.frame.width, 400)
        XCTAssertGreaterThanOrEqual(strip.frame.width, 120)
    }

    /// 哪个位置都有 New Tab，点了调 kelp_tab_new。
    func testNewTabIsInEveryPosition() throws {
        var taps = 0
        controller.tabActions.new = { taps += 1 }
        for position in [KELP_TAB_POSITION_TOP, KELP_TAB_POSITION_LEFT, KELP_TAB_POSITION_RIGHT] {
            layout(position)
            let item = try XCTUnwrap(chrome.toolbar.toolbar.items.first { $0.itemIdentifier == .newTab })
            XCTAssertEqual(item.label, "New Tab")
            XCTAssertNotNil(item.image)
            NSApp.sendAction(try XCTUnwrap(item.action), to: item.target, from: item)
        }
        XCTAssertEqual(taps, 3)
    }

    /// 经窗口控制器派发 TABS_CHANGED，JSON 和 Rust 发的一样。
    @discardableResult
    func tabsChanged(_ json: String) -> Bool {
        var effect = kelp_effect_s()
        effect.tag = KELP_EFFECT_TABS_CHANGED.rawValue
        let bytes = Array(json.utf8)
        return bytes.withUnsafeBufferPointer {
            effect.data.string = kelp_string_s(ptr: $0.baseAddress, len: $0.count)
            return controller.handle(effect: effect)
        }
    }

    /// TABS_CHANGED 到了顶部的 tab 条；坏的 JSON 留着旧的。点 tab、点 ×、pane 拖进来松手走窗口控制器
    /// 的 tabActions，键盘还在终端里。
    func testTabsReachTheTopStrip() throws {
        var calls: [String] = []
        controller.tabActions = TabActions(
            select: { calls.append("select \($0)") }, close: { calls.append("close \($0)") },
            new: { calls.append("new") },
            movePane: { calls.append("move \($0) \($1) \($2 === self.controller.window)") })
        layout(KELP_TAB_POSITION_TOP)
        XCTAssertTrue(
            tabsChanged(
                #"{"active":7,"tabs":[{"id":4,"title":"zsh","exited":false},"#
                    + #"{"id":7,"title":"claude","status":"blocked","tooltip":"Waiting","exited":false}]}"#))
        controller.window.layoutIfNeeded()
        let strip = chrome.toolbar.tabStrip
        XCTAssertEqual(strip.cells.map(\.title.stringValue), ["zsh", "claude"])
        XCTAssertEqual(strip.cells.map(\.active), [false, true])
        XCTAssertEqual(strip.cells[1].icon.status, .blocked)
        XCTAssertEqual(chrome.tabs.active, 7)
        XCTAssertTrue(tabsChanged("not json"))
        XCTAssertEqual(strip.cells.count, 2, "keeps the old list")
        controller.window.makeFirstResponder(controller.view)
        let press = NSEvent.mouseEvent(
            with: .leftMouseDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: controller.window.windowNumber, context: nil, eventNumber: 0, clickCount: 1,
            pressure: 1)!
        strip.cells[0].mouseDown(with: press)
        strip.cells[1].closeButton.performClick(nil)
        let item = try XCTUnwrap(chrome.toolbar.toolbar.items.first { $0.itemIdentifier == .newTab })
        NSApp.sendAction(try XCTUnwrap(item.action), to: item.target, from: item)
        strip.actions.movePane(9, 1, controller.window)
        XCTAssertEqual(calls, ["select 4", "close 7", "new", "move 9 1 true"])
        XCTAssertTrue(controller.window.firstResponder === controller.view)
    }

    /// TABS_CHANGED 也交给播报：状态变成 blocked 时 VoiceOver 读 "标题, tooltip"；窗口关掉时排着的取消。
    func testTabsChangedReachesTheAnnouncer() {
        let posts = Posts()
        defer { posts.restore() }
        layout(KELP_TAB_POSITION_TOP)
        tabsChanged(#"{"active":7,"tabs":[{"id":7,"title":"claude","status":"working","tooltip":"Working","exited":false}]}"#)
        tabsChanged(
            #"{"active":7,"tabs":[{"id":7,"title":"claude","status":"blocked","tooltip":"Waiting for you","exited":false}]}"#)
        XCTAssertEqual(
            posts.announcements, ["\(NSAccessibilityPriorityLevel.high.rawValue) claude, Waiting for you"])
        // 2 秒内又变了：排着等定时器。窗口关掉时定时器取消（tearDown 再 detach 一次也没事）。
        var cancelled = 0
        controller.announcer.schedule = { _, _ in { cancelled += 1 } }
        tabsChanged(#"{"active":7,"tabs":[{"id":7,"title":"claude","status":"done","tooltip":"Done","exited":false}]}"#)
        XCTAssertEqual(cancelled, 0)
        controller.detach()
        XCTAssertEqual(cancelled, 1, "detach cancels the queued announcement")
    }

    func backdrop(_ controller: TerminalWindowController, blur: Bool) {
        var effect = kelp_effect_s()
        effect.tag = KELP_EFFECT_SET_BACKDROP.rawValue
        effect.data.backdrop = kelp_backdrop_s(
            blur: blur, has_glass: false, glass: kelp_rect_s(x: 0, y: 0, w: 0, h: 0))
        XCTAssertTrue(controller.handle(effect: effect))
    }

    /// 模糊垫在终端下面，铺满终端那一栏（包括终端上面那一条）；不接点击；关掉时藏起来。Drawn 也一样。
    func testTheBackdropBlursBelowTheTerminal() throws {
        let drawn = TerminalWindowController(
            contentSize: NSSize(width: 800, height: 400), runtime: nil, chrome: .drawn)
        defer { drawn.detach() }
        for c in [controller!, drawn] {
            let container = c.container
            XCTAssertFalse(container.isBlurred)
            backdrop(c, blur: true)
            XCTAssertTrue(container.isBlurred)
            c.window.setContentSize(NSSize(width: 700, height: 350))
            c.window.layoutIfNeeded()
            let blur = try XCTUnwrap(container.subviews.first as? BackdropBlur, "below everything")
            XCTAssertEqual(blur.frame, container.bounds)
            XCTAssertEqual(blur.blendingMode, .behindWindow)
            XCTAssertNil(blur.hitTest(NSPoint(x: 10, y: 10)))
            XCTAssertFalse(blur.mouseDownCanMoveWindow)
            XCTAssertFalse(container.mouseDownCanMoveWindow)
            backdrop(c, blur: false)
            XCTAssertFalse(container.isBlurred)
            XCTAssertTrue(blur.isHidden)
            backdrop(c, blur: true)
            XCTAssertEqual(container.subviews.filter { $0 is BackdropBlur }.count, 1, "built once")
        }
        XCTAssertTrue(chrome.splitViewItems[0].viewController.view === controller.container)
    }

    /// SET_BACKGROUND：终端上面那一条和纯色侧栏画主题背景色，带终端的不透明度；之后新建的侧栏也是。
    func testTheBackgroundPaintsTheStripAndASolidSidebar() {
        var effect = kelp_effect_s()
        effect.tag = KELP_EFFECT_SET_BACKGROUND.rawValue
        effect.data.background = kelp_background_s(r: 0x20, g: 0x40, b: 0x60, opacity: 0.8)
        XCTAssertTrue(controller.handle(effect: effect))
        let expected = NSColor(
            srgbRed: CGFloat(0x20) / 255, green: CGFloat(0x40) / 255, blue: CGFloat(0x60) / 255,
            alpha: 0.8)
        let strip = chrome.titlebarStrip
        XCTAssertEqual(strip.color, expected)
        XCTAssertTrue(strip.mouseDownCanMoveWindow, "the system drags and zooms from it")
        controller.window.layoutIfNeeded()
        let frame = strip.convert(strip.bounds, to: nil)
        let terminal = controller.view.convert(controller.view.bounds, to: nil)
        XCTAssertGreaterThan(frame.height, 0)
        XCTAssertEqual(frame.minY, terminal.maxY, accuracy: 0.5, "right above the terminal")
        XCTAssertEqual(frame.maxY, controller.window.contentView!.bounds.height, accuracy: 0.5)

        layout(KELP_TAB_POSITION_LEFT, glass: false)
        var sidebar = chrome.sidebarItem?.viewController.view as? SidebarBackground
        XCTAssertEqual(sidebar?.color, expected)
        XCTAssertEqual(sidebar?.isOpaque, false, "the material shows through at 0.8")

        effect.data.background = kelp_background_s(r: 0x20, g: 0x40, b: 0x60, opacity: 1)
        XCTAssertTrue(controller.handle(effect: effect))
        XCTAssertEqual(sidebar?.color.alphaComponent, 1)
        XCTAssertEqual(sidebar?.isOpaque, true)
        layout(KELP_TAB_POSITION_RIGHT, glass: false)
        sidebar = chrome.sidebarItem?.viewController.view as? SidebarBackground
        XCTAssertEqual(sidebar?.color, strip.color, "a new sidebar gets the current color")
    }

    /// toolbar 的 toggleSidebar（左）和 toggleInspector（右）是用户的改动：回报展开时的宽度。
    func testTogglingTheSidebarIsReported() {
        layout(KELP_TAB_POSITION_LEFT)
        chrome.toggleSidebar(nil)
        XCTAssertEqual(chrome.sidebarItem?.isCollapsed, true)
        chrome.toggleSidebar(nil)
        XCTAssertEqual(reported, ["220 collapsed", "220 expanded"])

        // 右边，宽度超过 max_width：回报的是夹过以后的。toggle 的折叠有动画，所以每次换布局以后
        // 只 toggle 一次。
        reported = []
        layout(KELP_TAB_POSITION_RIGHT, width: 1000)
        chrome.toggleInspector(nil)
        XCTAssertEqual(reported, ["400 collapsed"])
    }

    /// 拖分隔条：途中不报，松手时报一次新的宽度。分隔条的跟踪循环从 NSApp 取事件，拖动和松开
    /// 先投递进去，再把按下交给 split view。
    /// split view 坐标里 x 处的鼠标事件。
    func mouse(_ type: NSEvent.EventType, _ x: CGFloat) -> NSEvent {
        let split = chrome.splitView
        return NSEvent.mouseEvent(
            with: type, location: split.convert(NSPoint(x: x, y: 200), to: nil), modifierFlags: [],
            timestamp: ProcessInfo.processInfo.systemUptime, windowNumber: controller.window.windowNumber,
            context: nil, eventNumber: 0, clickCount: 1, pressure: 1)!
    }

    /// 先把拖动和松开投递给 NSApp，再把按下交给 view：按下的跟踪循环从 NSApp 取后面的事件。
    func press(_ view: NSView, at x: CGFloat, dragTo xs: [CGFloat]) {
        for to in xs { NSApp.postEvent(mouse(.leftMouseDragged, to), atStart: false) }
        NSApp.postEvent(mouse(.leftMouseUp, xs.last ?? x), atStart: false)
        view.mouseDown(with: mouse(.leftMouseDown, x))
        // 没有跟踪循环取走的（点在分隔条以外）清掉。
        while NSApp.nextEvent(matching: .any, until: nil, inMode: .default, dequeue: true) != nil {}
    }

    func testDraggingTheDividerIsReportedOnRelease() {
        layout(KELP_TAB_POSITION_LEFT)
        // 拖动途中网格贴着左上角，和拖窗口边缘一样：AppKit 给终端 view 发 live resize，view 转给
        // input（这里没有 Rust，换成记录的）。
        let recorder = Recorder()
        controller.view.input = recorder
        let x = chrome.sidebarWidth + chrome.splitView.dividerThickness / 2
        press(chrome.splitView, at: x, dragTo: [x + 30, x + 60])
        XCTAssertEqual(chrome.sidebarWidth, 280, accuracy: 0.5)
        XCTAssertEqual(reported, ["280 expanded"])
        XCTAssertEqual(recorder.liveResizes, [true, false])
        XCTAssertFalse(recorder.resizes.isEmpty, "the terminal resized while dragging")
        // 拖到最窄以下折叠：报拖之前展开的宽度。
        press(chrome.splitView, at: 280, dragTo: [200, 100, 20])
        XCTAssertEqual(chrome.sidebarItem?.isCollapsed, true)
        XCTAssertEqual(reported, ["280 expanded", "280 collapsed"])
    }

    /// 侧栏没变就不报：点在侧栏中间（直接交给 split view，或者沿响应链从侧栏的 view 交过去）、
    /// 点了分隔条不拖。
    func testPressesThatChangeNothingAreNotReported() {
        layout(KELP_TAB_POSITION_RIGHT, width: 1000)
        let sidebar = chrome.sidebarItem!.viewController.view
        let middle = 800 - chrome.sidebarWidth / 2
        press(chrome.splitView, at: middle, dragTo: [middle - 40])
        press(sidebar, at: middle, dragTo: [middle - 40])
        let divider = 800 - chrome.sidebarWidth
        press(chrome.splitView, at: divider, dragTo: [])
        XCTAssertEqual(chrome.sidebarWidth, 400, accuracy: 0.5)
        XCTAssertEqual(reported, [])
    }

    /// 不是用户改的宽度不记：程序挪了分隔条以后 toggle，报的还是按布局设的宽度。
    func testOnlyTheUsersWidthIsRemembered() {
        layout(KELP_TAB_POSITION_LEFT, width: 300)
        chrome.splitView.setPosition(150, ofDividerAt: 0)
        XCTAssertEqual(chrome.sidebarWidth, 150, accuracy: 0.5)
        chrome.toggleSidebar(nil)
        XCTAssertEqual(reported, ["300 collapsed"])
    }

    /// Native 时 SET_MIN_SIZE 只管终端区：窗口的最小尺寸由约束合出来，加上侧栏的最小宽度和标题栏。
    func testMinSizeIsTheTerminals() {
        layout(KELP_TAB_POSITION_LEFT)
        var effect = kelp_effect_s()
        effect.tag = KELP_EFFECT_SET_MIN_SIZE.rawValue
        effect.data.size = kelp_size_s(w: 300, h: 150)
        XCTAssertTrue(controller.handle(effect: effect))
        let window = controller.window
        XCTAssertEqual(window.contentMinSize, .zero)
        window.setContentSize(NSSize(width: 200, height: 100))
        window.layoutIfNeeded()
        let content = window.contentRect(forFrameRect: window.frame).size
        // 分隔条不占宽度（thin），两栏加起来就是内容宽度。
        XCTAssertEqual(content.width, 140 + 300, accuracy: 0.5)
        XCTAssertEqual(controller.view.bounds.width, 300, accuracy: 0.5)
        XCTAssertEqual(controller.view.bounds.height, 150, accuracy: 0.5)
        XCTAssertGreaterThan(content.height, 150, "plus the titlebar above the terminal")
    }

    /// Drawn 时没有 split view：内容是终端的父 view，终端铺满；SET_MIN_SIZE 照旧设窗口的
    /// contentMinSize。
    func testDrawnKeepsTheViewAsTheContent() {
        let drawn = TerminalWindowController(
            contentSize: NSSize(width: 800, height: 400), runtime: nil, chrome: .drawn)
        defer { drawn.detach() }
        XCTAssertNil(drawn.chromeController)
        XCTAssertNil(drawn.window.toolbar)
        XCTAssertTrue(drawn.window.contentView === drawn.container)
        XCTAssertTrue(drawn.view.superview === drawn.container)
        drawn.window.setContentSize(NSSize(width: 640, height: 300))
        XCTAssertEqual(drawn.view.frame, drawn.container.bounds)
        XCTAssertEqual(drawn.view.frame.size, NSSize(width: 640, height: 300))
        XCTAssertTrue(drawn.window.firstResponder === drawn.view)
        var effect = kelp_effect_s()
        effect.tag = KELP_EFFECT_SET_MIN_SIZE.rawValue
        effect.data.size = kelp_size_s(w: 300, h: 150)
        XCTAssertTrue(drawn.handle(effect: effect))
        XCTAssertEqual(drawn.window.contentMinSize, NSSize(width: 300, height: 150))
    }

    // MARK: 改名什么时候结束（4a-4）

    func beginRename(_ id: UInt64) {
        var effect = kelp_effect_s()
        effect.tag = KELP_EFFECT_BEGIN_TAB_RENAME.rawValue
        effect.data.id = id
        XCTAssertTrue(controller.handle(effect: effect))
    }

    let twoTabs = #"{"active":4,"tabs":[{"id":4,"title":"zsh","exited":false},{"id":7,"title":"top","exited":false}]}"#

    /// 窗口关了（detach）：两种位置的输入框都移走，不提交；不移走的话 InlineField 一直留着自己，
    /// 连带格子和窗口。
    func testClosingTheWindowEndsARename() throws {
        var renames: [String] = []
        controller.tabActions.rename = { id, text, _ in renames.append("\(id) \(text)") }
        layout(KELP_TAB_POSITION_TOP)
        XCTAssertTrue(tabsChanged(twoTabs))
        controller.window.layoutIfNeeded()
        let strip = chrome.toolbar.tabStrip
        weak var weakField: InlineField?
        var field: NSTextField?
        try autoreleasepool {
            beginRename(7)
            XCTAssertEqual(strip.rename.id, 7)
            weakField = strip.rename.editing?.field
            field = try XCTUnwrap(weakField?.field)
            controller.detach()
        }
        XCTAssertNil(strip.rename.id)
        XCTAssertNil(field?.superview)
        XCTAssertNil(weakField, "the field let go of itself")
        XCTAssertEqual(renames, [])
    }

    /// 同上，侧栏里的。
    func testClosingTheWindowEndsASidebarRename() throws {
        var renames: [String] = []
        controller.tabActions.rename = { id, text, _ in renames.append("\(id) \(text)") }
        layout(KELP_TAB_POSITION_LEFT)
        XCTAssertTrue(tabsChanged(twoTabs))
        controller.window.layoutIfNeeded()
        beginRename(7)
        let sidebar = try XCTUnwrap(chrome.sidebarTabs)
        XCTAssertEqual(sidebar.rename.id, 7)
        let field = try XCTUnwrap(sidebar.rename.editing?.field.field)
        controller.detach()
        XCTAssertNil(sidebar.rename.id)
        XCTAssertNil(field.superview)
        XCTAssertEqual(renames, [])
    }

    /// 侧栏收起时不开始改名（输入框看不见，打的字会进到看不见的地方）；改名中收起侧栏：先提交。
    func testACollapsedSidebarDoesNotRename() throws {
        var renames: [String] = []
        controller.tabActions.rename = { id, text, _ in renames.append("\(id) \(text)") }
        layout(KELP_TAB_POSITION_LEFT, collapsed: true)
        XCTAssertTrue(tabsChanged(twoTabs))
        controller.window.layoutIfNeeded()
        let sidebar = try XCTUnwrap(chrome.sidebarTabs)
        beginRename(7)
        XCTAssertNil(sidebar.rename.id)
        XCTAssertFalse(controller.window.firstResponder is NSText, "no hidden field editor")

        layout(KELP_TAB_POSITION_LEFT)
        beginRename(7)
        XCTAssertEqual(sidebar.rename.id, 7)
        layout(KELP_TAB_POSITION_LEFT, collapsed: true)
        XCTAssertNil(sidebar.rename.id)
        XCTAssertEqual(renames, ["7 top"])

        // 用户自己收起（toolbar 的按钮）：同样提交。
        layout(KELP_TAB_POSITION_LEFT)
        beginRename(4)
        XCTAssertEqual(sidebar.rename.id, 4)
        chrome.toggleSidebar(nil)
        XCTAssertEqual(chrome.splitViewItems.first?.isCollapsed, true)
        XCTAssertNil(sidebar.rename.id)
        XCTAssertEqual(renames, ["7 top", "4 zsh"])
    }
}
