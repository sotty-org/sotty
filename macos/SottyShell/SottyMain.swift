// Swift 外壳的入口（docs/design/macos-shell.md §2.1）：NSApplication 和 AppDelegate。主菜单由
// AppDelegate 按 Rust 给的 spec 建（MenuBar.swift）。
// 会话、tab、PTY、渲染都在 Rust 里，经 sotty-ffi 的 C ABI（crates/sotty-ffi/include/sotty.h）调用。

import AppKit

/// Sotty.app 的 main.swift 只调这一个函数。
public enum SottyMain {
    public static func run() -> Never {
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

    /// 长按字母时不弹重音字符的选择框，照常连发（终端里要的是连发）。register 只在这个进程的
    /// 内存里，不写用户的偏好设置；用户自己设了的照用户的。
    static func registerDefaults() {
        UserDefaults.standard.register(defaults: ["ApplePressAndHoldEnabled": false])
    }
}
