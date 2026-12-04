// 持有 sotty_app_t：host 回调、wakeup 和 tick 的 run loop 接线、app 效果的派发
// （docs/design/macos-shell.md §3.2、§3.3、§3.6）。

import AppKit
import CSotty

/// host 回调拿到的 app_ud 指向它。wakeup 可能在任意线程上调，只碰 driver：它在 sotty_app_new
/// 之前设好，之后不变，Rust 的后台线程都是 sotty_app_new 以后才起的。runtime 只在主线程上用。
final class HostContext {
    fileprivate(set) var driver: TickDriver?
    weak var runtime: Runtime?
}

@MainActor
final class Runtime {
    private(set) var app: sotty_app_t?
    let context = HostContext()
    private(set) var windows: [TerminalWindowController] = []
    /// [window] restore，建 app 时读一次（sotty.h：以后改配置下次启动才生效）。
    private(set) var restoreMode = RestoreMode.system
    /// pushSystemState 调过了。恢复窗口可能在 applicationDidFinishLaunching 之前，那时先推。
    private(set) var systemStatePushed = false
    /// 设置窗口（⌘, 的 OPEN_SETTINGS_WINDOW），第一次打开时建。
    private(set) lazy var settings = SettingsWindowController(runtime: self)
    /// Share to iPhone 面板（OPEN_REMOTE_PANEL），第一次打开时建。
    private(set) lazy var remotePanel = RemotePanelController(runtime: self)
    /// QUIT、REPLY_TERMINATE 时调。测试换成记录调用的闭包：真的 terminate 会把 xctest 进程退掉。
    var terminate: @MainActor () -> Void = { NSApp.terminate(nil) }
    /// QUIT_RELAUNCH 来过：applicationWillTerminate 把窗口写进文件、再起新包（Relaunch.swift）。
    private(set) var relaunchRequested = false
    /// 普通重启以后建回来的窗口怎么显示（Relaunch.show）。测试换成记录的闭包：自动测试不显示窗口。
    var showRelaunched: @MainActor ([(window: NSWindow, geometry: HandoffGeometry?)]) -> Void = Relaunch.show
    var replyToTerminate: @MainActor (Bool) -> Void = {
        NSApp.reply(toApplicationShouldTerminate: $0)
    }
    /// 把窗口带到前面、成为 key：NEW_WINDOW 开的窗口建好、摆好以后，pane 从别的窗口拖进来以后
    /// （焦点跟着 pane 走）。测试换成记录调用的闭包：自动测试不弹真窗口。
    var present: @MainActor (NSWindow) -> Void = { $0.makeKeyAndOrderFront(nil) }
    /// 只更新现有菜单的快捷键，不重建系统菜单、不改变焦点。测试换掉，不操作进程主菜单。
    var applyMenuShortcuts: @MainActor (MenuBarSpec) -> Void = { spec in
        guard let menu = NSApp.mainMenu as? SottyMainMenu else { return }
        MenuBar.updateShortcuts(spec, in: menu)
    }
    /// ACTIVATE、REQUEST_ATTENTION、OPEN_TEXT_EDITOR：抢焦点、跳 Dock 图标、打开别的 app。测试换掉
    /// （silenceForTests）。
    var activate: @MainActor () -> Void = { NSApp.activate() }
    var requestAttention: @MainActor () -> Void = { _ = NSApp.requestUserAttention(.informationalRequest) }
    /// 打不开时在主线程上调第二个参数，给的是给用户看的原因。
    var openTextEditor: @MainActor (URL, @escaping @MainActor @Sendable (String) -> Void) -> Void = {
        url, failed in
        #if DEBUG
            if Runtime.fakesEditorFailure(ProcessInfo.processInfo.environment) {
                let error = NSError(
                    domain: "Sotty", code: 1,
                    userInfo: [NSLocalizedDescriptionKey: "SOTTY_FAKE_EDITOR_FAILURE is set."])
                Runtime.openCompletion(url, failed: failed)(nil, error)
                return
            }
        #endif
        let workspace = NSWorkspace.shared
        let done = Runtime.openCompletion(url, failed: failed)
        let configuration = NSWorkspace.OpenConfiguration()
        guard let editor = workspace.urlForApplication(toOpen: .plainText) else {
            workspace.open(url, configuration: configuration, completionHandler: done)
            return
        }
        workspace.open(
            [url], withApplicationAt: editor, configuration: configuration, completionHandler: done)
    }
    /// 手动验证"打不开编辑器"用（macos-shell.md §5.2）：Debug 构建里设了 SOTTY_FAKE_EDITOR_FAILURE=1
    /// 时不打开编辑器，直接报一个假的错误。Release 构建里没有这段，恒为 false；用到这个变量名的
    /// 代码都要在 `#if DEBUG` 里（SettingsTests.testTheFakeEditorFailureIsDebugOnly 读源码核对）。
    nonisolated static func fakesEditorFailure(_ environment: [String: String]) -> Bool {
        #if DEBUG
            return environment["SOTTY_FAKE_EDITOR_FAILURE"] == "1"
        #else
            return false
        #endif
    }
    /// openTextEditor 交给 NSWorkspace 的完成回调（在任意线程上调）：出错时回到主线程调 failed，原因
    /// 是路径加上错误的说明；打开了什么也不做。
    nonisolated static func openCompletion(
        _ url: URL, failed: @escaping @MainActor @Sendable (String) -> Void
    ) -> @Sendable (NSRunningApplication?, (any Error)?) -> Void {
        { _, error in
            guard let error else { return }
            let reason = "\(url.path): \(error.localizedDescription)"
            DispatchQueue.main.async { failed(reason) }
        }
    }
    /// agent 和终端程序的系统通知（AgentNotifications.swift）。点通知走 openNotice。
    let notifications = AgentNotifications()
    /// 正在拖 pane 或 tab 的窗口：拖动结束前留着它（PaneDrag.swift 的 beginPaneDrag、TabDrag.swift
    /// 的 tabDragBegan）。
    var dragSource: TerminalWindowController?
    /// 拖出窗口的 tab 开的新窗口摆在哪（屏幕坐标的 frame）：只在 sotty_tab_move_to_new_window 这次
    /// 调用里设着（TabDrag.swift），NEW_WINDOW 在调用里同步派发，带着它到下一轮建窗口。
    var newWindowFrame: NSRect?
    /// sotty_window_new。测试换成返回 NULL 的，走建窗口失败那条路。
    static var windowNew:
        (sotty_app_t, UnsafePointer<sotty_window_config_s>, UnsafeMutableRawPointer) -> sotty_window_t? = {
            sotty_window_new($0, $1, $2)
        }
    /// 窗口内容区的默认尺寸：启动时的第一个窗口和 NEW_WINDOW 开的窗口。
    static let defaultContentSize = NSSize(width: 1000, height: 640)

