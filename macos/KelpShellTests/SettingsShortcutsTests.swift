import AppKit
import XCTest
import SwiftUI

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

  func testInlineCaptureKeepsOtherCandidatesAndOriginalRevision() {
    model.editShortcut(command, replacing: 0)
    model.shortcutKey = { _ in ["action": 1] }
    model.recordShortcut(key(code: 2, flags: .command))
    model.receiveShortcutResult(result("recorded", binding: ShortcutBinding(value: "cmd+d", display: "⌘D")))
    XCTAssertFalse(model.shortcutDraft!.isCapturing)
    model.recordShortcut(key(code: 3, flags: .command))
    XCTAssertEqual(events.count, 1, "a second non-repeat key before redraw must not overwrite the candidate")
    XCTAssertEqual(model.shortcutDraft?.bindings.map(\.value), ["cmd+d", "cmd+n"])
    let focus = model.shortcutDraft!.focusRequest
    model.state.shortcuts?.revision = 8
    model.captureShortcut(at: 1)
    XCTAssertTrue(model.shortcutDraft!.isCapturing)
    XCTAssertEqual(model.shortcutDraft?.revision, 7)
    XCTAssertEqual(model.shortcutDraft?.bindings.map(\.value), ["cmd+d", "cmd+n"])
    XCTAssertNotEqual(model.shortcutDraft?.focusRequest, focus)
    XCTAssertEqual(events.count, 1, "editing another candidate must not save")
    model.recordShortcut(key(code: 3, flags: .command))
    model.receiveShortcutResult(result("invalid"))
    XCTAssertTrue(model.shortcutDraft!.isCapturing, "invalid keys keep the recorder available")
    XCTAssertEqual(model.shortcutMessage, "invalid")
  }

  func testStaleMenuActionsPreserveDraftAfterEditingBecomesUnavailable() throws {
    model.removeShortcut(command, at: 0)
    let draft = try XCTUnwrap(model.shortcutDraft)
    XCTAssertEqual(draft.bindings.count, 1)
    model.state.shortcuts?.editable = false
    // 菜单打开后状态可能变化；旧菜单的索引不能用于已有的另一份候选。
    model.removeShortcut(command, at: 1)
    XCTAssertEqual(model.shortcutDraft, draft)
    model.restoreShortcut(command)
    XCTAssertEqual(model.shortcutDraft, draft)
    XCTAssertTrue(events.isEmpty)
  }

  func testStaleCommandAndInvalidIndicesDoNotStartANewTransaction() throws {
    model.removeShortcut(command, at: 0)
    let draft = try XCTUnwrap(model.shortcutDraft)
    XCTAssertFalse(model.editShortcut(command, replacing: 9))
    model.removeShortcut(command, at: 9)
    XCTAssertEqual(model.shortcutDraft, draft)

    // 可编辑状态和新 revision 不能把旧菜单里的绑定重新包装成新提案。
    model.state.shortcuts?.revision = 8
    model.state.shortcuts?.commands[0].bindings = []
    XCTAssertFalse(model.editShortcut(command))
    model.removeShortcut(command, at: 1)
    model.restoreShortcut(command)
    XCTAssertEqual(model.shortcutDraft, draft)
    XCTAssertTrue(events.isEmpty)
  }

  func testRemovalDoesNotStartRecordingAndEscapeCancelsInlineDraft() {
    model.removeShortcut(command, at: 0)
    XCTAssertFalse(model.shortcutDraft!.isCapturing)
    XCTAssertTrue(events.isEmpty)
    let window = NSWindow(
      contentRect: NSRect(x: 0, y: 0, width: 240, height: 80),
      styleMask: [.titled], backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
    defer { window.close() }
    let recorder = ShortcutRecorderView(frame: NSRect(x: 0, y: 0, width: 170, height: 28))
    window.contentView = recorder
    recorder.cancel = model.cancelShortcut
    XCTAssertTrue(window.makeFirstResponder(recorder))
    recorder.keyDown(with: key(code: 53))
    XCTAssertNil(model.shortcutDraft)
    XCTAssertTrue(events.isEmpty)
    XCTAssertFalse(window.isVisible)
  }

  /// 同一行三种状态都在隐藏窗口里排版；可选导出 PNG 给设计复查，不显示窗口。
  func testInlineEditorNeverPresentsSheetOrFocusesHiddenWindow() throws {
    model.update(json: SettingsUITests.text(SettingsUITests.views[0]))
    model.page = "shortcuts"
    model.state.shortcuts?.commands.removeAll {
      !["open_settings", "reload_configuration", "increase_font_size", "new_tab"].contains($0.id)
    }
    let target = try XCTUnwrap(model.state.shortcuts?.commands.first { $0.id == "new_tab" })
    let window = NSWindow(
      contentRect: NSRect(x: 0, y: 0, width: 660, height: 720),
      styleMask: [.titled], backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
    defer { window.close() }
    window.appearance = NSAppearance(named: .darkAqua)
    let host = NSHostingView(rootView: ShortcutsPage(model: model, title: "Shortcuts"))
    window.contentView = host
    func layout(_ name: String) throws {
      for _ in 0..<3 { _ = CFRunLoopRunInMode(.defaultMode, 0.01, false) }
      host.layoutSubtreeIfNeeded()
      XCTAssertFalse(window.isVisible)
      XCTAssertNil(window.attachedSheet)
      XCTAssertFalse(window.isKeyWindow)
      XCTAssertFalse(window.firstResponder is ShortcutRecorderView, "hidden recording must not take focus")
      if let path = ProcessInfo.processInfo.environment["KELP_SHORTCUT_PREVIEW_DIR"] {
        let directory = URL(fileURLWithPath: path, isDirectory: true)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        let bitmap = try XCTUnwrap(host.bitmapImageRepForCachingDisplay(in: host.bounds))
        host.cacheDisplay(in: host.bounds, to: bitmap)
        // ScrollView 的透明画布真实显示时由窗口背景承接；导出时也用同一外观合成，
        // 不能让不保留 alpha 的预览器把低透明度白色卡片显示成不透明白色。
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
          let image = NSImage(size: host.bounds.size)
          image.addRepresentation(bitmap)
          image.draw(in: rect, from: .zero, operation: .sourceOver, fraction: 1)
        }
        NSGraphicsContext.restoreGraphicsState()
        XCTAssertEqual(opaque.colorAt(x: 0, y: 0)?.alphaComponent, 1)
        let png = try XCTUnwrap(opaque.representation(using: .png, properties: [:]))
        try png.write(to: directory.appendingPathComponent(name + ".png"))
      }
    }
    try layout("shortcuts-normal")
    model.editShortcut(target, replacing: 0)
    try layout("shortcuts-recording")
    model.shortcutDraft?.isCapturing = false
    model.shortcutDraft?.bindings = [ShortcutBinding(value: "cmd+d", display: "⌘D")]
    model.shortcutMessage = "⌘D will be removed from Split Right. This command will have no shortcut."
    model.shortcutCanReplace = true
    try layout("shortcuts-conflict")
    model.page = "general"
    try layout("shortcuts-left-page")
    XCTAssertNil(model.shortcutDraft)
  }

  func testCachedSettingsPageCancelsDraftWhenLeavingAndRevisiting() throws {
    model.update(json: SettingsUITests.text(SettingsUITests.views[0]))
    model.page = "shortcuts"
    let target = try XCTUnwrap(model.state.shortcuts?.commands.first { $0.id == "open_settings" })
    let window = makeSettingsWindow(model: model)
    defer { window.close() }
    var laidOut = ""
    window.contentViewController = NSHostingController(rootView: SettingsView(
      model: model, window: { [weak window] in window }, didLayoutPage: { laidOut = $0 }))
    window.setContentSize(NSSize(width: 780, height: 580))
    let content = try XCTUnwrap(window.contentView)
    func finishLayout(_ page: String) throws {
      let deadline = CACurrentMediaTime() + 2
      repeat {
        _ = CFRunLoopRunInMode(.defaultMode, 0.001, false)
        content.layoutSubtreeIfNeeded()
      } while laidOut != page && CACurrentMediaTime() < deadline
      XCTAssertEqual(laidOut, page, "the actual cached page did not reach layout")
      XCTAssertLessThanOrEqual(CACurrentMediaTime(), deadline)
      guard laidOut == page, CACurrentMediaTime() <= deadline else {
        throw NSError(domain: "CachedShortcutPage", code: 1)
      }
      XCTAssertFalse(window.isVisible)
      XCTAssertFalse(window.isKeyWindow)
      XCTAssertNil(window.attachedSheet)
    }
    try finishLayout("shortcuts")
    XCTAssertTrue(model.editShortcut(target, replacing: 0))
    laidOut = ""
    try finishLayout("shortcuts")
    XCTAssertNotNil(model.shortcutDraft)
    laidOut = ""
    model.page = "general"
    try finishLayout("general")
    XCTAssertNil(model.shortcutDraft)
    laidOut = ""
    model.page = "shortcuts"
    try finishLayout("shortcuts")
    XCTAssertNil(model.shortcutDraft, "reattaching the cached page must not revive an old proposal")
  }

  func testRecordingFocusPermissionSurvivesLazyViewRemount() throws {
    model.editShortcut(command, replacing: 0)
    let request = try XCTUnwrap(model.shortcutDraft?.focusRequest)
    XCTAssertTrue(request.consume())
    XCTAssertFalse(request.consume(), "a lazy remount must not regain a consumed focus permission")
    let window = NSWindow(
      contentRect: NSRect(x: 0, y: 0, width: 240, height: 80),
      styleMask: [.titled], backing: .buffered, defer: false)
    window.isReleasedWhenClosed = false
    defer { window.close() }
    for _ in 0..<2 {
      let recorder = ShortcutRecorderView(frame: NSRect(x: 0, y: 0, width: 170, height: 28))
      recorder.requestFocus(request)
      window.contentView = recorder
      XCTAssertFalse(window.firstResponder === recorder)
      XCTAssertFalse(window.isVisible)
      XCTAssertFalse(window.isKeyWindow)
      window.contentView = nil
    }
    model.captureShortcut(at: 0)
    let retry = try XCTUnwrap(model.shortcutDraft?.focusRequest)
    XCTAssertNotEqual(request, retry)
    XCTAssertTrue(retry.consume(), "only a new user gesture creates another focus permission")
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
