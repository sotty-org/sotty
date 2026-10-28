// Shortcuts 页的模型和录制框：录到合法组合直接发 shortcuts_set、冲突走提示框再 Replace、Esc /
// 失焦 / 切页 / 关窗不写盘、右键菜单各项背后的方法发出的事件、隐藏页不截获快捷键。窗口只建
// 不显示，按键是进程内合成的 NSEvent，直接交给录制框。提示框换成记录调用的闭包，不挂真的 sheet。

import AppKit
import XCTest
import SwiftUI

@testable import KelpShell

@MainActor
final class SettingsShortcutsTests: XCTestCase {
  private var events: [[String: Any]] = []
  private var alerts: [SettingsAlert] = []
  /// 提示框的回答：测试里先存下，再按需要回答。
  private var answers: [(Bool) -> Void] = []
  private var model: SettingsModel!
  private let labels = [
    "conflict_title": "This shortcut is already in use.", "replace": "Replace",
    "cancel": "Cancel", "restore_all_title": "Restore All Shortcut Defaults",
    "restore_all_message": "This removes all custom shortcut assignments.",
    "restore_all_confirm": "Restore All Defaults", "remove_one": "Remove {shortcut}",
  ]
  private let command = ShortcutCommand(
    id: "new_tab", title: "New Tab", group: "Windows & Tabs",
    bindings: [
      ShortcutBinding(value: "cmd+t", display: "⌘T"),
      ShortcutBinding(value: "cmd+n", display: "⌘N"),
    ], customized: true)

  override func setUp() async throws {
    NSApplication.shared.setActivationPolicy(.prohibited)
    events = []
    alerts = []
    answers = []
    let encoder = JSONEncoder()
    encoder.keyEncodingStrategy = .convertToSnakeCase
    model = SettingsModel(json: String(decoding: try encoder.encode(WindowState()), as: UTF8.self))
    { [weak self] json in
      self?.events.append(
        (try? JSONSerialization.jsonObject(with: Data(json.utf8))) as? [String: Any] ?? [:])
    }
    model.presentAlert = { [weak self] alert, done in
      self?.alerts.append(alert)
      self?.answers.append(done)
    }
    model.shortcutKey = { _ in ["action": 1, "mods": 8, "keycode": 2] }
    model.state.shortcuts = ShortcutsState(
      revision: 7, editable: true, commands: [command], labels: labels)
  }

  private func result(_ status: String, replace: Bool = false, binding: ShortcutBinding? = nil)
    -> ShortcutResult
  {
    ShortcutResult(
      requestId: model.shortcutRequest ?? "missing", status: status, message: status,
      canReplace: replace, binding: binding)
  }

  private let cmdD = ShortcutBinding(value: "cmd+d", display: "⌘D")

  /// 录一个组合：发 shortcuts_record，Rust 回 recorded。
  private func record(_ binding: ShortcutBinding) {
    model.recordShortcut(key(code: 2, flags: .command))
    XCTAssertEqual(events.last?["action"] as? String, "shortcuts_record")
    model.receiveShortcutResult(result("recorded", binding: binding))
  }

  // MARK: 录完即存

  func testRecordingSavesDirectlyWithTheCapturedRevision() {
    XCTAssertTrue(model.changeShortcut(command))
    XCTAssertEqual(model.shortcutDraft?.replacing, 0, "clicking a row replaces the primary shortcut")
    XCTAssertTrue(events.isEmpty, "starting to record does not write")
    model.state.shortcuts?.revision = 8
    record(cmdD)
    XCTAssertEqual(events.count, 2)
    XCTAssertEqual(events.last?["action"] as? String, "shortcuts_set")
    XCTAssertEqual(events.last?["revision"] as? UInt64, 7)
    XCTAssertEqual(events.last?["command"] as? String, "new_tab")
    XCTAssertEqual(events.last?["shortcuts"] as? [String], ["cmd+d", "cmd+n"])
    XCTAssertEqual(events.last?["replace_conflicts"] as? Bool, false)
    XCTAssertEqual(model.shortcutDraft?.isCapturing, false, "the recorder goes away while saving")
    model.receiveShortcutResult(result("saved"))
    XCTAssertNil(model.shortcutDraft)
    XCTAssertNil(model.shortcutNotice)
    XCTAssertTrue(alerts.isEmpty)
  }

