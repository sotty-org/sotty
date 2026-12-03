import AppKit
import XCTest
@testable import SottyShell

@MainActor
final class DrawnSettingsTests: XCTestCase {
    private let json = """
    {"pages":[{"id":"general","title":"General","sections":[
      {"title":"Tabs","items":[
        {"kind":"choice","key":"window.tab_position","title":"Tab Position","value":"top","options":[
          {"value":"top","title":"Top"},{"value":"left","title":"Left"},{"value":"right","title":"Right"}
        ]}
      ]},
      {"title":"Shell","items":[
        {"kind":"toggle","key":"shell.integration","title":"Shell Integration","value":true},
        {"kind":"file","title":"Settings File","button":"Open Settings File"}
      ]}
    ]}],"import":{"labels":{},"sources":[],"can_import":false},"labels":{}}
    """

    func testShowAndReopenRequestFramesWithoutLayerInvalidation() throws {
        let view = DrawnSettingsView(frame:NSRect(x:0,y:0,width:780,height:580))
        let window = NSWindow(contentRect:view.frame, styleMask:[.titled], backing:.buffered, defer:false)
        var draws = 0
        // 假渲染器先安装，再允许隐藏窗口模拟可见；绝不调用真实 drawable。
        view.renderFrame = { _, _, _, _, _, draw in
            guard draw else { return 0 }
            draws += 1
            return draws == 1 ? 1 : 0
        }
        view.isOnScreen = { _ in true }
        window.contentView = view
        defer { window.contentView = nil }
        view.update(json:json)
        view.windowBecameVisible()
        let link = try XCTUnwrap(view.frameLink)
        XCTAssertTrue(link.isRunning)
        link.step(targetTimestamp:0)
        XCTAssertEqual(draws,1)
        XCTAssertTrue(link.isRunning, "pending glyphs need another frame")
        link.step(targetTimestamp:0)
        XCTAssertEqual(draws,2)
        XCTAssertFalse(link.isRunning, "idle settings must stop drawing")
        view.windowBecameVisible()
        link.step(targetTimestamp:0)
        XCTAssertEqual(draws,3, "reopening must explicitly draw even without an AppKit layer update")
        XCTAssertFalse(window.isVisible)
    }

    func testRepeatedDrawFailureStopsAndCanRetryOnReopen() throws {
        let view = DrawnSettingsView(frame:NSRect(x:0,y:0,width:780,height:580))
        let window = NSWindow(contentRect:view.frame, styleMask:[.titled], backing:.buffered, defer:false)
        var pending = true
        var draws = 0
        view.renderFrame = { _, _, _, _, _, draw in
            guard draw else { return 0 }
            draws += 1
            return pending ? 1 : 0
        }
        view.isOnScreen = { _ in true }
        window.contentView = view
        defer { window.contentView = nil }
        let failure = expectation(description:"render failure reported without showing UI")
        view.onFailure = { failure.fulfill() }
        view.windowBecameVisible()
        let link = try XCTUnwrap(view.frameLink)
        for _ in 0..<120 { link.step(targetTimestamp:0) }
        XCTAssertEqual(draws,120)
        XCTAssertFalse(link.isRunning)
        wait(for:[failure],timeout:1)
        pending = false
        view.windowBecameVisible()
        link.step(targetTimestamp:0)
        XCTAssertEqual(draws,121)
        XCTAssertFalse(link.isRunning)
        XCTAssertFalse(window.isVisible)
    }

