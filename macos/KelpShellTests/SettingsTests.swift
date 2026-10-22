// 设置窗口在 Swift 外壳里的接线（SettingsWindowController，kelp.h 的"设置窗口"）。链接真的
// libkelp_ffi.a，配置和状态都在临时目录，窗口只建不显示。界面本身（各页排版、搜索、事件的
// JSON）由 kelp-settings-ui 的 macos_settings 测试覆盖：它编的是同一份 Settings*.swift。
// 不测 Open Settings File：它会真的用文本编辑器打开文件，Rust 一侧由 kelp-ffi 的 ffi.rs 覆盖。

import AppKit
import CKelp
import XCTest

@testable import KelpShell

@MainActor
final class SettingsTests: XCTestCase {
    var dir: URL!

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("kelp-settings-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    }

    override func tearDown() async throws {
        try? FileManager.default.removeItem(at: dir)
    }

    var configFile: URL { dir.appendingPathComponent("config/config.toml") }

    /// 建 app，不建终端窗口、不 start。用完要调 runtime.shutdown()。
    func runtime() throws -> Runtime {
        let argv = HostPaths.argvJSON(
            bundle: Bundle(for: Self.self),
            configDir: dir.appendingPathComponent("config"),
            stateDir: dir.appendingPathComponent("state"))
        let runtime = try XCTUnwrap(Runtime(argvJSON: argv))
        runtime.pushSystemState()
        runtime.settings.showsWindow = false
        return runtime
    }

    /// 菜单 JSON 里 Settings… 的命令 id。
    func settingsCommand(_ runtime: Runtime) throws -> UInt32 {
        let spec = try XCTUnwrap(runtime.menuSpec())
        let ids = (spec.appItems + spec.menus.flatMap(\.items)).compactMap { entry -> UInt32? in
            if case let .command(id, title, _, _) = entry, title == "Settings…" { return id }
            return nil
        }
        XCTAssertEqual(ids.count, 1)
        return try XCTUnwrap(ids.first)
    }

    /// 状态里 `key` 那一项的值。
    func value(_ model: SettingsModel, _ key: String) -> JSONValue? {
        model.state.pages.flatMap(\.sections).flatMap(\.items).first { $0.key == key }?.value
    }

    /// ⌘, 经 kelp_app_command 和 OPEN_SETTINGS_WINDOW 建出设置窗口（不显示）；改设置写进
    /// kelp_app_new 给的配置目录，状态跟着变；关了以后的事件不再写；再打开读回文件里的值。
    func testCommandCommaOpensSettingsAndWritesTheConfig() throws {
        let runtime = try runtime()
        defer { runtime.shutdown() }
        runtime.perform(try settingsCommand(runtime), isRepeat: false)
        let deadline = Date(timeIntervalSinceNow: 5)
        while runtime.settings.window == nil && Date() < deadline {
            runtime.tick()
            _ = CFRunLoopRunInMode(.defaultMode, 0.02, false)
        }
        let settings = runtime.settings
        let window = try XCTUnwrap(settings.window, "OPEN_SETTINGS_WINDOW did not build the window")
        let model = try XCTUnwrap(settings.model)
        XCTAssertFalse(window.isVisible)
        XCTAssertTrue(settings.isOpen)
        XCTAssertFalse(model.state.pages.isEmpty)
        XCTAssertFalse(FileManager.default.fileExists(atPath: configFile.path))

        model.set("font.size", 15.0)
        let text = try String(contentsOf: configFile, encoding: .utf8)
        XCTAssertTrue(text.contains("size = 15"), text)
        XCTAssertEqual(value(model, "font.size"), .number(15))
        XCTAssertNil(model.state.notice)

        // 窗口回到前面时发的 refresh：读回同样的值。
        model.refresh()
        XCTAssertEqual(value(model, "font.size"), .number(15))

        window.close()
        XCTAssertFalse(settings.isOpen)
        model.set("font.size", 16.0)
        XCTAssertEqual(try String(contentsOf: configFile, encoding: .utf8), text, "wrote after close")

        // 再打开：同一个窗口，状态是重新读的。
        settings.open()
        XCTAssertTrue(settings.isOpen)
        XCTAssertTrue(settings.window === window)
        XCTAssertEqual(value(model, "font.size"), .number(15))
        XCTAssertFalse(window.isVisible)
    }

    /// 设置窗口开着时 app 释放：窗口关掉，之后的事件不碰已经释放的 kelp_app_t。
    func testShutdownWithSettingsOpen() throws {
        let runtime = try runtime()
        runtime.settings.open()
        let model = try XCTUnwrap(runtime.settings.model)
        runtime.shutdown()
        XCTAssertFalse(runtime.settings.isOpen)
        model.set("font.size", 15.0)
        XCTAssertFalse(FileManager.default.fileExists(atPath: configFile.path))
    }
}
