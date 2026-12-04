// 启动和退出的顺序（sotty.h 开头和 sotty_window_new 的注释）：
// abi_version → app_new → 菜单（applicationWillFinishLaunching）→ 系统状态 → window_new（窗口隐藏）
// → 显示 → 标题栏几何和尺寸 → app_start。
// 退出时先 sotty_window_free 全部窗口，再 sotty_app_free。

import AppKit
import CSotty

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    private var runtime: Runtime?
    private var observers: [NSObjectProtocol] = []
    private var appearanceObservation: NSKeyValueObservation?
    /// 启动前几步失败的原因，等启动完成再提示（这时还不弹模态的提示框）。
    private var launchFailure: String?
    /// applicationDidFinishLaunching 跑过了。
    private var launched = false
    /// 启动完成前 AppKit 建回的窗口，didFinishLaunching 里推几何。
    private var restored: [TerminalWindowController] = []
    /// 退出时只释放了 Rust 的窗口：NSWindow 留到进程结束，AppKit 还能来要恢复数据
    /// （Runtime.shutdown 的 keepingWindows）。
    private var retiredWindows: [TerminalWindowController] = []
    /// 自己的 CDHash，建 delegate 时就取：读的是可执行文件路径上的签名，包被删以后就取不到了
    /// （BuildIdentity.running）。
    private let ownBuild = BuildIdentity.running()
    /// 普通重启起来的：旧进程写下的窗口（Relaunch.swift）。这次不接 AppKit 的窗口恢复。
    private var relaunched: RelaunchState?
    /// 检查更新（Updater.swift）：发布版装在 Applications 里时才有。
    private var updater: Updater?

    /// 设了 SOTTY_FRAME_BENCH：Rust（frame-stats feature）按时间表合成按键测帧，然后退出。窗口要
    /// 显示（被遮挡就不画），但不激活、不 makeKey，不抢用户正在用的应用的焦点。
    static let frameBench = ProcessInfo.processInfo.environment["SOTTY_FRAME_BENCH"] != nil

    /// 建 app 和主菜单。菜单要在启动完成前设好，Services 和窗口列表才由 AppKit 接上（sotty.h 的
    /// sotty_app_menu_spec）。
    func applicationWillFinishLaunching(_ notification: Notification) {
        // 先读：启动失败也要把文件删掉。
        relaunched = Relaunch.takeAtLaunch()
        guard sotty_abi_version() == UInt32(SOTTY_ABI_VERSION) else {
            launchFailure = "The app and its core library come from different builds."
            return
        }
        let argv = HostPaths.argvJSON(bundle: .main, remoteStore: HostPaths.appRemoteStore)
        guard let runtime = Runtime(argvJSON: argv) else {
            launchFailure = "See the log for details."
            return
        }
        self.runtime = runtime
        // sotty_app_start 之前报一次网络环境（sotty.h），之后变化时再报。
        runtime.watchNetwork()
        // 要在 AppKit 第一次读 NSQuitAlwaysKeepsWindows 之前放（SessionRestore.keepWindowsOnQuit）。
        SessionRestore.keepWindowsOnQuit(runtime.restoreMode, in: .standard)
        // 点通知启动或激活时 delegate 要已经在了：在启动完成前设。
        runtime.notifications.install()
        guard let spec = runtime.menuSpec() else {
            launchFailure = "The core library gave a menu bar Sotty can't read."
            return
        }
        NSApp.mainMenu = MenuBar.make(spec, commands: runtime)
        // 有选区时 Services 里的项可以用（TerminalView.validRequestor）。
        NSApp.registerServicesMenuSendTypes([.string], returnTypes: [])
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        SessionRestore.trace("applicationDidFinishLaunching")
        launched = true
        if let launchFailure { fail(launchFailure) }
        guard let runtime else { return }
        if let relaunched, reopen(relaunched, runtime) {
            self.relaunched = nil
        } else if restored.isEmpty {
            runtime.pushSystemState()
            guard let controller = runtime.openWindow(contentSize: Runtime.defaultContentSize)
            else {
                fail("Sotty couldn't create its window. See the log for details.")
            }
            observeSystem(runtime)
            controller.window.center()
            if Self.frameBench {
                controller.window.orderFrontRegardless()
            } else {
                controller.window.makeKeyAndOrderFront(nil)
                NSApp.activate()
            }
            controller.pushGeometry()
        } else {
            // 恢复的窗口由 AppKit 摆好、显示（frame、顺序、最小化都照上次）。
            observeSystem(runtime)
            for controller in restored { controller.pushGeometry() }
            restored.removeAll()
            NSApp.activate()
        }
        runtime.start()
        watchInstalledBuild(runtime)
    }

    /// 装在 Applications 里时监视自己的包，装了新构建角落里出现重启按钮。开发时从构建目录跑的不监视：
    /// 每次构建都会换。
    private func watchInstalledBuild(_ runtime: Runtime) {
        let bundle = Bundle.main.bundleURL
        guard BuildIdentity.watchable(bundle, home: FileManager.default.homeDirectoryForCurrentUser)
        else { return }
        let version = Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String
        runtime.watchInstalledBuild(bundle: bundle, own: ownBuild, ownVersion: version)
        guard let version else { return }
        updater = Updater.forRunningApp(bundle: bundle, version: version, own: ownBuild) { [weak runtime] in
            runtime?.updateDownloaded($0)
        }
        updater?.start()
    }

    /// AppKit 建回上次的终端窗口（TerminalWindowRestoration）。【文档】在 willFinishLaunching 之后、
    /// didFinishLaunching 之前；之后才来的也接得住：Rust 在第一次 set_titlebar 时开恢复的 tab
    /// （sotty_window_restore）。never、启动失败、测帧时不恢复，照常开一个新窗口。
    func restoreWindow(
        state: NSCoder, completionHandler: @escaping (NSWindow?, (any Error)?) -> Void
    ) {
        SessionRestore.trace("restoreWindow")
        guard let runtime, runtime.restoreMode != .never, !Self.frameBench, relaunched == nil,
            let controller = runtime.restoreWindow(state: state)
        else {
            completionHandler(nil, SessionRestore.declined)
            return
        }
        completionHandler(controller.window, nil)
        if launched {
            controller.pushGeometry()
        } else {
            restored.append(controller)
        }
    }

    /// 窗口的恢复数据用 NSSecureCoding 解（SessionRestore.decode 只要 NSData）。
    func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool { true }

    /// Dock 的 Quit、注销、关机走这里。有任务在跑时 Rust 返回 later，弹确认框后再答复。⌘Q 是菜单
    /// 命令，Rust 问过以后发 QUIT，那时这里返回 now。
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        runtime?.shouldTerminate() ?? .terminateNow
    }

    func applicationWillTerminate(_ notification: Notification) {
        for observer in observers {
            NotificationCenter.default.removeObserver(observer)
            NSWorkspace.shared.notificationCenter.removeObserver(observer)
        }
        observers.removeAll()
        appearanceObservation = nil
        // 普通重启：Rust 释放之前取窗口的恢复数据，释放之后再起新包（sotty.h 的 QUIT_RELAUNCH）。
        let relaunch = runtime?.relaunchRequested == true ? runtime?.relaunchState() : nil
        retiredWindows = runtime?.shutdown(keepingWindows: true) ?? []
        runtime = nil
        // 下载好的新版本在退出时换上：重启的话下面打开的就是新包。
        updater?.install()
        if let relaunch {
            // 等新包起来的这段（最多 5 s）旧窗口先看不见。不 orderOut：那会改 AppKit 存的窗口状态。
            for controller in retiredWindows { controller.window.alphaValue = 0 }
            Relaunch.relaunch(relaunch, bundle: Bundle.main.bundleURL, dir: Relaunch.directory())
        }
    }

    /// 普通重启起来的：照旧进程写下的建回窗口，显示，推几何。一个都没建成时返回 false，照常开默认窗口。
    private func reopen(_ state: RelaunchState, _ runtime: Runtime) -> Bool {
        let reopened = runtime.reopen(state)
        guard !reopened.isEmpty else { return false }
        observeSystem(runtime)
        runtime.showRelaunched(reopened.map { (window: $0.controller.window, geometry: $0.geometry) })
        for item in reopened {
            item.controller.pushGeometry()
            // 新进程的窗口要有自己的恢复数据，下次正常退出时 AppKit 存的是这些。
            item.controller.window.invalidateRestorableState()
        }
        NSApp.activate()
        return true
    }

    func applicationDidBecomeActive(_ notification: Notification) {
        guard let app = runtime?.app else { return }
        sotty_app_set_active(app, true)
        // 没找到双击间隔变化的通知：在系统设置里改完、切回来时重推（sotty.h："启动时和变化时调"）。
        sotty_app_set_double_click_interval(app, NSEvent.doubleClickInterval)
    }

    func applicationDidResignActive(_ notification: Notification) {
        if let app = runtime?.app { sotty_app_set_active(app, false) }
    }

    private func observeSystem(_ runtime: Runtime) {
        appearanceObservation = NSApp.observe(\.effectiveAppearance) { [weak runtime] app, _ in
            MainActor.assumeIsolated {
                if let handle = runtime?.app {
                    sotty_app_set_system_appearance(handle, app.effectiveAppearance.isDark)
                }
            }
        }
        observers.append(
            NSWorkspace.shared.notificationCenter.addObserver(
                forName: NSWorkspace.accessibilityDisplayOptionsDidChangeNotification,
                object: nil, queue: .main
            ) { [weak runtime] _ in
                MainActor.assumeIsolated {
                    if let handle = runtime?.app {
                        sotty_app_set_reduce_motion(
                            handle, NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
                        sotty_app_set_reduce_transparency(
                            handle, NSWorkspace.shared.accessibilityDisplayShouldReduceTransparency)
                    }
                }
            })
    }

    /// 启动失败：说明原因后退出。这时还没有窗口，提示框是 app 模态的。
    private func fail(_ detail: String) -> Never {
        let alert = NSAlert()
        alert.alertStyle = .critical
        alert.messageText = "Sotty couldn't start."
        alert.informativeText = detail
        alert.addButton(withTitle: "Quit")
        alert.runModal()
        exit(1)
    }
}

