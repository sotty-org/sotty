// 会话恢复的 Swift 一侧（SessionRestore.swift）：模式、参数域、编码和退出时留住的数据、恢复时交给
// Rust 的字节。窗口只建不显示，coder 用内存里的 NSKeyedArchiver，不碰系统存的恢复数据。

import AppKit
import CKelp
import XCTest

@testable import KelpShell

final class SessionRestoreTests: XCTestCase {
    func testModesFollowTheHeader() {
        XCTAssertEqual(RestoreMode(UInt8(KELP_RESTORE_SYSTEM.rawValue)), .system)
        XCTAssertEqual(RestoreMode(UInt8(KELP_RESTORE_NEVER.rawValue)), .never)
        XCTAssertEqual(RestoreMode(UInt8(KELP_RESTORE_ALWAYS.rawValue)), .always)
        XCTAssertEqual(RestoreMode(9), .system, "unknown values fall back to system")
    }

    /// always 才放，放进参数域，原有的键都留着。只改这个测试自己的 UserDefaults 实例的内存域，
    /// 不写偏好文件。
    func testOnlyAlwaysKeepsWindowsOnQuit() throws {
        let key = SessionRestore.quitKeepsWindowsKey
        for mode in [RestoreMode.system, .never, .always] {
            let suite = "kelp-restore-\(UUID().uuidString)"
            let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
            let standardArguments = UserDefaults.standard.volatileDomain(
                forName: UserDefaults.argumentDomain)
            let saved = defaults.volatileDomain(forName: UserDefaults.argumentDomain)
            defer {
                defaults.setVolatileDomain(saved, forName: UserDefaults.argumentDomain)
                UserDefaults.standard.setVolatileDomain(
                    standardArguments, forName: UserDefaults.argumentDomain)
            }
            var arguments = saved
            arguments["KelpTestArgument"] = "kept"
            defaults.setVolatileDomain(arguments, forName: UserDefaults.argumentDomain)

            SessionRestore.keepWindowsOnQuit(mode, in: defaults)

            let after = defaults.volatileDomain(forName: UserDefaults.argumentDomain)
            XCTAssertEqual(after["KelpTestArgument"] as? String, "kept", "\(mode)")
            if mode == .always {
                XCTAssertEqual(after[key] as? Bool, true)
                XCTAssertTrue(defaults.bool(forKey: key))
            } else {
                XCTAssertNil(after[key], "\(mode)")
            }
            XCTAssertNil(defaults.persistentDomain(forName: suite), "nothing is written to disk")
        }
    }
}

extension RuntimeTests {
    /// 编码一次，返回 coder 里存的字节。
    func encode(_ controller: TerminalWindowController) throws -> Data? {
        let coder = NSKeyedArchiver(requiringSecureCoding: true)
        controller.window(controller.window, willEncodeRestorableState: coder)
        coder.finishEncoding()
        let decoder = try NSKeyedUnarchiver(forReadingFrom: coder.encodedData)
        decoder.requiresSecureCoding = true
        return SessionRestore.decode(decoder)
    }

    /// 存着 bytes 的 coder，像系统交回来的那样。
    func restorableState(_ bytes: Data?) throws -> NSCoder {
        let coder = NSKeyedArchiver(requiringSecureCoding: true)
        if let bytes { coder.encode(bytes as NSData, forKey: SessionRestore.stateKey) }
        coder.finishEncoding()
        let decoder = try NSKeyedUnarchiver(forReadingFrom: coder.encodedData)
        decoder.requiresSecureCoding = true
        return decoder
    }