    func testDrawnEditorUsesMenuRoutingAndPreservesDraftWhenCompositionEnds() throws {
        let view = DrawnSettingsView(frame:NSRect(x:0,y:0,width:780,height:580))
        let window = NSWindow(contentRect:view.frame,styleMask:[.titled],backing:.buffered,defer:false)
        window.contentView = view
        let oldKeyWindow = MenuKeys.keyWindow
        MenuKeys.keyWindow = { window }
        defer { MenuKeys.keyWindow = oldKeyWindow; window.contentView = nil }
        view.update(json:json)
        window.makeFirstResponder(view)
        view.input(["type":"activate","id":"search"])
        XCTAssertTrue(MenuKeys.editingResponder() === view)
        view.insertText("hello",replacementRange:NSRange(location:NSNotFound,length:0))
        XCTAssertNotNil(view.undoManager)
        view.editor.textView.breakUndoCoalescing()
        XCTAssertTrue(view.undoManager?.canUndo == true)
        view.undo(nil)
        XCTAssertEqual(view.editor.textView.string, "")
        view.redo(nil)
        XCTAssertEqual(view.editor.textView.string, "hello")
        XCTAssertTrue(MenuKeys.editingResponder()!.tryToPerform(#selector(NSText.selectAll(_:)),with:nil))
        XCTAssertEqual(view.selectedRange(),NSRange(location:0,length:5))
        view.setMarkedText("中",selectedRange:NSRange(location:1,length:0),replacementRange:NSRange(location:NSNotFound,length:0))
        view.doCommand(by:#selector(NSResponder.cancelOperation(_:)))
        XCTAssertEqual(view.editor.id,"search")
        XCTAssertFalse(view.hasMarkedText())
        view.finishEditing(commit:false)
        XCTAssertNil(MenuKeys.editingResponder())
        XCTAssertFalse(window.isVisible)
        XCTAssertEqual(view.renderedFrames,0)
    }

    func testAccessibilityTextWriteCommitsThroughConfigurationAction() throws {
        let view = DrawnSettingsView(frame:NSRect(x:0,y:0,width:780,height:580))
        let window = NSWindow(contentRect:view.frame,styleMask:[.titled],backing:.buffered,defer:false)
        window.contentView = view
        defer { window.contentView = nil }
        let state = """
        {"pages":[{"id":"general","title":"General","sections":[{"title":"Font","items":[
        {"kind":"number","key":"font.size","title":"Size","value":13,"min":4,"max":72,"step":1}
        ]}]}]}
        """
        var actions: [[String:Any]] = []
        view.sendConfiguration = { actions.append($0) }
        view.update(json:state)
        let nodes = try XCTUnwrap(view.accessibilityChildren() as? [SettingsAccessibilityElement])
        let field = try XCTUnwrap(nodes.first { $0.id == "font.size" })
        view.input(["type":"activate","id":"search"])
        view.insertText("Size",replacementRange:NSRange(location:NSNotFound,length:0))
        // 清空查询但保留编辑会话，AX 随后直接换到另一个编辑框。
        view.insertText("",replacementRange:NSRange(location:0,length:4))
        XCTAssertEqual(view.editor.id,"search")
        field.setAccessibilityValue("17")
        XCTAssertEqual(actions.count,1)
        XCTAssertEqual(actions.first?["key"] as? String,"font.size")
        XCTAssertEqual(actions.first?["value"] as? Double,17)
        XCTAssertNil(view.editor.id)
        XCTAssertFalse(window.isVisible)
        XCTAssertEqual(view.renderedFrames,0)
    }

    func testSettingsWindowDirectlyOwnsTheDrawnContent() throws {
        let model = SettingsModel(json:json, send:{ _ in })
        let window = makeSettingsWindow(model:model)
        defer { window.contentView = nil }
        XCTAssertTrue(window.contentView is DrawnSettingsView)
        XCTAssertNil(window.toolbar)
        XCTAssertFalse(window.isVisible)
    }

    func testOffscreenTextEditorPreservesCompositionAndUnicodeSelection() {
        let editor = SettingsTextEditor()
        editor.begin(id:"search",text:"a😀b",selectAll:false)
        XCTAssertEqual(editor.textView.selectedRange(),NSRange(location:4,length:0))
        editor.textView.setSelectedRange(NSRange(location:1,length:2))
        editor.textView.insertText("中",replacementRange:NSRange(location:NSNotFound,length:0))
        XCTAssertEqual(editor.textView.string,"a中b")
        editor.textView.setSelectedRange(NSRange(location:3,length:0))
        editor.textView.setMarkedText("文",selectedRange:NSRange(location:1,length:0),replacementRange:NSRange(location:NSNotFound,length:0))
        XCTAssertTrue(editor.textView.hasMarkedText())
        XCTAssertEqual(editor.textView.markedRange(),NSRange(location:3,length:1))
        editor.textView.insertText("字",replacementRange:NSRange(location:NSNotFound,length:0))
        XCTAssertEqual(editor.textView.string,"a中b字")
        editor.begin(id:"search",text:"a😀e\u{301}",selectAll:false)
        editor.select(index:2,extend:false)
        XCTAssertEqual(editor.textView.selectedRange(),NSRange(location:1,length:0))
        editor.select(index:4,extend:true)
        XCTAssertEqual(editor.textView.selectedRange(),NSRange(location:1,length:2))
        editor.end()
        XCTAssertNil(editor.id)
        XCTAssertFalse(editor.textView.hasMarkedText())
        XCTAssertNil(editor.textView.window)
    }

    func testGeneralContentFillsTheSettingsWindow() throws {
        let model = SettingsModel(json: json, send: { _ in })
        let window = makeSettingsWindow(model: model)
        defer { window.contentView = nil }
        let root = try XCTUnwrap(window.contentView)
        func find(_ view: NSView) -> DrawnSettingsView? {
            if let drawn = view as? DrawnSettingsView { return drawn }
            return view.subviews.lazy.compactMap(find).first
        }
        let deadline = CACurrentMediaTime() + 2
        repeat {
            _ = CFRunLoopRunInMode(.defaultMode, 0.001, false)
            root.layoutSubtreeIfNeeded()
        } while (find(root)?.bounds.width ?? 0) < 300 && CACurrentMediaTime() < deadline
        let drawn = try XCTUnwrap(find(root))
        XCTAssertGreaterThan(drawn.bounds.width, 300, "settings content has no usable width")
        XCTAssertGreaterThan(drawn.bounds.height, 300, "settings content has no usable height")
        XCTAssertFalse(window.isVisible)
        XCTAssertEqual(drawn.renderedFrames, 0)
        print("settings content bounds: \(drawn.bounds), root: \(root.bounds)")
    }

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
        let left = try XCTUnwrap(nodes.first { $0.id == "window.tab_position/left" })
        XCTAssertEqual(left.accessibilityRole(), .radioButton)
        XCTAssertEqual(left.accessibilityValue() as? Bool, false)
        XCTAssertTrue(left.accessibilityPerformPress())
        XCTAssertEqual(actions.last?["key"] as? String, "window.tab_position")
        XCTAssertEqual(actions.last?["value"] as? String, "left")
        window.contentView = nil
        XCTAssertFalse(toggle.accessibilityPerformPress(), "detached cached pages must ignore stale AX actions")
        XCTAssertFalse(window.isVisible)
    }

    func testAccessibilityCanRevealOffscreenControls() throws {
        let view = DrawnSettingsView(frame: NSRect(x: 0, y: 0, width: 780, height: 480))
        let window = NSWindow(contentRect: view.frame, styleMask: [.titled], backing: .buffered, defer: false)
        window.contentView = view
        defer { window.contentView = nil }
        let items: [[String:Any]] = (0..<20).map { index in
            ["kind":"toggle", "key":"test.\(index)", "title":"Setting \(index)", "value":true]
        }
        let state: [String:Any] = ["pages":[["id":"general", "title":"General",
            "sections":[["title":"Long Form", "items":items]]]]]
        let data = try JSONSerialization.data(withJSONObject:state)
        view.update(json:try XCTUnwrap(String(data:data,encoding:.utf8)))
        let nodes = try XCTUnwrap(view.accessibilityChildren() as? [SettingsAccessibilityElement])
        let file = try XCTUnwrap(nodes.first { $0.id == "test.19" })
        XCTAssertGreaterThan(file.rect.maxY, view.bounds.height)
        file.setAccessibilityFocused(true)
        XCTAssertLessThanOrEqual(file.rect.maxY, view.bounds.height)
        XCTAssertGreaterThanOrEqual(file.rect.minY, 0)
        XCTAssertTrue(file.isAccessibilityFocused())
        XCTAssertEqual(view.renderedFrames, 0)
    }
}
