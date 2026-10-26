// 查找栏（kelp.h 的 FIND_SHOW、FIND_HIDE、FIND_STATUS、FIND_FRAME）：原生控件，叠在终端 view 上、浮在
// 被查 pane 的右上角，网格不改大小。状态都在 Rust：输入框的文字和 Match Case 开关、Return、按钮经
// Actions 交给 Rust，计数按 FIND_STATUS 显示。收起只听 FIND_HIDE：Esc 和 Close 按钮只告诉 Rust。
// 查询串可能是用户的输入，不写进日志。

import AppKit
import CKelp

/// FIND_STATUS 的数据，拷出来的。
struct FindStatus: Equatable {
    var total: UInt32
    /// 当前项排第几，0 起；nil 表示没有。
    var current: UInt32?
    var flags: UInt32

    init(total: UInt32, current: UInt32?, flags: UInt32 = 0) {
        self.total = total
        self.current = current
        self.flags = flags
    }

    init(_ c: kelp_find_status_s) {
        self.init(total: c.total, current: c.current == UInt32.max ? nil : c.current, flags: c.flags)
    }

    func has(_ flag: kelp_find_flag_e) -> Bool { flags & flag.rawValue != 0 }

    /// 查找栏上的文字，nil 不显示（kelp.h 的 kelp_find_status_s 上面的表）。title-style，数字按英文
    /// 千分位，current 显示时加 1。
    func label(queryEmpty: Bool) -> String? {
        if queryEmpty { return nil }
        if has(KELP_FIND_TOO_LONG) { return "Text Too Long" }
        let searching = has(KELP_FIND_SEARCHING)
        if !searching && !has(KELP_FIND_CAPPED) && total == 0 { return "No Matches" }
        guard let current else { return nil }
        let more = searching || has(KELP_FIND_CAPPED) ? "+" : ""
        return "\(Self.number(current + 1)) of \(Self.number(total))\(more)"
    }

    private static let numbers: NumberFormatter = {
        let f = NumberFormatter()
        f.locale = Locale(identifier: "en_US")
        f.numberStyle = .decimal
        return f
    }()

    static func number(_ n: UInt32) -> String {
        numbers.string(from: NSNumber(value: n)) ?? String(n)
    }
}

@MainActor
final class FindBar: NSView, NSTextFieldDelegate {
    /// 交给 Rust 的（kelp_window_find_*）。测试换成记录的。
    struct Actions {
        /// 输入框的文字或者 Match Case 开关变了。有没确认的字时不调。
        var query: (String, Bool) -> Void
        /// 上一个（true）、下一个（false）。
        var step: (Bool) -> Void
        /// Esc、Close 按钮。
        var close: () -> Void
        /// 放好了：实际占的矩形（pt，原点在 view 左上角，y 向下）。
        var placed: (CGRect) -> Void
    }

    static let height: CGFloat = 32
    /// 离 FIND_FRAME 区域上边、右边的距离。
    static let margin: CGFloat = 8
    static let preferredWidth: CGFloat = 360
    /// 区域再窄也不缩到比这窄：以区域右边对齐、往左伸出（kelp.h）。
    static let minWidth: CGFloat = 240
    private static let padding: CGFloat = 5
    private static let button = NSSize(width: 24, height: 22)
    private static let countFont = NSFont.monospacedDigitSystemFont(ofSize: 11, weight: .regular)
    /// 计数那一格按最宽的文字留宽，数字变了查找栏不抖。
    private static let countWidth = ceil(
        ("1,000 of 1,000+" as NSString).size(withAttributes: [.font: countFont]).width) + 4

    /// Return 时按着哪些修饰键（Shift-Return 是上一个）。测试换掉：合成的事件不经过 NSApp。
    static var modifiers: () -> NSEvent.ModifierFlags = { NSApp.currentEvent?.modifierFlags ?? [] }
    /// 跳了一步以后 VoiceOver 播报一次（KELP_FIND_STEPPED）。测试换成记录的。
    static var announce: (String) -> Void = { text in
        NSAccessibility.post(
            element: NSApp as Any, notification: .announcementRequested,
            userInfo: [.announcement: text, .priority: NSAccessibilityPriorityLevel.high.rawValue])
    }

