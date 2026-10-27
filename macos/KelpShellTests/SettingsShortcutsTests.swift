import AppKit
import XCTest

@testable import KelpShell

@MainActor
final class SettingsShortcutsTests: XCTestCase {
  private var events: [[String: Any]] = []
  private var model: SettingsModel!
  private let command = ShortcutCommand(
    id: "new_tab", title: "New Tab", group: "Windows & Tabs",
    bindings: [
      ShortcutBinding(value: "cmd+t", display: "⌘T"),
      ShortcutBinding(value: "cmd+n", display: "⌘N"),
    ], customized: true)

  override func setUp() async throws {
    NSApplication.shared.setActivationPolicy(.prohibited)
    events = []
    let encoder = JSONEncoder()
    encoder.keyEncodingStrategy = .convertToSnakeCase
    model = SettingsModel(json: String(decoding: try encoder.encode(WindowState()), as: UTF8.self))
    { [weak self] json in
      self?.events.append(
        (try? JSONSerialization.jsonObject(with: Data(json.utf8))) as? [String: Any] ?? [:])
    }
    model.state.shortcuts = ShortcutsState(
      revision: 7, editable: true, commands: [command], labels: [:])
  }

  private func result(_ status: String, replace: Bool = false, binding: ShortcutBinding? = nil)
    -> ShortcutResult
  {
    ShortcutResult(
      requestId: model.shortcutRequest ?? "missing", status: status, message: status,
      canReplace: replace, binding: binding)
  }

  func testCandidateWaitsForSaveAndKeepsCapturedRevision() {
    model.removeShortcut(command, at: 0)
    XCTAssertTrue(events.isEmpty)
    model.state.shortcuts?.revision = 8
    model.saveShortcut()
    XCTAssertEqual(events.last?["revision"] as? UInt64, 7)
    XCTAssertEqual(events.last?["shortcuts"] as? [String], ["cmd+n"])
    XCTAssertEqual(model.shortcutDraft?.bindings.count, 1)
  }

  func testConflictReplacementUsesSameProposalAndFreshRequest() {
    model.removeShortcut(command, at: nil)
    model.saveShortcut()
    let first = events.last?["request_id"] as? String
    model.receiveShortcutResult(result("conflict", replace: true))
    XCTAssertTrue(model.shortcutCanReplace)
    model.state.shortcuts?.revision = 9
    model.saveShortcut(replace: true)
    XCTAssertEqual(events.last?["revision"] as? UInt64, 7)
    XCTAssertEqual(events.last?["shortcuts"] as? [String], [])
    XCTAssertEqual(events.last?["replace_conflicts"] as? Bool, true)
    XCTAssertNotEqual(events.last?["request_id"] as? String, first)
  }

  func testStalePreservesDraftUntilExplicitReviewAndDoesNotConsumeOldResult() {
    model.removeShortcut(command, at: nil)
    model.saveShortcut()
    let stale = result("stale")
    model.state.shortcuts?.revision = 8
    model.receiveShortcutResult(stale)
    XCTAssertEqual(model.shortcutDraft?.revision, 7)
    XCTAssertFalse(model.shortcutCanReplace)
    XCTAssertEqual(events.count, 1)
    model.saveShortcut()
    XCTAssertEqual(events.last?["revision"] as? UInt64, 8)
    let pending = model.shortcutRequest
    model.receiveShortcutResult(stale)
    XCTAssertEqual(model.shortcutRequest, pending)
    model.receiveShortcutResult(result("saved"))
    XCTAssertNil(model.shortcutDraft)
  }

  func testRestoresUseRestoreActions() {
    model.restoreShortcut(command)
    XCTAssertEqual(events.last?["action"] as? String, "shortcuts_restore")
    XCTAssertNil(events.last?["shortcuts"])
    model.receiveShortcutResult(result("save_failed"))
    XCTAssertNotNil(model.shortcutDraft)
    model.restoreAllShortcuts()
    XCTAssertEqual(events.last?["action"] as? String, "shortcuts_restore_all")
    XCTAssertNil(events.last?["command"])
  }

  func testRecordingOnlyUpdatesLocalCandidateAndIgnoresDuplicateResults() {
    model.editShortcut(command, replacing: 0)
    model.shortcutKey = { _ in ["action": 1, "mods": 8, "keycode": 2] }
    model.recordShortcut(key(code: 2, flags: .command))
    let recorded = result("recorded", binding: ShortcutBinding(value: "cmd+d", display: "⌘D"))
    model.receiveShortcutResult(recorded)
    XCTAssertEqual(model.shortcutDraft?.bindings.map(\.value), ["cmd+d", "cmd+n"])
    XCTAssertEqual(events.count, 1)
    model.cancelShortcut()
    model.editShortcut(command)
    model.receiveShortcutResult(recorded)
    XCTAssertEqual(model.shortcutDraft?.bindings, command.bindings)
  }

  func testStableSearchJumpClearsPageFilters() throws {
    model.query = "new_tab"
    let result = try XCTUnwrap(model.results.first)
    XCTAssertEqual(result.id, "shortcuts/new_tab")
    model.shortcutFilter = .unassigned
    model.shortcutQuery = "hidden"
    model.jump(result)
    XCTAssertEqual(model.shortcutQuery, "")
    XCTAssertEqual(model.shortcutFilter, .all)
    XCTAssertEqual(model.visibleShortcutCommands.map(\.id), [command.id])
  }

  func testRecorderConsumesCommandKeysOnlyWhenFocused() {
    let window = NSWindow(
      contentRect: NSRect(x: 0, y: 0, width: 400, height: 100),
      styleMask: [.titled], backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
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
  }

  func testRecorderTabNavigatesWithoutRecording() {
    let window = NSWindow(
      contentRect: NSRect(x: 0, y: 0, width: 400, height: 120),
      styleMask: [.titled], backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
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

  private func key(code: UInt16, flags: NSEvent.ModifierFlags = [], repeatKey: Bool = false)
    -> NSEvent
  {
    NSEvent.keyEvent(
      with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0,
      windowNumber: 0, context: nil, characters: "w", charactersIgnoringModifiers: "w",
      isARepeat: repeatKey, keyCode: code)!
  }
}
