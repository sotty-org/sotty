// 会话恢复（docs/design/session-restore.md，sotty.h 的 sotty_window_restore）：每个终端窗口的 tab、
// pane 由 Rust 编成一段字节，Swift 原样存进窗口的可恢复状态，存在哪里、什么时候写盘、窗口的 frame
// 都交给 AppKit。恢复时 AppKit 按 restorationClass 建回窗口，再把那段字节交回 Rust。

import AppKit
import CSotty

/// [window] restore（sotty_restore_e）。不认识的值当 system，和 Rust 一样。
enum RestoreMode: Equatable {
    case system, never, always

    init(_ raw: UInt8) {
        switch UInt32(raw) {
        case SOTTY_RESTORE_NEVER.rawValue: self = .never
        case SOTTY_RESTORE_ALWAYS.rawValue: self = .always
        default: self = .system
        }
    }
}

enum SessionRestore {
    /// 窗口可恢复状态里放 Rust 那段字节的键。
    static let stateKey = "sotty.session"
    /// 终端窗口的 identifier，restoreWindow 用它认出是终端窗口。
    static let windowIdentifier = NSUserInterfaceItemIdentifier("sotty.terminal")
    static let quitKeepsWindowsKey = "NSQuitAlwaysKeepsWindows"

    /// always：正常退出以后也恢复，不管系统设置里"退出应用时关闭窗口"那一项。AppKit 经
    /// UserDefaults 读 NSQuitAlwaysKeepsWindows，第一次读到以后就缓存，所以要在它第一次读之前放：
    /// applicationWillFinishLaunching 一开始（【实测】先读一次再放就不生效）。放在参数域，和启动参数
    /// `-NSQuitAlwaysKeepsWindows YES` 一样：只在这个进程的内存里，不写偏好文件；优先级高过全局域，
    /// 用户在系统设置里改过那一项（全局域里就有这个键）也照样生效。参数域里原有的键都留着。
    static func keepWindowsOnQuit(_ mode: RestoreMode, in defaults: UserDefaults) {
        guard mode == .always else { return }
        var arguments = defaults.volatileDomain(forName: UserDefaults.argumentDomain)
        arguments[quitKeepsWindowsKey] = true
        defaults.setVolatileDomain(arguments, forName: UserDefaults.argumentDomain)
    }

    /// 不恢复这个窗口时交给 completionHandler 的错误（never、启动没成功）。
    static var declined: NSError { NSError(domain: "Sotty", code: 2) }

    /// 存进 coder 的那段字节；没有时 nil。
    static func decode(_ state: NSCoder) -> Data? {
        state.decodeObject(of: NSData.self, forKey: stateKey) as Data?
    }

    /// Debug 版记恢复的几步谁先谁后（restoreWindow 是不是在 didFinishLaunching 之前），只记事件名，
    /// 不记数据。手动核对时看（session-restore.md §9）。
    static func trace(_ event: StaticString) {
        #if DEBUG
            NSLog("Sotty restore: %@", "\(event)")
        #endif
    }
}

/// 终端窗口的 restorationClass。AppKit 在启动时调它建回窗口，交给 AppDelegate.restoreWindow。
final class TerminalWindowRestoration: NSObject, NSWindowRestoration {
    static func restoreWindow(
        withIdentifier identifier: NSUserInterfaceItemIdentifier, state: NSCoder,
        completionHandler: @escaping (NSWindow?, (any Error)?) -> Void
    ) {
        MainActor.assumeIsolated {
            guard identifier == SessionRestore.windowIdentifier,
                let delegate = NSApp.delegate as? AppDelegate
            else {
                completionHandler(nil, SessionRestore.declined)
                return
            }
            delegate.restoreWindow(state: state, completionHandler: completionHandler)
        }
    }
}
