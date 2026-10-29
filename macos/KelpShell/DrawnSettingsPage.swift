// General 的平台适配。布局、命中和状态在 Rust；这里只接系统事件、Metal layer 和 AX。
import AppKit
import CKelp
import QuartzCore
import SwiftUI

struct DrawnSettingsPage: View {
    @ObservedObject var model: SettingsModel
    @State private var failed = false
    var body: some View {
        if failed, let page = model.state.pages.first(where: { $0.id == "general" }) {
            FormPage(model: model, page: page)
        } else {
            DrawnSettingsHost(model: model, onFailure: { failed = true })
        }
    }
}

private struct DrawnSettingsHost: NSViewRepresentable {
    @ObservedObject var model: SettingsModel
    var onFailure: () -> Void
    func makeNSView(context: Context) -> DrawnSettingsView { DrawnSettingsView() }
    func updateNSView(_ view: DrawnSettingsView, context: Context) {
        view.onFailure = onFailure
        view.sendConfiguration = { [weak model] event in model?.send(event) }
        view.update(json: model.sourceJSON)
        view.reveal(model.highlight)
    }
    static func dismantleNSView(_ view: DrawnSettingsView, coordinator: ()) {
        view.stopDrawing()
    }
}

final class DrawnSettingsView: NSView {
    private var page: OpaquePointer?
    private var sourceJSON = ""
    private var highlight: String?
    private var tracking: NSTrackingArea?
    private var redraw: DispatchWorkItem?
    private var retries = 0
    private var elements: [String: SettingsAccessibilityElement] = [:]
    private var orderedElements: [SettingsAccessibilityElement] = []
    var onFailure: () -> Void = {}
    var sendConfiguration: ([String: Any]) -> Void = { _ in }
    private(set) var renderedFrames = 0

    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }
    override var wantsUpdateLayer: Bool { true }
    override func makeBackingLayer() -> CALayer { CAMetalLayer() }

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
        page = kelp_settings_page_new(Unmanaged.passUnretained(layer!).toOpaque())
        setAccessibilityElement(false)
        setAccessibilityRole(.group)
        setAccessibilityLabel("General")
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    deinit {
        redraw?.cancel()
        kelp_settings_page_free(page)
    }

    func update(json: String) {
        if sourceJSON != json {
            sourceJSON = json
            json.withCString { kelp_settings_page_update(page, $0) }
        }
        layoutPage()
        invalidate()
    }

    func reveal(_ target: String?) {
        guard target != highlight else { return }
        highlight = target
        if let target, target.hasPrefix("general/"), let label = target.split(separator: "/").last {
            input(["type": "reveal", "label": String(label)])
        } else { input(["type": "reveal", "label": NSNull()]) }
    }

    func stopDrawing() {
        redraw?.cancel()
        redraw = nil
    }

    private func invalidate() {
        retries = 0
        needsDisplay = true
    }

    override func layout() {
        super.layout()
        layoutPage()
        invalidate()
    }

    private var scale: CGFloat { window?.backingScaleFactor ?? 1 }
    private var dark: Bool { effectiveAppearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua }

    private func layoutPage() {
        _ = kelp_settings_page_frame(page, bounds.width, bounds.height, scale, dark, false)
        refreshAccessibility()
    }

    override func updateLayer() {
        // 隐藏测试和页面缓存绝不取 drawable，也不创建 GPU。
        guard let window, window.isVisible, !isHiddenOrHasHiddenAncestor,
              bounds.width > 0, bounds.height > 0 else { return }
        layer?.contentsScale = scale
        let again = kelp_settings_page_frame(page, bounds.width, bounds.height, scale, dark, true)
        renderedFrames += 1
        refreshAccessibility()
        if again == 2 {
            stopDrawing()
            DispatchQueue.main.async { [weak self] in self?.onFailure() }
        } else if again == 1, retries < 120 {
            retries += 1
            redraw?.cancel()
            let work = DispatchWorkItem { [weak self] in self?.needsDisplay = true }
            redraw = work
            DispatchQueue.main.asyncAfter(deadline: .now() + 1.0 / 60.0, execute: work)
        }
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if window == nil { stopDrawing() }
        layoutPage()
        invalidate()
    }
    override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        layoutPage()
        invalidate()
    }
    override func viewDidChangeEffectiveAppearance() {
        super.viewDidChangeEffectiveAppearance()
        invalidate()
    }
    override func viewDidUnhide() { super.viewDidUnhide(); invalidate() }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking { removeTrackingArea(tracking) }
        let area = NSTrackingArea(rect: .zero, options: [.activeInKeyWindow, .inVisibleRect, .mouseMoved, .mouseEnteredAndExited], owner: self)
        addTrackingArea(area)
        tracking = area
    }

    func input(_ event: [String: Any]) {
        guard let data = try? JSONSerialization.data(withJSONObject: event),
              let text = String(data: data, encoding: .utf8) else { return }
        let result = text.withCString { kelp_settings_page_input(page, $0) }
        let action = result.ptr == nil ? nil : Clipboard.string(result).data(using: .utf8)
        kelp_string_free(result)
        // Rust 借用已经结束，配置提交可同步刷新本视图。
        guard let action, let response = (try? JSONSerialization.jsonObject(with: action)) as? [String: Any] else { return }
        if let event = response["event"] as? [String: Any] {
            if let host = event["host"] as? String {
                if host == "focus_previous" { window?.selectPreviousKeyView(self) }
                else if host == "focus_next" { window?.selectNextKeyView(self) }
            } else { sendConfiguration(event) }
        }
        if response["redraw"] as? Bool == true {
            layoutPage()
            invalidate()
        }
    }
    private func pointer(_ type: String, _ event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        input(["type": type, "x": point.x, "y": point.y])
    }
    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        pointer("down", event)
    }
    override func mouseUp(with event: NSEvent) { pointer("up", event) }
    override func mouseMoved(with event: NSEvent) { pointer("move", event) }
    override func mouseDragged(with event: NSEvent) { pointer("move", event) }
    override func mouseExited(with event: NSEvent) { input(["type": "move", "x": -1, "y": -1]) }
    override func scrollWheel(with event: NSEvent) {
        let delta = -event.scrollingDeltaY * (event.hasPreciseScrollingDeltas ? 1 : 16)
        input(["type": "scroll", "delta": delta])
    }
    override func becomeFirstResponder() -> Bool {
        let event = NSApp.currentEvent
        input(["type": "focus", "active": true,
               "keyboard": event?.type == .keyDown && event?.keyCode == 48,
               "backward": event?.modifierFlags.contains(.shift) ?? false])
        return true
    }
    override func resignFirstResponder() -> Bool {
        input(["type": "focus", "active": false])
        return true
    }
    override func keyDown(with event: NSEvent) {
        guard event.modifierFlags.intersection([.command, .control, .option]).isEmpty else {
            super.keyDown(with: event); return
        }
        let key: String
        switch event.keyCode {
        case 48: key = event.modifierFlags.contains(.shift) ? "backtab" : "tab"
        case 36, 76: key = "enter"
        case 49: key = "space"
        case 53: key = "escape"
        case 125: key = "down"
        case 126: key = "up"
        default: super.keyDown(with: event); return
        }
        input(["type": "key", "key": key])
    }

    private func refreshAccessibility() {
        let result = kelp_settings_page_accessibility(page)
        defer { kelp_string_free(result) }
        guard result.ptr != nil,
              let data = Clipboard.string(result).data(using: .utf8),
              let rows = (try? JSONSerialization.jsonObject(with: data)) as? [[String: Any]] else { return }
        var next: [String: SettingsAccessibilityElement] = [:]
        orderedElements = rows.compactMap { row in
            guard let id = row["id"] as? String else { return nil }
            let element = elements[id] ?? SettingsAccessibilityElement(id: id, view: self)
            element.update(row)
            next[id] = element
            return element
        }.sorted { a, b in
            a.rect.minY == b.rect.minY ? a.rect.minX < b.rect.minX : a.rect.minY < b.rect.minY
        }
        let changed = Set(next.keys) != Set(elements.keys)
        elements = next
        if changed { NSAccessibility.post(element: self, notification: .layoutChanged) }
    }
    override func accessibilityChildren() -> [Any]? { orderedElements }
    override var accessibilityFocusedUIElement: Any? {
        orderedElements.first { $0.isAccessibilityFocused() } ?? self
    }
    override func accessibilityHitTest(_ point: NSPoint) -> Any? {
        guard screenRect(bounds).contains(point) else { return nil }
        return orderedElements.first { $0.accessibilityFrame().contains(point) } ?? self
    }
    func screenRect(_ rect: NSRect) -> NSRect {
        guard let window else { return .zero }
        return window.convertToScreen(convert(rect, to: nil))
    }
}