    func testTerminalWindowsAreRestorable() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        XCTAssertEqual(runtime.restoreMode, .system)
        XCTAssertEqual(controller.window.identifier, SessionRestore.windowIdentifier)
        XCTAssertTrue(controller.window.restorationClass == TerminalWindowRestoration.self)
        XCTAssertTrue(controller.window.isRestorable)
        var effect = kelp_effect_s()
        effect.tag = KELP_EFFECT_RESTORABLE_CHANGED.rawValue
        XCTAssertTrue(controller.handle(effect: effect))
    }

    /// 存的是 Rust 给的字节；Rust 没给（{NULL, 0}）时什么也不存。
    func testEncodingStoresWhatRustGives() throws {
        let (runtime, controller) = try open()
        defer { runtime.shutdown() }
        // 真库现在没有数据：走真的 kelp_window_restorable_state。
        XCTAssertNil(try encode(controller))
        XCTAssertNil(controller.lastRestorableState)

        let saved = TerminalWindowController.restorableState
        defer { TerminalWindowController.restorableState = saved }
        TerminalWindowController.restorableState = { _ in Data("one".utf8) }
        XCTAssertEqual(try encode(controller), Data("one".utf8))
        TerminalWindowController.restorableState = { _ in nil }
        XCTAssertNil(try encode(controller), "a window with nothing to restore stores nothing")
    }

    /// 退出：Rust 的窗口都释放了，NSWindow 不关、delegate 还在；释放前取了最新的一份，之后编码交
    /// 这一份，不再找 Rust 要。
    func testQuittingKeepsTheWindowsAndTheLastState() throws {
        let (runtime, controller) = try open()
        let second = try XCTUnwrap(runtime.openWindow(contentSize: NSSize(width: 480, height: 320)))
        let saved = TerminalWindowController.restorableState
        defer { TerminalWindowController.restorableState = saved }
        var asked = 0
        var current = Data("one".utf8)
        TerminalWindowController.restorableState = { _ in
            asked += 1
            return current
        }
        XCTAssertEqual(try encode(controller), Data("one".utf8))
        // 最后一次变化以后 AppKit 还没来编码。
        current = Data("two".utf8)
        var closed = 0
        let token = NotificationCenter.default.addObserver(
            forName: NSWindow.willCloseNotification, object: nil, queue: nil
        ) { _ in closed += 1 }
        defer { NotificationCenter.default.removeObserver(token) }

        let released = runtime.shutdown(keepingWindows: true)

        XCTAssertEqual(released.map { ObjectIdentifier($0) }, [controller, second].map { ObjectIdentifier($0) })
        XCTAssertTrue(released.allSatisfy { $0.handle == nil }, "every Rust window is freed")
        XCTAssertNil(runtime.app)
        XCTAssertTrue(runtime.windows.isEmpty)
        XCTAssertEqual(closed, 0, "closing would tell AppKit the user closed them")
        XCTAssertTrue(controller.window.delegate === controller)
        let askedAtQuit = asked
        current = Data("three".utf8)
        XCTAssertEqual(try encode(controller), Data("two".utf8))
        XCTAssertEqual(try encode(second), Data("two".utf8))
        XCTAssertEqual(asked, askedAtQuit, "Rust is not asked after its window is freed")
        for window in released {
            window.window.delegate = nil
            window.window.close()
        }
    }

    /// 用户关窗口（CLOSE_WINDOW）和测试里的 shutdown() 照常关掉 NSWindow：AppKit 不再留它的恢复
    /// 数据。
    func testClosingAWindowStillClosesIt() throws {
        let (runtime, controller) = try open()
        let second = try XCTUnwrap(runtime.openWindow(contentSize: NSSize(width: 480, height: 320)))
        var closed: [NSWindow] = []
        let token = NotificationCenter.default.addObserver(
            forName: NSWindow.willCloseNotification, object: nil, queue: nil
        ) { closed.append($0.object as! NSWindow) }
        defer { NotificationCenter.default.removeObserver(token) }

        runtime.closeWindow(controller)
        XCTAssertTrue(closed.elementsEqual([controller.window], by: ===))
        XCTAssertNil(controller.handle)
        XCTAssertNil(controller.window.delegate)

        XCTAssertTrue(runtime.shutdown().isEmpty)
        XCTAssertTrue(closed.elementsEqual([controller.window, second.window], by: ===))
        XCTAssertNil(second.handle)
    }

    /// 接真库走一遍：两个 tab 的窗口编码，换一个 app 恢复，start 以后还是两个 tab；同时开着的普通
    /// 窗口照常开一个 tab。tab 里是真的 zsh（isolateShell）。
    func testAWindowComesBackWithItsTabs() throws {
        let savedLink = TerminalWindowController.usesDisplayLink
        TerminalWindowController.usesDisplayLink = false
        defer { TerminalWindowController.usesDisplayLink = savedLink }
        let restore = try isolateShell()
        defer { restore() }
        let (first, controller) = try open()
        first.terminate = {}
        controller.pushGeometry()
        first.start()
        XCTAssertTrue(waitForLine(controller, Self.prompt, seconds: 15), "no prompt on screen")
        let keyWindow = MenuKeys.keyWindow
        MenuKeys.keyWindow = { controller.window }
        defer { MenuKeys.keyWindow = keyWindow }
        first.perform(try commandID(first, "New Tab"), isRepeat: false)
        waitUntil("a second tab", controller.tabs.tabs.count, tick: { first.tick() }) { $0 == 2 }
        let bytes = try XCTUnwrap(try encode(controller), "Rust has state for a window with tabs")
        first.shutdown()

        let (second, plain) = try open()
        defer { second.shutdown() }
        second.terminate = {}
        let restored = try XCTUnwrap(second.restoreWindow(state: try restorableState(bytes)))
        plain.pushGeometry()
        restored.pushGeometry()
        second.start()
        waitUntil("the restored tabs", restored.tabs.tabs.count, tick: { second.tick() }) { $0 == 2 }
        waitUntil("the plain window's tab", plain.tabs.tabs.count, tick: { second.tick() }) { $0 == 1 }
        try assertHistoryIsOurs()
    }

    /// 系统交回来的窗口：建一个可恢复的窗口，存下的字节原样交给 Rust；没有字节时不交。
    func testRestoringAWindowHandsTheBytesToRust() throws {
        let (runtime, _) = try open()
        defer { runtime.shutdown() }
        var handed: [Data] = []
        let real = runtime.restoreBytes
        runtime.restoreBytes = { _, bytes in
            handed.append(bytes)
            return true
        }
        let bytes = Data("{\"kelp_session\":1}".utf8)

        let restored = try XCTUnwrap(runtime.restoreWindow(state: try restorableState(bytes)))
        XCTAssertEqual(handed, [bytes])
        XCTAssertTrue(runtime.windows.contains { $0 === restored })
        XCTAssertNotNil(restored.handle)
        XCTAssertTrue(restored.window.isRestorable)
        XCTAssertFalse(restored.window.isVisible, "AppKit shows restored windows itself")

        XCTAssertNotNil(runtime.restoreWindow(state: try restorableState(nil)))
        XCTAssertEqual(handed, [bytes], "no bytes, nothing to hand over")

        // 真的 kelp_window_restore：Rust 现在不用这段数据，窗口照常建好。
        runtime.restoreBytes = real
        XCTAssertNotNil(runtime.restoreWindow(state: try restorableState(bytes)))
        XCTAssertEqual(runtime.windows.count, 4)
    }
}
