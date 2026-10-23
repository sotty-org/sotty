// 一个终端窗口：NSWindow、TerminalView 和 Rust 的 kelp_window_t。把 view 的输入、窗口的焦点和
// 遮挡交给 Rust，执行 Rust 发来的窗口效果（docs/design/macos-shell.md §3.4–§3.6）。

import AppKit
import CKelp

@MainActor
final class TerminalWindowController: NSObject, NSWindowDelegate, TerminalInput {
    let window: NSWindow
    let view: TerminalView
    /// view 的父 view，模糊垫在它里面（SET_BACKDROP）。Drawn 时是窗口的 contentView。
    let container: TerminalContainer
    let chrome: WindowChrome
    /// Native 时窗口的内容（终端一栏和侧栏）。Drawn 时 nil，container 是窗口的 contentView。
    private(set) var chromeController: ChromeController?
    private(set) var handle: kelp_window_t?
    /// Native 时推过标题栏（kelp_window_set_titlebar）没有。第一次在第一次 resize 之前推。
    private var nativeTitlebarPushed = false
    private var framePending = false
    /// 按 vsync 画帧（§1.2）。nil 时走第 1 阶段的"下一轮 run loop 画"：display link 默认开不开
    /// 要等测量（`defaults write <bundle id> KelpDisplayLink -bool NO` 或启动参数
    /// `-KelpDisplayLink NO` 关掉）。
    private var frameLink: FrameLink?
    /// 画一帧（kelp_window_frame），返回下一帧还要不要画。两条路都经过它；测试换成计数的闭包。
    lazy var drawFrame: (CFTimeInterval) -> Bool = { [unowned self] ts in
        guard let handle = self.handle else { return false }
        defer { self.view.accessibilityText = nil }
        return kelp_window_frame(handle, ts)
    }
    /// tab 状态变了时播报（TABS_CHANGED）。
    let announcer = TabAnnouncer()
    /// 最近一次 SET_IME_RECT，firstRectForCharacterRange 用它回答。
    private(set) var imeRect: NSRect?
    private var keyUpMonitor: Any?
    private var dialogs: DialogPresenter!
    /// 拖 tab 时按下的那一点离窗口左上角多远（TabDrag.swift），拖出窗口时新窗口照它摆。
    var tabGrab: NSSize?
    private(set) weak var runtime: Runtime?
    /// 正在就地改名的输入框和它的编号（BEGIN_INLINE_EDIT）。结束时的回调也清它。
    private var inlineEdit: (id: UInt64, field: InlineField)?
    /// 就地编辑结束了：提交时带文字，取消时 nil（kelp_inline_edit_ended）。测试换成记录的闭包。
    lazy var inlineEditEnded: @MainActor (UInt64, String?) -> Void = { [weak runtime] id, text in
        guard let app = runtime?.app else { return }
        // 文字里有 NUL 时 withCString 会在那里截断；tab 名字里不会有，不另外处理。
        if let text {
            text.withCString { kelp_inline_edit_ended(app, id, $0) }
        } else {
            kelp_inline_edit_ended(app, id, nil)
        }
    }

    /// 用户改了侧栏（Native）：宽度（点）和折叠（kelp_window_sidebar_changed）。测试换成记录的闭包。
    lazy var sidebarChanged: @MainActor (CGFloat, Bool) -> Void = { [unowned self] width, collapsed in
        guard let handle = self.handle else { return }
        kelp_window_sidebar_changed(handle, Float(width), collapsed)
    }

