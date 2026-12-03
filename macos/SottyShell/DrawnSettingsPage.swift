// 设置窗口的平台适配。Rust 持有分类、布局、命中和表单草稿；这里接显示、系统输入及 AX。
import AppKit
import CSotty
import Combine
import QuartzCore
import UniformTypeIdentifiers

final class DrawnSettingsView: NSView {
    private var page: OpaquePointer?
    private var sourceJSON = ""
    private var tracking: NSTrackingArea?
    private var observation: AnyCancellable?
    private var observers: [NSObjectProtocol] = []
    private var updateScheduled = false
    private var needsFrame = true
    private var renderingFailed = false
    private var retryFrames = 0
    private(set) var frameLink: FrameLink?
    private var elements: [String: SettingsAccessibilityElement] = [:]
    private var orderedElements: [SettingsAccessibilityElement] = []
    private weak var model: SettingsModel?
    private var pointerEvent: NSEvent?
    let editor = SettingsTextEditor()
    var onFailure: () -> Void = {}
    var sendConfiguration: ([String: Any]) -> Void = { _ in }
    /// 自动测试替换绘制调用；默认隐藏窗口永不取 drawable。
    var renderFrame: (OpaquePointer?, Double, Double, Double, Bool, Bool) -> UInt8 = {
        sotty_settings_page_frame($0, $1, $2, $3, $4, $5)
    }
    var isOnScreen: (NSWindow) -> Bool = { $0.isVisible && $0.occlusionState.contains(.visible) }
    var chooseImportFile: (NSWindow, @escaping (String?) -> Void) -> Void = { window, done in
        guard window.isVisible, window.attachedSheet == nil else { return done(nil) }
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        if let type = UTType(filenameExtension: "itermcolors") { panel.allowedContentTypes = [type] }
        panel.beginSheetModal(for: window) { response in done(response == .OK ? panel.url?.path : nil) }
    }
    private(set) var renderedFrames = 0
    private(set) var requestedFrames = 0

    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }
    override var wantsUpdateLayer: Bool { true }
    override func makeBackingLayer() -> CALayer { CAMetalLayer() }

    override init(frame frameRect: NSRect) {
        super.init(frame: frameRect)
        wantsLayer = true
        page = sotty_settings_page_new(Unmanaged.passUnretained(layer!).toOpaque())
        setAccessibilityElement(false)
        setAccessibilityRole(.group)
        setAccessibilityLabel("Settings")
        editor.changed = { [weak self] in self?.editingChanged() }
    }
    required init?(coder: NSCoder) { fatalError("init(coder:) has not been implemented") }
    deinit {
        observation?.cancel()
        for token in observers { NotificationCenter.default.removeObserver(token) }
        // FrameLink 的宿主在主线程创建/释放，退出 view 树时已停止。
        MainActor.assumeIsolated { frameLink?.invalidate() }
        sotty_settings_page_free(page)
    }

    func connect(model: SettingsModel) {
        self.model = model
        sendConfiguration = { [weak model] event in model?.send(event) }
        observation = model.objectWillChange.sink { [weak self] in self?.scheduleModelUpdate() }
        updateFromModel()
    }

    private func scheduleModelUpdate() {
        guard !updateScheduled else { return }
        updateScheduled = true
        // objectWillChange 发生在赋值前；合并同一轮配置结果和录制状态的通知。
        DispatchQueue.main.async { [weak self] in
            guard let self else { return }
            self.updateScheduled = false
            self.updateFromModel()
        }
    }

    func updateFromModel() {
        guard let model else { return }
        // 解不开新状态时清掉旧表单，避免继续操作已失效的配置快照。
        let data = Data(model.sourceJSON.utf8)
        var state = (try? JSONSerialization.jsonObject(with:data)) as? [String:Any] ?? [:]
        let classes = model.state.pages.flatMap(\.sections).flatMap(\.items).compactMap(\.requiresClass)
        var temporary: [String: Any] = [
            "fonts": Fonts.all,
            "unavailable_classes": classes.filter { NSClassFromString($0) == nil },
            "capturing": model.shortcutDraft?.isCapturing == true,
            "recording_command": model.shortcutDraft?.command as Any? ?? NSNull(),
            "recording_index": model.shortcutDraft?.replacing as Any? ?? NSNull(),
        ]
        if let notice = model.shortcutNotice {
            temporary["shortcut_notice"] = ["command": notice.command as Any? ?? NSNull(), "message": notice.message]
        }
        state["_ui"] = temporary
        guard let result = try? JSONSerialization.data(withJSONObject: state, options: [.sortedKeys]),
              let text = String(data: result, encoding: .utf8) else { return }
        update(json: text)
    }

    func update(json: String) {
        if sourceJSON != json {
            sourceJSON = json
            json.withCString { sotty_settings_page_update(page, $0) }
        }
        layoutPage()
        requestFrame()
    }

    func stopDrawing() { frameLink?.invalidate(); frameLink = nil }

    func requestFrame() {
        requestedFrames += 1
        needsFrame = true
        retryFrames = 0
        frameLink?.resume()
    }

    /// orderFront 后明确请求首帧，不能依赖 hidden 时消费过的 needsDisplay。
    func windowBecameVisible() {
        if renderingFailed {
            renderingFailed = false
            input(["type": "retry_renderer"])
        }
        layoutPage()
        requestFrame()
    }

    override func layout() {
        super.layout()
        layoutPage()
        requestFrame()
    }
    private var scale: CGFloat { window?.backingScaleFactor ?? 1 }
    private var dark: Bool { effectiveAppearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua }

    private func layoutPage() {
        _ = renderFrame(page, bounds.width, bounds.height, scale, dark, false)
        refreshAccessibility()
    }

    // AppKit 的 layer invalidation 只是补充；实际帧由与终端共用的 FrameLink 调度。
    override func updateLayer() { requestFrame() }

    @discardableResult
    func drawFrame() -> Bool {
        guard needsFrame, !renderingFailed, let window, isOnScreen(window),
              !isHiddenOrHasHiddenAncestor, bounds.width > 0, bounds.height > 0 else { return false }
        needsFrame = false
        layer?.contentsScale = scale
        let outcome = renderFrame(page, bounds.width, bounds.height, scale, dark, true)
        renderedFrames += 1
        if outcome == 2 {
            renderingFailed = true
            DispatchQueue.main.async { [weak self] in self?.onFailure() }
            return false
        }
        if outcome == 1 {
            retryFrames += 1
            needsFrame = retryFrames < 120
            if !needsFrame {
                NSLog("Sotty settings: drawing did not complete after 120 frames.")
                renderingFailed = true
                DispatchQueue.main.async { [weak self] in self?.onFailure() }
            }
        }
        return needsFrame
    }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        for token in observers { NotificationCenter.default.removeObserver(token) }
        observers.removeAll()
        stopDrawing()
        guard let window else { finishEditing(commit: false); return }
        frameLink = FrameLink(makeLink: { self.displayLink(target: $0, selector: $1) }, frame: { [weak self] _ in
            self?.drawFrame() ?? false
        })
        for name in [NSWindow.didBecomeKeyNotification, NSWindow.didDeminiaturizeNotification, NSWindow.didChangeOcclusionStateNotification] {
            observers.append(NotificationCenter.default.addObserver(forName: name, object: window, queue: .main) { [weak self] _ in
                MainActor.assumeIsolated { self?.windowBecameVisible() }
            })
        }
        observers.append(NotificationCenter.default.addObserver(forName: NSWindow.didResignKeyNotification, object: window, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated {
                self?.finishEditing(commit: true)
                self?.model?.cancelShortcut()
                self?.input(["type":"focus", "active":false])
            }
        })
        layoutPage()
        requestFrame()
    }
    override func viewDidChangeBackingProperties() { super.viewDidChangeBackingProperties(); layoutPage(); requestFrame() }
    override func viewDidChangeEffectiveAppearance() { super.viewDidChangeEffectiveAppearance(); requestFrame() }
    override func viewDidUnhide() { super.viewDidUnhide(); windowBecameVisible() }

    override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let tracking { removeTrackingArea(tracking) }
        let area = NSTrackingArea(rect: .zero, options: [.activeInKeyWindow, .inVisibleRect, .mouseMoved, .mouseEnteredAndExited], owner: self)
        addTrackingArea(area); tracking = area
    }

    func input(_ event: [String: Any]) {
        // AX 激活/程序导航也必须先结束旧编辑；不能等 Rust 已换 draft 后再提交。
        if let current = editor.id, let type = event["type"] as? String,
           ["activate", "focus_item", "navigate"].contains(type),
           event["id"] as? String != current {
            finishEditing(commit:true)
        }
        guard let data = try? JSONSerialization.data(withJSONObject: event),
              let text = String(data: data, encoding: .utf8) else { return }
        let result = text.withCString { sotty_settings_page_input(page, $0) }
        let responseData = result.ptr == nil ? nil : Clipboard.string(result).data(using: .utf8)
        sotty_string_free(result)
        guard let responseData,
              let response = (try? JSONSerialization.jsonObject(with: responseData)) as? [String: Any] else { return }
        // 所有 FFI 借用已结束，host 操作现在可以同步刷新配置与页面。
        if let action = response["event"] as? [String: Any] {
            if let host = action["host"] as? String { performHost(host, action) }
            else { sendConfiguration(action); updateFromModel() }
        }
        if response["redraw"] as? Bool == true { layoutPage(); requestFrame() }
    }

    private func performHost(_ host: String, _ action: [String: Any]) {
        switch host {
        case "edit":
            guard let id = action["id"] as? String, let text = action["text"] as? String else { return }
            if editor.id != nil && editor.id != id { finishEditing(commit: true) }
            if window?.isVisible == true { window?.makeFirstResponder(self) }
            editor.begin(id: id, text: text, selectAll: action["select_all"] as? Bool ?? true)
            if let rect = action["rect"] as? [Double], rect.count == 4 { editor.rect = NSRect(x:rect[0],y:rect[1],width:rect[2],height:rect[3]) }
            editingChanged()
        case "text_index":
            guard action["id"] as? String == editor.id, let index = action["index"] as? Int else { return }
            editor.select(index:index,extend:action["extend"] as? Bool ?? false)
        case "focus_previous": window?.selectPreviousKeyView(self)
        case "focus_next": window?.selectNextKeyView(self)
        case "drag_window":
            guard let window, window.isVisible, let event = pointerEvent, event.type == .leftMouseDown else { return }
            window.performDrag(with: event)
        case "choose_import_file":
            guard let window else { return }
            chooseImportFile(window) { [weak self] path in
                guard let self, let path else { return }
                self.model?.chooseFile(path); self.updateFromModel()
            }
        case "reveal_import":
            guard window?.isVisible == true else { return }
            model?.reveal()
        case "shortcut_restore_all": model?.confirmRestoreAll()
        case "shortcut_cancel": model?.cancelShortcut()
        case "shortcut_edit", "shortcut_change", "shortcut_remove", "shortcut_restore":
            guard let model, let id = action["command"] as? String,
                  let command = model.state.shortcuts?.commands.first(where: { $0.id == id }) else { return }
            switch host {
            case "shortcut_edit": _ = model.editShortcut(command, replacing: action["index"] as? Int)
            case "shortcut_change": model.clickShortcutRow(command, event: pointerEvent)
            case "shortcut_remove": model.removeShortcut(command, at: action["index"] as? Int)
            default: model.restoreShortcut(command)
            }
        default: break
        }
        updateFromModel()
    }

    private func pointer(_ type: String, _ event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        pointerEvent = event
        defer { pointerEvent = nil }
        input(["type": type, "x": point.x, "y": point.y])
    }
    override func mouseDown(with event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        if let id = editor.id, editor.rect.contains(point) {
            input(["type":"edit_pointer", "id":id, "x":point.x - editor.rect.minX,"extend":false])
            input(["type":"focus_item", "id":id]); return
        }
        finishEditing(commit: true)
        if let draft = model?.shortcutDraft { model?.cancelRecording(draft.id, click: event.eventNumber) }
        window?.makeFirstResponder(self)
        pointer("down", event)
    }
    override func mouseUp(with event: NSEvent) { pointer("up", event) }
    override func mouseMoved(with event: NSEvent) { pointer("move", event) }
    override func mouseDragged(with event: NSEvent) {
        if let id = editor.id {
            input(["type":"edit_pointer", "id":id,
                   "x":convert(event.locationInWindow, from:nil).x - editor.rect.minX,"extend":true])
        } else { pointer("move", event) }
    }
    override func mouseExited(with event: NSEvent) { input(["type": "move", "x": -1, "y": -1]) }
    override func scrollWheel(with event: NSEvent) {
        // 先提交编辑，避免滚动后的点击使用上一次位置。
        finishEditing(commit: true)
        input(["type": "scroll", "delta": -event.scrollingDeltaY * (event.hasPreciseScrollingDeltas ? 1 : 16)])
    }
    override func becomeFirstResponder() -> Bool {
        let event = NSApp.currentEvent
        input(["type":"focus", "active":true, "keyboard":event?.type == .keyDown && event?.keyCode == 48,
               "backward":event?.modifierFlags.contains(.shift) ?? false])
        return true
    }
    override func resignFirstResponder() -> Bool {
        finishEditing(commit: true)
        model?.cancelShortcut()
        input(["type":"focus", "active":false]); return true
    }

    func recordShortcut(_ event: NSEvent) -> Bool {
        guard let model, let draft = model.shortcutDraft, draft.isCapturing else { return false }
        guard let window, model.recorderWindowIsActive(window) else { model.cancelShortcut(); return false }
        guard event.type == .keyDown else { return false }
        if event.isARepeat { return true }
        let mods = event.modifierFlags.intersection([.command, .control, .option, .shift])
        if event.keyCode == 53 && mods.isEmpty { model.cancelShortcut() }
        else if event.keyCode == 48 && mods.subtracting(.shift).isEmpty {
            model.cancelShortcut()
            input(["type":"key", "key":mods.contains(.shift) ? "backtab":"tab"])
        } else { model.recordShortcut(event) }
        updateFromModel(); return true
    }
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if recordShortcut(event) { return true }
        if editor.id != nil, let key = event.charactersIgnoringModifiers?.lowercased() {
            if let action = MenuKeys.standardEditAction(key, event.modifierFlags) {
                return tryToPerform(action, with:self)
            }
            let mods = event.modifierFlags.intersection(MenuKeys.relevant)
            if key == "z" && (mods == .command || mods == [.command, .shift]) {
                if mods.contains(.shift) { redo(nil) } else { undo(nil) }
                return true
            }
        }
        return super.performKeyEquivalent(with: event)
    }
    override var undoManager: UndoManager? { editor.id == nil ? super.undoManager : editor.textView.undoManager }
    @objc func copy(_ sender: Any?) { if editor.id != nil { editor.textView.copy(sender) } }
    @objc func cut(_ sender: Any?) { if editor.id != nil { editor.textView.cut(sender); editingChanged() } }
    @objc func paste(_ sender: Any?) {
        guard editor.id != nil, let text = NSPasteboard.general.string(forType:.string) else { return }
        insertText(text, replacementRange:NSRange(location:NSNotFound,length:0))
    }
    override func selectAll(_ sender: Any?) { if editor.id != nil { editor.textView.selectAll(sender); editingChanged() } }
    @objc func undo(_ sender: Any?) { if editor.id != nil { editor.textView.undoManager?.undo(); editingChanged() } }
    @objc func redo(_ sender: Any?) { if editor.id != nil { editor.textView.undoManager?.redo(); editingChanged() } }

    override func keyDown(with event: NSEvent) {
        if recordShortcut(event) { return }
        if editor.id != nil {
            if event.keyCode == 53 && !editor.textView.hasMarkedText() { finishEditing(commit: false); return }
            if !editor.textView.hasMarkedText() && [UInt16(36), 76, 48].contains(event.keyCode) {
                finishEditing(commit: true)
                if event.keyCode == 48 { input(["type":"key", "key":event.modifierFlags.contains(.shift) ? "backtab":"tab"]) }
                return
            }
            interpretKeyEvents([event]); return
        }
        guard event.modifierFlags.intersection([.command, .control, .option]).isEmpty else { super.keyDown(with: event); return }
        let key: String
        switch event.keyCode {
        case 48: key = event.modifierFlags.contains(.shift) ? "backtab" : "tab"
        case 36, 76: key = "enter"
        case 49: key = "space"
        case 53: key = "escape"
        case 125: key = "down"
        case 126: key = "up"
        case 123: key = "left"
        case 124: key = "right"
        default: super.keyDown(with: event); return
        }
        input(["type":"key", "key":key])
    }

    func editingChanged() {
        guard let id = editor.id else { return }
        let selected = editor.textView.selectedRange(), marked = editor.textView.markedRange()
        input(["type":"edit_changed", "id":id, "text":editor.textView.string,
               "selection":[selected.location,selected.length],
               "marked":marked.location == NSNotFound ? [0,0] : [marked.location,marked.length]])
    }
    func finishEditing(commit: Bool) {
        guard let id = editor.id else { return }
        let text = editor.textView.string
        editor.end()
        inputContext?.discardMarkedText()
        input(["type":commit ? "edit_commit":"edit_cancel", "id":id, "text":text])
    }

    private func refreshAccessibility() {
        let result = sotty_settings_page_accessibility(page)
        defer { sotty_string_free(result) }
        guard result.ptr != nil, let data = Clipboard.string(result).data(using: .utf8),
              let rows = (try? JSONSerialization.jsonObject(with: data)) as? [[String: Any]] else { return }
        var next: [String: SettingsAccessibilityElement] = [:]
        orderedElements = rows.compactMap { row in
            guard let id = row["id"] as? String else { return nil }
            let element = elements[id] ?? SettingsAccessibilityElement(id: id, view: self)
            element.update(row); next[id] = element
            return element
        }.sorted { a, b in a.rect.minY == b.rect.minY ? a.rect.minX < b.rect.minX : a.rect.minY < b.rect.minY }
        let changed = Set(next.keys) != Set(elements.keys)
        elements = next
        if let id = editor.id {
            if let node = next[id], node.isAccessibilityEnabled() { editor.rect = node.rect }
            else { editor.end(); inputContext?.discardMarkedText() }
        }
        if changed { NSAccessibility.post(element:self, notification:.layoutChanged) }
    }
    override func accessibilityChildren() -> [Any]? { orderedElements }
    override var accessibilityFocusedUIElement: Any? { orderedElements.first { $0.isAccessibilityFocused() } ?? self }
    override func accessibilityHitTest(_ point: NSPoint) -> Any? {
        guard screenRect(bounds).contains(point) else { return nil }
        return orderedElements.first { $0.accessibilityFrame().contains(point) } ?? self
    }
    func screenRect(_ rect: NSRect) -> NSRect {
        guard let window else { return .zero }
        return window.convertToScreen(convert(rect, to:nil))
    }
}

