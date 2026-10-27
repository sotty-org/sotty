import AppKit
import SwiftUI

struct ShortcutsPage: View {
  @ObservedObject var model: SettingsModel
  var title: String
  @State private var confirmRestore = false

  var body: some View {
    if let state = model.state.shortcuts {
      ScrollViewReader { proxy in
        Form {
          Section {
            Text(state.label("intro"))
            if let problem = state.problem { Text(problem).foregroundStyle(.red) }
            TextField(state.label("search"), text: $model.shortcutQuery)
            Picker(state.label("search"), selection: $model.shortcutFilter) {
              ForEach(ShortcutFilter.allCases, id: \.self) { filter in
                Text(state.label(filter.rawValue)).tag(filter)
              }
            }.pickerStyle(.segmented).labelsHidden()
          } header: {
            Text(title).font(.title2.bold())
          }
          let commands = model.visibleShortcutCommands
          if commands.isEmpty { Text(state.label("no_results")).foregroundStyle(.secondary) }
          ForEach(Array(Set(commands.map(\.group))).sorted(), id: \.self) { group in
            Section(group) {
              ForEach(commands.filter { $0.group == group }) { command in
                shortcutRow(command, state: state)
                  .id("shortcuts/" + command.id)
                  .listRowBackground(
                    model.highlight == "shortcuts/" + command.id
                      ? Color.accentColor.opacity(0.18) : nil)
              }
            }
          }
          Section {
            Text(state.label("scope_note")).font(.caption).foregroundStyle(.secondary)
            Text(state.label("terminal_note")).font(.caption).foregroundStyle(.secondary)
            Button(state.label("restore_all")) { confirmRestore = true }
              .disabled(!state.editable)
          }
        }
        .formStyle(.grouped)
        .onChange(of: model.highlight, initial: true) { _, id in
          if let id { withAnimation { proxy.scrollTo(id, anchor: .center) } }
        }
      }
      .confirmationDialog(
        state.label("restore_all_title"), isPresented: $confirmRestore,
        titleVisibility: .visible
      ) {
        Button(state.label("restore_all"), role: .destructive) { model.restoreAllShortcuts() }
        Button(state.label("cancel"), role: .cancel) {}
      } message: {
        Text(state.label("restore_all_message"))
      }
      .sheet(
        isPresented: Binding(
          get: { model.shortcutDraft != nil },
          set: { if !$0 { model.cancelShortcut() } })
      ) {
        ShortcutEditor(model: model, state: state)
      }
    }
  }

  private func shortcutRow(_ command: ShortcutCommand, state: ShortcutsState) -> some View {
    HStack {
      Text(command.title)
      Spacer()
      if command.bindings.isEmpty { Text(state.label("unassigned")).foregroundStyle(.secondary) }
      ForEach(Array(command.bindings.enumerated()), id: \.element.value) { index, binding in
        Button(binding.display) { model.editShortcut(command, replacing: index) }
          .accessibilityLabel(command.title + ": " + binding.display)
      }
      Menu {
        Button(state.label("add")) { model.editShortcut(command) }
        ForEach(Array(command.bindings.enumerated()), id: \.element.value) { index, binding in
          Button(state.label("remove") + " " + binding.display) {
            model.removeShortcut(command, at: index)
          }
        }
        Button(state.label("unbind")) { model.removeShortcut(command, at: nil) }
          .disabled(command.bindings.isEmpty)
        Divider()
        Button(state.label("restore")) { model.restoreShortcut(command) }.disabled(
          !command.customized)
      } label: {
        Image(systemName: "ellipsis.circle")
      }
      .menuStyle(.borderlessButton).fixedSize()
      .accessibilityLabel(state.label("more"))
    }.disabled(!state.editable)
  }
}

private struct ShortcutEditor: View {
  @ObservedObject var model: SettingsModel
  var state: ShortcutsState

  var body: some View {
    VStack(alignment: .leading, spacing: 16) {
      Text(state.label("change_title")).font(.headline)
      if let draft = model.shortcutDraft {
        Text(draft.title)
        Text(
          draft.bindings.isEmpty
            ? state.label("unassigned") : draft.bindings.map(\.display).joined(separator: "  ")
        )
        .foregroundStyle(.secondary)
        if draft.action == "shortcuts_set" {
          ShortcutRecorder(prompt: state.label("record_prompt"), record: model.recordShortcut)
            .frame(height: 44)
        }
      }
      if let message = model.shortcutMessage {
        Text(message).foregroundStyle(.red).textSelection(.enabled)
      }
      HStack {
        Spacer()
        Button(state.label("cancel"), role: .cancel) { model.cancelShortcut() }
          .keyboardShortcut(.cancelAction)
        if model.shortcutCanReplace {
          Button(state.label("replace"), role: .destructive) { model.saveShortcut(replace: true) }
            .disabled(!state.editable)
        } else {
          Button(state.label("save")) { model.saveShortcut() }.disabled(!state.editable)
        }
      }
    }.padding(24).frame(width: 440)
  }
}

struct ShortcutRecorder: NSViewRepresentable {
  var prompt: String
  var record: (NSEvent) -> Void

  func makeNSView(context: Context) -> ShortcutRecorderView { ShortcutRecorderView() }
  func updateNSView(_ view: ShortcutRecorderView, context: Context) {
    view.prompt = prompt
    view.record = record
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
  override var acceptsFirstResponder: Bool { true }
  override var intrinsicContentSize: NSSize { NSSize(width: 280, height: 44) }

  override init(frame: NSRect) {
    super.init(frame: frame)
    setAccessibilityElement(true)
    setAccessibilityRole(.button)
  }
  required init?(coder: NSCoder) { fatalError("init(coder:) is unavailable") }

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
    } else if event.keyCode == 48 && mods.subtracting(.shift).isEmpty {
      if mods.contains(.shift) {
        window?.selectPreviousKeyView(self)
      } else {
        window?.selectNextKeyView(self)
      }
    } else {
      record(event)
      window?.makeFirstResponder(nil)
    }
  }

  override func draw(_ dirtyRect: NSRect) {
    let focused = window?.firstResponder === self
    NSColor.controlBackgroundColor.setFill()
    let path = NSBezierPath(roundedRect: bounds.insetBy(dx: 2, dy: 2), xRadius: 6, yRadius: 6)
    path.fill()
    (focused ? NSColor.keyboardFocusIndicatorColor : NSColor.separatorColor).setStroke()
    path.lineWidth = focused ? 2 : 1
    path.stroke()
    let text = NSAttributedString(
      string: prompt,
      attributes: [
        .font: NSFont.systemFont(ofSize: 13),
        .foregroundColor: NSColor.secondaryLabelColor,
      ])
    text.draw(at: NSPoint(x: 12, y: (bounds.height - text.size().height) / 2))
  }
}