final class SettingsAccessibilityElement: NSAccessibilityElement {
    let id: String
    weak var view: DrawnSettingsView?
    var rect = NSRect.zero
    private var focused = false
    init(id: String, view: DrawnSettingsView) {
        self.id = id
        self.view = view
        super.init()
        setAccessibilityParent(view)
    }
    func update(_ row: [String: Any]) {
        let oldValue = accessibilityValue() as? NSObject
        let wasFocused = isAccessibilityFocused()
        let role: NSAccessibility.Role
        switch row["role"] as? String {
        case "switch": role = .checkBox
        case "popup": role = .popUpButton
        case "option": role = .radioButton
        case "text": role = .staticText
        default: role = .button
        }
        setAccessibilityRole(role)
        setAccessibilityLabel(row["label"] as? String)
        let value = row["value"] is NSNull ? nil : row["value"]
        setAccessibilityValue(value)
        setAccessibilityEnabled(row["enabled"] as? Bool ?? false)
        focused = row["focused"] as? Bool ?? false
        setAccessibilityExpanded(row["expanded"] as? Bool ?? false)
        if let r = row["rect"] as? [Double], r.count == 4 {
            rect = NSRect(x: r[0], y: r[1], width: r[2], height: r[3])
        }
        if oldValue != value as? NSObject { NSAccessibility.post(element: self, notification: .valueChanged) }
        if !wasFocused && isAccessibilityFocused() { NSAccessibility.post(element: self, notification: .focusedUIElementChanged) }
    }
    override func accessibilityFrame() -> NSRect {
        MainActor.assumeIsolated {
            guard let view else { return .zero }
            let visible = rect.intersection(view.bounds)
            return visible.isNull ? .zero : view.screenRect(visible)
        }
    }
    override func isAccessibilityFocused() -> Bool { focused }
    override func setAccessibilityFocused(_ focused: Bool) {
        guard focused, isAccessibilityEnabled(), accessibilityRole() != .staticText else { return }
        MainActor.assumeIsolated {
            guard let view, view.window != nil, !view.isHiddenOrHasHiddenAncestor else { return }
            if view.window?.isVisible == true { view.window?.makeFirstResponder(view) }
            view.input(["type": "focus_item", "id": id])
        }
    }
    override func accessibilityPerformPress() -> Bool {
        guard isAccessibilityEnabled(), accessibilityRole() != .staticText else { return false }
        return MainActor.assumeIsolated {
            guard let view, view.window != nil, !view.isHiddenOrHasHiddenAncestor else { return false }
            view.input(["type": "activate", "id": id])
            return true
        }
    }
}
