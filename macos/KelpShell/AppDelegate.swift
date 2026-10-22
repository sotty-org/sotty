// 启动和退出的顺序（kelp.h 开头和 kelp_window_new 的注释）：
// abi_version → app_new → 系统状态 → window_new（窗口隐藏）→ 显示 → 标题栏几何和尺寸 → app_start。
// 退出时先 kelp_window_free 全部窗口，再 kelp_app_free。

import AppKit
import CKelp

@MainActor
final class AppDelegate: NSObject, NSApplicationDelegate {
    private var runtime: Runtime?
    private var observers: [NSObjectProtocol] = []
    private var appearanceObservation: NSKeyValueObservation?

    /// 设了 KELP_FRAME_BENCH：Rust（frame-stats feature）按时间表合成按键测帧，然后退出。窗口要
    /// 显示（被遮挡就不画），但不激活、不 makeKey，不抢用户正在用的应用的焦点。
    static let frameBench = ProcessInfo.processInfo.environment["KELP_FRAME_BENCH"] != nil

    func applicationDidFinishLaunching(_ notification: Notification) {
        guard kelp_abi_version() == UInt32(KELP_ABI_VERSION) else {
            fail("The app and its core library come from different builds.")
        }
        guard let runtime = Runtime(argvJSON: HostPaths.argvJSON(bundle: .main)) else {
            fail("See the log for details.")
        }
        self.runtime = runtime
        runtime.pushSystemState()
        guard let controller = runtime.openWindow(contentSize: NSSize(width: 1000, height: 640))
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

    /// ⌘Q、Dock 的 Quit、注销都走这里。有任务在跑时 Rust 返回 later，弹确认框后再答复。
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
        if let app = runtime?.app { kelp_app_set_active(app, true) }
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