/// 快捷键录制先于窗口菜单执行；录制 Cmd+W 不能关闭设置窗口。
final class DrawnSettingsWindow: NSWindow {
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        if let view = contentView as? DrawnSettingsView, view.recordShortcut(event) { return true }
        return super.performKeyEquivalent(with: event)
    }
}
final class SettingsAccessibilityElement: NSAccessibilityElement {
    let id: String
    weak var view: DrawnSettingsView?
    var rect = NSRect.zero
    private var clip: NSRect?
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
        case "option", "tab", "layout": role = .radioButton
        case "text": role = .staticText
        case "textbox": role = .textField
        default: role = .button
        }
        setAccessibilityRole(role)
        setAccessibilityLabel(row["label"] as? String)
        let value = row["value"] is NSNull ? nil : row["value"]
        super.setAccessibilityValue(value)
        setAccessibilityEnabled(row["enabled"] as? Bool ?? false)
        focused = row["focused"] as? Bool ?? false
        setAccessibilityExpanded(row["expanded"] as? Bool ?? false)
        if let r = row["rect"] as? [Double], r.count == 4 {
            rect = NSRect(x: r[0], y: r[1], width: r[2], height: r[3])
        }
        if let r = row["clip"] as? [Double], r.count == 4 {
            clip = NSRect(x:r[0],y:r[1],width:r[2],height:r[3])
        } else { clip = nil }
        if oldValue != value as? NSObject { NSAccessibility.post(element: self, notification: .valueChanged) }
        if !wasFocused && isAccessibilityFocused() { NSAccessibility.post(element: self, notification: .focusedUIElementChanged) }
    }
    override func setAccessibilityValue(_ value: Any?) {
        guard accessibilityRole() == .textField, isAccessibilityEnabled(), let text = value as? String else { return }
        MainActor.assumeIsolated {
            guard let view, view.window != nil, !view.isHiddenOrHasHiddenAncestor else { return }
            view.input(["type":"activate", "id":id])
            guard view.editor.id == id else { return }
            view.insertText(text, replacementRange:NSRange(location:0,length:view.editor.textView.string.utf16.count))
            view.finishEditing(commit:true)
        }
    }
    override func accessibilityFrame() -> NSRect {
        MainActor.assumeIsolated {
            guard let view else { return .zero }
            let visible = rect.intersection(view.bounds).intersection(clip ?? view.bounds)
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
