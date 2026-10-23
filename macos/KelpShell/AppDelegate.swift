// 启动和退出的顺序（kelp.h 开头和 kelp_window_new 的注释）：
// abi_version → app_new → 菜单（applicationWillFinishLaunching）→ 系统状态 → window_new（窗口隐藏）
// → 显示 → 标题栏几何和尺寸 → app_start。
// 退出时先 kelp_window_free 全部窗口，再 kelp_app_free。

import AppKit
import CKelp

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    private var runtime: Runtime?
    private var observers: [NSObjectProtocol] = []
    private var appearanceObservation: NSKeyValueObservation?
    /// 启动前几步失败的原因，等启动完成再提示（这时还不弹模态的提示框）。
    private var launchFailure: String?

    /// 设了 KELP_FRAME_BENCH：Rust（frame-stats feature）按时间表合成按键测帧，然后退出。窗口要
    /// 显示（被遮挡就不画），但不激活、不 makeKey，不抢用户正在用的应用的焦点。
    static let frameBench = ProcessInfo.processInfo.environment["KELP_FRAME_BENCH"] != nil

    /// 建 app 和主菜单。菜单要在启动完成前设好，Services 和窗口列表才由 AppKit 接上（kelp.h 的
    /// kelp_app_menu_spec）。
    func applicationWillFinishLaunching(_ notification: Notification) {
        guard kelp_abi_version() == UInt32(KELP_ABI_VERSION) else {
            launchFailure = "The app and its core library come from different builds."
            return
        }
        guard let runtime = Runtime(argvJSON: HostPaths.argvJSON(bundle: .main)) else {
            launchFailure = "See the log for details."
            return
        }
        self.runtime = runtime
        // 点通知启动或激活时 delegate 要已经在了：在启动完成前设。
        runtime.notifications.install()
        guard let spec = runtime.menuSpec() else {
            launchFailure = "The core library gave a menu bar Kelp can't read."
            return
        }
        NSApp.mainMenu = MenuBar.make(spec, commands: runtime)
        // 有选区时 Services 里的项可以用（TerminalView.validRequestor）。
        NSApp.registerServicesMenuSendTypes([.string], returnTypes: [])
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        if let launchFailure { fail(launchFailure) }
        guard let runtime else { return }
        runtime.pushSystemState()
        guard let controller = runtime.openWindow(contentSize: Runtime.defaultContentSize)
        else {
            fail("Kelp couldn't create its window. See the log for details.")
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
        runtime.start()
    }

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
        runtime?.shutdown()
        runtime = nil
    }

    func applicationDidBecomeActive(_ notification: Notification) {
        guard let app = runtime?.app else { return }
        kelp_app_set_active(app, true)
        // 没找到双击间隔变化的通知：在系统设置里改完、切回来时重推（kelp.h："启动时和变化时调"）。
        kelp_app_set_double_click_interval(app, NSEvent.doubleClickInterval)
    }

    func applicationDidResignActive(_ notification: Notification) {
        if let app = runtime?.app { kelp_app_set_active(app, false) }
    }

    private func observeSystem(_ runtime: Runtime) {
        appearanceObservation = NSApp.observe(\.effectiveAppearance) { [weak runtime] app, _ in
            MainActor.assumeIsolated {
                if let handle = runtime?.app {
                    kelp_app_set_system_appearance(handle, app.effectiveAppearance.isDark)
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
                        kelp_app_set_reduce_motion(
                            handle, NSWorkspace.shared.accessibilityDisplayShouldReduceMotion)
                        kelp_app_set_reduce_transparency(
                            handle, NSWorkspace.shared.accessibilityDisplayShouldReduceTransparency)
                    }
                }
            })
    }

    /// 启动失败：说明原因后退出。这时还没有窗口，提示框是 app 模态的。
    private func fail(_ detail: String) -> Never {
        let alert = NSAlert()
        alert.alertStyle = .critical
        alert.messageText = "Kelp couldn't start."
        alert.informativeText = detail
        alert.addButton(withTitle: "Quit")
        alert.runModal()
        exit(1)
    }
}

/// 交给 kelp_app_new 的 argv_json（§3.9）：脚本和命令行工具在 bundle 里的位置。
enum HostPaths {
    /// configDir、stateDir 只给测试用：配置和状态文件都落在临时目录，不碰用户的。
    static func argvJSON(bundle: Bundle, configDir: URL? = nil, stateDir: URL? = nil) -> String {
        var paths: [String: Any] = [:]
        paths["resources_dir"] = bundle.resourceURL?.path ?? NSNull()
        paths["cli_path"] = bundle.url(forAuxiliaryExecutable: "kelp-cli")?.path ?? NSNull()
        var argv: [String: Any] = ["paths": paths]
        if let configDir { argv["config_dir"] = configDir.path }
        if let stateDir { argv["state_dir"] = stateDir.path }
        // 只有字符串、null 和字典，不会失败。
        let data = try! JSONSerialization.data(withJSONObject: argv, options: [.sortedKeys])
        return String(decoding: data, as: UTF8.self)
    }
}
