// 终端的 NSView：把键盘、鼠标、滚动和尺寸变化交给 TerminalInput（实际是 sotty-ffi 的窗口）。
// backing layer 是 CAMetalLayer（makeBackingLayer），wgpu 直接在它上面画（SOTTY_SURFACE_CA_METAL_LAYER，
// docs/design/macos-shell.md §3.5）。contentsScale 由这里设；drawableSize、contentsGravity、改尺寸
// 期间的 presentsWithTransaction 由 Rust 在 sotty_window_resize 里设（sotty-render gpu/layer.rs）。

import AppKit
import QuartzCore

/// view 收到的输入。坐标都是点，原点在 view 左上角，y 向下（sotty.h 的约定）。
@MainActor
protocol TerminalInput: AnyObject {
    func key(_ key: KeyFields)
    /// 终端有焦点时先匹配 Command 组合。true 表示已经执行或吞掉，不再交给菜单和输入法。
    func performKeyEquivalent(_ key: KeyFields) -> Bool
    func mouseButton(press: Bool, button: UInt8, mods: UInt32, at point: CGPoint, clickCount: UInt8)
    func mouseMove(at point: CGPoint, mods: UInt32)
    func mouseExit()
    func scroll(
        at point: CGPoint, dx: Double, dy: Double, precise: Bool, phase: UInt8,
        momentumPhase: UInt8, mods: UInt32)
    /// view 的尺寸（点）或 scale 变了。
    func resize(size: CGSize, scale: CGFloat)
    /// 用户开始或结束拖窗口边缘改尺寸：拖动期间网格停在开始拖时的位置，松手再居中（sotty.h 的
    /// sotty_window_live_resize）。
    func liveResize(_ active: Bool)
    /// 输入法的预编辑。nil 表示清掉；selected 是 setMarkedText 给的 selectedRange（UTF-16），原样传。
    func imePreedit(_ text: String?, selected: NSRange)
    /// 输入法提交的文字（组字结束、不在 keyDown 里的 insertText）。
    func imeCommit(_ text: String)
    /// 最近一次 SET_IME_RECT：点，原点在 view 左上角。
    var imeRect: NSRect? { get }
    /// 一次按键开始了（keyDown 在交给输入法之前；flagsChanged 只在 fn 按下时）：Rust 在 IME_CANCEL
    /// 之后丢掉输入法的文字，到这里才停。
    func keyBegan()
    /// 活动 pane 有没有选区（只选中了空白也算）。便宜，Services 会频繁地问。
    var hasSelection: Bool { get }
    /// 选区的文字，没有时 nil。可能有密码之类，不要写进日志。
    func selectionText() -> String?
    /// VoiceOver 读的快照（sotty_window_a11y_view）：活动 pane 上一帧画出来的文字（视口，行间 \n）、
    /// 光标、选区。取不到时（正在画、没有活动 pane）nil。文字可能有密码之类，不要写进日志。
    func a11yView() -> A11yView?
    /// 快照 stamp 的文字里 range 盖住的格子的外框：点，原点在 view 左上角，y 向下。编号过期、越界时 nil。
    func a11yRect(stamp: UInt64, range: NSRange) -> CGRect?
    /// 一点（同上）落在快照 stamp 的文字的哪个下标上。编号过期时 nil。
    func a11yIndex(stamp: UInt64, at point: CGPoint) -> Int?
    /// 最后一份 TABS_CHANGED。
    var tabs: TabSnapshot { get }
    /// tab 条和侧栏上的元素（sotty_window_a11y_chrome）。取不到（窗口正在关）时 nil。
    func a11yChrome() -> A11yChrome?
    /// VoiceOver 对其中一项做的动作（sotty_window_a11y_perform）：kind 是 SOTTY_A11Y_ITEM_*，action 是
    /// sotty_a11y_action_e。项已经不在了时 false。
    func a11yPerform(kind: UInt8, id: UInt64, action: UInt8) -> Bool
    /// 拖放（Drop.swift）：文件或文字在 point 松开。返回粘了没有（挂上了确认也算）。
    func dropFiles(_ urls: [URL], at point: CGPoint) -> Bool
    func dropText(_ text: String, at point: CGPoint) -> Bool
    /// 拖 tab、pane（Drop.swift 的 ChromeDrop）：指针在 point 时 Rust 的回答，空的是不收。
    func dropHover(_ item: ChromeDrop, at point: CGPoint) -> DropHover
    /// 拖动离开了 view。
    func dropExit()
    /// 在 point 松手：Rust 按落点做（插进 tab 条、分屏进 pane、换位置），返回收了没有。
    func dropPerform(_ item: ChromeDrop, at point: CGPoint) -> Bool
}

