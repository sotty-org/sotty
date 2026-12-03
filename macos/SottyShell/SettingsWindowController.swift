// 设置窗口在 Swift 外壳里的入口（第 5 阶段，docs/design/macos-shell.md §5）：⌘, 的
// OPEN_SETTINGS_WINDOW 到了 Runtime，由这里建窗口、接 sotty_config_*（sotty.h 的"设置窗口"）。
// 窗口和界面在 SettingsModel.swift 等文件里。
//
// 每次打开都调 sotty_config_open：Rust 重新读配置、重新探测导入来源。窗口关了调
// sotty_config_close，窗口本身留着（isReleasedWhenClosed 为 false），下次打开再用。

import AppKit
import CSotty

@MainActor
final class SettingsWindowController {
    /// app 在它这里：Runtime shutdown 以后 app 是 nil，迟到的事件不会碰已经释放的 sotty_app_t。
    private weak var runtime: Runtime?
    private(set) var window: NSWindow?
    private(set) var model: SettingsModel?
    /// 在 sotty_config_open 和 sotty_config_close 之间。
    private(set) var isOpen = false
    /// 打开时显示窗口。测试设成 false：只建不显示，不抢焦点。
    var showsWindow = true
    /// Settings 窗口上的提示框（打不开配置文件、快捷键冲突、Restore All 的确认）挂成 sheet，用户点了
    /// 哪个按钮交给最后一个参数。测试换成记录调用的闭包：不挂真的 sheet。
    var presentAlert: @MainActor (NSAlert, NSWindow, @escaping (NSApplication.ModalResponse) -> Void)
        -> Void = { alert, window, done in
            alert.beginSheetModal(for: window, completionHandler: done)
        }
    /// 窗口是不是显示着（最小化的窗口 isVisible 是 false）、上面有没有挂着 sheet（例如 Import 页
    /// Choose File 的面板）。测试的窗口不显示，换成给定的值。
    var windowState: @MainActor (NSWindow) -> (visible: Bool, hasSheet: Bool) = {
        ($0.isVisible, $0.attachedSheet != nil)
    }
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
        let json = sotty_config_open(app)
        defer { sotty_string_free(json) }
        guard json.ptr != nil else { return }
        isOpen = true
        let text = Clipboard.string(json)
        let send: (String) -> Void = { [weak self] event in self?.send(event) }
        if let model {
            // config_open 重建 Rust 设置事务，旧候选不能复用新事务的 revision。
            model.cancelShortcut()
            model.update(json: text, send: send)
        } else {
            let model = SettingsModel(json: text, send: send)
            model.shortcutKey = { event in
                guard let key = KeyTranslation.fields(for: event) else { return nil }
                var fields: [String: Any] = ["action": key.action, "mods": key.mods,
                    "consumed_mods": key.consumedMods, "keycode": key.keycode,
                    "unshifted_codepoint": key.unshiftedCodepoint, "composing": key.composing]
                if let text = key.text { fields["text"] = text }
                return fields
            }
            // 快捷键页要确认的事：窗口显示着、没挂别的 sheet 时弹在窗口上；否则当作取消，不写盘。
            model.presentAlert = { [weak self] alert, done in
                guard let self, self.isOpen, let window = self.window else { return done(false) }
                let state = self.windowState(window)
                guard state.visible, !state.hasSheet else { return done(false) }
                let panel = alert.makeAlert()
                let monitor = alert.cancelIsDefault
                    ? NSEvent.addLocalMonitorForEvents(matching: .keyDown) { event in
                        // 本地监视器在主线程上调。
                        let consumed = MainActor.assumeIsolated {
                            alert.escapeCancels(event, window: event.window, in: panel) == nil
                        }
                        return consumed ? nil : event
                    } : nil
                self.presentAlert(panel, window) { response in
                    if let monitor { NSEvent.removeMonitor(monitor) }
                    done(alert.confirmed(response))
                }
            }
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

    /// 绑定变化后只更新已打开窗口的数据，不创建窗口、不抢焦点。
    func refreshIfOpen() {
        guard isOpen else { return }
        model?.refresh()
    }

    /// 文本编辑器打不开配置文件，或者 Rust 写不了模板（SETTINGS_FAILED）。Open Settings File 只能在 Settings 窗口里点，所以提示弹在 Settings
    /// 窗口上，不然它可能挡住终端窗口上的提示：窗口开着、显示着（没有最小化）、上面没挂别的 sheet、
    /// Rust 给了文案时弹，返回 true。否则返回 false，由调用方交给 Rust 弹在终端窗口上。文案来自 Rust（view 的
    /// labels）。
    func showOpenFailure(_ reason: String) -> Bool {
        guard isOpen, let window, let labels = model?.state.labels, !labels.openFailed.isEmpty,
            !labels.ok.isEmpty
        else { return false }
        let state = windowState(window)
        guard state.visible, !state.hasSheet else { return false }
        let alert = NSAlert()
        alert.messageText = labels.openFailed
        alert.informativeText = reason
        alert.addButton(withTitle: labels.ok)
        presentAlert(alert, window) { _ in }
        return true
    }

    /// 界面的事件交给 Rust；要刷新时 Rust 给新的状态。窗口关着时 Rust 已经丢了状态，不发。
    private func send(_ event: String) {
        guard isOpen, let app = runtime?.app else { return }
        let json = event.withCString { sotty_config_event(app, $0) }
        defer { sotty_string_free(json) }
        guard json.ptr != nil else { return }
        model?.update(json: Clipboard.string(json))
    }

    private func closed() {
        guard isOpen else { return }
        isOpen = false
        model?.cancelShortcut()
        if let app = runtime?.app {
            sotty_config_close(app)
        }
    }

    /// app 要释放了：Rust 那边的状态跟着 app 一起没了，只关窗口。
    func shutdown() {
        isOpen = false
        window?.close()
    }
}