    /// 原生 tab 栏上的操作（Native）：kelp_tab_*。测试换成记录的结构。
    lazy var tabActions = TabActions(
        select: { [unowned self] id in
            guard let handle = self.handle else { return }
            kelp_tab_select(handle, id)
        },
        close: { [unowned self] id in
            guard let handle = self.handle else { return }
            kelp_tab_close(handle, id)
        },
        new: { [unowned self] in
            guard let handle = self.handle else { return }
            kelp_tab_new(handle)
        },
        movePane: { [unowned self] pane, index, from in
            guard let handle = self.handle else { return }
            kelp_pane_move_to_tab(handle, pane, index)
            // 从别的窗口拖来的：焦点跟着 pane 走。Rust 不改 key window（kelp-f6 定）。
            if from !== self.window { self.runtime?.present(self.window) }
        },
        moveTab: { [unowned self] tab, index in
            guard let handle = self.handle else { return }
            // 挪之前按快照看是不是从别的窗口拖来的：是的话焦点跟着 tab 走，和 pane 一样。
            let here = self.chromeController?.tabs.tabs.contains { $0.id == tab } ?? false
            kelp_tab_move_to_window(handle, tab, index)
            if !here { self.runtime?.present(self.window) }
        },
        tabDragBegan: { [unowned self] in self.tabDragBegan(at: $0) },
        tabDragEnded: { [unowned self] in self.tabDragEnded($0, at: $1, dropped: $2) },
        rename: { [unowned self] id, title, prefill in
            guard let handle = self.handle else { return }
            // 文字里有 NUL 时 withCString 会在那里截断；tab 名字里不会有，不另外处理。
            title.withCString { title in
                prefill.withCString { kelp_tab_rename(handle, id, title, $0) }
            }
        },
        contextMenu: { [unowned self] id, view, point in
            guard let handle = self.handle else { return }
            // POPUP_MENU 在这次调用的派发里发（kelp.h），返回以后就用不上了。
            self.menuAnchor = (view, point)
            defer { self.menuAnchor = nil }
            kelp_tab_context_menu(handle, id)
        },
        barContextMenu: { [unowned self] view, point in
            guard let handle = self.handle else { return }
            self.menuAnchor = (view, point)
            defer { self.menuAnchor = nil }
            kelp_tab_bar_context_menu(handle)
        })

    /// 右键菜单弹在哪里（POPUP_MENU 的 anchor 为 SAVED）：调 kelp_tab_context_menu、
    /// kelp_tab_bar_context_menu 期间记下的 view 和点（view 的坐标）。
    private(set) var menuAnchor: (view: NSView, point: NSPoint)?

    /// 弹右键菜单，菜单关掉以后才返回。view 不在显示着的窗口里时不弹：popUp 会进菜单跟踪、真的
    /// 显示出来，测试的窗口都不显示，哪个用例忘了换掉也不会卡住。测试换成记录要弹的菜单和位置。
    lazy var popUp: @MainActor (NSMenu, NSPoint, NSView) -> Void = { menu, point, view in
        guard view.window?.isVisible == true else { return }
        menu.popUp(positioning: nil, at: point, in: view)
    }

