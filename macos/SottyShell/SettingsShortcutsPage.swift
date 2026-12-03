// Shortcuts 页（docs/design/shortcuts-editor.md）：和别的页一样是分组的表单，每组一节。行的右边
// 用次要颜色的文字列出组合；点整行（或者行有键盘焦点时按 Return、Space）就在原处录制，录到合法组合
// 直接保存。冲突、Restore All 的确认用挂在窗口上的提示框（SettingsModel.presentAlert）。增删、恢复
// 在行的右键菜单里，VoiceOver 的操作里也有一份。

import AppKit
import SwiftUI

struct ShortcutsPage: View {
  @ObservedObject var model: SettingsModel

  private struct CommandGroup: Identifiable {
    var name: String
    var commands: [ShortcutCommand]
    var id: String { name }
  }

  var body: some View {
    if let state = model.state.shortcuts {
      let groups = groups(model.visibleShortcutCommands)
      ScrollViewReader { proxy in
        Form {
          Section {
            if let problem = state.problem {
              Label(problem, systemImage: "exclamationmark.triangle")
                .foregroundStyle(.red).textSelection(.enabled)
            }
            // 筛选放在表单第一节，不放工具栏：页面在自己的 NSHostingView 里（页缓存），它的
            // toolbar 修饰到不了窗口的工具栏。
            Picker(state.label("show"), selection: $model.shortcutFilter) {
              ForEach(ShortcutFilter.allCases, id: \.self) { filter in
                Text(state.label(filter.rawValue)).tag(filter)
              }
            }
            .pickerStyle(.menu)
            if groups.isEmpty {
              Text(state.label("no_results")).foregroundStyle(.secondary)
            }
          } footer: {
            if groups.isEmpty { footer(state) }
          }
          ForEach(groups) { group in
            Section {
              ForEach(group.commands) { command in
                let id = "shortcuts/" + command.id
                ShortcutRow(model: model, command: command, state: state)
                  .id(id)
                  .listRowBackground(
                    model.highlight == id ? Color.accentColor.opacity(0.18) : nil)
              }
            } header: {
              Text(group.name)
            } footer: {
              if group.id == groups.last?.id { footer(state) }
            }
          }
        }
        .formStyle(.grouped)
        .onChange(of: model.highlight, initial: true) { _, id in
          guard let id else { return }
          withAnimation { proxy.scrollTo(id, anchor: .center) }
        }
      }
      .onChange(of: model.page) { _, page in
        if page != "shortcuts" { model.cancelShortcut() }
      }
      .onChange(of: model.shortcutFilter) { _, _ in model.cancelShortcut() }
      .onDisappear { model.cancelShortcut() }
    }
  }

  private func groups(_ commands: [ShortcutCommand]) -> [CommandGroup] {
    let byGroup = Dictionary(grouping: commands, by: \.group)
    return byGroup.keys.sorted().map { CommandGroup(name: $0, commands: byGroup[$0] ?? []) }
  }

  /// 最后一节下面：两句说明，Restore All 的红字，右下角的 Restore All Defaults…。
  private func footer(_ state: ShortcutsState) -> some View {
    VStack(alignment: .leading, spacing: 6) {
      Text(state.label("scope_note"))
      Text(state.label("terminal_note"))
      if let notice = model.shortcutNotice, notice.command == nil {
        Text(notice.message).foregroundStyle(.red).textSelection(.enabled)
      }
      HStack {
        Spacer()
        Button(state.label("restore_all"), action: model.confirmRestoreAll)
          .font(.body)
          .disabled(!state.editable)
      }
      .padding(.top, 6)
    }
    .font(.caption)
    .foregroundStyle(.secondary)
    .fixedSize(horizontal: false, vertical: true)
  }
}

/// 一条命令：左边名字，右边组合（或录制框），下面是这一行的红字。
struct ShortcutRow: View {
  @ObservedObject var model: SettingsModel
  var command: ShortcutCommand
  var state: ShortcutsState

