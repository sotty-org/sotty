// 设置窗口在 Swift 外壳里的入口（第 5 阶段，docs/design/macos-shell.md §5）：⌘, 的
// OPEN_SETTINGS_WINDOW 到了 Runtime，由这里建窗口、接 kelp_config_*（kelp.h 的"设置窗口"）。
// 窗口和界面是和 kelp-settings-ui 共用的 SettingsModel.swift 等文件。
//
// 每次打开都调 kelp_config_open：Rust 重新读配置、重新探测导入来源。窗口关了调
// kelp_config_close，窗口本身留着（isReleasedWhenClosed 为 false），下次打开再用。

import AppKit
import CKelp

@MainActor
final class SettingsWindowController {
    /// app 在它这里：Runtime shutdown 以后 app 是 nil，迟到的事件不会碰已经释放的 kelp_app_t。
    private weak var runtime: Runtime?
    private(set) var window: NSWindow?
    private(set) var model: SettingsModel?
    /// 在 kelp_config_open 和 kelp_config_close 之间。
    private(set) var isOpen = false
    /// 打开时显示窗口。测试设成 false：只建不显示，不抢焦点。
    var showsWindow = true
    /// 窗口上两个通知观察者的 token，deinit 里注销。
    private var observers: [NSObjectProtocol] = []

    init(runtime: Runtime) {
        self.runtime = runtime
    }

    deinit {
        for observer in observers {
            NotificationCenter.default.removeObserver(observer)
        }
    }

    /// 打开设置窗口；已经开着时重新取状态、带到前面。
    func open() {
        guard let app = runtime?.app else { return }
        let json = kelp_config_open(app)
        defer { kelp_string_free(json) }
        guard json.ptr != nil else { return }
        isOpen = true
        let text = Clipboard.string(json)
        let send: (String) -> Void = { [weak self] event in self?.send(event) }
        if let model {
            model.update(json: text, send: send)
        } else {
            let model = SettingsModel(json: text, send: send)
            let window = makeSettingsWindow(model: model)
            let center = NotificationCenter.default
            // 回到前面时：配置文件可能在编辑器里改过。
            observers.append(
                center.addObserver(
                    forName: NSWindow.didBecomeKeyNotification, object: window, queue: .main
                ) { [weak self] _ in
                    MainActor.assumeIsolated { self?.model?.refresh() }
                })
            // Size 这类输入框失去焦点才提交：⌘W 时先让它当场提交，再丢掉 Rust 那边的状态。
            observers.append(
                center.addObserver(
                    forName: NSWindow.willCloseNotification, object: window, queue: .main
                ) { [weak self] _ in
                    MainActor.assumeIsolated {
                        self?.window?.makeFirstResponder(nil)
                        self?.closed()
                    }
                })
            self.model = model
            self.window = window
        }
        if showsWindow, let window {
            showSettingsWindow(window)
        }
    }

    /// 界面的事件交给 Rust；要刷新时 Rust 给新的状态。窗口关着时 Rust 已经丢了状态，不发。
    private func send(_ event: String) {
        guard isOpen, let app = runtime?.app else { return }
        let json = event.withCString { kelp_config_event(app, $0) }
        defer { kelp_string_free(json) }
        guard json.ptr != nil else { return }
        model?.update(json: Clipboard.string(json))
    }

    private func closed() {
        guard isOpen else { return }
        isOpen = false
        if let app = runtime?.app {
            kelp_config_close(app)
        }
    }

    /// app 要释放了：Rust 那边的状态跟着 app 一起没了，只关窗口。
    func shutdown() {
        isOpen = false
        window?.close()
    }
}