extension TerminalInput {
    func performKeyEquivalent(_ key: KeyFields) -> Bool { false }
}

final class TerminalView: NSView {
    weak var input: TerminalInput?
    private var tracking: NSTrackingArea?
    /// 拖 tab、pane 经过时藏起了拖动图像（SOTTY_DROP_HIDE_IMAGE，Drop.swift）。
    var dragImageHidden = false
    /// 指针在叠在上面的控件上，已经报过离开（mouseMoved）。
    private var pointerOnOverlay = false

    // 输入法的状态（TextInput.swift）。
    /// 现在的 marked text，空串表示没有在组字。
    var markedText = ""
    /// 最近一次 setMarkedText 给的 selectedRange。
    var markedSelection = NSRange(location: 0, length: 0)
    /// 在 keyDown 的 interpretKeyEvents 里时不是 nil：这期间 insertText 的文字先攒在这里。
    var keyTextAccumulator: [String]?
    /// IME_CANCEL 期间（discardMarkedText 里）为 true：输入法同步回调的是被取消的组字，忽略。
    var imeSuppressed = false
    /// keyDown 里把事件交给输入法。测试换成模拟输入法的闭包。
    lazy var interpret: (NSEvent) -> Void = { [unowned self] in interpretKeyEvents([$0]) }
    /// VoiceOver 读的快照（TerminalAccessibility.swift）：被问时才取，画完一帧作废。
    var accessibilityScreen: A11yScreen?
    /// 排着的选区检查（accessibilityFrameDrawn），调了就取消。
    var selectionCheck: (() -> Void)?
    /// 上次发 .selectedTextChanged 时的选区或插入点。
    var postedSelection: NSRange?
    /// tab 条、侧栏的元素（ChromeAccessibility.swift），第一次被问时才建。
    var chromeAccessibility: ChromeAccessibility?
    /// 取消组字时调。测试换成模拟输入法同步回调的闭包。
    lazy var discardMarkedText: () -> Void = { [unowned self] in
        inputContext?.discardMarkedText()
    }

    override init(frame: NSRect) {
        super.init(frame: frame)
        wantsLayer = true
        registerForDraggedTypes(DropContent.types + ChromeDrop.types)
        // 内容全由 Metal 画，AppKit 不用重画 layer；新尺寸的帧画出来之前旧帧贴左上角，不拉伸
        // （和 Rust 设的 contentsGravity 一致）。
        layerContentsRedrawPolicy = .never
        layerContentsPlacement = .topLeft
        // 放进窗口之前就设一次，第一帧不会是 1x。
        metalLayer.contentsScale = scale
    }

    override func makeBackingLayer() -> CALayer {
        CAMetalLayer()
    }

    /// wgpu 画进去的 layer。活到 view 释放，sotty_window_free 在那之前。
    var metalLayer: CAMetalLayer {
        // wantsLayer 之后 AppKit 用 makeBackingLayer 建的就是它。
        layer as! CAMetalLayer
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) {
        fatalError("TerminalView is not loaded from a nib")
    }

    override var acceptsFirstResponder: Bool { true }
    // 透明标题栏加铺满内容时，非 opaque 的 view 默认能拖窗口：终端上按住是选文字，不拖窗口。
    override var mouseDownCanMoveWindow: Bool { false }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    /// 现在的 backingScaleFactor。还没放进窗口时用主屏的。
    var scale: CGFloat {
        window?.backingScaleFactor ?? NSScreen.main?.backingScaleFactor ?? 1
    }

    // MARK: 尺寸