  func testAddAppendsAndAnUnchangedListIsNotSaved() {
    var unassigned = command
    unassigned.bindings = []
    model.state.shortcuts?.commands = [unassigned]
    XCTAssertTrue(model.changeShortcut(unassigned))
    XCTAssertNil(model.shortcutDraft?.replacing, "a row without shortcuts adds one")
    record(cmdD)
    XCTAssertEqual(events.last?["shortcuts"] as? [String], ["cmd+d"])

    model.cancelShortcut()
    model.state.shortcuts?.commands = [command]
    events = []
    XCTAssertTrue(model.editShortcut(command))
    record(command.bindings[1])
    XCTAssertEqual(events.count, 1, "adding a shortcut the command already has writes nothing")
    XCTAssertNil(model.shortcutDraft)
    // 换主组合时录到同一个组合也不写。
    XCTAssertTrue(model.changeShortcut(command))
    record(command.bindings[0])
    XCTAssertEqual(events.count, 2)
    XCTAssertNil(model.shortcutDraft)
  }

  func testReplacingWithAnExistingAlternateKeepsOneCopy() {
    model.changeShortcut(command)
    record(command.bindings[1])
    XCTAssertEqual(events.last?["shortcuts"] as? [String], ["cmd+n"])
  }

  func testOnlyOneRecordingResultIsAwaitedAndStaleResultsAreIgnored() {
    model.changeShortcut(command)
    model.recordShortcut(key(code: 2, flags: .command))
    model.recordShortcut(key(code: 3, flags: .command))
    XCTAssertEqual(events.count, 1, "a second key before the result must not start another request")
    let old = result("recorded", binding: cmdD)
    model.cancelShortcut()
    model.changeShortcut(command)
    model.receiveShortcutResult(old)
    XCTAssertEqual(model.shortcutDraft?.isCapturing, true, "an old result does not finish a new draft")
    XCTAssertEqual(events.count, 1)
  }

  func testInvalidKeysKeepTheRecorderAndShowUnderTheRow() {
    model.changeShortcut(command)
    model.recordShortcut(key(code: 3, flags: .command))
    model.receiveShortcutResult(result("invalid"))
    XCTAssertEqual(model.shortcutDraft?.isCapturing, true, "invalid keys keep the recorder available")
    XCTAssertEqual(model.shortcutNotice, ShortcutNotice(command: "new_tab", message: "invalid"))
    record(cmdD)
    XCTAssertNil(model.shortcutNotice, "a new key clears the message")
    XCTAssertEqual(events.last?["action"] as? String, "shortcuts_set")
    XCTAssertTrue(alerts.isEmpty)
  }

  /// invalid、stale、save_failed 在行下面显示，候选丢掉，不自动重试；再点这一行用 Rust 现在的
  /// revision。
  func testSaveErrorsShowUnderTheRowWithoutRetrying() {
    for status in ["invalid", "stale", "save_failed"] {
      events = []
      model.state.shortcuts?.revision = 7
      model.changeShortcut(command)
      model.state.shortcuts?.revision = 8
      record(cmdD)
      XCTAssertEqual(events.last?["revision"] as? UInt64, 7, status)
      model.receiveShortcutResult(result(status))
      XCTAssertNil(model.shortcutDraft, status)
      XCTAssertEqual(model.shortcutNotice, ShortcutNotice(command: "new_tab", message: status))
      XCTAssertEqual(events.count, 2, "\(status) must not retry")
      XCTAssertTrue(alerts.isEmpty, status)
      model.changeShortcut(command)
      XCTAssertNil(model.shortcutNotice, "starting again clears the message")
      XCTAssertEqual(model.shortcutDraft?.revision, 8, status)
      model.cancelShortcut()
    }
  }

  // MARK: 冲突

