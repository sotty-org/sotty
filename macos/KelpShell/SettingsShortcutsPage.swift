import AppKit
import SwiftUI

struct ShortcutsPage: View {
  @ObservedObject var model: SettingsModel
  var title: String
  @State private var confirmRestore = false

  var body: some View {
    if let state = model.state.shortcuts {
      ScrollViewReader { proxy in
        ScrollView {
          LazyVStack(alignment: .leading, spacing: 0) {
            pageHeader(state: state)
            let entries = entries(model.visibleShortcutCommands)
            if entries.isEmpty {
              Text(state.label("no_results")).foregroundStyle(.secondary).padding(.vertical, 24)
            }
            // 每一条命令都是 LazyVStack 的直接子项；分组只提供标题和首尾圆角。
            ForEach(entries) { entry in
              switch entry {
              case .heading(let group):
                Text(group).font(.headline).accessibilityAddTraits(.isHeader)
                  .padding(.top, 24).padding(.bottom, 8).padding(.leading, 2)
              case .command(let command, let first, let last):
                shortcutRow(command, state: state)
                  .padding(.horizontal, 14).padding(.vertical, 7)
                  .background {
                    UnevenRoundedRectangle(
                      topLeadingRadius: first ? 9 : 0, bottomLeadingRadius: last ? 9 : 0,
                      bottomTrailingRadius: last ? 9 : 0, topTrailingRadius: first ? 9 : 0)
                      .fill(model.highlight == entry.id
                        ? Color.accentColor.opacity(0.12) : Color.primary.opacity(0.045))
                  }
                  .overlay(alignment: .bottom) {
                    if !last { Divider().padding(.horizontal, 14) }
                  }
                  .id(entry.id)
              }
            }
            pageFooter(state: state).padding(.top, 24)
          }
          .padding(24)
        }
        .onChange(of: model.highlight, initial: true) { _, id in
          if let id { proxy.scrollTo(id, anchor: .center) }
        }
      }
      .onChange(of: model.page) { _, page in
        if page != "shortcuts" { cancelEditing() }
      }
      .onChange(of: model.shortcutQuery) { _, _ in model.cancelShortcut() }
      .onChange(of: model.shortcutFilter) { _, _ in model.cancelShortcut() }
      .onDisappear { cancelEditing() }
      .onExitCommand { cancelEditing() }
    }
  }

  private enum Entry: Identifiable {
    case heading(String)
    case command(ShortcutCommand, first: Bool, last: Bool)
    var id: String {
      switch self {
      case .heading(let group): return "shortcut-group/" + group
      case .command(let command, _, _): return "shortcuts/" + command.id
      }
    }
  }

  private func entries(_ commands: [ShortcutCommand]) -> [Entry] {
    let groups = Dictionary(grouping: commands, by: \.group)
    return groups.keys.sorted().flatMap { group -> [Entry] in
      let rows = groups[group] ?? []
      return [.heading(group)] + rows.enumerated().map { index, command in
        .command(command, first: index == 0, last: index == rows.count - 1)
      }
    }
  }

  private func pageHeader(state: ShortcutsState) -> some View {
    VStack(alignment: .leading, spacing: 12) {
      Text(title).font(.title2.bold()).accessibilityAddTraits(.isHeader)
      Text(state.label("intro")).foregroundStyle(.secondary)
      if let problem = state.problem { Text(problem).foregroundStyle(.red) }
      TextField(state.label("search"), text: $model.shortcutQuery).textFieldStyle(.roundedBorder)
      Picker(state.label("search"), selection: $model.shortcutFilter) {
        ForEach(ShortcutFilter.allCases, id: \.self) { filter in
          Text(state.label(filter.rawValue)).tag(filter)
        }
      }.pickerStyle(.segmented).labelsHidden()
    }
  }

