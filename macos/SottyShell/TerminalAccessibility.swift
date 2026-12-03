// 终端区的 VoiceOver（docs/design/macos-accessibility.md §1、§7.1）：TerminalView 是一个 text area，
// value 是上一帧画出来的屏幕文字（只有视口，没有回滚），按范围取的文字也从它截；选区的文字单独取
// （accessibilitySelectedText），不在 value 里。文字、插入点、选区出自同一份快照（sotty_window_a11y_view），
// 按范围的外框、按点的下标带着快照的编号问 Rust。新输出的播报是 A3。
// 屏幕文字可能有密码之类，不写进日志。

import AppKit

/// sotty_window_a11y_view 的一份：文字、光标、选区出自同一帧。下标都是 text 里的 UTF-16 下标。
struct A11yView: Equatable {
    var text: String
    /// 快照的编号，问外框和下标时带上。
    var stamp: UInt64
    /// 光标。藏起来、不在视口里时 nil。
    var cursor: Int?
    /// 选区，截在视口里。没有选区时 nil。
    var selection: NSRange?
}

/// 缓存着的快照，加上按 \n 切出来的行表。
struct A11yScreen {
    let view: A11yView
    let text: NSString
    /// 每一行的起点。第 0 行从 0 起；最后一行后面没有 \n。
    let lineStarts: [Int]

    init(_ view: A11yView) {
        self.view = view
        text = view.text as NSString
        var starts = [0]
        for (i, unit) in view.text.utf16.enumerated() where unit == 0x0A { starts.append(i + 1) }
        lineStarts = starts
    }

    var length: Int { text.length }

    /// index 在第几行：行尾的 \n 算这一行，末尾算最后一行。
    func line(for index: Int) -> Int {
        // 最后一个起点不大于 index 的行。
        var (low, high) = (0, lineStarts.count)
        while high - low > 1 {
            let mid = (low + high) / 2
            if lineStarts[mid] <= index { low = mid } else { high = mid }
        }
        return low
    }

    /// 第 line 行，含行尾的 \n。没有这一行时 nil。
    func range(forLine line: Int) -> NSRange? {
        guard lineStarts.indices.contains(line) else { return nil }
        let end = line + 1 < lineStarts.count ? lineStarts[line + 1] : length
        return NSRange(location: lineStarts[line], length: end - lineStarts[line])
    }

    /// 选区；没有选区时是插入点（长度 0）。光标藏起来时放在末尾。【推断】VoiceOver 拿到末尾时读最后
    /// 一行，比读第一行合理；藏光标的程序（全屏 TUI）实际读到什么【待验证】。
    var selectedRange: NSRange {
        view.selection ?? NSRange(location: min(view.cursor ?? length, length), length: 0)
    }
}

extension TerminalView {
    /// 现在的快照。被问时才向 Rust 取（不拿内核锁），存到画完下一帧为止（accessibilityFrameDrawn）：
    /// 读到的不会比屏幕上的新或旧。取不到时（正在画、没有活动 pane）是空屏，不缓存，下次再问。
    var screen: A11yScreen {
        if let screen = accessibilityScreen { return screen }
        guard let view = input?.a11yView() else {
            return A11yScreen(A11yView(text: "", stamp: 0, cursor: nil, selection: nil))
        }
        A11yStats.count(\.fetches)
        let screen = A11yScreen(view)
        accessibilityScreen = screen
        return screen
    }

    /// 屏幕文字（value）。
    var screenText: String { screen.view.text }

    /// 选区、插入点变了以后，等这么久再看一次，期间画的帧合成一次。
    static let selectionCheckDelay: TimeInterval = 0.1

    /// 画完一帧（drawFrame、resize）：快照作废。VoiceOver 开着时排一次检查，看选区、插入点变了没有；
    /// 已经排着就不再排。VoiceOver 关着时不建定时器。
    func accessibilityFrameDrawn() {
        if accessibilityScreen != nil {
            accessibilityScreen = nil
            A11yStats.count(\.invalidations)
        }
        chromeAccessibility?.invalidate()
        guard selectionCheck == nil, Accessibility.voiceOverEnabled() else { return }
        selectionCheck = Accessibility.schedule(Self.selectionCheckDelay) { [weak self] in
            self?.checkSelection()
        }
    }

    /// 选区或插入点和上次发的不一样时发 .selectedTextChanged。
    func checkSelection() {
        selectionCheck = nil
        guard Accessibility.voiceOverEnabled() else {
            postedSelection = nil
            return
        }
        let range = screen.selectedRange
        guard range != postedSelection else { return }
        postedSelection = range
        Accessibility.post(self, .selectedTextChanged, nil)
    }