  func testConflictAlertReplaceResendsTheSameProposal() throws {
    model.changeShortcut(command)
    record(cmdD)
    let first = try XCTUnwrap(events.last?["request_id"] as? String)
    model.state.shortcuts?.revision = 9
    model.receiveShortcutResult(result("conflict", replace: true))
    XCTAssertEqual(
      alerts,
      [SettingsAlert(
        title: "This shortcut is already in use.", message: "conflict", confirm: "Replace",
        cancel: "Cancel", destructive: true, cancelIsDefault: true)])
    XCTAssertNotNil(model.shortcutConflict)
    XCTAssertEqual(model.shortcutDraft?.bindings.map(\.value), ["cmd+d", "cmd+n"])
    XCTAssertEqual(events.count, 2, "nothing is written before the answer")
    try XCTUnwrap(answers.first)(true)
    XCTAssertNil(model.shortcutConflict)
    XCTAssertEqual(events.count, 3)
    XCTAssertEqual(events.last?["action"] as? String, "shortcuts_set")
    XCTAssertEqual(events.last?["revision"] as? UInt64, 7)
    XCTAssertEqual(events.last?["shortcuts"] as? [String], ["cmd+d", "cmd+n"])
    XCTAssertEqual(events.last?["replace_conflicts"] as? Bool, true)
    XCTAssertNotEqual(events.last?["request_id"] as? String, first)
    // 迟到的第二次回答不再发。
    try XCTUnwrap(answers.first)(true)
    XCTAssertEqual(events.count, 3)
    model.receiveShortcutResult(result("saved"))
    XCTAssertNil(model.shortcutDraft)
  }

  func testConflictCancelWritesNothing() throws {
    model.changeShortcut(command)
    record(cmdD)
    model.receiveShortcutResult(result("conflict", replace: true))
    try XCTUnwrap(answers.first)(false)
    XCTAssertEqual(events.count, 2)
    XCTAssertNil(model.shortcutDraft)
    XCTAssertNil(model.shortcutConflict)
  }

  func testAConflictThatCannotBeReplacedOffersOnlyCancel() throws {
    model.changeShortcut(command)
    record(cmdD)
    model.receiveShortcutResult(result("conflict", replace: false))
    XCTAssertNil(alerts.first?.confirm)
    try XCTUnwrap(answers.first)(true)
    XCTAssertEqual(events.count, 2)
    XCTAssertNil(model.shortcutDraft)
  }

  /// 没有窗口（默认的 presentAlert）时当作取消。
  func testWithoutAWindowAConflictIsCancelled() {
    model.presentAlert = { _, done in done(false) }
    model.changeShortcut(command)
    record(cmdD)
    model.receiveShortcutResult(result("conflict", replace: true))
    XCTAssertEqual(events.count, 2)
    XCTAssertNil(model.shortcutDraft)
  }

  func testAlertButtons() {
    let alert = SettingsAlert(
      title: "Title", message: "Message", confirm: "Replace", cancel: "Cancel", destructive: true
    ).makeAlert()
    XCTAssertEqual(alert.messageText, "Title")
    XCTAssertEqual(alert.informativeText, "Message")
    XCTAssertEqual(alert.buttons.map(\.title), ["Replace", "Cancel"])
    XCTAssertTrue(alert.buttons[0].hasDestructiveAction)
    XCTAssertEqual(alert.buttons[1].keyEquivalent, "\u{1b}")
    let only = SettingsAlert(title: "T", message: "M", confirm: nil, cancel: "Cancel").makeAlert()
    XCTAssertEqual(only.buttons.map(\.title), ["Cancel"])
  }

  /// 冲突提示框：Cancel 是默认按钮（回车），Esc 也交给 Cancel；Replace 是破坏性样式、没有快捷键。
  func testConflictAlertDefaultsToCancel() throws {
    let spec = SettingsAlert(
      title: "T", message: "M", confirm: "Replace", cancel: "Cancel", destructive: true,
      cancelIsDefault: true)
    let alert = spec.makeAlert()
    XCTAssertEqual(alert.buttons.map(\.title), ["Cancel", "Replace"])
    XCTAssertEqual(alert.buttons[0].keyEquivalent, "\r")
    XCTAssertEqual(alert.buttons[1].keyEquivalent, "")
    XCTAssertTrue(alert.buttons[1].hasDestructiveAction)
    XCTAssertTrue(spec.confirmed(.alertSecondButtonReturn))
    XCTAssertFalse(spec.confirmed(.alertFirstButtonReturn))
    alert.layout()
    @MainActor final class Probe: NSObject {
      var hits: [String] = []
      @objc func hit(_ sender: NSButton) { hits.append(sender.title) }
    }
    let probe = Probe()
    for button in alert.buttons {
      button.target = probe
      button.action = #selector(Probe.hit(_:))
    }
    // 回车由默认按钮的快捷键处理。
    XCTAssertTrue(alert.window.performKeyEquivalent(with: key(code: 36, characters: "\r")))
    XCTAssertEqual(probe.hits, ["Cancel"])
    // 不显示的提示框没有窗口号，事件找不到窗口：窗口直接交给 escapeCancels。
    let escape = key(code: 53, characters: "\u{1b}")
    XCTAssertNil(spec.escapeCancels(escape, window: alert.window, in: alert), "Escape is consumed")
    XCTAssertEqual(probe.hits, ["Cancel", "Cancel"])
    // 别的键、别的窗口的 Esc、带修饰键的 Esc、确认在前的提示框都不管。
    XCTAssertNotNil(spec.escapeCancels(key(code: 2), window: alert.window, in: alert))
    XCTAssertNotNil(spec.escapeCancels(escape, window: nil, in: alert))
    XCTAssertNotNil(spec.escapeCancels(
      key(code: 53, flags: .shift, characters: "\u{1b}"), window: alert.window, in: alert))
    var plain = spec
    plain.cancelIsDefault = false
    XCTAssertNotNil(plain.escapeCancels(escape, window: alert.window, in: alert))
    XCTAssertEqual(probe.hits, ["Cancel", "Cancel"])
    XCTAssertFalse(alert.window.isVisible)
  }

