// 终端区的 VoiceOver（docs/design/macos-accessibility.md §1，第 A1 批）：TerminalView 是一个 text area，
// value 是上一帧画出来的屏幕文字（只有视口，没有回滚），按范围取的文字也从它截；选区的文字单独取
// （accessibilitySelectedText），不在 value 里。插入点、按行的查询、选区范围是 A2；新输出的播报是 A3。
// 屏幕文字可能有密码之类，不写进日志。

import AppKit

extension TerminalView {
    /// 屏幕文字。被问时才向 Rust 取（kelp_window_visible_text，不拿内核锁），存到画完下一帧为止
    /// （TerminalWindowController 的 drawFrame 和 resize 里作废）：不用定时器，空闲时不花什么，读到的
    /// 也不会比屏幕上的新或旧。
    var screenText: String {
        if let text = accessibilityText { return text }
        let text = input?.visibleText() ?? ""
        accessibilityText = text
        return text
    }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .textArea }
    override func accessibilityLabel() -> String? { "Terminal" }
    override func accessibilityValue() -> Any? { screenText }
    override func accessibilityNumberOfCharacters() -> Int { screenText.utf16.count }

    /// 整份 value 都在屏幕上。
    override func accessibilityVisibleCharacterRange() -> NSRange {
        NSRange(location: 0, length: screenText.utf16.count)
    }

    /// value 里的一段（VoiceOver 从头读、按词读时问）。在缓存上截，越界的部分截掉，整段越界时 nil。
    override func accessibilityString(for range: NSRange) -> String? {
        let text = screenText as NSString
        guard range.location <= text.length else { return nil }
        return text.substring(
            with: NSRange(location: range.location, length: min(range.length, text.length - range.location)))
    }

    /// 同上，不带属性。【推断】VoiceOver 读文字时多半问的是这个，不是 accessibilityString(for:)。
    override func accessibilityAttributedString(for range: NSRange) -> NSAttributedString? {
        accessibilityString(for: range).map { NSAttributedString(string: $0) }
    }

    /// 选区的文字：拿内核锁，大选区要几毫秒，所以只在被问时取，不缓存。只选中了空白时 nil。
    override func accessibilitySelectedText() -> String? {
        guard let input, input.hasSelection else { return nil }
        return input.selectionText()
    }
}
