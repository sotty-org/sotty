// SHOW_DIALOG 和 DISMISS_DIALOG：挂在窗口上的 NSAlert sheet（sotty.h 的 sotty_dialog_s，按钮规则和
// sotty-platform 的 dialog.rs 一样）。排队由 Rust 管，一个窗口同时只挂一个。全是不阻塞的 sheet，
// 不用 runModal。正文可能有链接全文、粘贴内容的摘要，不写进日志。

import AppKit

/// SHOW_DIALOG 的 JSON。
struct DialogSpec: Decodable, Equatable {
    enum Kind: String, Decodable {
        case confirm, notice
    }

    var kind: Kind
    var title: String
    var body: String
    /// 只有确认框有。
    var confirm: String?
    var cancel: String?

    init?(json: Data) {
        guard let spec = try? JSONDecoder().decode(Self.self, from: json),
            spec.kind == .notice || (spec.confirm != nil && spec.cancel != nil)
        else { return nil }
        self = spec
    }
}

@MainActor
final class DialogPresenter: NSObject {
    /// 收起时回报给 Rust 的结果：确认框是 confirmed 或 cancelled，提示是 ended。
    enum Outcome: Equatable {
        case confirmed, cancelled, ended
    }

    /// 新来的 dialog 怎么办。
    enum Placement: Equatable {
        /// 挂上。
        case attach
        /// 挂着的是自己刚收起的 sheet（DISMISS 之后，或者用户刚点了按钮），收起动画还没完：
        /// 等它真的离开窗口再挂，免得把紧接着来的确认（比如粘贴确认换成退出确认）当场答成取消。
        case wait
        /// 挂不上，当场回报。
        case refuse
    }

    private let window: NSWindow
    private let report: (UInt64, Outcome) -> Void
    private var current: (id: UInt64, alert: NSAlert)?
    /// 最近一次挂上的 sheet，收起以后到真的离开窗口之前，靠它认出是自己的。强引用：NSAlert
    /// 在完成回调之后可能先被释放，它的窗口还在收起。
    private var lastSheet: NSWindow?
    /// 等 lastSheet 离开窗口再挂的那个。
    private var pending: (id: UInt64, spec: DialogSpec)?
    /// 最近一次 show 的内容和 show 过几次（JSON 认不出的不算）。测试读：测试的窗口不显示，sheet
    /// 挂不上。
    private(set) var lastShown: DialogSpec?
    private(set) var shownCount = 0

    init(window: NSWindow, report: @escaping (UInt64, Outcome) -> Void) {
        self.window = window
        self.report = report
        super.init()
        NotificationCenter.default.addObserver(
            self, selector: #selector(sheetDidEnd), name: NSWindow.didEndSheetNotification,
            object: window)
    }

    static func placement(onScreen: Bool, attached: NSWindow?, ours: NSWindow?) -> Placement {
        guard onScreen else { return .refuse }
        guard let attached else { return .attach }
        return attached === ours ? .wait : .refuse
    }

    /// 挂一个 sheet。挂不上（窗口不在屏幕上、挂着别人的 sheet、JSON 不对）时当场回报：确认框
    /// 当作取消。
    func show(id: UInt64, json: Data) {
        guard let spec = DialogSpec(json: json) else {
            NSLog("Sotty: dialog %llu has malformed JSON", id)
            // 认不出种类时按确认框取消回报：确认框是要等答复的那种。
            report(id, .cancelled)
            return
        }
        lastShown = spec
        shownCount += 1
        // Rust 一个窗口同时只发一个；万一还有在等的，它已经过时了。
        if let old = pending {
            pending = nil
            report(old.id, old.spec.kind == .confirm ? .cancelled : .ended)
        }
        place(id: id, spec: spec)
    }

    private func place(id: UInt64, spec: DialogSpec) {
        let onScreen = window.isVisible || window.isMiniaturized
        switch Self.placement(onScreen: onScreen, attached: window.attachedSheet, ours: lastSheet) {
        case .attach:
            attach(id: id, spec: spec)
        case .wait:
            pending = (id, spec)
        case .refuse:
            report(id, spec.kind == .confirm ? .cancelled : .ended)
        }
    }

    private func attach(id: UInt64, spec: DialogSpec) {
        let alert = Self.alert(for: spec)
        current = (id, alert)
        lastSheet = alert.window
        alert.beginSheetModal(for: window) { [weak self] response in
            MainActor.assumeIsolated {
                self?.ended(id: id, kind: spec.kind, response: response)
            }
        }
    }

    /// 窗口上的 sheet 收完了：有在等的就挂上。完成回调和这个通知谁先谁后、那时 attachedSheet
    /// 清没清都不依赖：两处都试一次，place 自己看窗口上还挂着什么。
    @objc private func sheetDidEnd(_ notification: Notification) {
        retryPending()
    }

    private func retryPending() {
        guard let (id, spec) = pending else { return }
        pending = nil
        place(id: id, spec: spec)
    }

    /// 从程序这边收起（DISMISS_DIALOG）。Rust 已经当它取消了；完成回调照常回报一次，id 已经过期，
    /// Rust 不理。还在等着没挂上的，直接丢掉。用户刚好点了按钮、sheet 已经收起时什么也不做。
    func dismiss(id: UInt64) {
        if pending?.id == id {
            pending = nil
            return
        }
        guard let current, current.id == id else { return }
        let sheet = current.alert.window
        if window.attachedSheet === sheet {
            window.endSheet(sheet, returnCode: .cancel)
        }
    }

    /// 窗口要释放了：收起还挂着的 sheet，丢掉在等的。回报由调用方挡掉（那时已经没有窗口句柄）。
    func dismissAll() {
        pending = nil
        if let current {
            dismiss(id: current.id)
        }
    }

    private func ended(id: UInt64, kind: DialogSpec.Kind, response: NSApplication.ModalResponse) {
        if current?.id == id {
            current = nil
        }
        report(id, Self.outcome(kind: kind, response: response))
        // 收起动画结束时还有 didEndSheet 通知；这里先试一次，那时 attachedSheet 已经清了的话
        // 就不用等通知。
        Runtime.nextTurn { [weak self] in self?.retryPending() }
    }

    static func outcome(kind: DialogSpec.Kind, response: NSApplication.ModalResponse)
        -> Outcome
    {
        switch kind {
        case .notice: return .ended
        case .confirm: return response == .alertSecondButtonReturn ? .confirmed : .cancelled
        }
    }

    /// 样式 warning（和 winit 前端一样）。确认框：取消先加，排在最右边；AppKit 只按标题
    /// "Cancel" 自动给 Esc，Return 也不会绑到第一个按钮上（sotty-platform 实测过），所以两个
    /// 按钮的快捷键都显式写：取消是 Esc，确认是回车（默认按钮，⌘W 之后直接回车就关）。提示只有
    /// 一个 "OK"。
    static func alert(for spec: DialogSpec) -> NSAlert {
        let alert = NSAlert()
        alert.alertStyle = .warning
        alert.messageText = spec.title
        alert.informativeText = spec.body
        switch spec.kind {
        case .notice:
            alert.addButton(withTitle: "OK")
        case .confirm:
            alert.addButton(withTitle: spec.cancel ?? "Cancel").keyEquivalent = "\u{1b}"
            alert.addButton(withTitle: spec.confirm ?? "OK").keyEquivalent = "\r"
        }
        return alert
    }
}