  /// 录制中途、等冲突决定时 Rust 给的新状态不能编辑了（配置被改坏）：候选丢掉，不发 set。
  func testLosingEditabilityDropsTheDraftWithoutSaving() throws {
    func update(editable: Bool, result: ShortcutResult? = nil) throws {
      var state = WindowState()
      state.shortcuts = ShortcutsState(
        revision: 8, editable: editable, problem: editable ? nil : "broken",
        commands: [command], result: result, labels: labels)
      let encoder = JSONEncoder()
      encoder.keyEncodingStrategy = .convertToSnakeCase
      model.update(json: String(decoding: try encoder.encode(state), as: UTF8.self))
    }
    // 录到的组合回来时已经不能编辑。
    model.changeShortcut(command)
    model.recordShortcut(key(code: 2, flags: .command))
    try update(editable: false, result: result("recorded", binding: cmdD))
    XCTAssertNil(model.shortcutDraft)
    XCTAssertEqual(events.compactMap { $0["action"] as? String }, ["shortcuts_record"])

    // 录制框开着时变成不能编辑。
    try update(editable: true)
    model.changeShortcut(command)
    try update(editable: false)
    XCTAssertNil(model.shortcutDraft)

    // 冲突提示框开着时变成不能编辑：之后点 Replace 也不发。
    try update(editable: true)
    model.changeShortcut(command)
    record(cmdD)
    model.receiveShortcutResult(result("conflict", replace: true))
    try update(editable: false)
    XCTAssertNil(model.shortcutDraft)
    XCTAssertNil(model.shortcutConflict)
    try XCTUnwrap(answers.last)(true)
    XCTAssertEqual(
      events.compactMap { $0["action"] as? String },
      ["shortcuts_record", "shortcuts_record", "shortcuts_set"])
  }

  // MARK: 右键菜单

  /// 右键菜单（和 VoiceOver 的操作）每一项背后的方法发出的事件。菜单本身是 SwiftUI 画的，
  /// 进程内点不到，留给手动验证。
  func testContextMenuActionsSendEvents() throws {
    let state = try XCTUnwrap(model.state.shortcuts)
    XCTAssertEqual(command.bindings.map(state.removeLabel), ["Remove ⌘T", "Remove ⌘N"])

    model.removeShortcut(command, at: 0)
    XCTAssertEqual(events.last?["action"] as? String, "shortcuts_set")
    XCTAssertEqual(events.last?["shortcuts"] as? [String], ["cmd+n"])
    model.receiveShortcutResult(result("saved"))

    model.removeShortcut(command, at: nil)
    XCTAssertEqual(events.last?["shortcuts"] as? [String], [])
    model.receiveShortcutResult(result("saved"))

    model.restoreShortcut(command)
    XCTAssertEqual(events.last?["action"] as? String, "shortcuts_restore")
    XCTAssertNil(events.last?["shortcuts"])
    model.receiveShortcutResult(result("saved"))
    XCTAssertEqual(events.count, 3)

    // Change 换主组合，Add 新增；都只开始录制。
    XCTAssertTrue(model.changeShortcut(command))
    XCTAssertEqual(model.shortcutDraft?.replacing, 0)
    XCTAssertTrue(model.editShortcut(command))
    XCTAssertNil(model.shortcutDraft?.replacing)
    XCTAssertEqual(model.shortcutDraft?.isCapturing, true)
    XCTAssertEqual(events.count, 3)
  }