  var body: some View {
    let draft = model.shortcutDraft.flatMap { $0.command == command.id ? $0 : nil }
    // 等冲突的决定时显示候选，其余时候显示 Rust 给的有效组合。
    let bindings = draft?.bindings ?? command.bindings
    let shown = bindings.isEmpty
      ? state.label("unassigned") : bindings.map(\.display).joined(separator: ", ")
    VStack(alignment: .leading, spacing: 4) {
      // 不能编辑时不显示录制框（模型同时会丢掉候选）。
      if let draft, draft.isCapturing, state.editable {
        HStack(spacing: 8) {
          Text(command.title).lineLimit(1)
          Spacer(minLength: 12)
          ShortcutRecorder(
            title: command.title, prompt: state.label("record_prompt"),
            cancelTitle: state.label("cancel"), focusRequest: draft.focusRequest,
            windowIsActive: model.recorderWindowIsActive,
            record: model.recordShortcut,
            cancel: { [weak model] click in model?.cancelRecording(draft.id, click: click) })
            .frame(width: ShortcutRecorderView.size.width, height: ShortcutRecorderView.size.height)
        }
      } else {
        Button {
          model.clickShortcutRow(command, event: NSApp.currentEvent)
        } label: {
          HStack(spacing: 8) {
            Text(command.title).lineLimit(1).foregroundStyle(.primary)
            Spacer(minLength: 12)
            Text(shown).lineLimit(1).foregroundStyle(.secondary)
          }
          .frame(minHeight: ShortcutRecorderView.size.height)
          .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(!state.editable)
        // 按钮有键盘焦点时 Space 会按下它；Return 也开始录制。
        .onKeyPress(.return) {
          model.changeShortcut(command) ? .handled : .ignored
        }
        .accessibilityLabel(command.title)
        .accessibilityValue(shown)
        .accessibilityHint(state.label("record_hint"))
        .accessibilityActions { actions(dividers: false) }
      }
      if let notice = model.shortcutNotice, notice.command == command.id {
        Text(notice.message)
          .font(.caption).foregroundStyle(.red).textSelection(.enabled)
          .fixedSize(horizontal: false, vertical: true)
      }
    }
    .contextMenu { if state.editable { actions(dividers: true) } }
  }

  /// 右键菜单和 VoiceOver 的操作是同一份（VoiceOver 的没有分隔线）。没有组合时只能新增；只有
  /// 一条时 "Remove ⌘T" 就是全部去掉，不再列 Remove All Shortcuts。
  @ViewBuilder private func actions(dividers: Bool) -> some View {
    if !command.bindings.isEmpty {
      Button(state.label("change")) { model.changeShortcut(command) }
    }
    Button(state.label("add")) { model.editShortcut(command) }
    if !command.bindings.isEmpty {
      if dividers { Divider() }
      ForEach(Array(command.bindings.enumerated()), id: \.offset) { index, binding in
        Button(state.removeLabel(binding)) { model.removeShortcut(command, at: index) }
      }
      if command.bindings.count > 1 {
        Button(state.label("unbind")) { model.removeShortcut(command, at: nil) }
      }
    }
    if command.customized {
      if dividers { Divider() }
      Button(state.label("restore")) { model.restoreShortcut(command) }
    }
  }
}

struct ShortcutRecorder: NSViewRepresentable {
  var title: String
  var prompt: String
  var cancelTitle: String
  var focusRequest: ShortcutFocusRequest
  var windowIsActive: (NSWindow) -> Bool
  var record: (NSEvent) -> Void
  var cancel: (Int?) -> Void

  func makeNSView(context: Context) -> ShortcutRecorderView { ShortcutRecorderView() }
  func updateNSView(_ view: ShortcutRecorderView, context: Context) {
    view.title = title
    view.prompt = prompt
    view.cancelTitle = cancelTitle
    view.windowIsActive = windowIsActive
    view.record = record
    view.cancel = cancel
    view.requestFocus(focusRequest)
  }
}

/// 录制框：只处理交给自己的事件，不监听系统键盘。只在真的是 first responder 时算"录制中"：
/// 拿不到焦点就取消，不留下画着环却收不到键的框。录制期间装两样东西，任何一条结束路径都拆掉：
/// - 这个窗口里的鼠标按下（本地监视器，不吞事件）：点在录制框外就取消。点表单空白、行的文字、
///   节标题都不会改变 first responder，只靠失焦取消不了；点别的行时先取消这一行，按钮照常开始那一行。
/// - 窗口失去 key（切到别的 app、别的窗口）：取消。
/// 另外 Esc、右边的取消按钮、失去 first responder（Tab 走开）、离开窗口（切页）也取消。
final class ShortcutRecorderView: NSView {
  static let size = NSSize(width: 180, height: 22)
  /// 正在录制（装着监视器）的录制框个数，和监视器被调用的次数。测试用它们确认每条结束路径都
  /// 拆掉了监视器。
  private(set) static var recordingCount = 0
  private(set) static var monitorCalls = 0

