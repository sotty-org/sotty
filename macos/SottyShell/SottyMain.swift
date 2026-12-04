// Swift 外壳的入口（docs/design/macos-shell.md §2.1）：NSApplication 和 AppDelegate。主菜单由
// AppDelegate 按 Rust 给的 spec 建（MenuBar.swift）。
// 会话、tab、PTY、渲染都在 Rust 里，经 sotty-ffi 的 C ABI（crates/sotty-ffi/include/sotty.h）调用。

import AppKit

/// Sotty.app 的 main.swift 只调这一个函数。
public enum SottyMain {
    public static func run() -> Never {
        if anotherInstanceRunning() {
            FileHandle.standardError.write(Data("Sotty is already running. Its command line tool is sotty-cli.\n".utf8))
            exit(1)
        }
        MainActor.assumeIsolated {
            registerDefaults()
            let app = NSApplication.shared
            let delegate = AppDelegate()
            app.delegate = delegate
            // 一次性的帧测量（sotty-appcore frame_bench）：窗口显示但不抢焦点。
            app.setActivationPolicy(AppDelegate.frameBench ? .accessory : .regular)
            // delegate 是 weak 引用，run() 返回前一直留着它。
            withExtendedLifetime(delegate) {
                app.run()
            }
        }
        exit(0)
    }

    /// 同一个 bundle id 的 Sotty 已经在跑。两个进程共用 AppKit 存的窗口状态，后起的那个让先起的之后存的
    /// 都落不了盘（2026-12-04：在 shell 里跑 Contents/MacOS/sotty，文件名不分大小写，起的是第二个 Sotty；
    /// 之后开的 14 个 tab 升级时没恢复）。Finder、Dock 打开时 LaunchServices 只激活在跑的那个，到不了
    /// 这里。交接和重启时新旧进程本来就并存，带着它们的参数，不算；刚 ⌘Q 又马上打开时等旧的退完，最多 2 秒。
    static func anotherInstanceRunning() -> Bool {
        let arguments = CommandLine.arguments
        guard !arguments.contains(Relaunch.argument), !arguments.contains(HandoffLauncher.argument),
            let id = Bundle.main.bundleIdentifier
        else { return false }
        let me = getpid()
        let deadline = Date().addingTimeInterval(2)
        while NSRunningApplication.runningApplications(withBundleIdentifier: id).contains(where: {
            $0.processIdentifier != me && !$0.isTerminated
        }) {
            guard Date() < deadline else { return true }
            usleep(100_000)
        }
        return false
    }

    /// 长按字母时不弹重音字符的选择框，照常连发（终端里要的是连发）。register 只在这个进程的
    /// 内存里，不写用户的偏好设置；用户自己设了的照用户的。
    static func registerDefaults() {
        UserDefaults.standard.register(defaults: ["ApplePressAndHoldEnabled": false])
    }
}
