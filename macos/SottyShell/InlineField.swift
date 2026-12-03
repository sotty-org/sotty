// 就地编辑（BEGIN_INLINE_EDIT）：在 view 上按给定的矩形叠一个原生 NSTextField，给 tab 改名。输入法、
// 选区、复制粘贴都是系统自带的。照 sotty-platform 的 macos/inline_field.rs：
// - 结束方式和 Finder 改名一样：Return、Tab 提交，Esc 取消，输入框失去键盘焦点（点了别处）提交。
// - 窗口失焦、切 tab、resize 这些 AppKit 不结束编辑，由 Rust 发 END_INLINE_EDIT(keep=true)，这里
//   调 commit()；tab 被关时 keep 为 false，调 abandon()，移走输入框，不回报。
// - 输入框用系统的样式，不染主题色。文字可能带路径、主机名，不写进日志。

import AppKit

@MainActor
final class InlineField: NSObject, NSTextFieldDelegate {
    enum Outcome: Equatable {
        /// 提交，带输入框里的文字（可以是空串）。
        case commit(String)
        case cancel
    }

    let field: NSTextField
    private var onEnd: ((Outcome) -> Void)?
    /// 编辑前窗口的第一响应者（另一个输入框正在编辑时是那个输入框），结束时把焦点还给它。
    private let focus: NSResponder
    /// 叠输入框的那个 view。focus 已经不在窗口里、或者不肯接时，焦点给它。
    private let view: NSView
    /// 编辑期间自己留着自己：输入框对 delegate 是弱引用，调用方没留着的话 Return、Esc 就没人接了。
    /// 结束时放开。
    private var keepAlive: InlineField?

    /// 在 view 上叠输入框开始编辑，键盘焦点给它，文字预填 text 并全选。rect 是 tab 标题文字所在的
    /// 矩形（点，原点在 view 左上角，y 向下）：输入框里文字的左边和它的左边对齐，垂直居中对齐。
    /// 结束时调一次 onEnd。view 还不在窗口里时当场 onEnd(.cancel)，返回 nil。
    static func begin(
        in view: NSView, rect: NSRect, font: NSFont, text: String,
        onEnd: @escaping (Outcome) -> Void
    ) -> InlineField? {
        guard let window = view.window else {
            onEnd(.cancel)
            return nil
        }
        let field = NSTextField(frame: .zero)
        field.stringValue = text
        field.setAccessibilityLabel("Tab Name")
        field.font = font
        field.cell?.usesSingleLineMode = true
        field.cell?.isScrollable = true
        field.cell?.lineBreakMode = .byClipping
        field.frame = frame(for: field, in: view, rect: rect)
        let edit = InlineField(
            field: field, focus: focusToRestore(window) ?? view, view: view, onEnd: onEnd)
        field.delegate = edit
        edit.keepAlive = edit
        view.addSubview(field)
        // 成为第一响应者时 NSTextField 会全选文字。
        window.makeFirstResponder(field)
        return edit
    }

    private init(
        field: NSTextField, focus: NSResponder, view: NSView, onEnd: @escaping (Outcome) -> Void
    ) {
        self.field = field
        self.focus = focus
        self.view = view
        self.onEnd = onEnd
    }

    var isEditing: Bool { onEnd != nil }

    /// 标题挪了（tab 条重新排格子、侧栏的行换了位置）：输入框跟过去。rect 同 begin。
    func move(to rect: NSRect) {
        field.frame = Self.frame(for: field, in: view, rect: rect)
    }

    /// 从程序这边提交（END_INLINE_EDIT 的 keep 为 true）：和按 Return 一样。已经结束了什么也不做。
    func commit() { end(commit: true) }

    /// 从程序这边取消。已经结束了什么也不做。
    func cancel() { end(commit: false) }

    /// 移走输入框，不回报（END_INLINE_EDIT 的 keep 为 false：tab 被关了）。
    func abandon() {
        guard onEnd != nil else { return }
        onEnd = nil
        dismiss()
        keepAlive = nil
    }