  var title = "" {
    didSet { setAccessibilityLabel(title) }
  }
  var prompt = "" {
    didSet {
      setAccessibilityValue(prompt)
      needsDisplay = true
    }
  }
  var cancelTitle = "" {
    didSet {
      // 无障碍树里代表按钮的是它的 cell，不设的话读的是符号图片自带的描述（"Close"）。
      cancelButton.setAccessibilityLabel(cancelTitle)
      cancelButton.cell?.setAccessibilityLabel(cancelTitle)
      cancelButton.toolTip = cancelTitle.isEmpty ? nil : cancelTitle
    }
  }
  var record: (NSEvent) -> Void = { _ in }
  /// 取消这次录制，不写盘。参数是取消它的那次鼠标按下的事件号，别的路径是 nil。模型那边按候选
  /// id 判断，晚到的调用不会取消下一次录制。
  var cancel: (Int?) -> Void = { _ in }
  /// 窗口能不能把键盘交给录制框（显示着并且是 key）。测试里的窗口不显示，换成 true。
  var windowIsActive: (NSWindow) -> Bool = { $0.isVisible && $0.isKeyWindow }
  private(set) var cancelButton: NSButton!
  private var focusRequest: ShortcutFocusRequest?
  private var pendingFocus = false
  private var mouseMonitor: Any?
  private var keyObserver: NSObjectProtocol?
  var isRecording: Bool { mouseMonitor != nil }
  override var acceptsFirstResponder: Bool { true }
  override var intrinsicContentSize: NSSize { Self.size }

