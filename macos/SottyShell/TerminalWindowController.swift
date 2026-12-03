// 一个终端窗口：NSWindow、TerminalView 和 Rust 的 sotty_window_t。把 view 的输入、窗口的焦点和
// 遮挡交给 Rust，执行 Rust 发来的窗口效果（docs/design/macos-shell.md §3.4–§3.6）。

import AppKit
import CSotty

@MainActor
final class TerminalWindowController: NSObject, NSWindowDelegate, TerminalInput {
    let window: NSWindow
    let view: TerminalView
    /// view 的父 view，模糊垫在它里面（SET_BACKDROP）。是窗口的 contentView。
    let container: TerminalContainer
    private(set) var handle: sotty_window_t?
    private var framePending = false
    /// 按 vsync 画帧（§1.2）。nil 时走第 1 阶段的"下一轮 run loop 画"：display link 默认开不开
    /// 要等测量（`defaults write <bundle id> SottyDisplayLink -bool NO` 或启动参数
    /// `-SottyDisplayLink NO` 关掉）。
    private var frameLink: FrameLink?
    /// 画一帧（sotty_window_frame），返回下一帧还要不要画。两条路都经过它；测试换成计数的闭包。
    lazy var drawFrame: (CFTimeInterval) -> Bool = { [unowned self] ts in
        guard let handle = self.handle else { return false }
        defer { self.view.accessibilityFrameDrawn() }
        return sotty_window_frame(handle, ts)
    }
    /// tab 状态变了时播报（TABS_CHANGED）。
    let announcer = TabAnnouncer()
    /// 最后一份 TABS_CHANGED。tab 条归 Rust 画，这份只用来播报和点通知时找 tab。
    private(set) var tabs = TabSnapshot.empty
    /// 最近一次 SET_IME_RECT，firstRectForCharacterRange 用它回答。
    private(set) var imeRect: NSRect?
    private var keyUpMonitor: Any?
    private(set) var dialogs: DialogPresenter!
    /// 拖 tab 时拖出来那一刻指针离窗口左上角多远（TabDrag.swift），拖出窗口时新窗口照它摆。
    var tabGrab: NSSize?
    /// 正在拖动会话里的 tab（BEGIN_TAB_DRAG 开了会话），会话结束时清掉。拖 pane 时是 nil。
    var draggedTab: UInt64?
    /// 这个窗口开着的拖动会话拖的是什么、图像、会话本身（PaneDrag.swift 的 beginSession），会话结束
    /// 时清掉。
    var dragItem: ChromeDrop?
    var dragImage: DragImage?
    var dragSession: NSDraggingSession?
    /// DRAG_IMAGE 来的时候图像藏着：会话的图像还没换（PaneDrag.swift 的 flushSessionImage）。
    var sessionImageStale = false
    /// 拖动图像正在换大小（DragGrowth.swift），和每一帧走一步的定时器。会话结束时停。
    var dragGrowth: DragGrowth?
    var growthTimer: Timer?
    private(set) weak var runtime: Runtime?

    /// 最后一次从 Rust 取的恢复数据（编码时、退出释放前）。Rust 的窗口释放以后 AppKit 再编码就交这份。
    private(set) var lastRestorableState: Data?
    /// 取这个窗口现在要存的恢复数据（sotty_window_restorable_state），没有时 nil。测试换掉：Rust
    /// 还没给数据时也能测编码。
    static var restorableState: (sotty_window_t) -> Data? = { handle in
        let state = sotty_window_restorable_state(handle)
        defer { sotty_string_free(state) }
        return state.ptr == nil ? nil : Clipboard.data(state)
    }

    /// 显示着的查找栏（FIND_SHOW 到 FIND_HIDE）。
    private(set) var findBar: FindBar?
    /// 查找栏交给 Rust 的（sotty_window_find_*）。测试换成记录的。
    lazy var findActions = FindBar.Actions(
        query: { [unowned self] text, caseSensitive in
            guard let handle = self.handle else { return }
            // 文字里有 NUL 时 withCString 会在那里截断，Rust 就查到那里为止。
            text.withCString { sotty_window_find_query(handle, $0, caseSensitive) }
        },
        step: { [unowned self] backward in
            if let handle = self.handle { sotty_window_find_step(handle, backward) }
        },
        close: { [unowned self] in
            if let handle = self.handle { sotty_window_find_close(handle) }
        },
        placed: { [unowned self] rect in
            guard let handle = self.handle else { return }
            var r = sotty_rect_s(x: rect.minX, y: rect.minY, w: rect.width, h: rect.height)
            sotty_window_find_bar_rect(handle, &r)
        })
    /// 正在就地改名的输入框和它的编号（BEGIN_INLINE_EDIT）。结束时的回调也清它。
    private var inlineEdit: (id: UInt64, field: InlineField)?
    /// 就地编辑结束了：提交时带文字，取消时 nil（sotty_inline_edit_ended）。测试换成记录的闭包。
    lazy var inlineEditEnded: @MainActor (UInt64, String?) -> Void = { [weak runtime] id, text in
        guard let app = runtime?.app else { return }
        // 文字里有 NUL 时 withCString 会在那里截断；tab 名字里不会有，不另外处理。
        if let text {
            text.withCString { sotty_inline_edit_ended(app, id, $0) }
        } else {
            sotty_inline_edit_ended(app, id, nil)
        }
    }

