// tab 上的状态图标（kelp-app.md §6.4；KELP_EFFECT_TABS_CHANGED 的 status 和 tooltip）。侧栏（4a-2）
// 和顶部 tab 条（4a-3）共用。图标朴素、说明用途，不用 Sparkles 这类（AGENTS.md）。

import AppKit

/// 一个 tab 的状态图标：working 时转 spinner，开了 Reduce Motion 时换成静态图标；其余是 SF Symbol。
/// tooltip 只挂在这里，不挂在整个 tab 上。自己不是辅助功能元素：VoiceOver 读的是 tab 那一格，
/// label 是标题接上 tooltip（TabAccessibility.swift）。
@MainActor
final class TabStatusIcon: NSView {
    /// 图标的边长（点）。
    static let side: CGFloat = 14
    /// 系统的 Reduce Motion。测试换掉它，再调 reduceMotionChanged()。
    static var reduceMotion: @MainActor () -> Bool = {
        NSWorkspace.shared.accessibilityDisplayShouldReduceMotion
    }

    var status: TabStatus? {
        didSet { if status != oldValue { update() } }
    }

    var tooltip: String? {
        didSet { toolTip = tooltip }
    }

    private let image = NSImageView()
    /// 正在转的 spinner。不是 working、或者开了 Reduce Motion 时没有，不只是藏起来。
    private(set) var spinner: NSProgressIndicator?
    private var observer: NSObjectProtocol?

    init() {
        super.init(frame: NSRect(x: 0, y: 0, width: Self.side, height: Self.side))
        image.frame = bounds
        image.autoresizingMask = [.width, .height]
        image.imageScaling = .scaleProportionallyDown
        image.setAccessibilityElement(false)
        addSubview(image)
        setAccessibilityElement(false)
        observer = NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.accessibilityDisplayOptionsDidChangeNotification, object: nil,
            queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.reduceMotionChanged() }
        }
        update()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("not used") }

    deinit {
        if let observer { NSWorkspace.shared.notificationCenter.removeObserver(observer) }
    }

    override var intrinsicContentSize: NSSize { NSSize(width: Self.side, height: Self.side) }

    /// 系统的 Reduce Motion 变了：working 的 spinner 和静态图标互换。
    func reduceMotionChanged() { update() }

    private func update() {
        let spins = status == .working && !Self.reduceMotion()
        if spins, spinner == nil {
            let spinner = NSProgressIndicator(frame: bounds)
            spinner.style = .spinning
            spinner.controlSize = .small
            spinner.isIndeterminate = true
            spinner.autoresizingMask = [.width, .height]
            spinner.setAccessibilityElement(false)
            addSubview(spinner)
            spinner.startAnimation(nil)
            self.spinner = spinner
        } else if !spins, let spinner {
            spinner.stopAnimation(nil)
            spinner.removeFromSuperview()
            self.spinner = nil
        }
        image.image = spins ? nil : Self.symbolImage(for: status)
        image.contentTintColor = Self.tint(for: status)
        image.isHidden = image.image == nil
    }

    /// 静态图标的 SF Symbol。working 的这一个只在开了 Reduce Motion 时用。
    static func symbol(for status: TabStatus?) -> String? {
        switch status {
        case .working: "circle.dotted"
        case .blocked, .done: "circle.fill"
        case .doneSeen: "checkmark"
        case .error: "exclamationmark.triangle.fill"
        case nil: nil
        }
    }

    /// 颜色照 kelp-app.md §6.4：blocked 强调色、done 中性色、看过的勾淡色。
    static func tint(for status: TabStatus?) -> NSColor? {
        switch status {
        case .working, .done: .secondaryLabelColor
        case .blocked: .controlAccentColor
        case .doneSeen: .tertiaryLabelColor
        case .error: .systemRed
        case nil: nil
        }
    }

    static func symbolImage(for status: TabStatus?) -> NSImage? {
        guard let name = symbol(for: status) else { return nil }
        // 圆点画小一点，和勾、三角的视觉重量差不多。
        let dot = status == .blocked || status == .done
        let config = NSImage.SymbolConfiguration(
            pointSize: 10, weight: .semibold, scale: dot ? .small : .medium)
        return NSImage(systemSymbolName: name, accessibilityDescription: nil)?
            .withSymbolConfiguration(config)
    }
}