  func testRestoreAllAsksFirst() throws {
    model.confirmRestoreAll()
    XCTAssertEqual(
      alerts,
      [SettingsAlert(
        title: "Restore All Shortcut Defaults",
        message: "This removes all custom shortcut assignments.",
        confirm: "Restore All Defaults", cancel: "Cancel", destructive: true)])
    try XCTUnwrap(answers.last)(false)
    XCTAssertTrue(events.isEmpty)
    model.confirmRestoreAll()
    try XCTUnwrap(answers.last)(true)
    XCTAssertEqual(events.last?["action"] as? String, "shortcuts_restore_all")
    XCTAssertNil(events.last?["command"])
    model.receiveShortcutResult(result("save_failed"))
    XCTAssertEqual(model.shortcutNotice, ShortcutNotice(command: nil, message: "save_failed"))
  }

  /// 菜单是旧状态弹出来的：命令变了、索引不对、不能编辑时都不开始新的事务。
  func testStaleMenuActionsDoNothing() {
    XCTAssertFalse(model.editShortcut(command, replacing: 9))
    model.removeShortcut(command, at: 9)
    model.state.shortcuts?.revision = 8
    model.state.shortcuts?.commands[0].bindings = []
    XCTAssertFalse(model.changeShortcut(command))
    model.removeShortcut(command, at: 1)
    model.restoreShortcut(command)
    model.state.shortcuts?.commands = [command]
    model.state.shortcuts?.editable = false
    XCTAssertFalse(model.changeShortcut(command))
    model.removeShortcut(command, at: 0)
    model.confirmRestoreAll()
    XCTAssertNil(model.shortcutDraft)
    XCTAssertTrue(events.isEmpty)
    XCTAssertTrue(alerts.isEmpty)
  }

  // MARK: 取消

  func testStableSearchJumpClearsTheFilter() throws {
    model.query = "new_tab"
    let found = try XCTUnwrap(model.results.first)
    XCTAssertEqual(found.id, "shortcuts/new_tab")
    model.shortcutFilter = .unassigned
    XCTAssertEqual(model.visibleShortcutCommands.map(\.id), [])
    model.jump(found)
    XCTAssertEqual(model.shortcutFilter, .all)
    XCTAssertEqual(model.visibleShortcutCommands.map(\.id), [command.id])
  }

  func testEscapeCancelsWithoutWriting() {
    let window = hiddenWindow()
    defer { window.close() }
    model.changeShortcut(command)
    let recorder = ShortcutRecorderView(frame: NSRect(origin: .zero, size: ShortcutRecorderView.size))
    window.contentView = recorder
    recorder.cancel = model.cancelShortcut
    XCTAssertTrue(window.makeFirstResponder(recorder))
    recorder.keyDown(with: key(code: 53))
    XCTAssertNil(model.shortcutDraft)
    XCTAssertFalse(window.firstResponder === recorder)
    XCTAssertTrue(events.isEmpty)
    XCTAssertFalse(window.isVisible)
  }

  /// 录制框失去焦点就取消；通知是异步的，只取消它自己那次录制。
  func testLosingFocusCancelsOnlyItsOwnRecording() throws {
    let window = hiddenWindow()
    defer { window.close() }
    model.changeShortcut(command)
    let first = try XCTUnwrap(model.shortcutDraft?.id)
    let recorder = ShortcutRecorderView(frame: NSRect(origin: .zero, size: ShortcutRecorderView.size))
    window.contentView = recorder
    recorder.resigned = { [unowned self] in model.recorderResigned(first) }
    XCTAssertTrue(window.makeFirstResponder(recorder))
    XCTAssertTrue(window.makeFirstResponder(nil))
    spin { self.model.shortcutDraft == nil }
    XCTAssertNil(model.shortcutDraft)

    // 先失焦、在通知到之前开始了另一次录制：新的不被取消。
    model.changeShortcut(command)
    XCTAssertTrue(window.makeFirstResponder(recorder))
    XCTAssertTrue(window.makeFirstResponder(nil))
    model.changeShortcut(command)
    for _ in 0..<5 { _ = CFRunLoopRunInMode(.defaultMode, 0.01, false) }
    XCTAssertEqual(model.shortcutDraft?.isCapturing, true)
    XCTAssertTrue(events.isEmpty)
  }