    // MARK: NSTextFieldDelegate

    /// Return 和 Tab 提交，Esc 取消。组字时这些键由输入法处理，不会到这里。
    func control(
        _ control: NSControl, textView: NSTextView, doCommandBy commandSelector: Selector
    ) -> Bool {
        guard let commit = Self.ending(for: commandSelector) else { return false }
        end(commit: commit)
        return true
    }

    /// 输入框失去键盘焦点：点了别处，或者程序把焦点给了别的视图。
    func controlTextDidEndEditing(_ notification: Notification) {
        end(commit: true)
    }

    /// 编辑命令对应的结束方式：true 提交，false 取消，nil 照常编辑。
    static func ending(for command: Selector) -> Bool? {
        switch command {
        case #selector(NSResponder.insertNewline(_:)), #selector(NSResponder.insertTab(_:)),
            #selector(NSResponder.insertBacktab(_:)):
            return true
        case #selector(NSResponder.cancelOperation(_:)):
            return false
        default:
            return nil
        }
    }

    // MARK: 结束

    /// 先移走输入框、把焦点还回去，再回调。只回调一次。
    private func end(commit: Bool) {
        guard let onEnd else { return }
        self.onEnd = nil
        let text = field.stringValue
        withExtendedLifetime(self) {
            dismiss()
            keepAlive = nil
            onEnd(commit ? .commit(text) : .cancel)
        }
    }

    /// 移走输入框。还在编辑时（焦点在输入框里）先把焦点还给编辑前的第一响应者，它已经不在这个窗口
    /// 里了、或者不肯接，就给 view；焦点已经去了别处（点了别的视图）就不抢回来。
    private func dismiss() {
        if field.currentEditor() != nil, let window = field.window {
            let target: NSResponder =
                if let focusView = focus as? NSView, focusView.window !== window { view } else {
                    focus
                }
            // 这会让输入框结束编辑，controlTextDidEndEditing 进来时 onEnd 已经清掉了。原来的
            // 响应者不肯接时 makeFirstResponder 照样可能返回 true，第一响应者成了窗口自己
            // （inline_field.rs 的实测），所以两样都看。
            if !window.makeFirstResponder(target) || window.firstResponder === window {
                window.makeFirstResponder(view)
            }
        }
        field.delegate = nil
        field.removeFromSuperview()
    }

    /// 结束编辑时要把焦点还给谁：窗口现在的第一响应者。另一个输入框正在编辑时，第一响应者是窗口
    /// 共用的 field editor，就地编辑开始后它会转去编辑我们的输入框，所以记它的 delegate，也就是
    /// 那个输入框。
    private static func focusToRestore(_ window: NSWindow) -> NSResponder? {
        guard let responder = window.firstResponder else { return nil }
        if let text = responder as? NSText, text.isFieldEditor {
            return text.delegate as? NSResponder
        }
        return responder
    }

    /// 输入框在 view 坐标里的 frame：文字左边对齐 rect 的左边，文字区域和 rect 垂直居中对齐。
    /// rect 相对 view 看得见的左上角，所以要加上 bounds 的原点。
    static func frame(for field: NSTextField, in view: NSView, rect: NSRect) -> NSRect {
        let height = field.fittingSize.height
        // 边框和文字之间的内边距：文字区域相对输入框左边的偏移。
        let inset =
            field.cell?.titleRect(
                forBounds: NSRect(x: 0, y: 0, width: max(rect.width, 1) + 100, height: height)
            ).minX ?? 0
        let bounds = view.bounds
        let top = rect.minY + (rect.height - height) / 2
        let y = view.isFlipped ? bounds.minY + top : bounds.minY + bounds.height - top - height
        return NSRect(
            x: bounds.minX + rect.minX - inset, y: y, width: rect.width + 2 * inset, height: height)
    }
}
