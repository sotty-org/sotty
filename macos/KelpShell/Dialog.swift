// SHOW_DIALOG 和 DISMISS_DIALOG：挂在窗口上的 NSAlert sheet（kelp.h 的 kelp_dialog_s，按钮规则和
// kelp-platform 的 dialog.rs 一样）。排队由 Rust 管，一个窗口同时只挂一个。全是不阻塞的 sheet，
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
final class DialogPresenter {
    /// 收起时回报给 Rust 的结果：确认框是 confirmed 或 cancelled，提示是 ended。
    enum Outcome: Equatable {
        case confirmed, cancelled, ended
    }

    private let window: NSWindow
    private let report: (UInt64, Outcome) -> Void
    private var current: (id: UInt64, alert: NSAlert)?

    init(window: NSWindow, report: @escaping (UInt64, Outcome) -> Void) {
        self.window = window
        self.report = report
    }

    /// 挂一个 sheet。挂不上（窗口不在屏幕上、已经挂着别的 sheet、JSON 不对）时当场回报：确认框
    /// 当作取消。
    func show(id: UInt64, json: Data) {
        guard let spec = DialogSpec(json: json) else {
            NSLog("Kelp: dialog %llu has malformed JSON", id)
            // 认不出种类时按确认框取消回报：确认框是要等答复的那种。
            report(id, .cancelled)
            return
        }
        guard window.isVisible || window.isMiniaturized, window.attachedSheet == nil else {
            report(id, spec.kind == .confirm ? .cancelled : .ended)
            return
        }
        let alert = Self.alert(for: spec)
        current = (id, alert)
        alert.beginSheetModal(for: window) { [weak self] response in
            MainActor.assumeIsolated {
                self?.ended(id: id, kind: spec.kind, response: response)
            }
        }
    }

    /// 从程序这边收起（DISMISS_DIALOG）。Rust 已经当它取消了；完成回调照常回报一次，id 已经过期，
    /// Rust 不理。用户刚好点了按钮、sheet 已经收起时什么也不做。
    func dismiss(id: UInt64) {
        guard let current, current.id == id else { return }
        let sheet = current.alert.window
        if window.attachedSheet === sheet {
            window.endSheet(sheet, returnCode: .cancel)
        }
    }

    /// 窗口要释放了：收起还挂着的 sheet。完成回调里的回报由调用方挡掉（那时已经没有窗口句柄）。
    func dismissAll() {
        if let current {
            dismiss(id: current.id)
        }
    }

    private func ended(id: UInt64, kind: DialogSpec.Kind, response: NSApplication.ModalResponse) {
        if current?.id == id {
            current = nil
        }
        report(id, Self.outcome(kind: kind, response: response))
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
    /// "Cancel" 自动给 Esc，Return 也不会绑到第一个按钮上（kelp-platform 实测过），所以两个
    /// 按钮的快捷键都显式写：取消是 Esc，确认不绑键（回车不确认）。提示只有一个 "OK"。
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
            alert.addButton(withTitle: spec.confirm ?? "OK").keyEquivalent = ""
        }
        return alert
    }
}