    let field = NSTextField()
    let count = NSTextField(labelWithString: "")
    let matchCase: NSButton
    let previous: NSButton
    let next: NSButton
    let closeButton: NSButton
    private let actions: Actions
    private let background = NSVisualEffectView()
    private var status: FindStatus?
    /// 编辑过、还没交给 Rust（controlTextDidChange）。
    private var queryPending = false

    init(actions: Actions) {
        self.actions = actions
        func button(_ symbol: String, _ title: String) -> NSButton {
            let image = NSImage(systemSymbolName: symbol, accessibilityDescription: title) ?? NSImage()
            let b = NSButton(image: image, target: nil, action: nil)
            b.isBordered = false
            b.contentTintColor = .secondaryLabelColor
            b.toolTip = title
            b.setAccessibilityLabel(title)
            return b
        }
        matchCase = button("textformat", "Match Case")
        previous = button("chevron.up", "Previous Match")
        next = button("chevron.down", "Next Match")
        closeButton = button("xmark", "Close")
        super.init(frame: NSRect(x: 0, y: 0, width: Self.preferredWidth, height: Self.height))
        matchCase.setButtonType(.pushOnPushOff)
        for (b, action) in [
            (matchCase, #selector(toggleCase)), (previous, #selector(stepBack)),
            (next, #selector(stepForward)), (closeButton, #selector(closeBar)),
        ] {
            b.target = self
            b.action = action
        }

        let shadow = NSShadow()
        shadow.shadowBlurRadius = 4
        shadow.shadowOffset = NSSize(width: 0, height: -1)
        shadow.shadowColor = NSColor.black.withAlphaComponent(0.25)
        self.shadow = shadow
        background.material = .popover
        background.blendingMode = .withinWindow
        background.state = .active
        background.wantsLayer = true
        background.layer?.cornerRadius = 8
        background.layer?.masksToBounds = true
        background.autoresizingMask = [.width, .height]
        background.frame = bounds
        addSubview(background)

        field.placeholderString = "Find"
        field.setAccessibilityLabel("Find")
        field.bezelStyle = .roundedBezel
        field.cell?.usesSingleLineMode = true
        field.cell?.isScrollable = true
        field.delegate = self
        count.font = Self.countFont
        count.textColor = .secondaryLabelColor
        count.alignment = .right
        for view in [field, count, matchCase, previous, next, closeButton] { addSubview(view) }
        setAccessibilityRole(.group)
        setAccessibilityLabel("Find")
        // 跟着被查 pane 的右上角：view 变大变小时先留在右上角，等 Rust 的 FIND_FRAME 再摆准。
        autoresizingMask = [.minXMargin, .minYMargin]
        layoutContents()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("init(coder:) is not used") }

    override var isFlipped: Bool { true }

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        layoutContents()
    }

    /// 从右往左：Close、Next、Previous、Match Case、计数，输入框占剩下的。
    private func layoutContents() {
        let p = Self.padding
        let size = Self.button
        var x = bounds.width - p
        for b in [closeButton, next, previous, matchCase] {
            x -= size.width
            b.frame = NSRect(
                x: x, y: (bounds.height - size.height) / 2, width: size.width, height: size.height)
        }
        let countHeight = count.fittingSize.height
        x -= Self.countWidth + p
        count.frame = NSRect(
            x: x, y: (bounds.height - countHeight) / 2, width: Self.countWidth, height: countHeight)
        let fieldHeight = field.fittingSize.height
        field.frame = NSRect(
            x: p, y: (bounds.height - fieldHeight) / 2, width: max(x - 2 * p, 0), height: fieldHeight)
    }

    // MARK: 效果

    /// FIND_SHOW：换文字和开关；focus 时输入框成为第一响应者并全选。有没确认的字先丢掉。程序设的
    /// 文字不回报 query（设 stringValue 不发 controlTextDidChange）。
    func show(query: String, caseSensitive: Bool, focus: Bool) {
        if let editor = field.currentEditor() as? NSTextView, editor.hasMarkedText() {
            editor.inputContext?.discardMarkedText()
            editor.unmarkText()
        }
        field.stringValue = query
        // 丢掉没确认的字也算一次编辑：程序设的文字不回报。
        queryPending = false
        matchCase.state = caseSensitive ? .on : .off
        tintCase()
        showStatus()
        guard focus, let window else { return }
        if field.currentEditor() == nil { window.makeFirstResponder(field) }
        field.currentEditor()?.selectAll(nil)
    }

    /// FIND_FRAME：放在区域（pt，原点在 view 左上角）的右上角，再报实际占的矩形。
    func place(in region: CGRect) {
        guard let host = superview else { return }
        let rect = Self.frame(in: region, viewWidth: host.bounds.width)
        let y = host.isFlipped ? rect.minY : host.bounds.height - rect.maxY
        frame = NSRect(x: rect.minX, y: y, width: rect.width, height: rect.height)
        actions.placed(rect)
    }

    /// 查找栏在区域里的矩形（原点在 view 左上角）：离上边、右边 margin，宽度在 minWidth 到
    /// preferredWidth 之间。区域太窄时右边照样对齐、往左伸出，但不超出 view（0 到 viewWidth）。
    static func frame(in region: CGRect, viewWidth: CGFloat) -> CGRect {
        let width = min(max(region.width - 2 * margin, minWidth), preferredWidth, max(viewWidth, 0))
        let x = min(max(region.maxX - margin - width, 0), max(viewWidth - width, 0))
        return CGRect(x: x, y: region.minY + margin, width: width, height: height)
    }

    /// FIND_STATUS。带 STEPPED 时播报一次。
    func update(_ status: FindStatus) {
        self.status = status
        showStatus()
        if status.has(KELP_FIND_STEPPED), let text = count.isHidden ? nil : count.stringValue {
            Self.announce(text)
        }
    }

    private func showStatus() {
        let text = status?.label(queryEmpty: field.stringValue.isEmpty)
        count.stringValue = text ?? ""
        count.isHidden = text == nil
    }

    /// FIND_HIDE：焦点在输入框里时还给 terminal，再移走。
    func dismiss(focusTo terminal: NSView) {
        if let window, field.currentEditor() != nil {
            window.makeFirstResponder(terminal)
        }
        field.delegate = nil
        queryPending = false
        removeFromSuperview()
    }

    // MARK: 输入

    /// 每次编辑交一次，到下一轮 run loop 再交：输入法 setMarkedText 发这个通知时 hasMarkedText 还是
    /// false（【实测】），当场看会把没确认的字交出去。同一轮里的几次编辑合成一次。
    func controlTextDidChange(_ notification: Notification) {
        showStatus()
        guard !queryPending else { return }
        queryPending = true
        Runtime.nextTurn { [weak self] in
            guard let self, self.queryPending else { return }
            self.queryPending = false
            if self.superview != nil { self.sendQuery() }
        }
    }

    /// Return、Shift-Return 跳一步，Esc 关。组字时这些键由输入法处理，不会到这里。
    func control(_ control: NSControl, textView: NSTextView, doCommandBy commandSelector: Selector) -> Bool {
        switch commandSelector {
        case #selector(NSResponder.insertNewline(_:)):
            actions.step(Self.modifiers().contains(.shift))
        case #selector(NSResponder.cancelOperation(_:)):
            actions.close()
        default:
            return false
        }
        return true
    }

    private func sendQuery() {
        if let editor = field.currentEditor() as? NSTextView, editor.hasMarkedText() { return }
        actions.query(field.stringValue, matchCase.state == .on)
    }

    private func tintCase() {
        matchCase.contentTintColor = matchCase.state == .on ? .controlAccentColor : .secondaryLabelColor
    }

    @objc private func toggleCase() {
        tintCase()
        sendQuery()
    }

    @objc private func stepBack() { actions.step(true) }
    @objc private func stepForward() { actions.step(false) }
    @objc private func closeBar() { actions.close() }

    // MARK: 鼠标

    /// 点在空白处不落到下面的终端上。
    override func mouseDown(with event: NSEvent) {}
    override func rightMouseDown(with event: NSEvent) {}
    override func otherMouseDown(with event: NSEvent) {}

    /// 指针在查找栏上是箭头：终端 view 这时报的是离开（TerminalView 的 mouseMoved），Rust 不改光标。
    override func resetCursorRects() {
        addCursorRect(bounds, cursor: .arrow)
    }
}