  private func pageFooter(state: ShortcutsState) -> some View {
    VStack(alignment: .leading, spacing: 10) {
      Text(state.label("scope_note")).font(.caption).foregroundStyle(.secondary)
      Text(state.label("terminal_note")).font(.caption).foregroundStyle(.secondary)
      if confirmRestore {
        VStack(alignment: .leading, spacing: 8) {
          Text(state.label("restore_all_title")).fontWeight(.medium)
          Text(state.label("restore_all_message")).foregroundStyle(.secondary)
          HStack {
            Button(state.label("cancel")) { confirmRestore = false }
            Button(state.label("restore_all"), role: .destructive) {
              confirmRestore = false
              model.restoreAllShortcuts()
            }.disabled(!state.editable)
          }.controlSize(.small)
        }.padding(.vertical, 4)
      } else {
        Button(state.label("restore_all")) {
          model.cancelShortcut()
          confirmRestore = true
        }.disabled(!state.editable)
      }
      if model.shortcutDraft?.action == "shortcuts_restore_all" { editActions(state: state) }
    }
  }

  private func cancelEditing() {
    confirmRestore = false
    model.cancelShortcut()
  }

  private func shortcutRow(_ command: ShortcutCommand, state: ShortcutsState) -> some View {
    let draft = model.shortcutDraft.flatMap { $0.command == command.id ? $0 : nil }
    let bindings = draft.map { $0.action == "shortcuts_set" ? $0.bindings : command.bindings }
      ?? command.bindings
    return VStack(alignment: .leading, spacing: 10) {
      HStack(spacing: 8) {
        Text(command.title).lineLimit(1).frame(maxWidth: .infinity, alignment: .leading)
        if bindings.isEmpty && draft?.isCapturing != true {
          Text(state.label("unassigned")).font(.callout).foregroundStyle(.tertiary)
        }
        ForEach(Array(bindings.enumerated()), id: \.offset) { index, binding in
          if let draft, draft.isCapturing && draft.replacing == index {
            recorder(draft, state: state)
          } else {
            Button {
              if draft != nil { model.captureShortcut(at: index) }
              else { model.editShortcut(command, replacing: index) }
            } label: {
              Text(binding.display)
            }
            .buttonStyle(ShortcutKeycapStyle(selected: draft?.replacing == index))
            .accessibilityLabel(command.title + ": " + binding.display)
            .disabled(!state.editable)
          }
        }
        if let draft, draft.isCapturing && draft.replacing == nil {
          recorder(draft, state: state)
        }
        Menu {
          Button(state.label("add")) { model.editShortcut(command) }
          ForEach(Array(command.bindings.enumerated()), id: \.offset) { index, binding in
            Button(state.label("remove") + " " + binding.display) {
              model.removeShortcut(command, at: index)
            }
          }
          Button(state.label("unbind")) { model.removeShortcut(command, at: nil) }
            .disabled(command.bindings.isEmpty)
          Divider()
          Button(state.label("restore")) { model.restoreShortcut(command) }
            .disabled(!command.customized)
        } label: {
          Image(systemName: "ellipsis").font(.system(size: 12, weight: .medium))
            .foregroundStyle(.secondary).frame(width: 20, height: 26)
        }
        .menuStyle(.borderlessButton).menuIndicator(.hidden).fixedSize()
        .accessibilityLabel(state.label("more"))
        .disabled(!state.editable)
      }
      .frame(minHeight: 30)
      if draft != nil { editActions(state: state) }
    }
    .padding(.vertical, draft == nil ? 1 : 5)
  }

  private func recorder(_ draft: ShortcutDraft, state: ShortcutsState) -> some View {
    ShortcutRecorder(
      prompt: state.label("record_prompt"), focusRequest: draft.focusRequest,
      record: model.recordShortcut, cancel: model.cancelShortcut)
      .frame(width: 170, height: 28)
      .disabled(!state.editable)
  }

