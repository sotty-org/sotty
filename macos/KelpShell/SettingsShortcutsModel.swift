import AppKit
import Foundation

struct ShortcutBinding: Codable, Equatable, Identifiable {
  var value: String
  var display: String
  var id: String { value }
}

struct ShortcutCommand: Codable, Equatable, Identifiable {
  var id: String
  var title: String
  var group: String
  var bindings: [ShortcutBinding]
  var customized: Bool

  func matches(_ query: String) -> Bool {
    query.isEmpty
      || ([id, title, group] + bindings.flatMap { [$0.value, $0.display] })
        .contains { $0.localizedCaseInsensitiveContains(query) }
  }
}

struct ShortcutResult: Codable, Equatable {
  var requestId: String
  var status: String
  var message: String
  var canReplace: Bool
  var binding: ShortcutBinding?
}

struct ShortcutsState: Codable, Equatable {
  var revision: UInt64
  var editable: Bool
  var problem: String?
  var commands: [ShortcutCommand]
  var result: ShortcutResult?
  var labels: [String: String]

  /// 旧 fixture 里没有的键给空串，界面上不显示这一项文案。
  func label(_ key: String) -> String { labels[key] ?? "" }

  /// "Remove ⌘T"：Rust 的模板里 `{shortcut}` 换成组合。
  func removeLabel(_ binding: ShortcutBinding) -> String {
    label("remove_one").replacingOccurrences(of: "{shortcut}", with: binding.display)
  }
}

enum ShortcutFilter: String, CaseIterable { case all, customized, unassigned }

/// 用户的一次录制手势持有一次焦点许可；行被重建时不能重新消费。
final class ShortcutFocusRequest: Equatable {
  private(set) var consumed = false

  func consume() -> Bool {
    guard !consumed else { return false }
    consumed = true
    return true
  }

  static func == (lhs: ShortcutFocusRequest, rhs: ShortcutFocusRequest) -> Bool { lhs === rhs }
}

/// 候选只在 Swift 保留；revision 从用户开始编辑时捕获。录到合法组合就直接发 shortcuts_set，
/// 候选只活到 Rust 回结果（冲突时活到用户在提示框里选完）。
struct ShortcutDraft: Identifiable, Equatable {
  var id = UUID()
  var command: String?
  var title: String
  var revision: UInt64
  var bindings: [ShortcutBinding]
  var replacing: Int?
  var action = "shortcuts_set"
  var isCapturing = true
  var focusRequest = ShortcutFocusRequest()
}

/// 行下方的红字：录到的键不能用，或者保存没成功（invalid、stale、save_failed）。`command` 为 nil
/// 时是 Restore All 的结果，显示在那个按钮旁边。
struct ShortcutNotice: Equatable {
  var command: String?
  var message: String
}

/// 等用户在提示框里决定的冲突。`id` 防止迟到的回答作用到下一次冲突上。
struct ShortcutConflict: Equatable {
  var id = UUID()
  var message: String
  var canReplace: Bool
}

/// 挂在设置窗口上的提示框（NSAlert 的 sheet）。文案都来自 Rust；`confirm` 为 nil 时只有取消。
struct SettingsAlert: Equatable {
  var title: String
  var message: String
  var confirm: String?
  var cancel: String
  var destructive = false
  /// 回车按 Cancel，不按确认。冲突提示框用：回车不应该一键移走别的命令的组合。
  var cancelIsDefault = false

  /// 默认按钮放在第一个（最右边）。`cancelIsDefault` 时 Cancel 在前、接回车，Esc 由
  /// [`escapeCancels`] 接；否则确认在前、接回车，Cancel 接 Esc。
  @MainActor
  func makeAlert() -> NSAlert {
    let alert = NSAlert()
    alert.messageText = title
    alert.informativeText = message
    if cancelIsDefault {
      alert.addButton(withTitle: cancel).keyEquivalent = "\r"
    }
    if let confirm {
      let button = alert.addButton(withTitle: confirm)
      button.hasDestructiveAction = destructive
      if cancelIsDefault { button.keyEquivalent = "" }
    }
    if !cancelIsDefault {
      alert.addButton(withTitle: cancel).keyEquivalent = "\u{1b}"
    }
    return alert
  }

  /// 用户点的是不是确认按钮。
  func confirmed(_ response: NSApplication.ModalResponse) -> Bool {
    confirm != nil
      && response == (cancelIsDefault ? .alertSecondButtonReturn : .alertFirstButtonReturn)
  }