    /// 弹右键菜单，菜单关掉以后才返回。view 不在显示着的窗口里时不弹：popUp 会进菜单跟踪、真的
    /// 显示出来，测试的窗口都不显示，哪个用例忘了换掉也不会卡住。测试换成记录要弹的菜单和位置。
    lazy var popUp: @MainActor (NSMenu, NSPoint, NSView) -> Void = { menu, point, view in
        guard view.window?.isVisible == true else { return }
        menu.popUp(positioning: nil, at: point, in: view)
    }

    /// 窗口只建不显示：显示由 AppDelegate 在 sotty_window_new 之后做，测试里一直不显示。
    /// runtime 给对话框、右键菜单和就地编辑回报用。
    init(contentSize: NSSize, runtime: Runtime?) {
        // 透明标题栏、内容铺满：标题栏这一条显示 Rust 画的 tab 栏（或侧栏的顶端）。标题文字隐藏，但
        // 标题照样设，Window 菜单和 Mission Control 要用（和 winit 前端一样，sotty-shell.md §2）。
        window = NSWindow(
            contentRect: NSRect(origin: .zero, size: contentSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false)
        view = TerminalView(frame: NSRect(origin: .zero, size: contentSize))
        container = TerminalContainer(terminal: view, frame: view.frame)
        super.init()
        self.runtime = runtime
        window.title = "Sotty"
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.tabbingMode = .disallowed
        window.isReleasedWhenClosed = false
        view.autoresizingMask = [.width, .height]
        window.contentView = container
        window.initialFirstResponder = view
        window.makeFirstResponder(view)
        window.delegate = self
        view.input = self
        // 按着 ⌘ 时 AppKit 不把 keyUp 交给 view：在 NSApp.sendEvent 这一层取下来，补给 view，
        // 免得 Rust 以为键一直按着（kitty 键盘协议会上报松开）。
        keyUpMonitor = NSEvent.addLocalMonitorForEvents(matching: .keyUp) { [weak self] event in
            let taken = MainActor.assumeIsolated { self?.takeCommandKeyUp(event) ?? false }
            return taken ? nil : event
        }
        dialogs = DialogPresenter(window: window) { [weak runtime] id, outcome in
            // 回报给 app，不经过窗口：窗口释放以后收起的 sheet 照样报，Rust 发现 id 对应的窗口
            // 已经没了就丢掉。app 释放以后不再报。
            guard let app = runtime?.app else { return }
            switch outcome {
            case .confirmed: sotty_dialog_result(app, id, UInt8(SOTTY_ANSWER_CONFIRM))
            case .cancelled: sotty_dialog_result(app, id, UInt8(SOTTY_ANSWER_CANCEL))
            case .ended: sotty_sheet_ended(app, id)
            }
        }
    }

    func attach(_ handle: sotty_window_t) {
        self.handle = handle
        if Self.usesDisplayLink {
            let view = view
            frameLink = FrameLink(makeLink: { Self.makeDisplayLink(view, $0, $1) }) {
                [weak self] ts in
                self?.drawFrame(ts) ?? false
            }
        }
    }

    /// 建窗口时读一次。测试直接改它，不写 defaults。
    static var usesDisplayLink = displayLinkSetting(UserDefaults.standard)

    /// defaults 里的 SottyDisplayLink，没写时开。启动参数（`-SottyDisplayLink NO`）进来的是字符串，
    /// `as? Bool` 转不过来、落到默认的开（2026-10-23 的测量因此作废），所以用 bool(forKey:)：
    /// 它也认 "NO"、"0"、"false"。
    static func displayLinkSetting(_ defaults: UserDefaults) -> Bool {
        defaults.object(forKey: "SottyDisplayLink") == nil || defaults.bool(forKey: "SottyDisplayLink")
    }

    /// 建 display link：view 的（隐藏时系统不回调）。测试换成 NSScreen 的，窗口不显示也有 vsync。
    static var makeDisplayLink: (NSView, Any, Selector) -> CADisplayLink = {
        $0.displayLink(target: $1, selector: $2)
    }

    /// display link 在跑（等下一个 vsync 画）；nil 是没用 display link。测试用。
    var frameLinkRunning: Bool? { frameLink?.isRunning }

    /// 释放 Rust 的窗口，再关掉 NSWindow。返回后 Rust 不会再发带这个窗口的效果。closing 是 false
    /// 时（退出）NSWindow 不关，delegate 留着，AppKit 还能来要恢复数据：释放前先取一份，最后一次
    /// RESTORABLE_CHANGED 以后 AppKit 还没来编码的话，交的也是最新的。取不到（关掉最后一个窗口引起
    /// 的退出：Rust 先关了它所有的 tab，再发 QUIT）时这个窗口不再可恢复，下次启动不建回来。
    func detach(closing: Bool = true) {
        frameLink?.invalidate()
        frameLink = nil
        stopGrowth()
        if let handle {
            if !closing {
                lastRestorableState = Self.restorableState(handle)
                if lastRestorableState == nil { window.isRestorable = false }
            }
            self.handle = nil
            sotty_window_free(handle)
        }
        dialogs.dismissAll()
        announcer.cancel()
        view.cancelSelectionCheck()
        // Rust 那边窗口已经没了，不回报。
        inlineEdit?.field.abandon()
        inlineEdit = nil
        if let keyUpMonitor {
            NSEvent.removeMonitor(keyUpMonitor)
            self.keyUpMonitor = nil
        }
        view.input = nil
        guard closing else { return }
        window.delegate = nil
        window.close()
    }

    /// 标题栏几何和 view 的尺寸都推给 Rust（resize 里先推标题栏）。窗口显示以后、全屏切换以后调。
    func pushGeometry() {
        resize(size: view.bounds.size, scale: view.scale)
    }

    /// sotty_window_set_titlebar。测试换成先记录再调真的闭包：推了几次、推了什么，Rust 那边读不回。
    static var setTitlebar: (sotty_window_t, sotty_titlebar_s) -> Void = { handle, titlebar in
        var titlebar = titlebar
        sotty_window_set_titlebar(handle, &titlebar)
    }

    // MARK: TerminalInput

    func key(_ key: KeyFields) {
        _ = sendKey(key) { sotty_window_key($0, $1) }
    }

    func performKeyEquivalent(_ key: KeyFields) -> Bool {
        sendKey(key) { sotty_window_perform_key_equivalent($0, $1) }
    }

    /// 两条输入路径共用转换，CString 只在这次同步调用期间有效。
    private func sendKey(
        _ fields: KeyFields,
        using send: (sotty_window_t, UnsafePointer<sotty_key_s>) -> Bool
    ) -> Bool {
        guard let handle else { return false }
        return (fields.text ?? "").withCString { text in
            var key = sotty_key_s(
                action: fields.action,
                mods: fields.mods,
                consumed_mods: fields.consumedMods,
                keycode: fields.keycode,
                text: fields.text == nil ? nil : text,
                unshifted_codepoint: fields.unshiftedCodepoint,
                composing: fields.composing)
            return send(handle, &key)
        }
    }

    func mouseButton(press: Bool, button: UInt8, mods: UInt32, at point: CGPoint, clickCount: UInt8) {
        guard let handle else { return }
        let state = press ? SOTTY_MOUSE_PRESS : SOTTY_MOUSE_RELEASE
        sotty_window_mouse_button(
            handle, UInt8(state.rawValue), button, mods, point.x, point.y, clickCount)
    }

    func mouseMove(at point: CGPoint, mods: UInt32) {
        guard let handle else { return }
        sotty_window_mouse_move(handle, point.x, point.y, mods)
    }

    func mouseExit() {
        guard let handle else { return }
        sotty_window_mouse_exit(handle)
    }

    func scroll(
        at point: CGPoint, dx: Double, dy: Double, precise: Bool, phase: UInt8,
        momentumPhase: UInt8, mods: UInt32
    ) {
        guard let handle else { return }
        let flags = precise ? UInt8(SOTTY_SCROLL_PRECISE) : 0
        sotty_window_scroll(handle, point.x, point.y, dx, dy, flags, phase, momentumPhase, mods)
    }

    /// 文字里有 NUL 时 withCString 会在那里截断（C 字符串），输入法的文字里不会有，不另外处理。
    func imePreedit(_ text: String?, selected: NSRange) {
        guard let handle else { return }
        let location = UInt64(clamping: selected.location)
        let length = UInt64(clamping: selected.length)
        if let text {
            text.withCString { sotty_window_ime_preedit(handle, $0, location, length) }
        } else {
            sotty_window_ime_preedit(handle, nil, 0, 0)
        }
    }

    func imeCommit(_ text: String) {
        guard let handle else { return }
        text.withCString { sotty_window_ime_commit(handle, $0) }
    }

    func keyBegan() {
        guard let handle else { return }
        sotty_window_key_began(handle)
    }

    func liveResize(_ active: Bool) {
        guard let handle else { return }
        Self.liveResizeC(handle, active)
    }

    /// sotty_window_live_resize。测试换成记录调用的闭包：Rust 那边没有可读回的状态，帧数又会混进
    /// 别的帧。
    static var liveResizeC: (sotty_window_t, Bool) -> Void = sotty_window_live_resize

    var hasSelection: Bool {
        guard let handle else { return false }
        return sotty_window_has_selection(handle)
    }

    func selectionText() -> String? {
        guard let handle else { return nil }
        let text = sotty_window_selection_text(handle)
        defer { sotty_string_free(text) }
        return text.ptr == nil ? nil : Clipboard.string(text)
    }

    func a11yView() -> A11yView? {
        guard let handle else { return nil }
        var out = sotty_a11y_view_s()
        guard sotty_window_a11y_view(handle, SOTTY_PANE_ACTIVE, &out) else { return nil }
        defer { sotty_string_free(out.text) }
        // 视口是 0 行时 text 是 {NULL, 0}，Clipboard.string 给成空串。
        return A11yView(
            text: Clipboard.string(out.text), stamp: out.stamp,
            cursor: out.cursor == UInt64.max ? nil : Int(out.cursor),
            selection: out.sel_location == UInt64.max
                ? nil : NSRange(location: Int(out.sel_location), length: Int(out.sel_length)))
    }

    func a11yRect(stamp: UInt64, range: NSRange) -> CGRect? {
        guard let handle, range.location >= 0, range.length >= 0 else { return nil }
        var rect = sotty_rect_s()
        guard
            sotty_window_a11y_range_rect(
                handle, SOTTY_PANE_ACTIVE, stamp, UInt64(range.location), UInt64(range.length), &rect)
        else { return nil }
        return CGRect(x: rect.x, y: rect.y, width: rect.w, height: rect.h)
    }

    func a11yIndex(stamp: UInt64, at point: CGPoint) -> Int? {
        guard let handle else { return nil }
        var index: UInt64 = 0
        guard sotty_window_a11y_index_at(handle, SOTTY_PANE_ACTIVE, stamp, point.x, point.y, &index) else {
            return nil
        }
        return Int(index)
    }

    /// 上一份 chrome 的原样 JSON 和解出来的结果。一帧作废以后重取时，字节一样就不再解码，解码比取贵
    /// （macos-accessibility.md §7.2）。
    private var lastChrome: (json: Data, chrome: A11yChrome)?

    func a11yChrome() -> A11yChrome? {
        guard let handle else { return nil }
        var json = sotty_string_s()
        guard sotty_window_a11y_chrome(handle, &json) else { return nil }
        let data = Clipboard.data(json)
        sotty_string_free(json)
        if let lastChrome, lastChrome.json == data { return lastChrome.chrome }
        guard let chrome = Self.decodeChrome(data) else { return nil }
        lastChrome = (data, chrome)
        return chrome
    }

    /// A11yChrome(json:)。测试换成数次数的。
    static var decodeChrome: (Data) -> A11yChrome? = A11yChrome.init(json:)

    func a11yPerform(kind: UInt8, id: UInt64, action: UInt8) -> Bool {
        guard let handle else { return false }
        return sotty_window_a11y_perform(handle, kind, id, action)
    }

    func dropFiles(_ urls: [URL], at point: CGPoint) -> Bool {
        guard let handle else { return false }
        // 文件系统表示只在闭包里有效：各拷一份 C 字符串，调完释放。路径里不会有 NUL。
        let copies = urls.map { $0.withUnsafeFileSystemRepresentation { $0.flatMap { strdup($0) } } }
        defer { copies.forEach { free($0) } }
        let paths = copies.map { UnsafePointer($0) }
        return paths.withUnsafeBufferPointer {
            Self.dropFilesC(handle, point.x, point.y, $0.baseAddress, $0.count)
        }
    }

    /// sotty_window_drop_files。测试换成读回路径数组的闭包：真库没开 tab 时一律拒收，看不出交了什么。
    static var dropFilesC: (sotty_window_t, Double, Double, UnsafePointer<UnsafePointer<CChar>?>?, Int) -> Bool =
        sotty_window_drop_files

    /// 文字里有 NUL 时 withCString 会在那里截断（C 字符串），拖进来的文字里几乎不会有，不另外处理。
    func dropText(_ text: String, at point: CGPoint) -> Bool {
        guard let handle else { return false }
        return text.withCString { sotty_window_drop_text(handle, point.x, point.y, $0) }
    }

    func dropHover(_ item: ChromeDrop, at point: CGPoint) -> DropHover {
        guard let handle else { return [] }
        return DropHover(rawValue: sotty_window_drop_hover(handle, point.x, point.y, item.kind))
    }

    func dropExit() {
        guard let handle else { return }
        sotty_window_drop_exit(handle)
    }

    func dropPerform(_ item: ChromeDrop, at point: CGPoint) -> Bool {
        guard let handle else { return false }
        return sotty_window_drop_perform(handle, point.x, point.y, item.kind)
    }

    /// 本地 keyUp 监视器：这个窗口的 view 是第一响应者、按着 ⌘ 时，自己交给 view，返回 true
    /// （事件吞掉）；不按着 ⌘ 的返回 false，照常走。
    func takeCommandKeyUp(_ event: NSEvent) -> Bool {
        guard event.modifierFlags.contains(.command), event.window === window,
            window.firstResponder === view
        else { return false }
        view.keyUp(with: event)
        return true
    }

    /// 先推标题栏几何再推尺寸（sotty.h：set_titlebar 在 resize 之前；第一次 set_titlebar 定下网格）。
    /// resize 里 Rust 已经画好这一帧，和尺寸变化落在同一个 CA 事务里，这里不再调 sotty_window_frame：
    /// 改尺寸后的一段时间里 Rust 把 layer 的 presentsWithTransaction 打开（sotty-render gpu/layer.rs 的
    /// RESIZE_SYNC），present 同步提交进当前事务。
    func resize(size: CGSize, scale: CGFloat) {
        guard let handle else { return }
        Self.setTitlebar(handle, titlebarMetrics())
        sotty_window_resize(handle, size.width, size.height, scale)
        // 这里也画了一帧，不经过 drawFrame。
        view.accessibilityFrameDrawn()
    }

    // MARK: NSWindowDelegate

    /// AppKit 存窗口状态时调（RESTORABLE_CHANGED 以后由它挑时间）。Rust 的窗口还在就要一份新的，
    /// 已经释放了（退出时）就交最后那份。没有数据（never、窗口里没有 tab）时什么也不存。
    func window(_ window: NSWindow, willEncodeRestorableState state: NSCoder) {
        if let handle { lastRestorableState = Self.restorableState(handle) }
        if let lastRestorableState {
            state.encode(lastRestorableState as NSData, forKey: SessionRestore.stateKey)
        }
    }

    func windowDidBecomeKey(_ notification: Notification) {
        if let handle { sotty_window_set_focus(handle, true) }
    }

    func windowDidResignKey(_ notification: Notification) {
        if let handle { sotty_window_set_focus(handle, false) }
    }

    func windowDidChangeOcclusionState(_ notification: Notification) {
        if let handle {
            sotty_window_set_occluded(handle, !window.occlusionState.contains(.visible))
        }
    }

    /// 保底：view 的 viewDidEndLiveResize 没到（比如拖动中 view 换了位置）时也告诉 Rust 拖完了，
    /// 网格回到居中。已经告诉过时 Rust 什么也不做。只有改窗口大小会走 live resize：侧栏由 Rust 画，
    /// 拖它的宽度经 sotty_window_mouse_* 由 Rust 处理（appcore 的 sidebar_drag），不经过这里。
    func windowDidEndLiveResize(_ notification: Notification) { liveResize(false) }

    /// 全屏或 zoom 之前的 frame，交接时交给新进程（HandoffGeometry.restoreFrame），退出全屏、取消 zoom
    /// 以后窗口回到这么大。进全屏、zoom 之前记；已经 zoom 了再进全屏时留着 zoom 之前的。
    private(set) var normalFrame: CGRect?

    func windowWillEnterFullScreen(_ notification: Notification) {
        if !Self.isZoomed(window) { normalFrame = window.frame }
    }

    /// zoom 和取消 zoom 都走这里（标题栏双击、绿色按钮、菜单），这时 frame 还没变。
    func windowShouldZoom(_ window: NSWindow, toFrame newFrame: NSRect) -> Bool {
        if !Self.isZoomed(window) { normalFrame = window.frame }
        return true
    }

    /// 交接时这个窗口的几何。
    var handoffGeometry: HandoffGeometry { HandoffGeometry(window: window, normalFrame: normalFrame) }

    /// 进去以后才推：标题栏几何（系统标题栏盖住的高度、红绿灯挪走了）要等全屏以后才对。
    func windowDidEnterFullScreen(_ notification: Notification) { pushGeometry() }
    func windowDidExitFullScreen(_ notification: Notification) { pushGeometry() }

    /// 失败时不会再有 DidEnter、DidExit：按 styleMask 重推，免得留着动画途中的几何。
    func windowDidFailToEnterFullScreen(_ window: NSWindow) { pushGeometry() }
    func windowDidFailToExitFullScreen(_ window: NSWindow) { pushGeometry() }

    /// 关不关由 Rust 决定：有任务在跑时先问，确认后发 CLOSE_WINDOW；是最后一个窗口时发 QUIT。
    func windowShouldClose(_ sender: NSWindow) -> Bool {
        guard let handle else { return true }
        sotty_window_close_requested(handle)
        return false
    }

    // MARK: 窗口效果

    func handle(effect: sotty_effect_s) -> Bool {
        let data = effect.data
        switch sotty_effect_tag_e(rawValue: effect.tag) {
        case SOTTY_EFFECT_REQUEST_FRAME:
            requestFrame()
        case SOTTY_EFFECT_SET_TITLE:
            window.title = Clipboard.string(data.string)
        case SOTTY_EFFECT_TOGGLE_FULLSCREEN:
            // 不显示的窗口不切（测试）：toggleFullScreen 会把它显示出来，再进全屏的 Space。
            if window.isVisible { window.toggleFullScreen(nil) }
        case SOTTY_EFFECT_SET_MIN_SIZE:
            // 整个内容区的（tab 条和侧栏都画在 view 里）。
            window.contentMinSize = NSSize(width: data.size.w, height: data.size.h)
        case SOTTY_EFFECT_SET_APPEARANCE:
            switch sotty_appearance_e(rawValue: UInt32(data.appearance)) {
            case SOTTY_APPEARANCE_LIGHT: window.appearance = NSAppearance(named: .aqua)
            case SOTTY_APPEARANCE_DARK: window.appearance = NSAppearance(named: .darkAqua)
            default: window.appearance = nil
            }
        case SOTTY_EFFECT_SET_BACKGROUND:
            setBackground(data.background)
        case SOTTY_EFFECT_SET_BACKDROP:
            container.setBlur(data.backdrop.blur)
        case SOTTY_EFFECT_SET_CURSOR:
            cursor(data.cursor).set()
        case SOTTY_EFFECT_SET_TOOLTIP:
            view.toolTip = data.string.ptr == nil ? nil : Clipboard.string(data.string)
        case SOTTY_EFFECT_SET_IME_RECT:
            let r = data.rect
            imeRect = NSRect(x: r.x, y: r.y, width: r.w, height: r.h)
        case SOTTY_EFFECT_TITLEBAR_PRESS:
            titlebarPress()
        case SOTTY_EFFECT_SHOW_DIALOG:
            let dialog = data.dialog
            dialogs.show(id: dialog.id, json: Clipboard.data(dialog.json))
        case SOTTY_EFFECT_DISMISS_DIALOG:
            dialogs.dismiss(id: data.id)
        case SOTTY_EFFECT_IME_CANCEL:
            view.cancelComposition()
        case SOTTY_EFFECT_POPUP_MENU:
            let popup = data.popup_menu
            popUpMenu(json: Clipboard.data(popup.json), x: popup.x, y: popup.y)
        case SOTTY_EFFECT_BEGIN_INLINE_EDIT:
            // 指向的结构和里面的 text 只在这次回调期间有效：先拷下来。
            if let edit = data.inline_edit { beginInlineEdit(edit.pointee) }
        case SOTTY_EFFECT_END_INLINE_EDIT:
            endInlineEdit(id: data.inline_edit_end.id, keep: data.inline_edit_end.keep)
        case SOTTY_EFFECT_TABS_CHANGED:
            // 只在回调期间有效：先拷出来。坏的 JSON 留着旧的列表。
            if let snapshot = TabSnapshot(json: Clipboard.data(data.string)) {
                tabs = snapshot
                // tab 的 label、选没选中照 TABS_CHANGED：chrome 的元素下次被问时重取。
                view.chromeAccessibility?.invalidate()
                announcer.show(snapshot)
                runtime?.agentTabsChanged()
            }
        case SOTTY_EFFECT_BEGIN_PANE_DRAG:
            // 指向的结构和 title 只在这次回调期间有效：先拷下来。
            if let drag = data.pane_drag { beginPaneDrag(PaneDrag(drag.pointee)) }
        case SOTTY_EFFECT_BEGIN_TAB_DRAG:
            // 同上。
            if let drag = data.tab_drag { beginTabDrag(TabDrag.Start(drag.pointee)) }
        case SOTTY_EFFECT_DRAG_IMAGE:
            // 同上。
            if let image = data.drag_image { dragImageArrived(image.pointee) }
        case SOTTY_EFFECT_FIND_SHOW:
            // query 只在这次回调期间有效：先拷下来。
            let bar = data.find_bar
            showFindBar(query: Clipboard.string(bar.query), caseSensitive: bar.case_sensitive, focus: bar.focus)
        case SOTTY_EFFECT_FIND_HIDE:
            findBar?.dismiss(focusTo: view)
            findBar = nil
        case SOTTY_EFFECT_FIND_STATUS:
            findBar?.update(FindStatus(data.find_status))
        case SOTTY_EFFECT_FIND_FRAME:
            let r = data.rect
            findBar?.place(in: CGRect(x: r.x, y: r.y, width: r.w, height: r.h))
        case SOTTY_EFFECT_CLOSE_WINDOW:
            runtime?.agentTabsChanged()
            if let runtime { runtime.closeWindow(self) } else { detach() }
        case SOTTY_EFFECT_RESTORABLE_CHANGED:
            window.invalidateRestorableState()
        case SOTTY_EFFECT_AGENT_NOTIFY:
            // title 只在这次回调期间有效：先拷下来。可能带路径、主机名，不写日志。
            let notice = data.agent_notify
            runtime?.notifyAgent(
                tab: notice.tab, kind: AgentNotice.Kind(notice.kind), title: Clipboard.string(notice.title))
        case SOTTY_EFFECT_TERM_NOTIFY:
            // 文字只在这次回调期间有效：先拷下来。是程序给的文字和 tab 标题，不写日志。
            if let n = data.term_notify?.pointee {
                runtime?.notifications.post(
                    SystemNotice(
                        tab: n.tab, title: Clipboard.string(n.title), subtitle: Clipboard.string(n.subtitle),
                        body: Clipboard.string(n.body), silent: n.silent))
            }
        default:
            return false
        }
        return true
    }

    // MARK: 查找栏

    /// 没显示时建一个叠到 view 上（先摆在 view 的右上角，同一次派发里的 FIND_FRAME 再摆准），再换
    /// 文字和开关。
    private func showFindBar(query: String, caseSensitive: Bool, focus: Bool) {
        let bar: FindBar
        if let findBar {
            bar = findBar
        } else {
            bar = FindBar(actions: findActions)
            view.addSubview(bar)
            bar.place(in: CGRect(origin: .zero, size: view.bounds.size))
            findBar = bar
        }
        bar.show(query: query, caseSensitive: caseSensitive, focus: focus)
    }

    // MARK: 右键菜单和就地改名

    /// 不在派发里弹：popUp 会转嵌套的 run loop，期间 tick 产生的效果（包括 REQUEST_FRAME）要等它
    /// 返回才派发，终端停止刷新（sotty.h 的 POPUP_MENU）。弹在终端 view 的 (x, y)。
    private func popUpMenu(json: Data, x: Double, y: Double) {
        Runtime.nextTurn { [weak self] in
            guard let self, self.handle != nil,
                let menu = ContextMenu(
                    json: json,
                    onSelect: { [weak runtime = self.runtime] id in
                        if let app = runtime?.app { sotty_app_context_command(app, id) }
                    })
            else { return }
            self.popUp(menu, ContextMenu.location(in: self.view, x: x, y: y), self.view)
            // 菜单跟踪期间 view 收不到移动：按指针现在的位置补一次，链接下划线和指针形状才会更新。
            let p = self.view.convert(self.window.mouseLocationOutsideOfEventStream, from: nil)
            self.mouseMove(
                at: CGPoint(x: p.x, y: self.view.bounds.height - p.y),
                mods: KeyTranslation.mods(NSEvent.modifierFlags))
        }
    }

    private func beginInlineEdit(_ edit: sotty_inline_edit_s) {
        let id = edit.id
        // 上一个应该已经结束了（Session 先提交再开始）；万一还在，移走输入框、按取消回报一次，免得
        // Rust 一直等它的结果、那个 tab 的标题一直不画（和 winit 前端一样）。
        if let stale = inlineEdit {
            inlineEdit = nil
            stale.field.abandon()
            inlineEditEnded(stale.id, nil)
        }
        let r = edit.rect
        let font = NSFont.systemFont(
            ofSize: CGFloat(edit.font_size), weight: NSFont.Weight(CGFloat(edit.font_weight)))
        // 挂不上（view 不在窗口里）时 begin 当场回调取消，也就是在这次效果回调里回报。
        let field = InlineField.begin(
            in: view, rect: NSRect(x: r.x, y: r.y, width: r.w, height: r.h), font: font,
            text: Clipboard.string(edit.text)
        ) { [weak self] outcome in
            guard let self else { return }
            if self.inlineEdit?.id == id { self.inlineEdit = nil }
            switch outcome {
            case let .commit(text): self.inlineEditEnded(id, text)
            case .cancel: self.inlineEditEnded(id, nil)
            }
        }
        if let field { inlineEdit = (id, field) }
    }

    /// keep：照常提交（回调照常回报）；否则移走输入框、不回报（tab 被关了）。id 对不上或者已经
    /// 结束了什么也不做。
    private func endInlineEdit(id: UInt64, keep: Bool) {
        guard let edit = inlineEdit, edit.id == id else { return }
        inlineEdit = nil
        if keep { edit.field.commit() } else { edit.field.abandon() }
    }

    /// 有 display link 时在下一个 vsync 画；没有时同一轮 run loop 里的请求合成一次，在下一轮画。
    private func requestFrame() {
        if let frameLink {
            frameLink.resume()
            return
        }
        guard !framePending else { return }
        framePending = true
        Runtime.nextTurn { [weak self] in
            guard let self else { return }
            self.framePending = false
            // 返回 true 时 Rust 不另发 REQUEST_FRAME（标志已经取走），这里自己排下一轮。
            if self.drawFrame(0) {
                self.requestFrame()
            }
        }
    }

    /// 内容还没画出来时（live resize 的边缘）露出的是窗口背景，设成主题的背景色。不透明度小于 1
    /// 时窗口非 opaque，背景几乎全透明：完全透明的像素上点击会穿透到下面的窗口（和 sotty-platform
    /// 的 set_window_background 一样）。
    private func setBackground(_ bg: sotty_background_s) {
        let transparent = bg.opacity < 1
        let color =
            transparent
            ? NSColor(srgbRed: 1, green: 1, blue: 1, alpha: 0.001)
            : NSColor(
                srgbRed: CGFloat(bg.r) / 255, green: CGFloat(bg.g) / 255,
                blue: CGFloat(bg.b) / 255, alpha: 1)
        if window.isOpaque == transparent {
            window.isOpaque = !transparent
            // 非 opaque 窗口的阴影按内容的 alpha 算，切换后重算。
            window.invalidateShadow()
        }
        window.backgroundColor = color
    }

    private func cursor(_ raw: UInt8) -> NSCursor {
        switch sotty_cursor_e(rawValue: UInt32(raw)) {
        case SOTTY_CURSOR_POINTER: return .pointingHand
        case SOTTY_CURSOR_COL_RESIZE: return .resizeLeftRight
        case SOTTY_CURSOR_ROW_RESIZE: return .resizeUpDown
        case SOTTY_CURSOR_OPEN_HAND: return .openHand
        default: return .arrow
        }
    }

    // MARK: 标题栏

    /// 在标题栏这一条按下以后做什么。
    enum TitlebarAction: Equatable {
        case drag, zoom, minimize, none
    }

    /// 在全屏里。测试换掉：不显示的窗口进不了全屏。
    static var isFullScreen: (NSWindow) -> Bool = { $0.styleMask.contains(.fullScreen) }
    /// zoom 了。测试换掉：isZoomed 要和屏幕比，不显示的窗口说不准。
    static var isZoomed: (NSWindow) -> Bool = { $0.isZoomed }

    /// 读系统设置（defaults 的全局域）。测试换成字典：不读用户真的设置。
    static var titlebarDefault: (String) -> Any? = { UserDefaults.standard.object(forKey: $0) }

    /// 执行标题栏的动作。测试换成记录的闭包：真的拖、缩放、最小化都会动窗口。窗口不显示时走不到
    /// 这里（titlebarPress 先看 isOnScreen）。
    static var performTitlebarAction: (NSWindow, TitlebarAction, NSEvent) -> Void = { window, action, event in
        switch action {
        case .drag: window.performDrag(with: event)
        case .zoom: window.zoom(nil)
        case .minimize: window.miniaturize(nil)
        case .none: break
        }
    }

    /// 在 Rust 画的标题栏的拖动区按下了。这时还在 mouseDown 的处理里（sotty_window_mouse_button 的
    /// 派发），当前事件就是这次按下：双击按系统设置缩放或最小化，否则开始拖窗口。Ctrl+点击是右键
    /// 菜单，全屏时窗口拖不动，都不做。
    ///
    /// 拖动和缩放都放到下一轮、派发之外做：performDrag 可能要跑完整个拖动的 tracking loop 才返回，
    /// 在派发里调的话，拖动期间 Rust 的效果都排在这次派发后面，内容停住；这期间跑到的 QUIT 块
    /// 也会在派发途中释放 app。下一轮在 mouseDown 处理完之后、取下一个事件之前，鼠标还按着。
    private func titlebarPress() {
        guard Self.isOnScreen(window), !Self.isFullScreen(window),
            let event = Self.currentEvent(),
            event.type == .leftMouseDown,
            event.window === window,
            !event.modifierFlags.contains(.control)
        else { return }
        let action = Self.titlebarAction(
            clickCount: event.clickCount, setting: Self.doubleClickAction(Self.titlebarDefault))
        Runtime.nextTurn { [weak self] in
            guard let self else { return }
            Self.performTitlebarAction(self.window, action, event)
        }
    }

    /// 第二下（clickCount 为 2）按系统设置；第一下、第三下都是拖窗口。
    static func titlebarAction(clickCount: Int, setting: String) -> TitlebarAction {
        guard clickCount == 2 else { return .drag }
        switch setting {
        case "Minimize": return .minimize
        case "None", "Do Nothing": return .none
        default: return .zoom
        }
    }

    /// 系统设置里"连按窗口标题栏"的动作（和 sotty-platform 的 parse_double_click_action 一样）：
    /// AppleActionOnDoubleClick；没有时看旧的 AppleMiniaturizeOnDoubleClick，都没有是缩放。
    static func doubleClickAction(_ value: (String) -> Any?) -> String {
        if let action = value("AppleActionOnDoubleClick") as? String {
            return action
        }
        // 和 UserDefaults.bool(forKey:) 一样认数字和 "YES"、"true" 这样的字符串。
        let minimize = value("AppleMiniaturizeOnDoubleClick")
        let on = (minimize as? Bool) ?? (minimize as? String).map { NSString(string: $0).boolValue } ?? false
        return on ? "Minimize" : "Maximize"
    }

    /// 标题栏压在内容视图上的部分（和 sotty-platform 的 titlebar_metrics 一样）。点，原点在 view
    /// 左上角。
    func titlebarMetrics() -> sotty_titlebar_s {
        // contentLayoutRect 是窗口里不被标题栏挡住的部分，换到 view 里，它的顶边到 view 顶边的距离
        // 就是标题栏盖住的高度。全屏时也照样读（"全屏时始终显示菜单栏"时标题栏会一直压在内容上）。
        let layout = view.convert(window.contentLayoutRect, from: nil)
        let height = max(view.bounds.maxY - layout.maxY, 0)
        var buttons: NSRect?
        for kind in [NSWindow.ButtonType.closeButton, .miniaturizeButton, .zoomButton] {
            // 全屏时按钮挪到系统另建的标题栏窗口里，坐标换不到这个 view 上，不算。
            guard let button = window.standardWindowButton(kind), !button.isHidden,
                button.window === window
            else { continue }
            let r = topLeft(button.convert(button.bounds, to: view))
            buttons = buttons.map { $0.union(r) } ?? r
        }
        // 标准标题栏时按钮在内容视图上方（y 为负），不压在内容上。
        let shown = buttons.flatMap { $0.maxY > 0 ? $0 : nil }
        let rect = shown ?? .zero
        return sotty_titlebar_s(
            height: height,
            has_buttons: shown != nil,
            fullscreen: Self.isFullScreen(window),
            buttons: sotty_rect_s(
                x: rect.origin.x, y: rect.origin.y, w: rect.width, h: rect.height))
    }

    /// 矩形在 view 的坐标（不翻转）和 sotty.h 的坐标（原点在左上角）之间换，两个方向一样。
    func topLeft(_ r: NSRect) -> NSRect {
        NSRect(x: r.minX, y: view.bounds.height - r.maxY, width: r.width, height: r.height)
    }
}