  private func editActions(state: ShortcutsState) -> some View {
    VStack(alignment: .leading, spacing: 8) {
      if let message = model.shortcutMessage {
        Label(message, systemImage: "exclamationmark.circle")
          .font(.callout).foregroundStyle(.red).textSelection(.enabled)
          .fixedSize(horizontal: false, vertical: true)
      }
      HStack(spacing: 8) {
        Spacer()
        Button(state.label("cancel")) { model.cancelShortcut() }
          .buttonStyle(.borderless)
        if model.shortcutCanReplace {
          Button(state.label("replace"), role: .destructive) { model.saveShortcut(replace: true) }
            .disabled(!state.editable)
        } else {
          Button(state.label("save")) { model.saveShortcut() }
            .disabled(!state.editable || (model.shortcutDraft?.isCapturing == true
              && model.shortcutDraft?.action == "shortcuts_set"))
        }
      }.controlSize(.small)
    }
  }
}

/// 固定尺寸、轻描边的组合键，避免系统按钮外观把相邻组合画成大胶囊。
private struct ShortcutKeycapStyle: ButtonStyle {
  @Environment(\.isEnabled) private var isEnabled
  var selected: Bool
  func makeBody(configuration: Configuration) -> some View {
    configuration.label
      .font(.system(size: 13, weight: .medium, design: .monospaced))
      .foregroundStyle(selected ? Color.accentColor : Color.primary.opacity(0.85))
      .padding(.horizontal, 9).frame(minWidth: 38, minHeight: 26)
      .background(
        selected ? Color.accentColor.opacity(configuration.isPressed ? 0.2 : 0.09)
          : Color.primary.opacity(configuration.isPressed ? 0.11 : 0.045),
        in: RoundedRectangle(cornerRadius: 5))
      .overlay {
        RoundedRectangle(cornerRadius: 5)
          .strokeBorder(selected ? Color.accentColor.opacity(0.5) : Color.primary.opacity(0.12))
      }
      .contentShape(RoundedRectangle(cornerRadius: 5))
      .opacity(isEnabled ? 1 : 0.4)
  }
}

struct ShortcutRecorder: NSViewRepresentable {
  var prompt: String
  var focusRequest: ShortcutFocusRequest
  var record: (NSEvent) -> Void
  var cancel: () -> Void

  func makeNSView(context: Context) -> ShortcutRecorderView { ShortcutRecorderView() }
  func updateNSView(_ view: ShortcutRecorderView, context: Context) {
    view.prompt = prompt
    view.record = record
    view.cancel = cancel
    view.requestFocus(focusRequest)
  }
}

/// 只处理交给自己的事件，不监听系统键盘。离开 first responder 就停止录制。
final class ShortcutRecorderView: NSView {
  var prompt = "" {
    didSet {
      setAccessibilityLabel(prompt)
      needsDisplay = true
    }
  }
  var record: (NSEvent) -> Void = { _ in }
  var cancel: () -> Void = {}
  private var focusRequest: ShortcutFocusRequest?
  private var pendingFocus = false
  override var acceptsFirstResponder: Bool { true }
  override var intrinsicContentSize: NSSize { NSSize(width: 170, height: 28) }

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
    // 许可由候选持有，滚回重建录制框不重新聚焦；隐藏窗口同样消费但不聚焦。
    // 用户点行内组合才创建请求；隐藏窗口测试和缓存页不抢焦点。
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
      // 成功后 SwiftUI 用候选 keycap 换掉录制框；无效按键时保留焦点供重试。
      record(event)
    }
  }

  override func draw(_ dirtyRect: NSRect) {
    let focused = window?.firstResponder === self
    let path = NSBezierPath(roundedRect: bounds.insetBy(dx: 0.5, dy: 0.5), xRadius: 5, yRadius: 5)
    NSColor.controlAccentColor.withAlphaComponent(focused ? 0.1 : 0.04).setFill()
    path.fill()
    (focused ? NSColor.controlAccentColor : NSColor.separatorColor).setStroke()
    path.lineWidth = 1
    path.stroke()
    let text = NSAttributedString(
      string: prompt,
      attributes: [
        .font: NSFont.systemFont(ofSize: 11, weight: .medium),
        .foregroundColor: focused ? NSColor.controlAccentColor : NSColor.secondaryLabelColor,
      ])
    text.draw(at: NSPoint(x: 10, y: (bounds.height - text.size().height) / 2))
  }
}
