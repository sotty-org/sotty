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
            focusRequest: draft.focusRequest,
            record: model.recordShortcut, cancel: model.cancelShortcut,
            resigned: { [weak model] in model?.recorderResigned(draft.id) })
            .frame(width: ShortcutRecorderView.size.width, height: ShortcutRecorderView.size.height)
        }
      } else {
        Button {
          model.changeShortcut(command)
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
  var focusRequest: ShortcutFocusRequest
  var record: (NSEvent) -> Void
  var cancel: () -> Void
  var resigned: () -> Void

  func makeNSView(context: Context) -> ShortcutRecorderView { ShortcutRecorderView() }
  func updateNSView(_ view: ShortcutRecorderView, context: Context) {
    view.title = title
    view.prompt = prompt
    view.record = record
    view.cancel = cancel
    view.resigned = resigned
    view.requestFocus(focusRequest)
  }
}

/// 录制框：只处理交给自己的事件，不监听系统键盘。一直画强调色的环，表示这一行正在录制；
/// 离开 first responder 就停止录制（resigned）。
final class ShortcutRecorderView: NSView {
  static let size = NSSize(width: 180, height: 22)

  var title = "" {
    didSet { setAccessibilityLabel(title) }
  }
  var prompt = "" {
    didSet {
      setAccessibilityValue(prompt)
      needsDisplay = true
    }
  }
  var record: (NSEvent) -> Void = { _ in }
  var cancel: () -> Void = {}
  var resigned: () -> Void = {}
  private var focusRequest: ShortcutFocusRequest?
  private var pendingFocus = false
  override var acceptsFirstResponder: Bool { true }
  override var intrinsicContentSize: NSSize { Self.size }

  override init(frame: NSRect) {
    super.init(frame: frame)
    setAccessibilityElement(true)
    setAccessibilityRole(.button)
  }
  required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

  func requestFocus(_ request: ShortcutFocusRequest) {
    guard focusRequest != request else { return }
    focusRequest = request
    pendingFocus = true
    focusIfVisible()
  }

  override func viewDidMoveToWindow() {
    super.viewDidMoveToWindow()
    focusIfVisible()
  }

  private func focusIfVisible() {
    guard pendingFocus, let window else { return }
    pendingFocus = false
    guard focusRequest?.consume() == true else { return }
    // 许可由候选持有，行被重建时不重新聚焦；隐藏窗口同样消费但不聚焦。
    // 用户点行或选菜单项才创建请求；隐藏窗口测试和缓存页不抢焦点。
    guard window.isVisible, window.isKeyWindow, !isHiddenOrHasHiddenAncestor else { return }
    window.makeFirstResponder(self)
  }

  override func mouseDown(with event: NSEvent) { window?.makeFirstResponder(self) }
  override func accessibilityPerformPress() -> Bool { window?.makeFirstResponder(self) ?? false }
  override func becomeFirstResponder() -> Bool {
    needsDisplay = true
    return true
  }
  override func resignFirstResponder() -> Bool {
    needsDisplay = true
    // 等 AppKit 换完 first responder 再通知：回调里会把这个 view 从界面上拿掉。
    DispatchQueue.main.async { [resigned] in resigned() }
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
      window?.makeFirstResponder(nil)
      cancel()
    } else if event.keyCode == 48 && mods.subtracting(.shift).isEmpty {
      if mods.contains(.shift) { window?.selectPreviousKeyView(self) }
      else { window?.selectNextKeyView(self) }
    } else {
      // 合法组合由 Rust 归一化后直接保存，SwiftUI 用组合文字换掉录制框；无效按键时保留焦点重试。
      record(event)
    }
  }

  override func draw(_ dirtyRect: NSRect) {
    // 外圈是 keyboardFocusIndicatorColor 的环，表示这一行正在录制；里面是文本框的底色，提示字用
    // 次要颜色。
    let ring = NSBezierPath(roundedRect: bounds.insetBy(dx: 1.5, dy: 1.5), xRadius: 6, yRadius: 6)
    NSColor.keyboardFocusIndicatorColor.setStroke()
    ring.lineWidth = 3
    ring.stroke()
    let field = NSBezierPath(roundedRect: bounds.insetBy(dx: 3, dy: 3), xRadius: 4, yRadius: 4)
    NSColor.textBackgroundColor.setFill()
    field.fill()
    let text = NSAttributedString(
      string: prompt,
      attributes: [
        .font: NSFont.systemFont(ofSize: NSFont.smallSystemFontSize),
        .foregroundColor: NSColor.secondaryLabelColor,
      ])
    let size = text.size()
    text.draw(at: NSPoint(x: (bounds.width - size.width) / 2, y: (bounds.height - size.height) / 2))
  }
}