  /// 一个按钮只能有一个快捷键：Cancel 接了回车，Esc 在这里也交给它（提示框显示期间装成本地
  /// 键盘监视器，只看发给这个提示框的事件；`window` 是事件所在的窗口，即 `event.window`）。
  /// 返回 nil 表示吃掉了这个键。
  @MainActor
  func escapeCancels(_ event: NSEvent, window: NSWindow?, in alert: NSAlert) -> NSEvent? {
    guard cancelIsDefault, event.type == .keyDown, event.keyCode == 53,
      window === alert.window,
      event.modifierFlags.intersection([.command, .control, .option, .shift]).isEmpty,
      let cancel = alert.buttons.first
    else { return event }
    cancel.performClick(nil)
    return nil
  }
}

extension SettingsModel {
  var visibleShortcutCommands: [ShortcutCommand] {
    (state.shortcuts?.commands ?? []).filter {
      shortcutFilter == .all
        || shortcutFilter == .customized && $0.customized
        || shortcutFilter == .unassigned && $0.bindings.isEmpty
    }
  }

  /// 开始录制一个组合：`replacing` 是要换掉的那条，nil 是新增。命令和 Rust 现在给的不一样
  /// （菜单是旧状态弹出来的）或者不能编辑时不开始。
  @discardableResult
  func editShortcut(_ command: ShortcutCommand, replacing: Int? = nil) -> Bool {
    guard let state = state.shortcuts, state.editable,
      state.commands.first(where: { $0.id == command.id }) == command,
      replacing.map({ command.bindings.indices.contains($0) }) ?? true
    else { return false }
    cancelShortcut()
    shortcutDraft = ShortcutDraft(
      command: command.id, title: command.title,
      revision: state.revision, bindings: command.bindings, replacing: replacing)
    return true
  }

  /// 点整行：有组合时换掉主组合，没有时新增。
  @discardableResult
  func changeShortcut(_ command: ShortcutCommand) -> Bool {
    editShortcut(command, replacing: command.bindings.isEmpty ? nil : 0)
  }

  /// 去掉一条（`index`）或全部（nil），直接保存。
  func removeShortcut(_ command: ShortcutCommand, at index: Int?) {
    guard index.map({ command.bindings.indices.contains($0) }) ?? true,
      editShortcut(command) else { return }
    shortcutDraft?.isCapturing = false
    if let index { shortcutDraft?.bindings.remove(at: index) } else { shortcutDraft?.bindings = [] }
    saveShortcut()
  }

  func restoreShortcut(_ command: ShortcutCommand) {
    guard editShortcut(command) else { return }
    shortcutDraft?.isCapturing = false
    shortcutDraft?.action = "shortcuts_restore"
    saveShortcut()
  }

  /// Restore All Defaults… 先在提示框里确认。
  func confirmRestoreAll() {
    guard let state = state.shortcuts, state.editable else { return }
    cancelShortcut()
    let alert = SettingsAlert(
      title: state.label("restore_all_title"), message: state.label("restore_all_message"),
      confirm: state.label("restore_all_confirm"), cancel: state.label("cancel"),
      destructive: true)
    presentAlert(alert) { [weak self] confirmed in
      if confirmed { self?.restoreAllShortcuts() }
    }
  }

  func restoreAllShortcuts() {
    guard let state = state.shortcuts, state.editable else { return }
    cancelShortcut()
    shortcutDraft = ShortcutDraft(
      command: nil, title: state.label("restore_all"),
      revision: state.revision, bindings: [], action: "shortcuts_restore_all", isCapturing: false)
    saveShortcut()
  }

  func recordShortcut(_ event: NSEvent) {
    // 一次只等一个录制结果：重绘前连按的第二个键不能盖掉第一个。
    guard shortcutDraft?.action == "shortcuts_set", shortcutDraft?.isCapturing == true,
      shortcutRequest == nil, let key = shortcutKey(event) else { return }
    shortcutNotice = nil
    shortcutRecording = true
    let id = UUID().uuidString
    shortcutRequest = id
    send(["action": "shortcuts_record", "request_id": id, "key": key])
  }

  /// 录制框结束录制（Esc、取消按钮、点了框外、窗口失去 key、失去焦点、拿不到焦点）：还在录制时
  /// 取消，不写盘。在等 shortcuts_record 的结果也取消（录到的键还没存，晚到的结果按 request_id
  /// 丢掉）；已经在保存就不管，结果照常处理。`draft` 是录制框所属的候选：有的通知是异步到的，
  /// 这时可能已经开始了另一次录制，不能取消它。
  ///
  /// `click` 是取消它的那次鼠标按下的事件号。这时行下面的红字留着：按下和松开之间清掉红字，下面
  /// 的行会往上挪，松开就落到别的行上。红字等下一次开始录制时再清（stale、save_failed 的红字本来
  /// 也是这样留着）。
  func cancelRecording(_ draft: UUID, click: Int? = nil) {
    guard shortcutDraft?.id == draft, shortcutDraft?.isCapturing == true,
      shortcutRequest == nil || shortcutRecording
    else { return }
    let command = shortcutDraft?.command
    let notice = shortcutNotice
    cancelShortcut()
    if let click {
      shortcutCancellingClick = (command, click)
      shortcutNotice = notice
    }
  }