  override init(frame: NSRect) {
    super.init(frame: frame)
    setAccessibilityElement(true)
    setAccessibilityRole(.button)
    let image = NSImage(systemSymbolName: "xmark.circle.fill", accessibilityDescription: nil)
      ?? NSImage()
    let button = NSButton(image: image, target: self, action: #selector(cancelPressed))
    button.isBordered = false
    button.imagePosition = .imageOnly
    button.contentTintColor = .secondaryLabelColor
    button.refusesFirstResponder = true
    button.frame = NSRect(x: frame.width - 20, y: (frame.height - 16) / 2, width: 16, height: 16)
    button.autoresizingMask = [.minXMargin, .minYMargin, .maxYMargin]
    addSubview(button)
    cancelButton = button
  }
  required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

  override func layout() {
    super.layout()
    cancelButton.frame = NSRect(x: bounds.width - 20, y: (bounds.height - 16) / 2, width: 16, height: 16)
  }

  func requestFocus(_ request: ShortcutFocusRequest) {
    guard focusRequest != request else { return }
    focusRequest = request
    pendingFocus = true
    focusIfAttached()
  }

  override func viewWillMove(toWindow newWindow: NSWindow?) {
    // 录制中被拿出窗口（切页、关窗、行被过滤掉）：不再收得到键，取消。SwiftUI 正在更新界面时
    // 调到这里，改模型留到下一轮。
    if newWindow !== window, isRecording {
      stopRecording()
      DispatchQueue.main.async { [cancel] in cancel(nil) }
    }
    super.viewWillMove(toWindow: newWindow)
  }

  override func viewDidMoveToWindow() {
    super.viewDidMoveToWindow()
    focusIfAttached()
  }

  /// 每次用户手势（点行、选菜单项）给一次焦点许可，只有先拿到许可的录制框去拿焦点。拿到焦点才
  /// 开始录制；窗口不是 key、焦点给不出去时取消这次录制。许可已经被用过（行被重建、同一个候选还有
  /// 别的录制框）时什么都不做：录制归拿到许可的那个框管，它离开窗口时会取消。
  private func focusIfAttached() {
    guard pendingFocus, let window else { return }
    pendingFocus = false
    guard focusRequest?.consume() == true else { return }
    if windowIsActive(window), !isHiddenOrHasHiddenAncestor, window.makeFirstResponder(self) {
      startRecording(in: window)
    } else {
      // SwiftUI 正在更新界面时调到这里，改模型留到下一轮。
      DispatchQueue.main.async { [cancel] in cancel(nil) }
    }
  }

  private func startRecording(in window: NSWindow) {
    guard mouseMonitor == nil else { return }
    Self.recordingCount += 1
    mouseMonitor = NSEvent.addLocalMonitorForEvents(
      matching: [.leftMouseDown, .rightMouseDown, .otherMouseDown]
    ) { [weak self] event in
      MainActor.assumeIsolated {
        Self.monitorCalls += 1
        self?.mouseDownSomewhere(event)
      }
      return event
    }
    keyObserver = NotificationCenter.default.addObserver(
      forName: NSWindow.didResignKeyNotification, object: window, queue: .main
    ) { [weak self] _ in
      MainActor.assumeIsolated { self?.end() }
    }
    needsDisplay = true
  }

  private func stopRecording() {
    if let mouseMonitor {
      NSEvent.removeMonitor(mouseMonitor)
      Self.recordingCount -= 1
    }
    mouseMonitor = nil
    if let keyObserver { NotificationCenter.default.removeObserver(keyObserver) }
    keyObserver = nil
    needsDisplay = true
  }

  /// 鼠标在这个窗口里按下：在录制框（含取消按钮）外就取消。事件照常往下走，点到别的行时
  /// 那一行开始录制。
  func mouseDownSomewhere(_ event: NSEvent) {
    guard isRecording, let window, event.window === window else { return }
    if !bounds.contains(convert(event.locationInWindow, from: nil)) { end(click: event.eventNumber) }
  }

  /// 结束录制、不写盘。`click` 见 `cancel`。
  private func end(click: Int? = nil) {
    stopRecording()
    if window?.firstResponder === self { window?.makeFirstResponder(nil) }
    cancel(click)
  }

  @objc private func cancelPressed() { end() }

  override func mouseDown(with event: NSEvent) {
    if window?.firstResponder !== self { window?.makeFirstResponder(self) }
  }
  override func accessibilityPerformPress() -> Bool { window?.makeFirstResponder(self) ?? false }
  override func becomeFirstResponder() -> Bool {
    needsDisplay = true
    return true
  }
  override func resignFirstResponder() -> Bool {
    // Tab 走开、焦点被别的控件拿走：不再收得到键，停止录制。回调里会把这个 view 从界面上拿掉，
    // 等 AppKit 换完 first responder 再通知。
    let recording = isRecording
    stopRecording()
    if recording { DispatchQueue.main.async { [cancel] in cancel(nil) } }
    return true
  }
  override func flagsChanged(with event: NSEvent) {}

  override func performKeyEquivalent(with event: NSEvent) -> Bool {
    guard window?.firstResponder === self, event.type == .keyDown,
      event.modifierFlags.contains(.command)
    else { return false }
    keyDown(with: event)
    return true
  }

  override func keyDown(with event: NSEvent) {
    guard window?.firstResponder === self, event.type == .keyDown, !event.isARepeat else { return }
    let mods = event.modifierFlags.intersection([.command, .control, .option, .shift])
    if event.keyCode == 53 && mods.isEmpty {
      end()
    } else if event.keyCode == 48 && mods.subtracting(.shift).isEmpty {
      if mods.contains(.shift) { window?.selectPreviousKeyView(self) }
      else { window?.selectNextKeyView(self) }
    } else {
      // 合法组合由 Rust 归一化后直接保存，SwiftUI 用组合文字换掉录制框；无效按键时保留焦点重试。
      record(event)
    }
  }

  /// Esc 经文本系统走到这里时（例如别的视图把按键转成命令）也是取消。
  override func cancelOperation(_ sender: Any?) { end() }

  override func draw(_ dirtyRect: NSRect) {
    // 真的在录制（是 first responder）时外圈是 keyboardFocusIndicatorColor 的环；否则只画细边。
    // 里面是文本框的底色，提示字用次要颜色，右边留给取消按钮。
    let focused = isRecording && window?.firstResponder === self
    if focused {
      let ring = NSBezierPath(roundedRect: bounds.insetBy(dx: 1.5, dy: 1.5), xRadius: 6, yRadius: 6)
      NSColor.keyboardFocusIndicatorColor.setStroke()
      ring.lineWidth = 3
      ring.stroke()
    }
    let field = NSBezierPath(roundedRect: bounds.insetBy(dx: 3, dy: 3), xRadius: 4, yRadius: 4)
    NSColor.textBackgroundColor.setFill()
    field.fill()
    if !focused {
      NSColor.separatorColor.setStroke()
      field.lineWidth = 1
      field.stroke()
    }
    let text = NSAttributedString(
      string: prompt,
      attributes: [
        .font: NSFont.systemFont(ofSize: NSFont.smallSystemFontSize),
        .foregroundColor: NSColor.secondaryLabelColor,
      ])
    let size = text.size()
    let room = bounds.width - 22
    text.draw(at: NSPoint(x: max(6, (room - size.width) / 2), y: (bounds.height - size.height) / 2))
  }
}