  func testRecorderConsumesCommandKeysOnlyWhenFocused() {
    let window = hiddenWindow()
    defer {
      XCTAssertFalse(window.isVisible)
      window.close()
    }
    let recorder = ShortcutRecorderView(frame: NSRect(x: 0, y: 0, width: 300, height: 44))
    window.contentView = recorder
    var received: [UInt16] = []
    recorder.record = { received.append($0.keyCode) }
    XCTAssertTrue(window.makeFirstResponder(recorder))
    XCTAssertTrue(recorder.performKeyEquivalent(with: key(code: 13, flags: .command)))
    XCTAssertEqual(received, [13])
    XCTAssertTrue(window.makeFirstResponder(recorder))
    recorder.keyDown(with: key(code: 13, flags: .command, repeatKey: true))
    recorder.flagsChanged(with: key(code: 56, flags: .shift))
    XCTAssertEqual(received, [13])
    recorder.keyDown(with: key(code: 53))
    XCTAssertFalse(window.firstResponder === recorder)
    XCTAssertFalse(recorder.performKeyEquivalent(with: key(code: 13, flags: .command)))
    XCTAssertEqual(received, [13])
    // 页面切走后录制框不在窗口里：不截获 ⌘ 组合。
    XCTAssertTrue(window.makeFirstResponder(recorder))
    window.contentView = nil
    XCTAssertFalse(recorder.performKeyEquivalent(with: key(code: 13, flags: .command)))
    XCTAssertEqual(received, [13])
  }

  func testRecorderTabNavigatesWithoutRecording() {
    let window = hiddenWindow(height: 120)
    defer {
      XCTAssertFalse(window.isVisible)
      window.close()
    }
    let container = NSView(frame: NSRect(x: 0, y: 0, width: 400, height: 120))
    let first = ShortcutRecorderView(frame: NSRect(x: 0, y: 0, width: 200, height: 44))
    let second = ShortcutRecorderView(frame: NSRect(x: 0, y: 50, width: 200, height: 44))
    container.addSubview(first)
    container.addSubview(second)
    window.contentView = container
    first.nextKeyView = second
    second.nextKeyView = first
    var count = 0
    first.record = { _ in count += 1 }
    second.record = { _ in count += 1 }
    XCTAssertTrue(window.makeFirstResponder(first))
    first.keyDown(with: key(code: 48))
    XCTAssertTrue(window.firstResponder === second)
    second.keyDown(with: key(code: 48, flags: .shift))
    XCTAssertTrue(window.firstResponder === first)
    XCTAssertEqual(count, 0)
  }

  func testRecordingFocusPermissionIsConsumedOnce() throws {
    model.changeShortcut(command)
    let request = try XCTUnwrap(model.shortcutDraft?.focusRequest)
    XCTAssertTrue(request.consume())
    XCTAssertFalse(request.consume(), "a remount must not regain a consumed focus permission")
    let window = hiddenWindow()
    defer { window.close() }
    for _ in 0..<2 {
      let recorder = ShortcutRecorderView(frame: NSRect(origin: .zero, size: ShortcutRecorderView.size))
      recorder.requestFocus(request)
      window.contentView = recorder
      XCTAssertFalse(window.firstResponder === recorder)
      XCTAssertFalse(window.isVisible)
      XCTAssertFalse(window.isKeyWindow)
      window.contentView = nil
    }
    model.changeShortcut(command)
    let retry = try XCTUnwrap(model.shortcutDraft?.focusRequest)
    XCTAssertNotEqual(request, retry)
    XCTAssertTrue(retry.consume(), "only a new user gesture creates another focus permission")
  }

  // MARK: 页面

  /// 切走再回来：缓存的页还在，候选没了，录制框不会复活。
  func testCachedSettingsPageCancelsDraftWhenLeavingAndRevisiting() throws {
    model.update(json: SettingsUITests.text(SettingsUITests.views[0]))
    model.page = "shortcuts"
    let target = try XCTUnwrap(model.state.shortcuts?.commands.first { $0.id == "open_settings" })
    let (window, finishLayout) = try settingsWindow()
    defer { window.close() }
    try finishLayout("shortcuts")
    XCTAssertTrue(model.changeShortcut(target))
    try finishLayout("shortcuts")
    XCTAssertNotNil(model.shortcutDraft)
    model.page = "general"
    try finishLayout("general")
    XCTAssertNil(model.shortcutDraft)
    model.page = "shortcuts"
    try finishLayout("shortcuts")
    XCTAssertNil(model.shortcutDraft, "reattaching the cached page must not revive an old proposal")
    XCTAssertTrue(events.isEmpty)
  }

