// 输入法：keyDown 经 interpretKeyEvents 交给系统输入法，NSTextInputClient 把预编辑和提交交给 Rust
// （sotty.h 的 sotty_window_ime_preedit、sotty_window_ime_commit；docs/design/macos-shell.md §3.4）。
// 流程的结构参照 Ghostty 的 SurfaceView_AppKit.swift（MIT，765ea37a，只借鉴做法，不拷代码）。

import AppKit

extension TerminalView: NSTextInputClient {
    // MARK: keyDown

    /// 一次 keyDown：先让输入法看，再按它做了什么决定交给 Rust 的是按键、提交，还是什么也不交。
    func keyDownWithInputMethod(_ event: NSEvent) {
        guard var fields = KeyTranslation.fields(for: event) else { return }
        // 先告诉 Rust 一次按键开始了，再交给输入法：IME_CANCEL 之后 Rust 丢掉输入法的文字直到这里，
        // 这次按键里的预编辑和提交（标点直接插入时只有提交）都在后面。
        input?.keyBegan()
        let markedBefore = !markedText.isEmpty
        keyTextAccumulator = []
        interpret(KeyTranslation.translationEvent(for: event))
        let accumulated = keyTextAccumulator ?? []
        keyTextAccumulator = nil
        // 组字中，或者这次按键刚结束组字（比如退格删掉了最后一个预编辑字符）：这次按下不交给终端。
        let composing = !markedText.isEmpty || markedBefore

        if markedBefore && !accumulated.isEmpty {
            // 输入法用这个键提交了预编辑（拼音的空格、日文的回车）：提交的文字单独交，键本身不交，
            // 只有方向键要接着生效（韩文输入法按方向键时先提交再移动）。
            for text in accumulated where !KeyTranslation.isControl(text) {
                input?.imeCommit(text)
            }
            // 同一个键里提交以后又开始了新的组字（韩文在音节交界处先 insertText("한") 再
            // setMarkedText("ㄱ")）：Rust 的 commit 会先清掉预编辑，新的要再报一次，否则屏幕上看不到
            // ㄱ，Rust 也以为没在组字，切 tab 时不发 IME_CANCEL。清掉再重设都在这次 keyDown 里，
            // Rust 只是请求重画、下一帧才画，不会闪。
            if !markedText.isEmpty {
                input?.imePreedit(markedText, selected: markedSelection)
            }
            if Self.replaysAfterCommit(event) {
                input?.key(fields)
            }
            return
        }
        if !accumulated.isEmpty {
            // 没在组字，输入法直接插入了文字：就是这个键打出来的字。和按键自己的字符不同时
            // （拼音下的中文标点、dead key 的结果）以插入的为准；控制字符照按键规则给。
            for text in accumulated {
                if composing && KeyTranslation.isControl(text) { continue }
                var key = fields
                if !KeyTranslation.isControl(text) && text != fields.text {
                    key.text = text
                }
                input?.key(key)
            }
            return
        }
        // ⌃H 这类在组字中按下的控制字符属于输入法。
        if composing && KeyTranslation.isControl(event.characters) { return }
        fields.composing = composing
        input?.key(fields)
    }

    /// 提交了预编辑以后还要交给终端的键：↓ → ↑，以及带修饰键的 ←。不带修饰键的 ← 不重放：
    /// 韩文输入法提交以后 AppKit 已经把插入点留在原处（Ghostty 的记录）。
    static func replaysAfterCommit(_ event: NSEvent) -> Bool {
        switch event.keyCode {
        case 0x7D, 0x7C, 0x7E: return true
        case 0x7B:
            return !event.modifierFlags.isDisjoint(with: [.shift, .control, .option, .command])
        default: return false
        }
    }