    /// 窗口只建不显示：显示由 AppDelegate 在 kelp_window_new 之后做，测试里一直不显示。
    /// runtime 给对话框、右键菜单和就地编辑回报用。
    init(contentSize: NSSize, runtime: Runtime?, chrome: WindowChrome = .drawn) {
        // 透明标题栏、内容铺满：Drawn 时标题栏这一条显示 Rust 画的 tab 栏，Native 时左侧栏铺到
        // 窗口顶边、终端顶到标题栏下面。标题文字隐藏，但标题照样设，Window 菜单和 Mission Control
        // 要用（和 winit 前端一样，kelp-shell.md §2）。
        self.chrome = chrome
        window = NSWindow(
            contentRect: NSRect(origin: .zero, size: contentSize),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered,
            defer: false)
        view = TerminalView(frame: NSRect(origin: .zero, size: contentSize))
        container = TerminalContainer(terminal: view, frame: view.frame)
        super.init()
        self.runtime = runtime
        window.title = "Kelp"
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.tabbingMode = .disallowed
        window.isReleasedWhenClosed = false
        switch chrome {
        case .drawn:
            view.autoresizingMask = [.width, .height]
            window.contentView = container
        case .native:
            let controller = ChromeController(container: container, size: contentSize)
            controller.sidebarChanged = { [unowned self] in self.sidebarChanged($0, $1) }
            // 调用时才取 tabActions：测试建好窗口以后再换。
            controller.tabActions = TabActions(
                select: { [unowned self] in self.tabActions.select($0) },
                close: { [unowned self] in self.tabActions.close($0) },
                new: { [unowned self] in self.tabActions.new() },
                movePane: { [unowned self] in self.tabActions.movePane($0, $1, $2) },
                moveTab: { [unowned self] in self.tabActions.moveTab($0, $1) },
                tabDragBegan: { [unowned self] in self.tabActions.tabDragBegan($0) },
                tabDragEnded: { [unowned self] in self.tabActions.tabDragEnded($0, $1, $2) },
                rename: { [unowned self] in self.tabActions.rename($0, $1, $2) },
                contextMenu: { [unowned self] in self.tabActions.contextMenu($0, $1, $2) },
                barContextMenu: { [unowned self] in self.tabActions.barContextMenu($0, $1) })
            chromeController = controller
            // 先装 toolbar 再定内容尺寸：toolbar 让标题栏变高，内容尺寸照样是 contentSize。
            window.toolbar = controller.toolbar.toolbar
            window.toolbarStyle = ChromeToolbar.style
            window.contentViewController = controller
            window.setContentSize(contentSize)
        }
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
            case .confirmed: kelp_dialog_result(app, id, UInt8(KELP_ANSWER_CONFIRM))
            case .cancelled: kelp_dialog_result(app, id, UInt8(KELP_ANSWER_CANCEL))
            case .ended: kelp_sheet_ended(app, id)
            }
        }
    }

    func attach(_ handle: kelp_window_t) {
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

    /// defaults 里的 KelpDisplayLink，没写时开。启动参数（`-KelpDisplayLink NO`）进来的是字符串，
    /// `as? Bool` 转不过来、落到默认的开（2026-10-23 的测量因此作废），所以用 bool(forKey:)：
    /// 它也认 "NO"、"0"、"false"。
    static func displayLinkSetting(_ defaults: UserDefaults) -> Bool {
        defaults.object(forKey: "KelpDisplayLink") == nil || defaults.bool(forKey: "KelpDisplayLink")
    }

    /// 建 display link：view 的（隐藏时系统不回调）。测试换成 NSScreen 的，窗口不显示也有 vsync。
    static var makeDisplayLink: (NSView, Any, Selector) -> CADisplayLink = {
        $0.displayLink(target: $1, selector: $2)
    }

    /// display link 在跑（等下一个 vsync 画）；nil 是没用 display link。测试用。
    var frameLinkRunning: Bool? { frameLink?.isRunning }

    /// 释放 Rust 的窗口，再关掉 NSWindow。返回后 Rust 不会再发带这个窗口的效果。
    func detach() {
        frameLink?.invalidate()
        frameLink = nil
        if let handle {
            self.handle = nil
            kelp_window_free(handle)
        }
        dialogs.dismissAll()
        announcer.cancel()
        // Rust 那边窗口已经没了，不回报。
        inlineEdit?.field.abandon()
        inlineEdit = nil
        chromeController?.abandonRename()
        if let keyUpMonitor {
            NSEvent.removeMonitor(keyUpMonitor)
            self.keyUpMonitor = nil
        }
        view.input = nil
        window.delegate = nil
        window.close()
    }

    /// 标题栏几何和 view 的尺寸都推给 Rust。窗口显示以后、全屏切换以后调。
    func pushGeometry() {
        if chrome == .native { pushNativeTitlebar(fullscreen: window.styleMask.contains(.fullScreen)) }
        resize(size: view.bounds.size, scale: view.scale)
    }

    /// Native：标题栏不盖在 view 上，几何传 0，只报全屏（菜单的 Enter/Exit Full Screen 按它显示）。
    /// 第一次调用定下网格，所以第一次 resize 之前也要推（kelp.h 的 kelp_window_set_titlebar）。
    private func pushNativeTitlebar(fullscreen: Bool) {
        guard let handle else { return }
        nativeTitlebarPushed = true
        var titlebar = kelp_titlebar_s(
            height: 0, has_buttons: false, fullscreen: fullscreen,
            buttons: kelp_rect_s(x: 0, y: 0, w: 0, h: 0))
        kelp_window_set_titlebar(handle, &titlebar)
    }

    // MARK: TerminalInput

    func key(_ key: KeyFields) {
        guard let handle else { return }
        let send = { (text: UnsafePointer<CChar>?) in
            var key = kelp_key_s(
                action: key.action,
                mods: key.mods,
                consumed_mods: key.consumedMods,
                keycode: key.keycode,
                text: text,
                unshifted_codepoint: key.unshiftedCodepoint,
                composing: key.composing)
            _ = kelp_window_key(handle, &key)
        }
        if let text = key.text {
            text.withCString(send)
        } else {
            send(nil)
        }
    }

    func mouseButton(press: Bool, button: UInt8, mods: UInt32, at point: CGPoint, clickCount: UInt8) {
        guard let handle else { return }
        let state = press ? KELP_MOUSE_PRESS : KELP_MOUSE_RELEASE
        kelp_window_mouse_button(
            handle, UInt8(state.rawValue), button, mods, point.x, point.y, clickCount)
    }

    func mouseMove(at point: CGPoint, mods: UInt32) {
        guard let handle else { return }
        kelp_window_mouse_move(handle, point.x, point.y, mods)
    }

    func mouseExit() {
        guard let handle else { return }
        kelp_window_mouse_exit(handle)
    }

    func scroll(
        at point: CGPoint, dx: Double, dy: Double, precise: Bool, phase: UInt8,
        momentumPhase: UInt8, mods: UInt32
    ) {
        guard let handle else { return }
        let flags = precise ? UInt8(KELP_SCROLL_PRECISE) : 0
        kelp_window_scroll(handle, point.x, point.y, dx, dy, flags, phase, momentumPhase, mods)
    }

    /// 文字里有 NUL 时 withCString 会在那里截断（C 字符串），输入法的文字里不会有，不另外处理。
    func imePreedit(_ text: String?, selected: NSRange) {
        guard let handle else { return }
        let location = UInt64(clamping: selected.location)
        let length = UInt64(clamping: selected.length)
        if let text {
            text.withCString { kelp_window_ime_preedit(handle, $0, location, length) }
        } else {
            kelp_window_ime_preedit(handle, nil, 0, 0)
        }
    }

    func imeCommit(_ text: String) {
        guard let handle else { return }
        text.withCString { kelp_window_ime_commit(handle, $0) }
    }

    func keyBegan() {
        guard let handle else { return }
        kelp_window_key_began(handle)
    }

    func liveResize(_ active: Bool) {
        guard let handle else { return }
        Self.liveResizeC(handle, active)
    }

    /// kelp_window_live_resize。测试换成记录调用的闭包：Rust 那边没有可读回的状态，帧数又会混进
    /// 别的帧。
    static var liveResizeC: (kelp_window_t, Bool) -> Void = kelp_window_live_resize

    var hasSelection: Bool {
        guard let handle else { return false }
        return kelp_window_has_selection(handle)
    }

    func selectionText() -> String? {
        guard let handle else { return nil }
        let text = kelp_window_selection_text(handle)
        defer { kelp_string_free(text) }
        return text.ptr == nil ? nil : Clipboard.string(text)
    }

    func visibleText() -> String {
        guard let handle else { return "" }
        // NULL（正在画，或者没有活动 pane，不是空屏）由 Clipboard.string 给成空串，见协议的注释。
        let text = kelp_window_visible_text(handle)
        defer { kelp_string_free(text) }
        return Clipboard.string(text)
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

    /// kelp_window_drop_files。测试换成读回路径数组的闭包：真库没开 tab 时一律拒收，看不出交了什么。
    static var dropFilesC: (kelp_window_t, Double, Double, UnsafePointer<UnsafePointer<CChar>?>?, Int) -> Bool =
        kelp_window_drop_files

    /// 文字里有 NUL 时 withCString 会在那里截断（C 字符串），拖进来的文字里几乎不会有，不另外处理。
    func dropText(_ text: String, at point: CGPoint) -> Bool {
        guard let handle else { return false }
        return text.withCString { kelp_window_drop_text(handle, point.x, point.y, $0) }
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

    /// Drawn 时先推标题栏几何再推尺寸（kelp.h：set_titlebar 在 resize 之前）；Native 时标题栏只在
    /// 显示后和进出全屏时推（pushGeometry），这里只补第一次。resize 里 Rust 已经画好这一帧，
    /// 和尺寸变化落在同一个 CA 事务里，这里不再调 kelp_window_frame：改尺寸后的一段时间里 Rust 把
    /// layer 的 presentsWithTransaction 打开（kelp-render gpu/layer.rs 的 RESIZE_SYNC），present 同步
    /// 提交进当前事务。
    func resize(size: CGSize, scale: CGFloat) {
        guard let handle else { return }
        switch chrome {
        case .drawn:
            var titlebar = titlebarMetrics()
            kelp_window_set_titlebar(handle, &titlebar)
        case .native:
            if !nativeTitlebarPushed {
                pushNativeTitlebar(fullscreen: window.styleMask.contains(.fullScreen))
            }
        }
        kelp_window_resize(handle, size.width, size.height, scale)
        // 这里也画了一帧，不经过 drawFrame。
        view.accessibilityText = nil
    }

    // MARK: NSWindowDelegate

    func windowDidBecomeKey(_ notification: Notification) {
        if let handle { kelp_window_set_focus(handle, true) }
    }

    func windowDidResignKey(_ notification: Notification) {
        if let handle { kelp_window_set_focus(handle, false) }
    }

    func windowDidChangeOcclusionState(_ notification: Notification) {
        if let handle {
            kelp_window_set_occluded(handle, !window.occlusionState.contains(.visible))
        }
    }

    /// Native：动画一开始就报全屏，透明背景在动画期间已经退回不透明（Rust 的 sync_opacity）。
    /// Drawn 照旧在进去以后报：标题栏几何要等全屏以后才对。
    func windowWillEnterFullScreen(_ notification: Notification) {
        if chrome == .native { pushNativeTitlebar(fullscreen: true) }
    }

    /// 保底：view 的 viewDidEndLiveResize 没到（比如拖动中 view 换了位置）时也告诉 Rust 拖完了，
    /// 网格回到居中。已经告诉过时 Rust 什么也不做。拖侧栏分隔条时 AppKit 也给 view 发 live resize
    /// （【实测】进程内合成的拖动，macos-shell.md 4a-1），不经过这里。
    func windowDidEndLiveResize(_ notification: Notification) { liveResize(false) }

    func windowDidEnterFullScreen(_ notification: Notification) { pushGeometry() }
    func windowDidExitFullScreen(_ notification: Notification) { pushGeometry() }

    /// 失败时不会再有 DidEnter、DidExit：按 styleMask 重推，否则 Native 在 WillEnter 报的全屏一直留着
    /// （背景一直不透明，菜单一直是 Exit Full Screen）。
    func windowDidFailToEnterFullScreen(_ window: NSWindow) { pushGeometry() }
    func windowDidFailToExitFullScreen(_ window: NSWindow) { pushGeometry() }

    /// 关不关由 Rust 决定：有任务在跑时先问，确认后发 CLOSE_WINDOW；是最后一个窗口时发 QUIT。
    func windowShouldClose(_ sender: NSWindow) -> Bool {
        guard let handle else { return true }
        kelp_window_close_requested(handle)
        return false
    }

    // MARK: 窗口效果

    func handle(effect: kelp_effect_s) -> Bool {
        let data = effect.data
        switch kelp_effect_tag_e(rawValue: effect.tag) {
        case KELP_EFFECT_REQUEST_FRAME:
            requestFrame()
        case KELP_EFFECT_SET_TITLE:
            window.title = Clipboard.string(data.string)
        case KELP_EFFECT_TOGGLE_FULLSCREEN:
            // 不显示的窗口不切（测试）：toggleFullScreen 会把它显示出来，再进全屏的 Space。
            if window.isVisible { window.toggleFullScreen(nil) }
        case KELP_EFFECT_SET_MIN_SIZE:
            let size = NSSize(width: data.size.w, height: data.size.h)
            // Native 时只是终端区的：窗口的最小尺寸由 AppKit 按约束合出来（加上侧栏和标题栏）。
            if let chromeController {
                chromeController.setTerminalMinSize(size)
            } else {
                window.contentMinSize = size
            }
        case KELP_EFFECT_SET_APPEARANCE:
            switch kelp_appearance_e(rawValue: UInt32(data.appearance)) {
            case KELP_APPEARANCE_LIGHT: window.appearance = NSAppearance(named: .aqua)
            case KELP_APPEARANCE_DARK: window.appearance = NSAppearance(named: .darkAqua)
            default: window.appearance = nil
            }
        case KELP_EFFECT_SET_BACKGROUND:
            setBackground(data.background)
        case KELP_EFFECT_SET_BACKDROP:
            // has_glass 恒为 false（Backdrop.swift 开头）。
            container.setBlur(data.backdrop.blur)
        case KELP_EFFECT_SET_CURSOR:
            cursor(data.cursor).set()
        case KELP_EFFECT_SET_TOOLTIP:
            view.toolTip = data.string.ptr == nil ? nil : Clipboard.string(data.string)
        case KELP_EFFECT_SET_IME_RECT:
            let r = data.rect
            imeRect = NSRect(x: r.x, y: r.y, width: r.w, height: r.h)
        case KELP_EFFECT_TITLEBAR_PRESS:
            titlebarPress()
        case KELP_EFFECT_SHOW_DIALOG:
            let dialog = data.dialog
            dialogs.show(id: dialog.id, json: Clipboard.data(dialog.json))
        case KELP_EFFECT_DISMISS_DIALOG:
            dialogs.dismiss(id: data.id)
        case KELP_EFFECT_IME_CANCEL:
            view.cancelComposition()
        case KELP_EFFECT_POPUP_MENU:
            let popup = data.popup_menu
            popUpMenu(
                json: Clipboard.data(popup.json), x: popup.x, y: popup.y,
                saved: kelp_menu_anchor_e(rawValue: UInt32(popup.anchor)) == KELP_MENU_ANCHOR_SAVED)
        case KELP_EFFECT_BEGIN_INLINE_EDIT:
            // 指向的结构和里面的 text 只在这次回调期间有效：先拷下来。
            if let edit = data.inline_edit { beginInlineEdit(edit.pointee) }
        case KELP_EFFECT_END_INLINE_EDIT:
            endInlineEdit(id: data.inline_edit_end.id, keep: data.inline_edit_end.keep)
        case KELP_EFFECT_TAB_LAYOUT_CHANGED:
            // 建窗口时（窗口还没显示）不做折叠动画。
            chromeController?.apply(TabLayout(data.tab_layout), animate: window.isVisible)
        case KELP_EFFECT_TABS_CHANGED:
            // 只在回调期间有效：先拷出来。坏的 JSON 留着旧的列表。
            if let snapshot = TabSnapshot(json: Clipboard.data(data.string)) {
                announcer.show(snapshot)
                chromeController?.showTabs(snapshot)
                runtime?.agentTabsChanged()
            }
        case KELP_EFFECT_BEGIN_TAB_RENAME:
            chromeController?.beginRename(data.id)
        case KELP_EFFECT_BEGIN_PANE_DRAG:
            // 指向的结构和 title 只在这次回调期间有效：先拷下来。
            if let drag = data.pane_drag { beginPaneDrag(PaneDrag(drag.pointee)) }
        case KELP_EFFECT_CLOSE_WINDOW:
            runtime?.agentTabsChanged()
            if let runtime { runtime.closeWindow(self) } else { detach() }
        case KELP_EFFECT_AGENT_NOTIFY:
            // title 只在这次回调期间有效：先拷下来。可能带路径、主机名，不写日志。
            let notice = data.agent_notify
            runtime?.notifyAgent(
                tab: notice.tab, kind: AgentNotice.Kind(notice.kind), title: Clipboard.string(notice.title))
        default:
            return false
        }
        return true
    }

    // MARK: 右键菜单和就地改名

    /// 不在派发里弹：popUp 会转嵌套的 run loop，期间 tick 产生的效果（包括 REQUEST_FRAME）要等它
    /// 返回才派发，终端停止刷新（kelp.h 的 POPUP_MENU）。saved：弹在 menuAnchor（原生 tab 栏的
    /// 右键），没有记下的就不弹；否则弹在终端 view 的 (x, y)。
    private func popUpMenu(json: Data, x: Double, y: Double, saved: Bool) {
        let anchor = saved ? menuAnchor : nil
        Runtime.nextTurn { [weak self] in
            guard let self, self.handle != nil, !saved || anchor != nil,
                let menu = ContextMenu(
                    json: json,
                    onSelect: { [weak runtime = self.runtime] id in
                        if let app = runtime?.app { kelp_app_context_command(app, id) }
                    })
            else { return }
            if let anchor {
                self.popUp(menu, anchor.point, anchor.view)
            } else {
                self.popUp(menu, ContextMenu.location(in: self.view, x: x, y: y), self.view)
            }
            // 菜单跟踪期间 view 收不到移动：按指针现在的位置补一次，链接下划线和指针形状才会更新。
            let p = self.view.convert(self.window.mouseLocationOutsideOfEventStream, from: nil)
            self.mouseMove(
                at: CGPoint(x: p.x, y: self.view.bounds.height - p.y),
                mods: KeyTranslation.mods(NSEvent.modifierFlags))
        }
    }

    private func beginInlineEdit(_ edit: kelp_inline_edit_s) {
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
    /// 时窗口非 opaque，背景几乎全透明：完全透明的像素上点击会穿透到下面的窗口（和 kelp-platform
    /// 的 set_window_background 一样）。
    private func setBackground(_ bg: kelp_background_s) {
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
        // Native 时终端上面那条和纯色侧栏不在 Metal 里，按终端的不透明度画。
        chromeController?.setBackground(
            NSColor(
                srgbRed: CGFloat(bg.r) / 255, green: CGFloat(bg.g) / 255,
                blue: CGFloat(bg.b) / 255, alpha: CGFloat(bg.opacity)))
    }

    private func cursor(_ raw: UInt8) -> NSCursor {
        switch kelp_cursor_e(rawValue: UInt32(raw)) {
        case KELP_CURSOR_POINTER: return .pointingHand
        case KELP_CURSOR_COL_RESIZE: return .resizeLeftRight
        case KELP_CURSOR_ROW_RESIZE: return .resizeUpDown
        case KELP_CURSOR_OPEN_HAND: return .openHand
        default: return .arrow
        }
    }

    /// 在 Rust 画的标题栏的拖动区按下了。这时还在 mouseDown 的处理里（kelp_window_mouse_button 的
    /// 派发），NSApp.currentEvent 就是这次按下：双击按系统设置缩放或最小化，否则开始拖窗口。
    ///
    /// 拖动和缩放都放到下一轮、派发之外做：performDrag 可能要跑完整个拖动的 tracking loop 才返回，
    /// 在派发里调的话，拖动期间 Rust 的效果都排在这次派发后面，内容停住；这期间跑到的 QUIT 块
    /// 也会在派发途中释放 app。下一轮在 mouseDown 处理完之后、取下一个事件之前，鼠标还按着。
    private func titlebarPress() {
        guard window.isVisible, !window.styleMask.contains(.fullScreen),
            let event = NSApp.currentEvent,
            event.type == .leftMouseDown,
            event.window === window,
            !event.modifierFlags.contains(.control)
        else { return }
        Runtime.nextTurn { [weak self] in self?.titlebarAction(for: event) }
    }

    private func titlebarAction(for event: NSEvent) {
        if event.clickCount == 2 {
            switch Self.doubleClickAction() {
            case "Minimize": window.miniaturize(nil)
            case "None", "Do Nothing": break
            default: window.zoom(nil)
            }
        } else {
            window.performDrag(with: event)
        }
    }

    /// 系统设置里"连按窗口标题栏"的动作（和 kelp-platform 的 parse_double_click_action 一样）。
    static func doubleClickAction() -> String {
        let defaults = UserDefaults.standard
        if let value = defaults.string(forKey: "AppleActionOnDoubleClick") {
            return value
        }
        return defaults.bool(forKey: "AppleMiniaturizeOnDoubleClick") ? "Minimize" : "Maximize"
    }

    // MARK: 标题栏几何

    /// 标题栏压在内容视图上的部分（和 kelp-platform 的 titlebar_metrics 一样）。点，原点在 view
    /// 左上角。
    func titlebarMetrics() -> kelp_titlebar_s {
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
        return kelp_titlebar_s(
            height: height,
            has_buttons: shown != nil,
            fullscreen: window.styleMask.contains(.fullScreen),
            buttons: kelp_rect_s(
                x: rect.origin.x, y: rect.origin.y, w: rect.width, h: rect.height))
    }

    private func topLeft(_ r: NSRect) -> NSRect {
        NSRect(x: r.minX, y: view.bounds.height - r.maxY, width: r.width, height: r.height)
    }
}