  /// 隐藏窗口里排版各种状态，不弹 sheet、不抢焦点。设了 KELP_SETTINGS_PREVIEW_DIR（经 xcodebuild
  /// 时写成 TEST_RUNNER_KELP_SETTINGS_PREVIEW_DIR）时把整窗（含侧栏和工具栏）浅色、深色各导出一套 PNG
  /// 给设计复查。
  func testWindowStatesLayOutInAHiddenWindow() throws {
    let preview = ProcessInfo.processInfo.environment["KELP_SETTINGS_PREVIEW_DIR"]
    for appearance in [NSAppearance.Name.aqua, .darkAqua] {
      events = []
      model.cancelShortcut()
      model.update(json: SettingsUITests.text(SettingsUITests.views[0]))
      model.page = "general"
      let (window, finishLayout) = try settingsWindow()
      defer { window.close() }
      window.appearance = NSAppearance(named: appearance)
      let suffix = appearance == .aqua ? "light" : "dark"
      func shot(_ name: String) throws {
        XCTAssertFalse(window.isVisible)
        XCTAssertNil(window.attachedSheet)
        XCTAssertFalse(window.firstResponder is ShortcutRecorderView, "hidden recording must not take focus")
        guard let preview else { return }
        try capture(window, to: URL(fileURLWithPath: preview).appendingPathComponent("\(name)-\(suffix).png"))
      }
      try finishLayout("general")
      XCTAssertEqual(window.title, "General", "the page name is the window title")
      XCTAssertNotNil(window.toolbar, "back and forward live in the window toolbar")
      try shot("general")
      if let preview {
        // 侧栏的行在透到窗口后面的材质上，不显示的窗口里画不出来：图标另外排一列导出。
        let icons = NSHostingView(rootView: VStack(alignment: .leading, spacing: 10) {
          ForEach(model.state.pages) { page in
            Label { Text(page.title) } icon: { SettingsSidebarIcon(page: page.id) }
          }
        }.padding(16).frame(width: 220, alignment: .leading))
        let strip = NSWindow(
          contentRect: NSRect(x: 0, y: 0, width: 220, height: 200), styleMask: [.titled],
          backing: .buffered, defer: false)
        strip.isReleasedWhenClosed = false
        defer { strip.close() }
        strip.appearance = window.appearance
        strip.contentView = icons
        icons.layoutSubtreeIfNeeded()
        try capture(strip, view: icons, to: URL(fileURLWithPath: preview)
          .appendingPathComponent("sidebar-icons-\(suffix).png"))
      }
      model.page = "appearance"
      try finishLayout("appearance")
      XCTAssertEqual(window.title, "Appearance")
      XCTAssertTrue(model.canGoBack)
      try shot("appearance")
      model.page = "shortcuts"
      try finishLayout("shortcuts")
      try shot("shortcuts")
      // 第一组里的行，不用滚动就在截图里。
      let target = try XCTUnwrap(
        model.state.shortcuts?.commands.first { $0.id == "reload_configuration" })
      XCTAssertTrue(model.changeShortcut(target))
      try finishLayout("shortcuts")
      try shot("shortcuts-recording")
      model.recordShortcut(key(code: 0))
      model.receiveShortcutResult(ShortcutResult(
        requestId: model.shortcutRequest ?? "", status: "invalid",
        message: "Add at least one modifier key, such as Command or Control.", canReplace: false))
      try finishLayout("shortcuts")
      try shot("shortcuts-recording-invalid")
      model.cancelShortcut()
      model.shortcutNotice = ShortcutNotice(
        command: "open_settings",
        message: "The settings file changed after you started editing. Try again.")
      try finishLayout("shortcuts")
      try shot("shortcuts-error")
      // 滚到底：最后一节的说明和 Restore All Defaults…。
      let commands = model.visibleShortcutCommands
      let lastGroup = try XCTUnwrap(commands.map(\.group).max())
      let last = try XCTUnwrap(commands.last { $0.group == lastGroup })
      model.highlight = "shortcuts/" + last.id
      try finishLayout("shortcuts")
      let until = CACurrentMediaTime() + 0.6
      while CACurrentMediaTime() < until { _ = CFRunLoopRunInMode(.defaultMode, 0.02, false) }
      try shot("shortcuts-bottom")
      model.highlight = nil
      model.page = "general"
      try finishLayout("general")
      XCTAssertNil(model.shortcutDraft)
      XCTAssertNil(model.shortcutNotice)
      XCTAssertEqual(events.compactMap { $0["action"] as? String }, ["shortcuts_record"])
    }
  }