/// 交给 sotty_app_new 的 argv_json（§3.9）：脚本和命令行工具在 bundle 里的位置。
enum HostPaths {
    /// 配对身份存在哪里（sotty.h 的 remote_store）：Release 存钥匙串；Debug 是 ad-hoc 签名，每次重编
    /// 钥匙串都会弹授权框，存 state 目录里的文件。测试不传，Rust 只放内存。
    static var appRemoteStore: String {
        #if DEBUG
            "file"
        #else
            "keychain"
        #endif
    }

    /// configDir、stateDir 只给测试用：配置和状态文件都落在临时目录，不碰用户的。remoteStore 只有
    /// app 自己传（appRemoteStore）。
    static func argvJSON(
        bundle: Bundle, configDir: URL? = nil, stateDir: URL? = nil, remoteStore: String? = nil
    ) -> String {
        var paths: [String: Any] = [:]
        paths["resources_dir"] = bundle.resourceURL?.path ?? NSNull()
        paths["cli_path"] = bundle.url(forAuxiliaryExecutable: "sotty-cli")?.path ?? NSNull()
        var argv: [String: Any] = ["paths": paths]
        if let configDir { argv["config_dir"] = configDir.path }
        if let stateDir { argv["state_dir"] = stateDir.path }
        if let remoteStore { argv["remote_store"] = remoteStore }
        // 只有字符串、null 和字典，不会失败。
        let data = try! JSONSerialization.data(withJSONObject: argv, options: [.sortedKeys])
        return String(decoding: data, as: UTF8.self)
    }
}
