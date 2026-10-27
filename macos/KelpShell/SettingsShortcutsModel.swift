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

  func label(_ key: String) -> String { labels[key] ?? "" }
}

enum ShortcutFilter: String, CaseIterable { case all, customized, unassigned }

/// 用户的一次录制手势持有一次焦点许可；LazyVStack 重建 view 不能重新消费。
final class ShortcutFocusRequest: Equatable {
  private(set) var consumed = false

  func consume() -> Bool {
    guard !consumed else { return false }
    consumed = true
    return true
  }

  static func == (lhs: ShortcutFocusRequest, rhs: ShortcutFocusRequest) -> Bool { lhs === rhs }
}

/// 候选只在 Swift 保留；revision 从用户开始编辑时捕获。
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

extension SettingsModel {
  var visibleShortcutCommands: [ShortcutCommand] {
    let query = shortcutQuery.trimmingCharacters(in: .whitespacesAndNewlines)
    return (state.shortcuts?.commands ?? []).filter {
      $0.matches(query)
        && (shortcutFilter == .all
          || shortcutFilter == .customized && $0.customized
          || shortcutFilter == .unassigned && $0.bindings.isEmpty)
    }
  }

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

  func removeShortcut(_ command: ShortcutCommand, at index: Int?) {
    guard index.map({ command.bindings.indices.contains($0) }) ?? true,
      editShortcut(command) else { return }
    shortcutDraft?.isCapturing = false
    if let index { shortcutDraft?.bindings.remove(at: index) } else { shortcutDraft?.bindings = [] }
  }

  func restoreShortcut(_ command: ShortcutCommand) {
    guard editShortcut(command) else { return }
    shortcutDraft?.isCapturing = false
    shortcutDraft?.action = "shortcuts_restore"
    saveShortcut()
  }

  func restoreAllShortcuts() {
    guard let state = state.shortcuts, state.editable else { return }
    cancelShortcut()
    shortcutDraft = ShortcutDraft(
      command: nil, title: state.label("restore_all"),
      revision: state.revision, bindings: [], action: "shortcuts_restore_all")
    saveShortcut()
  }

  /// 保留这一行的候选和 revision，只把指定组合重新切到录制态。
  func captureShortcut(at index: Int?) {
    guard var draft = shortcutDraft, draft.action == "shortcuts_set" else { return }
    draft.replacing = index
    draft.isCapturing = true
    draft.focusRequest = ShortcutFocusRequest()
    shortcutDraft = draft
    shortcutCanReplace = false
    shortcutMessage = nil
  }

  func recordShortcut(_ event: NSEvent) {
    guard shortcutDraft?.action == "shortcuts_set", shortcutDraft?.isCapturing == true,
      let key = shortcutKey(event) else { return }
    shortcutCanReplace = false
    shortcutMessage = nil
    shortcutRecording = true
    let id = UUID().uuidString
    shortcutRequest = id
    send(["action": "shortcuts_record", "request_id": id, "key": key])
  }

  func saveShortcut(replace: Bool = false) {
    guard var draft = shortcutDraft, state.shortcuts?.editable == true,
      !replace || shortcutCanReplace
    else { return }
    // stale 后必须由用户再次按 Save；这次才接受新的 revision。
    if shortcutNeedsReview && !replace, let revision = state.shortcuts?.revision {
      draft.revision = revision
      shortcutDraft = draft
      shortcutNeedsReview = false
    }
    let id = UUID().uuidString
    shortcutRequest = id
    shortcutRecording = false
    shortcutCanReplace = false
    var event: [String: Any] = [
      "action": draft.action, "request_id": id,
      "revision": draft.revision, "replace_conflicts": replace,
    ]
    if let command = draft.command { event["command"] = command }
    if draft.action == "shortcuts_set" { event["shortcuts"] = draft.bindings.map(\.value) }
    send(event)
  }

  func receiveShortcutResult(_ result: ShortcutResult?) {
    guard let result, result.requestId == shortcutRequest else { return }
    shortcutRequest = nil
    if shortcutRecording {
      shortcutRecording = false
      if result.status == "recorded", let binding = result.binding, var draft = shortcutDraft {
        if let index = draft.replacing, draft.bindings.indices.contains(index) {
          draft.bindings[index] = binding
        } else if !draft.bindings.contains(where: { $0.value == binding.value }) {
          draft.bindings.append(binding)
          draft.replacing = draft.bindings.count - 1
        }
        draft.isCapturing = false
        shortcutDraft = draft
        shortcutMessage = nil
      } else {
        shortcutMessage = result.message
      }
      return
    }
    if result.status == "saved" {
      cancelShortcut()
      return
    }
    shortcutMessage = result.message
    shortcutCanReplace = result.status == "conflict" && result.canReplace
    shortcutNeedsReview = result.status == "stale"
  }

  func cancelShortcut() {
    shortcutDraft = nil
    shortcutMessage = nil
    shortcutRequest = nil
    shortcutCanReplace = false
    shortcutRecording = false
    shortcutNeedsReview = false
  }
}