    override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        input?.resize(size: newSize, scale: scale)
    }

    override func viewWillStartLiveResize() {
        super.viewWillStartLiveResize()
        input?.liveResize(true)
    }

    override func viewDidEndLiveResize() {
        super.viewDidEndLiveResize()
        input?.liveResize(false)
    }

    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        // 先设 layer 的 scale，Rust 按新 scale 配 drawableSize、当场画一帧。
        metalLayer.contentsScale = scale
        input?.resize(size: bounds.size, scale: scale)
    }

    // MARK: 键盘

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        // 终端上的原生输入框也在这棵 view 树里；它们编辑时不查终端绑定。
        guard window?.firstResponder === self, event.type == .keyDown,
            event.modifierFlags.contains(.command),
            var fields = KeyTranslation.fields(for: event)
        else { return super.performKeyEquivalent(with: event) }
        fields.composing = !markedText.isEmpty
        if input?.performKeyEquivalent(fields) == true { return true }
        return super.performKeyEquivalent(with: event)
    }

    override func keyDown(with event: NSEvent) { keyDownWithInputMethod(event) }
    override func keyUp(with event: NSEvent) { sendKey(event) }
    override func flagsChanged(with event: NSEvent) {
        if KeyTranslation.isFunctionKeyPress(event) {
            input?.keyBegan()
        }
        sendKey(event)
    }

    func sendKey(_ event: NSEvent) {
        if let fields = KeyTranslation.fields(for: event) {
            input?.key(fields)
        }
    }

    // MARK: 鼠标

    override func mouseDown(with event: NSEvent) { button(event, press: true) }
    override func mouseUp(with event: NSEvent) { button(event, press: false) }
    override func rightMouseDown(with event: NSEvent) { button(event, press: true) }
    override func rightMouseUp(with event: NSEvent) { button(event, press: false) }
    override func otherMouseDown(with event: NSEvent) { button(event, press: true) }
    override func otherMouseUp(with event: NSEvent) { button(event, press: false) }

    /// 指针在叠在上面的控件（查找栏、改名的输入框）上时报一次离开，不报移动：Rust 不按被盖住的格子
    /// 改光标、画链接下划线，控件自己的光标生效。按着键拖（选区）照常报。
    override func mouseMoved(with event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        if subviews.contains(where: { !$0.isHidden && $0.frame.contains(point) }) {
            if !pointerOnOverlay { input?.mouseExit() }
            pointerOnOverlay = true
            return
        }
        pointerOnOverlay = false
        move(event)
    }
    override func mouseDragged(with event: NSEvent) { move(event) }
    override func rightMouseDragged(with event: NSEvent) { move(event) }
    override func otherMouseDragged(with event: NSEvent) { move(event) }

    override func mouseExited(with event: NSEvent) {
        pointerOnOverlay = false
        input?.mouseExit()
    }

    override func scrollWheel(with event: NSEvent) {
        input?.scroll(
            at: point(of: event),
            dx: event.scrollingDeltaX,
            dy: event.scrollingDeltaY,
            precise: event.hasPreciseScrollingDeltas,
            phase: UInt8(truncatingIfNeeded: event.phase.rawValue),
            momentumPhase: UInt8(truncatingIfNeeded: event.momentumPhase.rawValue),
            mods: KeyTranslation.mods(event.modifierFlags))
    }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking {
            removeTrackingArea(tracking)
        }
        let area = NSTrackingArea(
            rect: .zero,
            options: [.mouseMoved, .mouseEnteredAndExited, .activeAlways, .inVisibleRect],
            owner: self)
        addTrackingArea(area)
        tracking = area
    }

    private func button(_ event: NSEvent, press: Bool) {
        // buttonNumber：0 左、1 右、2 中、3 后退、4 前进。更大的 Rust 忽略。
        let button = UInt8(clamping: max(event.buttonNumber, 0))
        input?.mouseButton(
            press: press,
            button: button,
            mods: KeyTranslation.mods(event.modifierFlags),
            at: point(of: event),
            clickCount: press ? UInt8(clamping: max(event.clickCount, 0)) : 0)
    }

    private func move(_ event: NSEvent) {
        input?.mouseMove(at: point(of: event), mods: KeyTranslation.mods(event.modifierFlags))
    }

    // MARK: Services

    /// 有选区时把文字交给 Services（"Search With Google" 这类）。只做发送：服务返回的文字不收，
    /// 终端里没有可以替换的已提交文本。
    override func validRequestor(
        forSendType sendType: NSPasteboard.PasteboardType?,
        returnType: NSPasteboard.PasteboardType?
    ) -> Any? {
        if returnType == nil, sendType == .string, input?.hasSelection == true {
            return self
        }
        return super.validRequestor(forSendType: sendType, returnType: returnType)
    }

    /// 事件的位置，换成原点在左上角。view 不翻转（isFlipped 为 false），换算按不翻转写。
    func point(of event: NSEvent) -> CGPoint {
        topLeft(convert(event.locationInWindow, from: nil))
    }

    /// view 坐标换成原点在左上角、y 向下。
    func topLeft(_ p: NSPoint) -> CGPoint {
        CGPoint(x: p.x, y: bounds.height - p.y)
    }
}

extension TerminalView: NSServicesMenuRequestor {
    /// 系统给的 pasteboard 是这次服务专用的，不是通用剪贴板。只选中了空白时没有文字，返回 false。
    func writeSelection(to pboard: NSPasteboard, types: [NSPasteboard.PasteboardType]) -> Bool {
        guard types.contains(.string), let text = input?.selectionText() else { return false }
        pboard.clearContents()
        return pboard.setString(text, forType: .string)
    }
}