    /// 忘了 shutdown 就释放的话，Rust 的后台线程之后调 wakeup 会碰到已经释放的 HostContext。
    deinit {
        let freed = app == nil
        assert(freed, "Runtime released without shutdown()")
    }

    /// 建 app。sotty_app_new 失败时返回 nil（原因 Rust 写进日志）。ABI 版本由调用方先比过。
    init?(argvJSON: String) {
        context.driver = TickDriver { [weak self] in
            MainActor.assumeIsolated { self?.tick() }
        }
        context.runtime = self
        notifications.open = { [weak self] in self?.openNotice(tab: $0) }

        var host = Self.host
        let app = argvJSON.withCString { argv in
            sotty_app_new(&host, Unmanaged.passUnretained(context).toOpaque(), argv)
        }
        guard let app else {
            invalidate()
            return nil
        }
        self.app = app
        restoreMode = RestoreMode(sotty_app_restore_mode(app))
    }

    /// 系统状态里 Rust 要的几项。第一次要在建窗口之前调（sotty.h：建窗口时按明暗选主题）。
    func pushSystemState() {
        guard let app else { return }
        systemStatePushed = true
        sotty_app_set_system_appearance(app, NSApp.effectiveAppearance.isDark)
        sotty_app_set_double_click_interval(app, NSEvent.doubleClickInterval)
        sotty_app_set_reduce_motion(app, NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
        sotty_app_set_reduce_transparency(
            app, NSWorkspace.shared.accessibilityDisplayShouldReduceTransparency)
        sotty_app_set_active(app, NSApp.isActive)
    }

    /// 建窗口和它的渲染器，窗口还隐藏着。sotty_window_new 返回前已经派发了外观和背景色。seed 是
    /// NEW_WINDOW 带来的，Swift 自己开的窗口是 0。失败时关掉 NSWindow，返回 nil（原因 Rust 写进
    /// 日志，seed 也由 Rust 丢掉）。
    func openWindow(contentSize: NSSize, seed: UInt64 = 0) -> TerminalWindowController? {
        guard let app else { return nil }
        let controller = TerminalWindowController(
            contentSize: contentSize, runtime: self)
        controller.window.identifier = SessionRestore.windowIdentifier
        controller.window.restorationClass = TerminalWindowRestoration.self
        controller.window.isRestorable = restoreMode != .never
        let view = controller.view
        var config = sotty_window_config_s(
            surface_kind: UInt32(SOTTY_SURFACE_CA_METAL_LAYER.rawValue),
            surface: Unmanaged.passUnretained(view.metalLayer).toOpaque(),
            width: view.bounds.width,
            height: view.bounds.height,
            scale: view.scale,
            seed: seed)
        // 先放进列表：sotty_window_new 里就会派发带这个 win_ud 的效果。
        windows.append(controller)
        guard
            let handle = Self.windowNew(
                app, &config, Unmanaged.passUnretained(controller).toOpaque())
        else {
            windows.removeAll { $0 === controller }
            controller.detach()
            return nil
        }
        controller.attach(handle)
        return controller
    }

    /// NEW_WINDOW，在下一轮 run loop：照第一个窗口的顺序建（AppDelegate），错开摆在 key 终端窗口
    /// （没有时是最后一个）的右下方，显示，推标题栏几何和尺寸。Rust 在第一次 set_titlebar 时按
    /// seed 开 tab，不再调 sotty_app_start。拖出窗口的 tab 开的窗口带着 frame，摆在那里，不错开。
    func openNewWindow(seed: UInt64, frame: NSRect? = nil) {
        // openWindow 里还有一层判断；这一层是提前返回，app 已经 shutdown 时不去算错开的来源。
        guard app != nil else { return }
        let from = (keyTerminal() ?? windows.last)?.window
        guard let controller = openWindow(contentSize: Self.defaultContentSize, seed: seed) else {
            NSLog("Sotty: couldn't open a new window")
            return
        }
        let window = controller.window
        if let frame {
            window.setFrame(frame, display: false)
        } else if let from {
            // 先放在 from 的左上角，再错开一格（第二次也把窗口挪回可见的屏幕里）。
            let next = window.cascadeTopLeft(from: NSPoint(x: from.frame.minX, y: from.frame.maxY))
            window.cascadeTopLeft(from: next)
        } else {
            window.center()
        }
        present(window)
        controller.pushGeometry()
    }

    /// 系统交回来的窗口（AppDelegate.restoreWindow）：建窗口，把存下的字节交给 Rust，Rust 按它开
    /// tab（在 sotty_app_start 或第一次 set_titlebar 时）。字节没有或者 Rust 不用时，窗口照常开
    /// 一个 tab。窗口还隐藏着，frame 和显示由 AppKit 恢复。
    func restoreWindow(state: NSCoder) -> TerminalWindowController? {
        if !systemStatePushed { pushSystemState() }
        guard let controller = openWindow(contentSize: Self.defaultContentSize) else { return nil }
        if let handle = controller.handle, let bytes = SessionRestore.decode(state) {
            // 数据里有路径和用户写的标题，不打日志；Rust 不用时原因写在它的 debug 日志里。
            _ = restoreBytes(handle, bytes)
        }
        return controller
    }

    /// sotty_window_restore。测试换成记录交了什么的闭包。
    var restoreBytes: @MainActor (sotty_window_t, Data) -> Bool = { handle, bytes in
        bytes.withUnsafeBytes {
            sotty_window_restore(handle, $0.bindMemory(to: UInt8.self).baseAddress, $0.count)
        }
    }

    /// CLOSE_WINDOW（已经问过了）：先 sotty_window_free 再关 NSWindow（detach），从列表里拿掉。
    /// 可能在别的窗口的调用里派发，照样当场关（sotty.h）。
    func closeWindow(_ controller: TerminalWindowController) {
        controller.detach()
        windows.removeAll { $0 === controller }
    }

    /// 第一个窗口显示出来、推过标题栏几何之后调一次：开第一个 tab 等。
    func start() {
        guard let app else { return }
        sotty_app_start(app)
    }

    /// tick 跑过的次数。测试用来等 Rust 安静下来、数空闲时醒了几次。
    private(set) var ticks = 0

    func tick() {
        guard let app else { return }
        ticks += 1
        var delay = 0.0
        let again = sotty_app_tick(app, &delay)
        context.driver?.schedule(after: again ? delay : nil)
    }

    /// 释放全部窗口和 app。之后不会再有回调（后台线程上可能还有一个 clipboard_read_png，它不碰 app）。
    /// 退出时 keepingWindows：只释放 Rust 的窗口，NSWindow 不关、返回它们的 controller，由调用的
    /// 一方留到进程结束。关窗口在 AppKit 看来是用户关的，会丢掉这个窗口的恢复数据；之后再编码时
    /// controller 交最后一份字节（willEncodeRestorableState）。
    @discardableResult
    func shutdown(keepingWindows: Bool = false) -> [TerminalWindowController] {
        installedWatcher?.stop()
        installedWatcher = nil
        networkWatcher?.stop()
        networkWatcher = nil
        settings.shutdown()
        remotePanel.shutdown()
        dragSource = nil
        for window in windows {
            window.detach(closing: !keepingWindows)
        }
        let released = windows
        windows.removeAll()
        if let app {
            sotty_app_free(app)
            self.app = nil
        }
        invalidate()
        return keepingWindows ? released : []
    }

    private func invalidate() {
        context.driver?.invalidate()
    }

    // MARK: 装了新版本

    /// 监视磁盘上的包（InstalledBuild.swift）。
    private var installedWatcher: InstalledBuildWatcher?

    /// sotty_app_set_installed_version。测试换成记录的闭包。SAME 时 version 传 NULL（sotty.h）。
    var setInstalledVersion: @MainActor (sotty_app_t, InstalledBuild) -> Void = { app, build in
        guard build.change != .same, let version = build.version else {
            sotty_app_set_installed_version(app, nil, build.change.rawValue)
            return
        }
        version.withCString { sotty_app_set_installed_version(app, $0, build.change.rawValue) }
    }

    /// 开始监视 bundle 上的包，换了就告诉 Rust（角落的重启按钮）。own 是启动时取的自己的 CDHash，
    /// 取不到时不监视：说不出换没换。已经在监视、目录打不开时也返回 false。
    @discardableResult
    func watchInstalledBuild(
        bundle: URL, own: Data?, ownVersion: String?, settle: TimeInterval = 1
    ) -> Bool {
        guard let own, installedWatcher == nil, app != nil else { return false }
        // 在主队列上报（InstalledBuildWatcher 的默认队列）。
        let watcher = InstalledBuildWatcher(bundle: bundle, own: own, ownVersion: ownVersion, settle: settle) {
            [weak self] build in
            MainActor.assumeIsolated {
                self?.installed = build
                self?.reportUpdate()
            }
        }
        guard watcher.start() else { return false }
        installedWatcher = watcher
        return true
    }

    /// 磁盘上的包换了没有（监视器报的），和下载好的新版本（Updater）。两个都有时报磁盘上的：点了马上能用。
    private var installed = InstalledBuild.same
    private var downloaded: String?
    private var reported = InstalledBuild.same

    /// Updater 下载好了这个版本；nil 是之前报的不能用了。
    func updateDownloaded(_ version: String?) {
        downloaded = version
        reportUpdate()
    }

    private func reportUpdate() {
        let now = installed.change != .same
            ? installed : downloaded.map { InstalledBuild(change: .downloaded, version: $0) } ?? .same
        guard now != reported, let app else { return }
        reported = now
        setInstalledVersion(app, now)
    }

    // MARK: 网络环境

    /// SCDynamicStore 和 NWPathMonitor（NetworkEnvironment.swift）。
    private var networkWatcher: NetworkWatcher?

    /// sotty_app_set_network。测试换成记录的闭包。
    var setNetwork: @MainActor (sotty_app_t, String) -> Void = { app, json in
        json.withCString { sotty_app_set_network(app, $0) }
    }
    /// 读现在的网络环境。nil 时读系统的；测试换成固定的值，不读本机的主机名。
    var readNetwork: (@MainActor () -> NetworkEnvironment)?

    /// 把现在的网络环境报给 Rust：启动时（sotty_app_start 之前）、变化时、面板到前面时。
    func pushNetwork() {
        guard let app else { return }
        let environment = readNetwork?() ?? NetworkEnvironment.read(networkWatcher?.store)
        setNetwork(app, environment.json)
    }

    /// 开始监听网络环境，先报一次现在的。已经在监听时什么也不做。
    func watchNetwork() {
        guard app != nil, networkWatcher == nil else { return }
        let watcher = NetworkWatcher { [weak self] in self?.pushNetwork() }
        if !watcher.start() {
            NSLog("Sotty: couldn't watch the network configuration")
        }
        networkWatcher = watcher
        pushNetwork()
    }

    // MARK: 菜单

    /// 菜单栏的 JSON（sotty_app_menu_spec）。解不开时返回 nil。
    func menuSpec() -> MenuBarSpec? {
        guard let app else { return nil }
        let json = sotty_app_menu_spec(app)
        defer { sotty_string_free(json) }
        return MenuBarSpec(json: Clipboard.data(json))
    }

    /// 菜单命令作用的终端窗口：key window，终端窗口上挂的 sheet 算它的。key window 是别的窗口
    /// （设置窗口、About），或者没有 key window（app 不在前台时点菜单栏）时是 nil，命令走 app
    /// （sotty.h 的 sotty_app_command）。
    func keyTerminal() -> TerminalWindowController? {
        Self.terminal(for: MenuKeys.keyWindow(), in: windows)
    }

    static func terminal(
        for key: NSWindow?, in windows: [TerminalWindowController]
    ) -> TerminalWindowController? {
        guard let key else { return nil }
        let owner = key.sheetParent ?? key
        return windows.first { $0.window === owner }
    }

    // MARK: app 效果

    func handle(appEffect effect: sotty_effect_s) -> Bool {
        switch sotty_effect_tag_e(rawValue: effect.tag) {
        case SOTTY_EFFECT_QUIT:
            // 不在派发途中退出：applicationWillTerminate 里的 sotty_app_free 不能在派发循环里调。
            // 这时 sotty_app_should_terminate 返回 NOW，不会再问。
            Self.nextTurn(terminate)
        case SOTTY_EFFECT_QUIT_RELAUNCH:
            // 和 QUIT 一样已经问过了，下一轮退出；退出的最后再起新包。
            relaunchRequested = true
            Self.nextTurn(terminate)
        case SOTTY_EFFECT_REPLY_TERMINATE:
            // 答复 applicationShouldTerminate 返回的 later。ok 时 AppKit 接着调
            // applicationWillTerminate，同样不能在派发途中。
            let ok = effect.data.ok
            let reply = replyToTerminate
            Self.nextTurn { reply(ok) }
        case SOTTY_EFFECT_ACTIVATE:
            activate()
        case SOTTY_EFFECT_DOCK_BADGE:
            let label = effect.data.string.ptr == nil ? nil : Clipboard.string(effect.data.string)
            NSApp.dockTile.badgeLabel = label
        case SOTTY_EFFECT_REQUEST_ATTENTION:
            // 只跳一次。app 在前台时系统什么也不做。
            requestAttention()
        case SOTTY_EFFECT_OPEN_TEXT_EDITOR:
            openInTextEditor(effect.data.string)
        case SOTTY_EFFECT_SETTINGS_FAILED:
            // 原因里可能有路径，不写进日志。
            NSLog("Sotty: couldn't open the settings file")
            settingsFailed(Clipboard.string(effect.data.string))
        case SOTTY_EFFECT_OPEN_SETTINGS_WINDOW:
            settings.open()
        case SOTTY_EFFECT_OPEN_REMOTE_PANEL:
            remotePanel.open()
        case SOTTY_EFFECT_REMOTE_STATE:
            // 带配对 token：不写日志。
            remotePanel.update(effect.data.string)
        case SOTTY_EFFECT_SHORTCUTS_CHANGED:
            if let spec = menuSpec() { applyMenuShortcuts(spec) }
            settings.refreshIfOpen()
        case SOTTY_EFFECT_NEW_WINDOW:
            // 不在派发途中建：派发中调回 sotty_window_new 时外观效果要等它返回以后才发（sotty.h）。
            let seed = effect.data.id
            let frame = newWindowFrame
            Self.nextTurn { [weak self] in self?.openNewWindow(seed: seed, frame: frame) }
        default:
            return false
        }
        return true
    }

    /// 在主 run loop 的下一轮做，任何 common mode 下都会跑：applicationShouldTerminate 返回 later
    /// 以后 AppKit 在 modalPanel mode 里等答复（§3.2）。
    nonisolated static func nextTurn(_ body: @escaping @MainActor () -> Void) {
        let runLoop = CFRunLoopGetMain()
        CFRunLoopPerformBlock(runLoop, CFRunLoopMode.commonModes.rawValue) {
            MainActor.assumeIsolated(body)
        }
        CFRunLoopWakeUp(runLoop)
    }

    /// applicationShouldTerminate 的答复（sotty_app_should_terminate）。LATER 之后 Rust 用
    /// REPLY_TERMINATE 答复。
    func shouldTerminate() -> NSApplication.TerminateReply {
        guard let app else { return .terminateNow }
        switch sotty_terminate_e(rawValue: UInt32(sotty_app_should_terminate(app))) {
        case SOTTY_TERMINATE_CANCEL: return .terminateCancel
        case SOTTY_TERMINATE_LATER: return .terminateLater
        default: return .terminateNow
        }
    }

    // MARK: agent 通知

    /// agent 等人或做完了（AGENT_NOTIFY，Rust 已经按 attention 规则判断过）：发系统通知。
    func notifyAgent(tab: UInt64, kind: AgentNotice.Kind, title: String) {
        notifications.post(AgentNotice(tab: tab, kind: kind, title: title))
    }

    /// 点了通知：Sotty 到前台；到各个窗口的 tab 列表里找那个 tab 现在在哪（可能挪过窗口），切过去，
    /// 把窗口带到前面。找不到（tab 关了）时只到前台。
    func openNotice(tab: UInt64) {
        activate()
        let holder = windows.first { controller in
            controller.tabs.tabs.contains { $0.id == tab }
        }
        guard let controller = holder, let handle = controller.handle else { return }
        sotty_tab_select(handle, tab)
        present(controller.window)
    }

    /// 某个窗口的 tab 列表变了（TABS_CHANGED），或者窗口要关了（CLOSE_WINDOW：关掉窗口里最后一个
    /// tab 时只发它）：下一轮清掉已经关了的 tab 的通知。等到下一轮，是因为
    /// tab 挪到别的窗口时，两个窗口的 TABS_CHANGED 一前一后，中间它哪个窗口都不在。拖出来开新窗口
    /// 时通知也留着（【实测】RuntimeTests.testNoticesFollowTheirTab：检查的时候它一直在某个窗口的列表里）。
    func agentTabsChanged() {
        guard !notifications.posted.isEmpty, !noticeCheckQueued else { return }
        noticeCheckQueued = true
        Self.nextTurn { [weak self] in self?.clearClosedNotices() }
    }

    private var noticeCheckQueued = false

    /// 清掉不在任何窗口里的 tab 的通知。
    private func clearClosedNotices() {
        noticeCheckQueued = false
        var open = Set<UInt64>()
        for controller in windows {
            open.formUnion(controller.tabs.tabs.map(\.id))
        }
        notifications.clear(notifications.posted.subtracting(open))
    }

    /// 用默认的文本编辑器打开（和 `open -t` 一样）。路径是文件系统的字节。打不开时照
    /// settingsFailed 提示。
    private func openInTextEditor(_ path: sotty_string_s) {
        guard let ptr = path.ptr, path.len > 0 else { return }
        let url = ptr.withMemoryRebound(to: CChar.self, capacity: path.len) {
            URL(
                fileURLWithFileSystemRepresentation: $0, isDirectory: false, relativeTo: nil)
        }
        openTextEditor(url) { [weak self] reason in
            NSLog("Sotty: couldn't open the settings file in a text editor")
            self?.settingsFailed(reason)
        }
    }

    /// Open Settings File 失败了：编辑器打不开，或者 Rust 写不了模板（SETTINGS_FAILED）。提示 "Sotty
    /// couldn't open the settings file."，正文是原因：Settings 窗口显示着时弹在它上面
    /// （SettingsWindowController.showOpenFailure）；没显示时经 sotty_app_settings_failed 交给 Rust，
    /// 下一次 tick 弹在 key 的终端窗口上，没有时弹在第一个没在关的终端窗口上，一个都没有时等下一个
    /// 窗口出来。app 已经释放时什么也不做。
    private func settingsFailed(_ reason: String) {
        guard let app else { return }
        if settings.showOpenFailure(reason) { return }
        reason.withCString { sotty_app_settings_failed(app, $0) }
    }

    // MARK: host 回调

    /// C 回调表。闭包都不捕获上下文；能在任意线程调的几个不碰 app 对象。
    nonisolated static let host = sotty_host_s(
        wakeup: { ud in
            guard let ud else { return }
            Unmanaged<HostContext>.fromOpaque(ud).takeUnretainedValue().driver?.signal()
        },
        effect: { ud, winUd, effect in
            guard let ud, let effect else { return false }
            return MainActor.assumeIsolated {
                if let winUd {
                    let window = Unmanaged<TerminalWindowController>.fromOpaque(winUd)
                        .takeUnretainedValue()
                    return window.handle(effect: effect.pointee)
                }
                let context = Unmanaged<HostContext>.fromOpaque(ud).takeUnretainedValue()
                return context.runtime?.handle(appEffect: effect.pointee) ?? false
            }
        },
        clipboard_snapshot: { _ in Clipboard.snapshot(Clipboard.host) },
        clipboard_read_text: { _ in Clipboard.readText(Clipboard.host) },
        clipboard_read_file_urls: { _ in Clipboard.readFileURLs(Clipboard.host) },
        clipboard_read_png: { _, refused in Clipboard.readPNG(Clipboard.host, refused: refused) },
        free_string: { _, s in Clipboard.free(s) },
        clipboard_write: { _, text in Clipboard.write(Clipboard.host, text: text) })
}

extension Runtime: MenuCommands {
    func perform(_ id: UInt32, isRepeat: Bool) {
        guard let app else { return }
        // 已经 detach 的窗口（关窗途中）当成不是终端窗口：命令走 app。
        if let handle = keyTerminal()?.handle {
            _ = sotty_window_command(handle, id, isRepeat)
            return
        }
        let reply = sotty_app_command(app, id, isRepeat, false)
        if sotty_command_e(rawValue: UInt32(reply)) == SOTTY_COMMAND_CLOSE_KEY_WINDOW {
            // ⌘W 关在前面的那个窗口（设置窗口、About）。
            MenuKeys.keyWindow()?.performClose(nil)
        }
    }

    func validate(_ id: UInt32) -> (enabled: Bool, title: String?, checked: Bool) {
        guard let app else { return (false, nil, false) }
        var title = sotty_string_s(ptr: nil, len: 0)
        var checked = false
        let enabled: Bool
        if let handle = keyTerminal()?.handle {
            enabled = sotty_window_validate_command(handle, id, &title, &checked)
        } else {
            enabled = sotty_app_validate_command(app, id, false, &title, &checked)
        }
        // 借用的，只到下一次调 sotty_* 之前有效：当场拷下来，不 sotty_string_free。
        return (enabled, title.ptr == nil ? nil : Clipboard.string(title), checked)
    }
}

extension NSAppearance {
    var isDark: Bool {
        bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
    }
}