  /// 点行上的按钮。按下鼠标时这一行的录制框被取消、换回按钮，松开时 SwiftUI 可能让新按钮执行
  /// 动作：松开的是同一次点击、点的是同一行时不重新开始录制，不然用户看起来是取消不了。点别的行
  /// 照常开始录那一行。`event` 是触发按钮的事件（NSApp.currentEvent）。
  func clickShortcutRow(_ command: ShortcutCommand, event: NSEvent?) {
    let cancelling = shortcutCancellingClick
    shortcutCancellingClick = nil
    if let cancelling, cancelling.command == command.id, let event, event.type == .leftMouseUp,
      event.eventNumber == cancelling.number
    {
      return
    }
    changeShortcut(command)
  }

  func saveShortcut(replace: Bool = false) {
    guard let draft = shortcutDraft else { return }
    // 中途变成不能编辑（配置文件被改坏）：丢掉候选，行回到有效组合；原因在页上的 problem 里。
    guard state.shortcuts?.editable == true else {
      cancelShortcut()
      return
    }
    let id = UUID().uuidString
    shortcutRequest = id
    shortcutRecording = false
    var event: [String: Any] = [
      "action": draft.action, "request_id": id,
      "revision": draft.revision, "replace_conflicts": replace,
    ]
    if let command = draft.command { event["command"] = command }
    if draft.action == "shortcuts_set" { event["shortcuts"] = draft.bindings.map(\.value) }
    send(event)
  }

  /// 冲突提示框里的选择。Replace 用同一份候选和 revision、新的 request_id 再发一次。
  func resolveConflict(_ conflict: ShortcutConflict, replace: Bool) {
    guard shortcutConflict?.id == conflict.id else { return }
    shortcutConflict = nil
    if replace && conflict.canReplace {
      saveShortcut(replace: true)
    } else {
      cancelShortcut()
    }
  }

  func receiveShortcutResult(_ result: ShortcutResult?) {
    guard let result, result.requestId == shortcutRequest else { return }
    shortcutRequest = nil
    if shortcutRecording {
      shortcutRecording = false
      guard result.status == "recorded", let binding = result.binding, var draft = shortcutDraft
      else {
        // 录到的键不能用：录制框留着，可以再按。
        shortcutNotice = ShortcutNotice(command: shortcutDraft?.command, message: result.message)
        return
      }
      var bindings = draft.bindings
      if let index = draft.replacing, bindings.indices.contains(index) {
        bindings[index] = binding
        // 换成了本来就有的另一条：留在换的位置上，去掉原来那条，不出现两条一样的。
        if let other = bindings.indices.first(where: { $0 != index && bindings[$0] == binding }) {
          bindings.remove(at: other)
        }
      } else if !bindings.contains(binding) {
        bindings.append(binding)
      }
      guard bindings != draft.bindings else {
        cancelShortcut()
        return
      }
      draft.bindings = bindings
      draft.isCapturing = false
      shortcutDraft = draft
      saveShortcut()
      return
    }
    switch result.status {
    case "saved":
      cancelShortcut()
    case "conflict":
      let conflict = ShortcutConflict(message: result.message, canReplace: result.canReplace)
      shortcutConflict = conflict
      let labels = state.shortcuts
      let alert = SettingsAlert(
        title: labels?.label("conflict_title") ?? "", message: result.message,
        confirm: result.canReplace ? labels?.label("replace") : nil,
        cancel: labels?.label("cancel") ?? "", destructive: true, cancelIsDefault: true)
      presentAlert(alert) { [weak self] replace in
        self?.resolveConflict(conflict, replace: replace)
      }
    default:
      // invalid、stale、save_failed：不自动重试。候选丢掉，红字留在行下面；用户再点这一行时
      // 按 Rust 现在的 revision 重新开始。
      let command = shortcutDraft?.command
      cancelShortcut()
      shortcutNotice = ShortcutNotice(command: command, message: result.message)
    }
  }

  /// Rust 给了新状态以后：不能编辑了就不留候选（录制框、等冲突决定的候选都丢掉，不写盘）。
  func dropShortcutDraftIfNotEditable() {
    guard state.shortcuts?.editable != true, shortcutDraft != nil else { return }
    let notice = shortcutNotice
    cancelShortcut()
    shortcutNotice = notice
  }

  func cancelShortcut() {
    shortcutDraft = nil
    shortcutNotice = nil
    shortcutConflict = nil
    shortcutRequest = nil
    shortcutRecording = false
  }
}