    /// IME_CANCEL：Rust 已经清掉了预编辑。让输入法丢掉组字；这期间它同步回调的 setMarkedText、
    /// insertText 属于被取消的组字，交给 Rust 会落进切换后的 tab，所以都忽略。只挡得住同步回调：
    /// 输入法在 discardMarkedText 返回以后才异步提交的，靠 Rust 那一层：IME_CANCEL 之后丢掉
    /// 输入法的文字，直到下一次 keyBegan（sotty_window_key_began）、鼠标按下或者窗口拿到焦点。
    func cancelComposition() {
        imeSuppressed = true
        discardMarkedText()
        imeSuppressed = false
        markedText = ""
        markedSelection = NSRange(location: 0, length: 0)
    }

    /// 不认识的命令（insertNewline: 这类）什么也不做：按键已经在 keyDown 里交给 Rust 了。重写它
    /// 是为了不让 AppKit 响铃。
    override func doCommand(by selector: Selector) {}

    // MARK: NSTextInputClient

    func insertText(_ string: Any, replacementRange: NSRange) {
        guard !imeSuppressed, let text = Self.plainString(string) else { return }
        // 提交就结束了组字。
        clearMarkedText()
        if keyTextAccumulator != nil {
            // 空串当作没插入：按键照常交出，不交一个 text 为空的键。
            if !text.isEmpty { keyTextAccumulator?.append(text) }
            return
        }
        // 不在 keyDown 里：字符检视器、听写、鼠标点候选词。控制字符不是文字。
        guard !text.isEmpty, !KeyTranslation.isControl(text) else { return }
        input?.imeCommit(text)
    }

    func setMarkedText(_ string: Any, selectedRange: NSRange, replacementRange: NSRange) {
        guard !imeSuppressed, let text = Self.plainString(string) else { return }
        if text.isEmpty {
            clearMarkedText()
            return
        }
        markedText = text
        markedSelection = selectedRange
        input?.imePreedit(text, selected: selectedRange)
    }

    func unmarkText() {
        clearMarkedText()
    }

    private func clearMarkedText() {
        guard !markedText.isEmpty else { return }
        markedText = ""
        markedSelection = NSRange(location: 0, length: 0)
        input?.imePreedit(nil, selected: NSRange(location: 0, length: 0))
    }

    func hasMarkedText() -> Bool { !markedText.isEmpty }

    func markedRange() -> NSRange {
        markedText.isEmpty
            ? NSRange(location: NSNotFound, length: 0)
            : NSRange(location: 0, length: markedText.utf16.count)
    }

    /// 终端里没有可以让输入法看的已提交文本（文本查询在后面的阶段接）：组字时给输入法自己给的
    /// 选区，否则是开头的插入点。
    func selectedRange() -> NSRange {
        markedText.isEmpty ? NSRange(location: 0, length: 0) : markedSelection
    }

    func attributedSubstring(forProposedRange range: NSRange, actualRange: NSRangePointer?)
        -> NSAttributedString?
    {
        nil
    }

    func validAttributesForMarkedText() -> [NSAttributedString.Key] { [] }

    func characterIndex(for point: NSPoint) -> Int { NSNotFound }

    /// 候选窗对准的位置：Rust 最近一次给的 SET_IME_RECT（有预编辑时是插入点所在的格子，否则是
    /// 光标格子），换成屏幕坐标。没有选中范围（听写的指示器）时宽度给 0。
    func firstRect(forCharacterRange range: NSRange, actualRange: NSRangePointer?) -> NSRect {
        actualRange?.pointee = range
        let r = input?.imeRect ?? NSRect(x: 0, y: 0, width: 0, height: 0)
        let inView = NSRect(
            x: r.minX, y: bounds.height - r.maxY, width: range.length == 0 ? 0 : r.width,
            height: r.height)
        let inWindow = convert(inView, to: nil)
        return window?.convertToScreen(inWindow) ?? inWindow
    }

    /// insertText、setMarkedText 给的是 NSString 或 NSAttributedString。
    static func plainString(_ string: Any) -> String? {
        switch string {
        case let s as NSAttributedString: return s.string
        case let s as String: return s
        default: return nil
        }
    }
}
