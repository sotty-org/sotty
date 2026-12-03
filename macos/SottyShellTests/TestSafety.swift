// 测试不碰用户的屏幕和输入（AGENTS.md）：会显示窗口、抢焦点、打开别的 app、等真的鼠标的默认实现，
// 要么在窗口不显示时什么也不做（测试的窗口都不显示），要么在建 Runtime 的地方统一换掉。

import AppKit
import XCTest

@testable import SottyShell

extension Runtime {
    /// 测试里建的 Runtime 都调：present、showRelaunched、activate、requestAttention、openTextEditor、系统通知换成什么也不做，
    /// 设置窗口和 Share to iPhone 面板不显示、面板不挂 sheet，网络环境不读本机的，host 的剪贴板回调改用测试自己的剪贴板。要断言调用的用例在这之后再换成记录的。
    /// terminate 不换：退出的是 xctest 自己，不碰用户，用例也会当场失败。
    func silenceForTests() {
        present = { _ in }
        showRelaunched = { _ in }
        activate = {}
        requestAttention = {}
        applyMenuShortcuts = { _ in }
        openTextEditor = { _, _ in }
        notifications.authorization = { _ in }
        notifications.requestAuthorization = { _ in }
        notifications.add = { _ in }
        notifications.removeDelivered = { _ in }
        settings.showsWindow = false
        remotePanel.showsWindow = false
        remotePanel.presentAlert = { _, _, _ in }
        readNetwork = { NetworkEnvironment() }
        Clipboard.host = TestPasteboard.shared.board
    }
}

/// 整个测试 bundle 共用一块唯一名字的剪贴板，代替用户的 general；bundle 跑完 releaseGlobally。
final class TestPasteboard: NSObject, XCTestObservation {
    static let shared = TestPasteboard()
    let board = NSPasteboard.withUniqueName()

    override init() {
        super.init()
        XCTestObservationCenter.shared.addTestObserver(self)
    }

    func testBundleDidFinish(_ testBundle: Bundle) {
        Clipboard.host = .general
        board.releaseGlobally()
    }
}

@MainActor
final class TestSafetyTests: XCTestCase {
    final class Source: NSObject, NSDraggingSource {
        func draggingSession(
            _ session: NSDraggingSession, sourceOperationMaskFor context: NSDraggingContext
        ) -> NSDragOperation { [] }
    }

    /// 不在显示着的窗口里的 view 不开拖动会话：走不到真的 beginDraggingSession。真的那一步换成计数的，
    /// 判断去掉时这里数到 1，也不会真的开会话。
    func testAHiddenWindowNeverOpensADragSession() throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        let saved = TerminalWindowController.openDraggingSession
        defer { TerminalWindowController.openDraggingSession = saved }
        var opened = 0
        TerminalWindowController.openDraggingSession = { _, _, _, _, _ in
            opened += 1
            return true
        }
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 100, height: 100), styleMask: [.borderless],
            backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        defer { window.close() }
        let view = NSView(frame: window.contentLayoutRect)
        window.contentView = view
        let event = try XCTUnwrap(
            NSEvent.mouseEvent(
                with: .leftMouseDown, location: NSPoint(x: 5, y: 5), modifierFlags: [], timestamp: 0,
                windowNumber: window.windowNumber, context: nil, eventNumber: 0, clickCount: 1,
                pressure: 1))
        let item = NSDraggingItem(pasteboardWriter: NSPasteboardItem())
        XCTAssertFalse(window.isVisible)
        XCTAssertFalse(TerminalWindowController.beginDraggingSession(view, [item], event, Source(), true))
        XCTAssertFalse(
            TerminalWindowController.beginDraggingSession(NSView(), [item], event, Source(), true), "no window")
        XCTAssertEqual(opened, 0)
    }

    /// 记录 popUp 的菜单，不调 super：判断去掉时数到 1，也不会真的弹出来。
    final class RecordingMenu: NSMenu {
        var popUps = 0
        override func popUp(positioning item: NSMenuItem?, at location: NSPoint, in view: NSView?) -> Bool {
            popUps += 1
            return false
        }
    }

    /// 右键菜单的默认 popUp：view 不在显示着的窗口里时不弹（popUp 会进菜单跟踪，测试会卡住）。
    func testAHiddenWindowNeverPopsUpAMenu() {
        NSApplication.shared.setActivationPolicy(.prohibited)
        let controller = TerminalWindowController(
            contentSize: NSSize(width: 200, height: 100), runtime: nil)
        defer { controller.detach() }
        XCTAssertFalse(controller.window.isVisible)
        let menu = RecordingMenu(title: "")
        controller.popUp(menu, .zero, controller.view)
        controller.popUp(menu, .zero, NSView())
        XCTAssertEqual(menu.popUps, 0)
    }

    /// 测试进程不算 .app：系统通知的默认实现（AgentNotifications）都先看 inApp，它是 false 时不碰
    /// UNUserNotificationCenter（不弹权限询问、不发通知）。测试挂到 app 里跑（TEST_HOST）时 bundle 是
    /// .app，靠 XCTestCase 那一条挡住。
    func testTheTestProcessIsNotAnApp() {
        XCTAssertFalse(AgentNotifications.inApp)
    }
}
