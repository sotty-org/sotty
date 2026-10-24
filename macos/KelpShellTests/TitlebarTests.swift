// Rust 画 tab 条时 Swift 这边的标题栏（TerminalWindowController 的"标题栏"一节）：推给 Rust 的几何、
// TITLEBAR_PRESS 以后拖窗口还是按系统设置缩放、最小化；以及别的窗口效果：SET_TOOLTIP、SET_MIN_SIZE、
// SET_BACKDROP 的模糊、TABS_CHANGED 交给播报。不连真库
// （runtime 是 nil）；推几何的时机在 RuntimeTests。窗口只建不显示，"显示着"、全屏、系统设置、拖和缩放
// 都换成假的：不读用户的设置，也不真的动窗口。

import AppKit
import CKelp
import XCTest

@testable import KelpShell

@MainActor
final class TitlebarTests: XCTestCase {
    var controller: TerminalWindowController!

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        controller = TerminalWindowController(contentSize: NSSize(width: 600, height: 400), runtime: nil)
    }

    override func tearDown() async throws {
        XCTAssertFalse(controller.window.isVisible, "the tests never show a window")
        controller.detach()
        controller = nil
    }

    // MARK: 双击

    /// 系统设置：AppleActionOnDoubleClick 优先；没有时看旧的 AppleMiniaturizeOnDoubleClick（和
    /// UserDefaults.bool 一样认 "YES"）；都没有是缩放。
    func testTheDoubleClickSettingIsRead() {
        func action(_ values: [String: Any]) -> String {
            TerminalWindowController.doubleClickAction { values[$0] }
        }
        XCTAssertEqual(action([:]), "Maximize")
        XCTAssertEqual(action(["AppleActionOnDoubleClick": "Minimize"]), "Minimize")
        XCTAssertEqual(action(["AppleActionOnDoubleClick": "None"]), "None")
        XCTAssertEqual(action(["AppleActionOnDoubleClick": "Fill"]), "Fill")
        XCTAssertEqual(action(["AppleMiniaturizeOnDoubleClick": true]), "Minimize")
        XCTAssertEqual(action(["AppleMiniaturizeOnDoubleClick": false]), "Maximize")
        XCTAssertEqual(action(["AppleMiniaturizeOnDoubleClick": "YES"]), "Minimize")
        XCTAssertEqual(
            action(["AppleActionOnDoubleClick": "Maximize", "AppleMiniaturizeOnDoubleClick": true]), "Maximize",
            "the newer key wins")
    }

    /// 第二下按设置：Minimize 最小化，None、Do Nothing 什么也不做，别的（Maximize、Fill，以后新加的）
    /// 缩放。第一下、第三下都是拖窗口。
    func testOnlyTheSecondClickFollowsTheSetting() {
        let action = TerminalWindowController.titlebarAction
        XCTAssertEqual(action(1, "Minimize"), .drag)
        XCTAssertEqual(action(2, "Minimize"), .minimize)
        XCTAssertEqual(action(2, "Maximize"), .zoom)
        XCTAssertEqual(action(2, "Fill"), .zoom)
        XCTAssertEqual(action(2, "None"), TerminalWindowController.TitlebarAction.none)
        XCTAssertEqual(action(2, "Do Nothing"), TerminalWindowController.TitlebarAction.none)
        XCTAssertEqual(action(3, "Minimize"), .drag)
    }

    // MARK: TITLEBAR_PRESS

    /// TITLEBAR_PRESS：当前事件是这个窗口里的左键按下时，下一轮（派发之外）按点击次数和设置执行，
    /// 交出的是这次按下。不在派发里做：performDrag 要等整个拖动结束才返回。Ctrl+点击、别的事件、
    /// 别的窗口的事件、窗口不显示、在全屏里都不做。
    func testATitlebarPressActsOnTheNextTurn() throws {
        let saved = (
            TerminalWindowController.isOnScreen, TerminalWindowController.isFullScreen,
            TerminalWindowController.currentEvent, TerminalWindowController.titlebarDefault,
            TerminalWindowController.performTitlebarAction
        )
        defer {
            (
                TerminalWindowController.isOnScreen, TerminalWindowController.isFullScreen,
                TerminalWindowController.currentEvent, TerminalWindowController.titlebarDefault,
                TerminalWindowController.performTitlebarAction
            ) = saved
        }
        let window = controller.window
        var onScreen = true
        var fullScreen = false
        var current: NSEvent?
        var performed: [(window: NSWindow, action: TerminalWindowController.TitlebarAction, event: NSEvent)] = []
        TerminalWindowController.isOnScreen = { _ in onScreen }
        TerminalWindowController.isFullScreen = { _ in fullScreen }
        TerminalWindowController.currentEvent = { current }
        TerminalWindowController.titlebarDefault = { ["AppleActionOnDoubleClick": "Minimize"][$0] }
        TerminalWindowController.performTitlebarAction = { performed.append(($0, $1, $2)) }

        func event(
            _ type: NSEvent.EventType = .leftMouseDown, clicks: Int = 1, flags: NSEvent.ModifierFlags = [],
            in number: Int? = nil
        ) throws -> NSEvent {
            try XCTUnwrap(
                NSEvent.mouseEvent(
                    with: type, location: NSPoint(x: 100, y: 390), modifierFlags: flags, timestamp: 0,
                    windowNumber: number ?? window.windowNumber, context: nil, eventNumber: 0,
                    clickCount: clicks, pressure: 1))
        }
        /// 发 TITLEBAR_PRESS，转几轮 run loop，返回这期间执行了什么。
        func press(_ made: NSEvent) -> [TerminalWindowController.TitlebarAction] {
            current = made
            performed = []
            var effect = kelp_effect_s()
            effect.tag = KELP_EFFECT_TITLEBAR_PRESS.rawValue
            XCTAssertTrue(controller.handle(effect: effect))
            XCTAssertTrue(performed.isEmpty, "not inside the dispatch")
            for _ in 0..<3 { _ = CFRunLoopRunInMode(.defaultMode, 0.02, false) }
            for done in performed {
                XCTAssertTrue(done.window === window)
                XCTAssertTrue(done.event === made)
            }
            return performed.map(\.action)
        }

        XCTAssertEqual(press(try event()), [.drag])
        XCTAssertEqual(press(try event(clicks: 2)), [.minimize])
        XCTAssertEqual(press(try event(clicks: 2, flags: .control)), [], "Ctrl-click is a right click")
        XCTAssertEqual(press(try event(.leftMouseUp)), [])
        XCTAssertEqual(press(try event(.rightMouseDown)), [])
        let other = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 100, height: 100), styleMask: [.titled],
            backing: .buffered, defer: false)
        other.isReleasedWhenClosed = false
        defer { other.close() }
        XCTAssertEqual(press(try event(in: other.windowNumber)), [], "another window's press")
        fullScreen = true
        XCTAssertEqual(press(try event()), [], "full screen")
        fullScreen = false
        onScreen = false
        XCTAssertEqual(press(try event()), [], "a hidden window")
    }

    // MARK: 几何

    /// 透明标题栏、内容铺满：标题栏盖住 view 顶上一条，红绿灯在这一条里，坐标原点在 view 左上角。
    /// 藏起来的按钮不算；全屏照 isFullScreen 报。
    func testTheMetricsCoverTheTitlebarAndTheButtons() throws {
        let window = controller.window
        let view = controller.view
        let metrics = controller.titlebarMetrics()
        XCTAssertEqual(metrics.height, window.frame.height - window.contentLayoutRect.maxY)
        XCTAssertGreaterThan(metrics.height, 20)
        XCTAssertLessThan(metrics.height, 80)
        XCTAssertTrue(metrics.has_buttons)
        XCTAssertFalse(metrics.fullscreen)
        let close = try XCTUnwrap(window.standardWindowButton(.closeButton))
        let zoom = try XCTUnwrap(window.standardWindowButton(.zoomButton))
        let closeFrame = close.convert(close.bounds, to: view)
        let zoomFrame = zoom.convert(zoom.bounds, to: view)
        XCTAssertEqual(metrics.buttons.x, closeFrame.minX, accuracy: 0.5)
        XCTAssertEqual(metrics.buttons.w, zoomFrame.maxX - closeFrame.minX, accuracy: 0.5)
        XCTAssertEqual(metrics.buttons.y, view.bounds.height - closeFrame.maxY, accuracy: 0.5, "from the top")
        XCTAssertGreaterThanOrEqual(metrics.buttons.y, 0)
        XCTAssertLessThanOrEqual(metrics.buttons.y + metrics.buttons.h, metrics.height)

        zoom.isHidden = true
        let narrower = controller.titlebarMetrics()
        zoom.isHidden = false
        XCTAssertLessThan(narrower.buttons.w, metrics.buttons.w, "a hidden button is left out")
        XCTAssertEqual(narrower.buttons.x, metrics.buttons.x)

        let saved = TerminalWindowController.isFullScreen
        defer { TerminalWindowController.isFullScreen = saved }
        TerminalWindowController.isFullScreen = { _ in true }
        XCTAssertTrue(controller.titlebarMetrics().fullscreen)
    }

    /// 标准标题栏（内容不铺到标题栏下面）：没有盖住 view 的部分，按钮在 view 上方，不报。
    func testAStandardTitlebarCoversNothing() {
        controller.window.styleMask.remove(.fullSizeContentView)
        let metrics = controller.titlebarMetrics()
        XCTAssertEqual(metrics.height, 0)
        XCTAssertFalse(metrics.has_buttons)
        XCTAssertEqual(metrics.buttons.w, 0)
    }

    // MARK: 别的窗口效果

    /// SET_TOOLTIP 设 view 的 tooltip，ptr 为 NULL 时清掉。SET_MIN_SIZE 设整个内容区的最小尺寸。
    func testTooltipAndMinimumSize() {
        let text = Array("Close Tab".utf8)
        text.withUnsafeBufferPointer { buf in
            var effect = kelp_effect_s()
            effect.tag = KELP_EFFECT_SET_TOOLTIP.rawValue
            effect.data.string = kelp_string_s(ptr: buf.baseAddress, len: buf.count)
            XCTAssertTrue(controller.handle(effect: effect))
        }
        XCTAssertEqual(controller.view.toolTip, "Close Tab")
        var clear = kelp_effect_s()
        clear.tag = KELP_EFFECT_SET_TOOLTIP.rawValue
        clear.data.string = kelp_string_s(ptr: nil, len: 0)
        XCTAssertTrue(controller.handle(effect: clear))
        XCTAssertNil(controller.view.toolTip)

        var min = kelp_effect_s()
        min.tag = KELP_EFFECT_SET_MIN_SIZE.rawValue
        min.data.size = kelp_size_s(w: 320, h: 180)
        XCTAssertTrue(controller.handle(effect: min))
        XCTAssertEqual(controller.window.contentMinSize, NSSize(width: 320, height: 180))
    }

    func tabsChanged(_ json: String) -> Bool {
        var effect = kelp_effect_s()
        effect.tag = KELP_EFFECT_TABS_CHANGED.rawValue
        let bytes = Array(json.utf8)
        return bytes.withUnsafeBufferPointer {
            effect.data.string = kelp_string_s(ptr: $0.baseAddress, len: $0.count)
            return controller.handle(effect: effect)
        }
    }

    /// TABS_CHANGED（Drawn 也发）：记下快照，坏的 JSON 留着旧的；交给播报，状态变成 blocked 时
    /// VoiceOver 读 "标题, tooltip"；窗口关掉时排着的取消。
    func testTabsChangedReachesTheAnnouncer() {
        let posts = Posts()
        defer { posts.restore() }
        XCTAssertTrue(
            tabsChanged(#"{"active":7,"tabs":[{"id":7,"title":"claude","status":"working","tooltip":"Working","exited":false}]}"#))
        XCTAssertEqual(controller.tabs.active, 7)
        XCTAssertEqual(controller.tabs.tabs.map(\.title), ["claude"])
        XCTAssertTrue(tabsChanged("{not json"))
        XCTAssertEqual(controller.tabs.tabs.map(\.id), [7], "malformed JSON keeps the old list")
        XCTAssertTrue(
            tabsChanged(
                #"{"active":7,"tabs":[{"id":7,"title":"claude","status":"blocked","tooltip":"Waiting for you","exited":false}]}"#))
        XCTAssertEqual(
            posts.announcements, ["\(NSAccessibilityPriorityLevel.high.rawValue) claude, Waiting for you"])
        // 2 秒内又变了：排着等定时器。窗口关掉时定时器取消（tearDown 再 detach 一次也没事）。
        var cancelled = 0
        controller.announcer.schedule = { _, _ in { cancelled += 1 } }
        XCTAssertTrue(
            tabsChanged(#"{"active":7,"tabs":[{"id":7,"title":"claude","status":"done","tooltip":"Done","exited":false}]}"#))
        XCTAssertEqual(cancelled, 0)
        controller.detach()
        XCTAssertEqual(cancelled, 1, "detach cancels the queued announcement")
    }

    func backdrop(blur: Bool) {
        var effect = kelp_effect_s()
        effect.tag = KELP_EFFECT_SET_BACKDROP.rawValue
        effect.data.backdrop = kelp_backdrop_s(
            blur: blur, has_glass: false, glass: kelp_rect_s(x: 0, y: 0, w: 0, h: 0))
        XCTAssertTrue(controller.handle(effect: effect))
    }

    /// 模糊垫在终端下面，container 是窗口的 contentView，模糊和终端都铺满它（tab 条、侧栏画在终端
    /// view 里，一起透出模糊）；改尺寸后跟着变；不接点击、不能拖窗口；关掉时藏起来，只建一次。
    func testTheBackdropBlursBelowTheTerminal() throws {
        let window = controller.window
        let container = controller.container
        XCTAssertTrue(window.contentView === container)
        XCTAssertFalse(container.isBlurred)
        backdrop(blur: true)
        XCTAssertTrue(container.isBlurred)
        window.setContentSize(NSSize(width: 700, height: 350))
        window.layoutIfNeeded()
        let blur = try XCTUnwrap(container.subviews.first as? BackdropBlur, "below everything")
        XCTAssertTrue(container.subviews.last === controller.view, "the terminal on top")
        XCTAssertEqual(container.bounds.size, NSSize(width: 700, height: 350))
        XCTAssertEqual(blur.frame, container.bounds)
        XCTAssertEqual(controller.view.frame, container.bounds)
        XCTAssertEqual(blur.blendingMode, .behindWindow)
        XCTAssertNil(blur.hitTest(NSPoint(x: 10, y: 10)))
        XCTAssertFalse(blur.mouseDownCanMoveWindow)
        XCTAssertFalse(container.mouseDownCanMoveWindow)
        backdrop(blur: false)
        XCTAssertFalse(container.isBlurred)
        XCTAssertTrue(blur.isHidden)
        backdrop(blur: true)
        XCTAssertEqual(container.subviews.filter { $0 is BackdropBlur }.count, 1, "built once")
    }
}