    /// 窗口关了：排着的检查取消。
    func cancelSelectionCheck() {
        selectionCheck?()
        selectionCheck = nil
    }

    override func isAccessibilityElement() -> Bool { true }
    override func accessibilityRole() -> NSAccessibility.Role? { .textArea }
    override func accessibilityLabel() -> String? { "Terminal" }
    override func accessibilityValue() -> Any? { screenText }
    override func accessibilityNumberOfCharacters() -> Int { screen.length }

    /// 整份 value 都在屏幕上。
    override func accessibilityVisibleCharacterRange() -> NSRange {
        NSRange(location: 0, length: screen.length)
    }

    /// value 里的一段（VoiceOver 从头读、按词读时问）。在缓存上截，越界的部分截掉，整段越界时 nil。
    /// 两头落在 surrogate pair、组合字符中间时扩到完整的字符。
    override func accessibilityString(for range: NSRange) -> String? {
        let text = screen.text
        guard range.location <= text.length else { return nil }
        var range = NSRange(location: range.location, length: min(range.length, text.length - range.location))
        if range.length > 0 { range = text.rangeOfComposedCharacterSequences(for: range) }
        return text.substring(with: range)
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

    override func accessibilitySelectedTextRange() -> NSRange { screen.selectedRange }

    override func accessibilityInsertionPointLineNumber() -> Int {
        let screen = screen
        return screen.line(for: screen.selectedRange.location)
    }

    override func accessibilityLine(for index: Int) -> Int { screen.line(for: index) }

    /// 没有这一行时 {NSNotFound, 0}。
    override func accessibilityRange(forLine line: Int) -> NSRange {
        screen.range(forLine: line) ?? NSRange(location: NSNotFound, length: 0)
    }

    /// range 盖住的格子的外框（屏幕坐标）。问不到（编号过期、越界、不在窗口里）时 .zero。
    override func accessibilityFrame(for range: NSRange) -> NSRect {
        let screen = screen
        A11yStats.count(\.rects)
        guard range.location != NSNotFound, let rect = input?.a11yRect(stamp: screen.view.stamp, range: range)
        else { return .zero }
        return screenRect(rect)
    }

    /// 屏幕上的一点落在哪个字符上：网格外的点贴到最近的格子。问不到时 {NSNotFound, 0}。
    override func accessibilityRange(for point: NSPoint) -> NSRange {
        let screen = screen
        A11yStats.count(\.indices)
        guard let window,
            let index = input?.a11yIndex(
                stamp: screen.view.stamp, at: topLeft(convert(window.convertPoint(fromScreen: point), from: nil)))
        else { return NSRange(location: NSNotFound, length: 0) }
        guard index < screen.length else { return NSRange(location: screen.length, length: 0) }
        return screen.text.rangeOfComposedCharacterSequence(at: index)
    }
}

/// Debug 构建设了 SOTTY_A11Y_STATS=1：每过 5 秒（在下一次计数时）往 stderr 记一行，这段时间里终端区的
/// 快照取了几次、取过的作废了几次，range_rect、index_at 各问了几次（§7.1 要数的），tab 条、侧栏取了几次。只记次数，不记文字。
/// Release 构建里什么也不做。
@MainActor
enum A11yStats {
    struct Counts {
        var fetches = 0
        var invalidations = 0
        var rects = 0
        var indices = 0
        /// tab 条、侧栏的 sotty_window_a11y_chrome。
        var chromeFetches = 0
    }

    static let interval: TimeInterval = 5
    #if DEBUG
        static let enabled = ProcessInfo.processInfo.environment["SOTTY_A11Y_STATS"] == "1"
        private static var counts = Counts()
        private static var since = ProcessInfo.processInfo.systemUptime
    #endif

    static func count(_ field: WritableKeyPath<Counts, Int>) {
        #if DEBUG
            guard enabled else { return }
            counts[keyPath: field] += 1
            let now = ProcessInfo.processInfo.systemUptime
            guard now - since >= interval else { return }
            let c = counts
            NSLog(
                "Sotty a11y: %.1f s: %ld fetches, %ld invalidations, %ld range rects, %ld index queries, %ld chrome fetches",
                now - since, c.fetches, c.invalidations, c.rects, c.indices, c.chromeFetches)
            (counts, since) = (Counts(), now)
        #endif
    }
}
