// 设置窗口在 Swift 外壳里的接线（SettingsWindowController，kelp.h 的"设置窗口"）。链接真的
// libkelp_ffi.a，配置和状态都在临时目录，窗口只建不显示。界面本身（各页排版、搜索、事件的
// JSON）由 kelp-settings-ui 的 macos_settings 测试覆盖：它编的是同一份 Settings*.swift。
// 不测 Open Settings File：它会真的用文本编辑器打开文件，Rust 一侧由 kelp-ffi 的 ffi.rs 覆盖。

import AppKit
import CKelp
import XCTest

@testable import KelpShell

/// 失去第一响应者时调 `onResign`：模拟 Size 这类失去焦点才提交的输入框。不是 view：加进
/// NSHostingView 里 SwiftUI 会报不支持。
final class ResignProbe: NSResponder {
    var onResign: () -> Void = {}
    override var acceptsFirstResponder: Bool { true }
    override func resignFirstResponder() -> Bool {
        onResign()
        onResign = {}
        return super.resignFirstResponder()
    }
}

@MainActor
final class SettingsTests: XCTestCase {
    var dir: URL!
    /// setUp 前的 HOME 和 XDG_CONFIG_HOME，tearDown 里还原。
    var savedEnv: [String: String?] = [:]

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("kelp-settings-\(UUID().uuidString)")
        let home = dir.appendingPathComponent("home")
        // kelp_config_open 按进程的 HOME 探测导入来源：换成临时目录，不去读用户真实的 Otty、
        // Ghostty 配置。里面放一份空的 Otty 配置，测试看探测到的是这一份。
        let otty = home.appendingPathComponent(".config/otty")
        try FileManager.default.createDirectory(at: otty, withIntermediateDirectories: true)
        FileManager.default.createFile(
            atPath: otty.appendingPathComponent("config.toml").path, contents: Data())
        for name in ["HOME", "XDG_CONFIG_HOME"] {
            savedEnv[name] = ProcessInfo.processInfo.environment[name]
        }
        setenv("HOME", home.path, 1)
        unsetenv("XDG_CONFIG_HOME")
    }

    override func tearDown() async throws {
        for (name, value) in savedEnv {
            if let value { setenv(name, value, 1) } else { unsetenv(name) }
        }
        try? FileManager.default.removeItem(at: dir)
    }

    var configFile: URL { dir.appendingPathComponent("config/config.toml") }
    var home: URL { dir.appendingPathComponent("home") }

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
        // 探测用的是 setUp 换的 HOME：只找到那份 Otty 配置。
        XCTAssertEqual(model.state.import.sources.filter(\.enabled).map(\.name), ["Otty"])

        model.set("font.size", 15.0)
        let text = try String(contentsOf: configFile, encoding: .utf8)
        XCTAssertTrue(text.contains("size = 15"), text)
        XCTAssertEqual(value(model, "font.size"), .number(15))
        XCTAssertNil(model.state.notice)

        // 窗口回到前面时发的 refresh：读回同样的值。
        model.refresh()
        XCTAssertEqual(value(model, "font.size"), .number(15))

        // ⌘W 时输入框里还没提交的值：关窗前失去焦点时提交，照样写进文件。
        let probe = ResignProbe()
        XCTAssertTrue(window.makeFirstResponder(probe))
        probe.onResign = { model.set("font.size", 14.0) }
        window.close()
        XCTAssertFalse(settings.isOpen)
        let closedText = try String(contentsOf: configFile, encoding: .utf8)
        XCTAssertTrue(closedText.contains("size = 14"), "lost the value committed on close")
        model.set("font.size", 16.0)
        XCTAssertEqual(
            try String(contentsOf: configFile, encoding: .utf8), closedText, "wrote after close")

        // 再打开：同一个窗口，状态是重新读的。
        settings.open()
        XCTAssertTrue(settings.isOpen)
        XCTAssertTrue(settings.window === window)
        XCTAssertEqual(value(model, "font.size"), .number(14))
        XCTAssertFalse(window.isVisible)
    }

    /// 每次打开都重新探测导入来源：关着时装上的 Ghostty，再打开时出现。refresh 只重读配置，
    /// 不重新探测。
    func testReopeningProbesTheImportSourcesAgain() throws {
        let runtime = try runtime()
        defer { runtime.shutdown() }
        let settings = runtime.settings
        settings.open()
        let model = try XCTUnwrap(settings.model)
        let found = { model.state.import.sources.filter(\.enabled).map(\.name) }
        XCTAssertEqual(found(), ["Otty"])

        let ghostty = home.appendingPathComponent(".config/ghostty")
        try FileManager.default.createDirectory(at: ghostty, withIntermediateDirectories: true)
        FileManager.default.createFile(
            atPath: ghostty.appendingPathComponent("config").path, contents: Data())
        model.refresh()
        XCTAssertEqual(found(), ["Otty"])

        settings.window?.close()
        settings.open()
        XCTAssertEqual(found(), ["Otty", "Ghostty"])
    }

    /// 设置窗口在前面（key window 不是终端窗口）时：作用在终端上的命令灰掉，Settings… 和 Quit
    /// 照常，⌘W 关掉的是设置窗口。窗口不真的成为 key window：换掉 MenuKeys.keyWindow。
    func testMenuCommandsWhileSettingsIsKey() throws {
        let runtime = try runtime()
        defer { runtime.shutdown() }
        let settings = runtime.settings
        settings.open()
        let window = try XCTUnwrap(settings.window)
        let spec = try XCTUnwrap(runtime.menuSpec())
        var ids: [String: UInt32] = [:]
        for case let .command(id, title, _, _) in spec.appItems + spec.menus.flatMap(\.items) {
            ids[title] = id
        }
        let terminal = ["New Tab", "Clear to Start", "Increase Font Size"]
        let app = ["Settings…": ids["Settings…"], "Quit": spec.quit.id]
        let close = try XCTUnwrap(ids["Close"])

        let keyWindow = MenuKeys.keyWindow
        defer { MenuKeys.keyWindow = keyWindow }
        // 对照：没有 key window 时 New Tab 和 Increase Font Size 是能用的，下面变灰是因为设置窗口。
        MenuKeys.keyWindow = { nil }
        XCTAssertFalse(runtime.keyWindowIsElsewhere())
        XCTAssertTrue(runtime.validate(try XCTUnwrap(ids["New Tab"])).enabled)
        XCTAssertTrue(runtime.validate(try XCTUnwrap(ids["Increase Font Size"])).enabled)

        MenuKeys.keyWindow = { window }
        XCTAssertTrue(runtime.keyWindowIsElsewhere())
        for title in terminal {
            XCTAssertFalse(runtime.validate(try XCTUnwrap(ids[title], title)).enabled, title)
        }
        for (title, id) in app {
            XCTAssertTrue(runtime.validate(try XCTUnwrap(id, title)).enabled, title)
        }
        XCTAssertTrue(runtime.validate(close).enabled)
        runtime.perform(close, isRepeat: false)
        XCTAssertFalse(settings.isOpen, "⌘W did not close the Settings window")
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
