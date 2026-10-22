// Swift 外壳的入口（docs/design/macos-shell.md §2.1）：NSApplication、AppDelegate、主菜单。
// 会话、tab、PTY、渲染都在 Rust 里，经 kelp-ffi 的 C ABI（crates/kelp-ffi/include/kelp.h）调用。

import AppKit

/// Kelp.app 的 main.swift 只调这一个函数。
public enum KelpMain {
    public static func run() -> Never {
        MainActor.assumeIsolated {
            registerDefaults()
            let app = NSApplication.shared
            let delegate = AppDelegate()
            app.delegate = delegate
            // 一次性的帧测量（kelp-appcore frame_bench）：窗口显示但不抢焦点。
            app.setActivationPolicy(AppDelegate.frameBench ? .accessory : .regular)
            app.mainMenu = MainMenu.make()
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

/// 第 1 阶段的主菜单：只有 Quit。其余快捷键（⌘C、⌘V、⌘T、⌘W……）没有菜单项接，AppKit 把它们
/// 当 keyDown 交给 TerminalView，再经 kelp_window_key 由 Rust 的命令表执行。第 3 阶段按 Rust 给的
/// spec 建完整的菜单。⌘Q 只在这里处理，不交给 Rust（命令表里也有 Quit，会执行两次）。
@MainActor
enum MainMenu {
    static func make() -> NSMenu {
        let main = NSMenu()
        let appItem = NSMenuItem()
        let appMenu = NSMenu(title: "Kelp")
        appMenu.addItem(
            withTitle: "Quit Kelp",
            action: #selector(NSApplication.terminate(_:)),
            keyEquivalent: "q")
        appItem.submenu = appMenu
        main.addItem(appItem)
        return main
    }
}
