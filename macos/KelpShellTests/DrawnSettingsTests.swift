import AppKit
import XCTest
@testable import KelpShell

@MainActor
final class DrawnSettingsTests: XCTestCase {
    private let json = """
    {"pages":[{"id":"general","title":"General","sections":[{"title":"Shell","items":[
      {"kind":"toggle","key":"shell.integration","title":"Shell Integration","value":true},
      {"kind":"file","title":"Settings File","button":"Open Settings File"}
    ]}]}],"import":{"labels":{},"sources":[],"can_import":false},"labels":{}}
    """

    func testHiddenViewUpdatesAndAccessibilityActionsWithoutRendering() throws {
        let view = DrawnSettingsView(frame: NSRect(x: 0, y: 0, width: 560, height: 400))
        let window = NSWindow(contentRect: view.frame, styleMask: [.titled], backing: .buffered, defer: false)
        window.contentView = view
        var actions: [[String: Any]] = []
        view.sendConfiguration = { actions.append($0) }
        view.update(json: json)
        view.layoutSubtreeIfNeeded()
        view.updateLayer()
        XCTAssertEqual(view.renderedFrames, 0)
        XCTAssertFalse(window.isVisible)
        let nodes = try XCTUnwrap(view.accessibilityChildren() as? [SettingsAccessibilityElement])
        let toggle = try XCTUnwrap(nodes.first { $0.id == "shell.integration" })
        XCTAssertEqual(toggle.accessibilityRole(), .checkBox)
        XCTAssertEqual(toggle.accessibilityValue() as? Bool, true)
        XCTAssertTrue(toggle.accessibilityPerformPress())
        XCTAssertEqual(actions.count, 1)
        XCTAssertEqual(actions.first?["key"] as? String, "shell.integration")
        XCTAssertEqual(actions.first?["value"] as? Bool, false)
        // 未收到保存成功的状态之前，保持真实配置值。
        XCTAssertEqual(toggle.accessibilityValue() as? Bool, true)
        view.input(["type":"focus_item", "id":"shell.integration"])
        view.input(["type":"key", "key":"down"])
        XCTAssertEqual(actions.count, 1, "Down must not toggle a setting")
        window.contentView = nil
        XCTAssertFalse(toggle.accessibilityPerformPress(), "detached cached pages must ignore stale AX actions")
        XCTAssertFalse(window.isVisible)
    }

    func testAccessibilityCanRevealOffscreenControls() throws {
        let view = DrawnSettingsView(frame: NSRect(x: 0, y: 0, width: 340, height: 60))
        let window = NSWindow(contentRect: view.frame, styleMask: [.titled], backing: .buffered, defer: false)
        window.contentView = view
        defer { window.contentView = nil }
        view.update(json: json)
        let nodes = try XCTUnwrap(view.accessibilityChildren() as? [SettingsAccessibilityElement])
        let file = try XCTUnwrap(nodes.first { $0.id == "open_settings_file" })
        XCTAssertGreaterThan(file.rect.maxY, view.bounds.height)
        file.setAccessibilityFocused(true)
        XCTAssertLessThanOrEqual(file.rect.maxY, view.bounds.height)
        XCTAssertGreaterThanOrEqual(file.rect.minY, 0)
        XCTAssertTrue(file.isAccessibilityFocused())
        XCTAssertEqual(view.renderedFrames, 0)
    }
}
