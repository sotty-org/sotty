// Share to iPhone 面板在 Swift 外壳里的入口（docs/design/remote-qr-pairing.md §3，sotty.h 的
// "共享给 iPhone"）：OPEN_REMOTE_PANEL 到了 Runtime，由这里建窗口、接 sotty_remote_*。界面在
// RemotePanel.swift 和 RemotePanelState.swift。
//
// 关面板调 sotty_remote_close、丢掉二维码和 pairing，不停共享。窗口本身留着（isReleasedWhenClosed 为
// false），下次打开再用。状态 JSON 里有配对 token：这里不打印、不写日志。

import AppKit
import CSotty

@MainActor
final class RemotePanelController {
    /// app 在它这里：Runtime shutdown 以后 app 是 nil，迟到的事件不会碰已经释放的 sotty_app_t。
    private weak var runtime: Runtime?
    private(set) var window: NSWindow?
    private(set) var model: RemotePanelModel?
    /// 在 sotty_remote_open 和 sotty_remote_close 之间。
    private(set) var isOpen = false
    /// 打开时显示窗口。测试设成 false：只建不显示，不抢焦点。
    var showsWindow = true
    /// Reset Pairing 的确认挂到面板上，回调给按下的按钮。测试换成记录调用的闭包：不挂真的 sheet。
    var presentAlert: @MainActor (NSAlert, NSWindow, @escaping (NSApplication.ModalResponse) -> Void) -> Void = {
        alert, window, done in
        alert.beginSheetModal(for: window, completionHandler: done)
    }
    private var observers: [NSObjectProtocol] = []

    init(runtime: Runtime) {
        self.runtime = runtime
    }

    deinit {
        for observer in observers {
            NotificationCenter.default.removeObserver(observer)
        }
    }

    /// OPEN_REMOTE_PANEL：打开面板，已经开着时带到前面；显示出来以后取状态。
    func open() {
        guard let app = runtime?.app else { return }
        let window = window ?? makeWindow()
        if showsWindow {
            if window.frameAutosaveName.isEmpty {
                window.setFrameAutosaveName("Share to iPhone")
            }
            window.makeKeyAndOrderFront(nil)
        }
        model?.setScale(window.backingScaleFactor)
        // 面板到前面时网络环境也报一次（sotty.h 的 sotty_app_set_network）。
        runtime?.pushNetwork()
        let json = sotty_remote_open(app)
        defer { sotty_string_free(json) }
        guard json.ptr != nil else { return }
        isOpen = true
        model?.update(json: Clipboard.string(json))
    }

    /// REMOTE_STATE：数据只在这次回调里有效，当场拷下来。面板关着时 Rust 不发；万一来了也不显示。
    func update(_ state: sotty_string_s) {
        guard isOpen, state.ptr != nil else { return }
        model?.update(json: Clipboard.string(state))
    }

    private func makeWindow() -> NSWindow {
        let model = RemotePanelModel { [weak self] event in self?.send(event) }
        let window = makeRemotePanelWindow(model: model)
        model.confirmReset = { [weak self] confirmed in self?.confirmReset(confirmed) }
        let center = NotificationCenter.default
        // 回到前面时：网络环境可能变了，状态也重新取一次（sotty.h 的 refresh、sotty_app_set_network）。
        observers.append(
            center.addObserver(forName: NSWindow.didBecomeKeyNotification, object: window, queue: .main) {
                [weak self] _ in
                MainActor.assumeIsolated { self?.cameToFront() }
            })
        // 换到缩放不同的屏幕：二维码按新的像素数重画。
        observers.append(
            center.addObserver(
                forName: NSWindow.didChangeBackingPropertiesNotification, object: window, queue: .main
            ) { [weak self] _ in
                MainActor.assumeIsolated {
                    guard let self, let window = self.window else { return }
                    self.model?.setScale(window.backingScaleFactor)
                }
            })
        observers.append(
            center.addObserver(forName: NSWindow.willCloseNotification, object: window, queue: .main) {
                [weak self] _ in
                MainActor.assumeIsolated { self?.closed() }
            })
        self.model = model
        self.window = window
        return window
    }

    private func cameToFront() {
        guard isOpen else { return }
        runtime?.pushNetwork()
        model?.refresh()
    }

    /// 界面的事件交给 Rust，返回的是新状态。面板关着时 Rust 不认，不发。
    private func send(_ event: String) {
        guard isOpen, let app = runtime?.app else { return }
        let json = event.withCString { sotty_remote_event(app, $0) }
        defer { sotty_string_free(json) }
        guard json.ptr != nil else { return }
        model?.update(json: Clipboard.string(json))
    }

    /// Reset Pairing 的确认（§3 的文案）。Esc 取消，回车不确认：两个按钮都不是默认按钮。
    private func confirmReset(_ confirmed: @escaping () -> Void) {
        guard isOpen, let window, window.attachedSheet == nil else { return }
        let alert = Self.resetAlert()
        presentAlert(alert, window) { response in
            if response == .alertFirstButtonReturn { confirmed() }
        }
    }

    static func resetAlert() -> NSAlert {
        let alert = NSAlert()
        alert.messageText = "Reset the pairing with your iPhone?"
        alert.informativeText = "Your iPhone disconnects and needs to scan the new code."
        let reset = alert.addButton(withTitle: "Reset")
        reset.hasDestructiveAction = true
        reset.keyEquivalent = ""
        let cancel = alert.addButton(withTitle: "Cancel")
        cancel.keyEquivalent = "\u{1b}"
        return alert
    }

    private func closed() {
        model?.clear()
        guard isOpen else { return }
        isOpen = false
        if let app = runtime?.app {
            sotty_remote_close(app)
        }
    }

    /// app 要释放了：Rust 那边的状态跟着 app 一起没了，只关窗口、丢掉二维码。
    func shutdown() {
        isOpen = false
        model?.clear()
        window?.close()
    }
}