  // MARK: 工具

  private func hiddenWindow(width: CGFloat = 400, height: CGFloat = 100) -> NSWindow {
    let window = NSWindow(
      contentRect: NSRect(x: 0, y: 0, width: width, height: height),
      styleMask: [.titled], backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
    return window
  }

  private func spin(until ready: () -> Bool) {
    let deadline = CACurrentMediaTime() + 2
    while !ready() && CACurrentMediaTime() < deadline {
      _ = CFRunLoopRunInMode(.defaultMode, 0.005, false)
    }
  }

  /// 真的设置窗口（makeSettingsWindow，只建不显示），加上排版完成的探针。
  private func settingsWindow() throws -> (NSWindow, (String) throws -> Void) {
    let window = makeSettingsWindow(model: model)
    var laidOut = ""
    let controller = NSHostingController(rootView: SettingsView(
      model: model, window: { [weak window] in window }, didLayoutPage: { laidOut = $0 }))
    controller.sceneBridgingOptions = [.title, .toolbars]
    window.contentViewController = controller
    window.setContentSize(NSSize(width: 780, height: 580))
    let content = try XCTUnwrap(window.contentView)
    func finishLayout(_ page: String) throws {
      laidOut = ""
      let deadline = CACurrentMediaTime() + 2
      repeat {
        _ = CFRunLoopRunInMode(.defaultMode, 0.001, false)
        content.layoutSubtreeIfNeeded()
      } while laidOut != page && CACurrentMediaTime() < deadline
      // 再转几圈，让标题、工具栏和行的变化都落到界面上。
      for _ in 0..<3 {
        _ = CFRunLoopRunInMode(.defaultMode, 0.01, false)
        content.layoutSubtreeIfNeeded()
      }
      XCTAssertEqual(laidOut, page, "the actual page did not reach layout")
      guard laidOut == page else { throw NSError(domain: "SettingsShortcutsTests", code: 1) }
      XCTAssertFalse(window.isVisible)
      XCTAssertFalse(window.isKeyWindow)
      XCTAssertNil(window.attachedSheet)
    }
    return (window, finishLayout)
  }

  /// 整窗导出 PNG：画窗口的边框视图（含标题栏、工具栏）。不显示的窗口里，透到窗口后面的材质
  /// （侧栏）画不出来，先铺一层同一外观的窗口背景色再叠上去。
  private func capture(_ window: NSWindow, view: NSView? = nil, to url: URL) throws {
    try FileManager.default.createDirectory(
      at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
    let frame = try XCTUnwrap(view ?? window.contentView?.superview)
    frame.layoutSubtreeIfNeeded()
    let bitmap = try XCTUnwrap(frame.bitmapImageRepForCachingDisplay(in: frame.bounds))
    frame.cacheDisplay(in: frame.bounds, to: bitmap)
    let opaque = try XCTUnwrap(NSBitmapImageRep(
      bitmapDataPlanes: nil, pixelsWide: bitmap.pixelsWide, pixelsHigh: bitmap.pixelsHigh,
      bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false,
      colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0))
    let context = try XCTUnwrap(NSGraphicsContext(bitmapImageRep: opaque))
    NSGraphicsContext.saveGraphicsState()
    NSGraphicsContext.current = context
    window.effectiveAppearance.performAsCurrentDrawingAppearance {
      let rect = NSRect(x: 0, y: 0, width: bitmap.pixelsWide, height: bitmap.pixelsHigh)
      NSColor.windowBackgroundColor.setFill()
      rect.fill()
      let image = NSImage(size: frame.bounds.size)
      image.addRepresentation(bitmap)
      image.draw(in: rect, from: .zero, operation: .sourceOver, fraction: 1)
    }
    NSGraphicsContext.restoreGraphicsState()
    let png = try XCTUnwrap(opaque.representation(using: .png, properties: [:]))
    try png.write(to: url)
  }

  private func key(
    code: UInt16, flags: NSEvent.ModifierFlags = [], repeatKey: Bool = false,
    characters: String = "w"
  ) -> NSEvent {
    NSEvent.keyEvent(
      with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0,
      windowNumber: 0, context: nil, characters: characters,
      charactersIgnoringModifiers: characters, isARepeat: repeatKey, keyCode: code)!
  }
}
