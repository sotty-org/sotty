// 设置窗口在 Swift 外壳里的接线（SettingsWindowController，sotty.h 的"设置窗口"）。链接真的
// libsotty_ffi.a，配置和状态都在临时目录，窗口只建不显示。界面本身（各页排版、搜索、事件的
// JSON）由 SettingsUITests 覆盖。
// Open Settings File 只测打不开的路径：打开编辑器的缝在 silenceForTests 里换掉，不真的打开别的
// app。Rust 一侧由 sotty-ffi 的 ffi.rs 覆盖。

import AppKit
import CSotty
import XCTest

@testable import SottyShell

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
            .appendingPathComponent("sotty-settings-\(UUID().uuidString)")
        let home = dir.appendingPathComponent("home")
        // sotty_config_open 按进程的 HOME 探测导入来源：换成临时目录，不去读用户真实的 Otty、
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
        runtime.silenceForTests()
        return runtime
    }

    /// 菜单 JSON 里 Settings… 的命令 id。
    func settingsCommand(_ runtime: Runtime) throws -> UInt32 {
        let spec = try XCTUnwrap(runtime.menuSpec())
        let ids = (spec.appItems + spec.menus.flatMap(\.items)).compactMap { entry -> UInt32? in
            if case let .command(id, title, _, _, _) = entry, title == "Settings…" { return id }
            return nil
        }
        XCTAssertEqual(ids.count, 1)
        return try XCTUnwrap(ids.first)
    }

    /// 状态里 `key` 那一项的值。
    func value(_ model: SettingsModel, _ key: String) -> JSONValue? {
        model.state.pages.flatMap(\.sections).flatMap(\.items).first { $0.key == key }?.value
    }

    func testReopeningSettingsClearsShortcutDraftButRefreshPreservesIt() throws {
        let runtime = try runtime()
        runtime.settings.showsWindow = false
        defer { runtime.shutdown() }
        runtime.settings.open()
        let model = try XCTUnwrap(runtime.settings.model)
        let window = try XCTUnwrap(runtime.settings.window)
        // 验证模型生命周期，不让 SwiftUI 根据候选挂起真实 sheet。
        window.contentViewController = nil
        let command = try XCTUnwrap(model.state.shortcuts?.commands.first { $0.id == "new_tab" })
        model.editShortcut(command)
        let draft = try XCTUnwrap(model.shortcutDraft)
        model.shortcutRequest = "old-request"
        model.shortcutConflict = ShortcutConflict(message: "old-conflict", canReplace: true)
        model.shortcutNotice = ShortcutNotice(command: command.id, message: "old-notice")
        model.refresh()
        XCTAssertEqual(model.shortcutDraft, draft)
        XCTAssertEqual(model.shortcutRequest, "old-request")

        runtime.settings.open()
        XCTAssertTrue(runtime.settings.model === model)
        XCTAssertTrue(runtime.settings.window === window)
        XCTAssertNil(model.shortcutDraft)
        XCTAssertNil(model.shortcutRequest)
        XCTAssertNil(model.shortcutNotice)
        XCTAssertNil(model.shortcutConflict)
        XCTAssertFalse(window.isVisible)
    }

    /// 经真的 Rust：录到 ⌘D 直接保存，和 Split Right 冲突时弹提示框；Cancel 不写盘，Replace 才写。
    /// 窗口没显示时（windowState 说没显示）不弹，当作取消。关窗口取消录制。
    func testRecordedShortcutSavesAndConflictAsksThroughTheAlert() throws {
        let runtime = try runtime()
        runtime.settings.showsWindow = false
        defer { runtime.shutdown() }
        runtime.settings.open()
        let settings = runtime.settings
        let model = try XCTUnwrap(settings.model)
        let window = try XCTUnwrap(settings.window)
        window.contentViewController = nil
        var alerts: [(title: String, text: String, buttons: [String])] = []
        // 冲突提示框的按钮是 Cancel、Replace：第一个是 Cancel。
        var answer = NSApplication.ModalResponse.alertFirstButtonReturn
        settings.presentAlert = { alert, presentedOn, done in
            XCTAssertTrue(presentedOn === window)
            alerts.append((alert.messageText, alert.informativeText, alert.buttons.map(\.title)))
            done(answer)
        }
        let cmdD = try XCTUnwrap(NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: .command, timestamp: 0, windowNumber: 0,
            context: nil, characters: "d", charactersIgnoringModifiers: "d", isARepeat: false,
            keyCode: 2))
        func newTab() throws -> ShortcutCommand {
            try XCTUnwrap(model.state.shortcuts?.commands.first { $0.id == "new_tab" })
        }
        func written() -> String? { try? String(contentsOf: configFile, encoding: .utf8) }
        let before = written()

        // 不显示：当作取消。
        settings.windowState = { _ in (visible: false, hasSheet: false) }
        XCTAssertTrue(model.changeShortcut(try newTab()))
        model.recordShortcut(cmdD)
        XCTAssertTrue(alerts.isEmpty)
        XCTAssertNil(model.shortcutDraft)
        XCTAssertEqual(written(), before)

        // 显示着：弹提示框，Cancel 不写。
        settings.windowState = { _ in (visible: true, hasSheet: false) }
        XCTAssertTrue(model.changeShortcut(try newTab()))
        model.recordShortcut(cmdD)
        XCTAssertEqual(alerts.count, 1)
        XCTAssertEqual(alerts.last?.title, "This shortcut is already in use.")
        XCTAssertTrue(alerts.last?.text.contains("Split Right") == true, "\(alerts)")
        XCTAssertEqual(alerts.last?.buttons, ["Cancel", "Replace"])
        XCTAssertNil(model.shortcutDraft)
        XCTAssertEqual(written(), before)

        // Replace：写进配置，新的组合生效。
        answer = .alertSecondButtonReturn
        XCTAssertTrue(model.changeShortcut(try newTab()))
        model.recordShortcut(cmdD)
        XCTAssertEqual(alerts.count, 2)
        XCTAssertNil(model.shortcutDraft)
        XCTAssertNil(model.shortcutNotice)
        XCTAssertEqual(try newTab().bindings.first?.value, "cmd+d")
        XCTAssertTrue(written()?.contains("cmd+d") == true, "\(written() ?? "nil")")

        // 录制中关窗口：取消，不写。
        let after = written()
        XCTAssertTrue(model.changeShortcut(try newTab()))
        window.close()
        XCTAssertNil(model.shortcutDraft)
        XCTAssertEqual(written(), after)
        XCTAssertFalse(window.isVisible)
    }

    /// SHORTCUTS_CHANGED 只刷新已打开的 Settings，不新建窗口、不改变焦点或选中的页。
    func testShortcutChangesRefreshWithoutOpeningOrFocusingSettings() throws {
        let runtime = try runtime()
        defer { runtime.shutdown() }
        var installed = 0
        runtime.applyMenuShortcuts = { _ in installed += 1 }
        var effect = sotty_effect_s()
        effect.tag = SOTTY_EFFECT_SHORTCUTS_CHANGED.rawValue
        XCTAssertTrue(runtime.handle(appEffect: effect))
        XCTAssertEqual(installed, 1)
        XCTAssertNil(runtime.settings.window)
        XCTAssertNil(runtime.settings.model)

        runtime.settings.open()
        let window = try XCTUnwrap(runtime.settings.window)
        let model = try XCTUnwrap(runtime.settings.model)
        model.page = "controls"
        model.query = "Copy"
        let focus = window.firstResponder
        try FileManager.default.createDirectory(at: configFile.deletingLastPathComponent(), withIntermediateDirectories: true)
        try "[font]\nsize = 17\n".write(to: configFile, atomically: true, encoding: .utf8)
        XCTAssertTrue(runtime.handle(appEffect: effect))
        XCTAssertEqual(installed, 2)
        XCTAssertEqual(value(model, "font.size"), .number(17))
        XCTAssertEqual(model.page, "controls")
        XCTAssertEqual(model.query, "Copy")
        XCTAssertTrue(runtime.settings.window === window)
        XCTAssertTrue(window.firstResponder === focus)
        XCTAssertFalse(window.isVisible)

        window.close()
        XCTAssertFalse(runtime.settings.isOpen)
        try "[font]\nsize = 19\n".write(to: configFile, atomically: true, encoding: .utf8)
        XCTAssertTrue(runtime.handle(appEffect: effect))
        XCTAssertFalse(runtime.settings.isOpen)
        XCTAssertEqual(value(model, "font.size"), .number(17), "closed settings are not refreshed")
        XCTAssertFalse(window.isVisible)
    }

    /// 备用 Command 组合直接由有效快照处理，不依赖菜单展示的第一个组合。
    func testAlternateShortcutOpensSettingsThroughTheCore() throws {
        try FileManager.default.createDirectory(at: configFile.deletingLastPathComponent(), withIntermediateDirectories: true)
        try "[shortcuts]\nopen_settings = ['cmd+,', 'cmd+ctrl+o']\n".write(to: configFile, atomically: true, encoding: .utf8)
        let runtime = try runtime()
        defer { runtime.shutdown() }
        let controller = try XCTUnwrap(runtime.openWindow(contentSize: NSSize(width: 480, height: 320)))
        XCTAssertTrue(controller.window.makeFirstResponder(controller.view))
        var interpreted = 0
        controller.view.interpret = { _ in interpreted += 1 }
        let event = try XCTUnwrap(NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: [.command, .control], timestamp: 0,
            windowNumber: controller.window.windowNumber, context: nil, characters: "o",
            charactersIgnoringModifiers: "o", isARepeat: false, keyCode: 0x1F))
        XCTAssertTrue(controller.view.performKeyEquivalent(with: event))
        XCTAssertTrue(runtime.settings.isOpen)
        XCTAssertEqual(interpreted, 0)
        XCTAssertFalse(controller.window.isVisible)
        XCTAssertFalse(try XCTUnwrap(runtime.settings.window).isVisible)
    }

    /// "Open Settings File" 经 OPEN_TEXT_EDITOR 交给文本编辑器；编辑器打不开时，Rust 在终端窗口上
    /// 弹提示，正文是外壳给的原因。
    func testAFailedEditorShowsANotice() throws {
        let runtime = try runtime()
        defer { runtime.shutdown() }
        let controller = try XCTUnwrap(
            runtime.openWindow(contentSize: NSSize(width: 480, height: 320)))
        var opened: [String] = []
        runtime.openTextEditor = { url, failed in
            opened.append(url.path)
            failed("\(url.path): No application.")
        }
        runtime.perform(try settingsCommand(runtime), isRepeat: false)
        waitUntil(
            "OPEN_SETTINGS_WINDOW to build the window", runtime.settings.model, timeout: 5,
            step: 0.02, tick: { runtime.tick() }
        ) { $0 != nil }
        try XCTUnwrap(runtime.settings.model).openSettingsFile()
        XCTAssertEqual(opened, [configFile.path])
        waitUntil(
            "the notice on the terminal window", controller.dialogs.lastShown, timeout: 5,
            step: 0.02, tick: { runtime.tick() }
        ) { $0 != nil }
        let spec = try XCTUnwrap(controller.dialogs.lastShown)
        XCTAssertEqual(controller.dialogs.shownCount, 1)
        XCTAssertEqual(spec.kind, .notice)
        XCTAssertEqual(spec.title, "Sotty couldn't open the settings file.")
        XCTAssertEqual(spec.body, "\(configFile.path): No application.")
    }

    /// Settings 窗口显示着时，编辑器打不开的提示弹在 Settings 窗口上（标题和按钮来自 Rust 的
    /// labels），不经 Rust 弹到终端窗口；Settings 窗口最小化时照旧弹在终端窗口上。
    func testAFailedEditorAlertsOnTheSettingsWindowWhenItShows() throws {
        let runtime = try runtime()
        defer { runtime.shutdown() }
        let controller = try XCTUnwrap(
            runtime.openWindow(contentSize: NSSize(width: 480, height: 320)))
        runtime.openTextEditor = { url, failed in failed("\(url.path): No application.") }
        var alerts: [(title: String, text: String, buttons: [String], window: NSWindow)] = []
        let settings = runtime.settings
        settings.presentAlert = { alert, window, _ in
            alerts.append(
                (alert.messageText, alert.informativeText, alert.buttons.map(\.title), window))
        }
        runtime.perform(try settingsCommand(runtime), isRepeat: false)
        waitUntil(
            "OPEN_SETTINGS_WINDOW to build the window", settings.model, timeout: 5, step: 0.02,
            tick: { runtime.tick() }
        ) { $0 != nil }
        let model = try XCTUnwrap(settings.model)
        let reason = "\(configFile.path): No application."

        // 没显示（最小化了，或者关着）、挂着别的 sheet（Choose File 的面板）：交给 Rust 弹在终端
        // 窗口上。
        for (state, what) in [
            ((visible: false, hasSheet: false), "not showing"),
            ((visible: true, hasSheet: true), "another sheet attached"),
        ] {
            let shown = controller.dialogs.shownCount
            settings.windowState = { _ in state }
            model.openSettingsFile()
            waitUntil(
                "the notice on the terminal window (\(what))", controller.dialogs.shownCount,
                timeout: 5, step: 0.02, tick: { runtime.tick() }
            ) { $0 > shown }
            XCTAssertEqual(controller.dialogs.shownCount, shown + 1, what)
            XCTAssertEqual(controller.dialogs.lastShown?.body, reason, what)
            XCTAssertTrue(alerts.isEmpty, what)
        }

        // 显示着：弹在 Settings 窗口上，终端窗口不再收到。
        settings.windowState = { _ in (visible: true, hasSheet: false) }
        model.openSettingsFile()
        for _ in 0..<5 { runtime.tick() }
        XCTAssertEqual(alerts.count, 1)
        let alert = try XCTUnwrap(alerts.first)
        XCTAssertEqual(alert.title, "Sotty couldn't open the settings file.")
        XCTAssertEqual(alert.text, reason)
        XCTAssertEqual(alert.buttons, ["OK"])
        XCTAssertTrue(alert.window === settings.window)
        XCTAssertEqual(controller.dialogs.shownCount, 2)

        // Rust 没给按钮的文案（两边的形状对不上）：不弹没有字的按钮，交给 Rust。
        var state = model.state
        state.labels.ok = ""
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        model.update(json: String(decoding: try encoder.encode(state), as: UTF8.self))
        XCTAssertEqual(model.state.labels.openFailed, "Sotty couldn't open the settings file.")
        XCTAssertEqual(model.state.labels.ok, "")
        model.openSettingsFile()
        waitUntil(
            "the notice on the terminal window (no OK label)", controller.dialogs.shownCount,
            timeout: 5, step: 0.02, tick: { runtime.tick() }
        ) { $0 > 2 }
        XCTAssertEqual(alerts.count, 1)
    }

    /// Rust 写不了模板（config.toml 是个目录）：SETTINGS_FAILED 带着原因交给外壳，和编辑器打不开时
    /// 一样，Settings 窗口显示着时弹在它上面，终端窗口上没有；没显示时交回 Rust，弹在终端窗口上。
    /// 两次都不交给文本编辑器。启动时读配置就会在终端窗口上报一次 config.toml 的问题，从它之后数。
    func testATemplateFailureAlertsOnTheSettingsWindowWhenItShows() throws {
        try FileManager.default.createDirectory(
            at: configFile, withIntermediateDirectories: true)
        let runtime = try runtime()
        defer { runtime.shutdown() }
        let controller = try XCTUnwrap(
            runtime.openWindow(contentSize: NSSize(width: 480, height: 320)))
        // 启动时的配置提示要等第一次推标题栏（sotty_window_set_titlebar）才发。Drawn 只在 resize 里推，
        // 实机由 AppDelegate 显示窗口以后调。
        controller.pushGeometry()
        var opened: [String] = []
        runtime.openTextEditor = { url, _ in opened.append(url.path) }
        var alerts: [(title: String, text: String, window: NSWindow)] = []
        let settings = runtime.settings
        settings.presentAlert = { alert, window, _ in
            alerts.append((alert.messageText, alert.informativeText, window))
        }
        runtime.perform(try settingsCommand(runtime), isRepeat: false)
        waitUntil(
            "OPEN_SETTINGS_WINDOW to build the window", settings.model, timeout: 5, step: 0.02,
            tick: { runtime.tick() }
        ) { $0 != nil }
        let model = try XCTUnwrap(settings.model)
        let reason = "\(configFile.path): it is not a regular file"
        waitUntil(
            "the startup notice about config.toml", controller.dialogs.shownCount, timeout: 5,
            step: 0.02, tick: { runtime.tick() }
        ) { $0 > 0 }
        let startup = controller.dialogs.shownCount
        XCTAssertNotEqual(controller.dialogs.lastShown?.body, reason)

        settings.windowState = { _ in (visible: true, hasSheet: false) }
        model.openSettingsFile()
        for _ in 0..<5 { runtime.tick() }
        XCTAssertEqual(alerts.count, 1)
        let alert = try XCTUnwrap(alerts.first)
        XCTAssertEqual(alert.title, "Sotty couldn't open the settings file.")
        XCTAssertEqual(alert.text, reason)
        XCTAssertTrue(alert.window === settings.window)
        XCTAssertEqual(controller.dialogs.shownCount, startup)

        settings.windowState = { _ in (visible: false, hasSheet: false) }
        model.openSettingsFile()
        waitUntil(
            "the notice on the terminal window", controller.dialogs.shownCount, timeout: 5,
            step: 0.02, tick: { runtime.tick() }
        ) { $0 > startup }
        XCTAssertEqual(controller.dialogs.shownCount, startup + 1)
        XCTAssertEqual(controller.dialogs.lastShown?.body, reason)
        XCTAssertEqual(alerts.count, 1)
        XCTAssertEqual(opened, [])
    }

    /// SOTTY_FAKE_EDITOR_FAILURE 只在 Debug 构建里认（测试是 Debug 构建）；Release 的编译条件里没有
    /// DEBUG（读源码树里的 xcconfig 核对），用到它的代码都在 `#if DEBUG` 里（读外壳的源码核对），
    /// 所以编不进 Release。不调真的 openTextEditor：变量没生效时它会打开别的 app。
    func testTheFakeEditorFailureIsDebugOnly() throws {
        XCTAssertTrue(Runtime.fakesEditorFailure(["SOTTY_FAKE_EDITOR_FAILURE": "1"]))
        XCTAssertFalse(Runtime.fakesEditorFailure(["SOTTY_FAKE_EDITOR_FAILURE": "0"]))
        XCTAssertFalse(Runtime.fakesEditorFailure([:]))

        var dir = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        while dir.path != "/",
            !FileManager.default.fileExists(atPath: dir.appendingPathComponent("macos/Config").path)
        {
            dir.deleteLastPathComponent()
        }
        let config = dir.appendingPathComponent("macos/Config")
        let files = try FileManager.default.contentsOfDirectory(atPath: config.path)
            .filter { $0.hasSuffix(".xcconfig") }
        XCTAssertTrue(files.contains("Release.xcconfig"), "\(files)")
        for name in files where name != "Debug.xcconfig" {
            let text = try String(
                contentsOf: config.appendingPathComponent(name), encoding: .utf8)
            for line in text.split(separator: "\n")
            where line.contains("SWIFT_ACTIVE_COMPILATION_CONDITIONS") {
                XCTAssertFalse(line.contains("DEBUG"), "\(name): \(line)")
            }
        }
        let project = try String(
            contentsOf: dir.appendingPathComponent("macos/Sotty.xcodeproj/project.pbxproj"),
            encoding: .utf8)
        XCTAssertFalse(project.contains("SWIFT_ACTIVE_COMPILATION_CONDITIONS"))

        // 外壳源码里用到这个变量名的代码行（注释不算）都在 `#if DEBUG` 的分支里：去掉 #if 时
        // Debug 下的行为不变，上面那几条测不出来。
        let shell = dir.appendingPathComponent("macos/SottyShell")
        var found: [String] = []
        for name in try FileManager.default.contentsOfDirectory(atPath: shell.path)
        where name.hasSuffix(".swift") {
            let text = try String(contentsOf: shell.appendingPathComponent(name), encoding: .utf8)
            // 每一层 #if：是不是 `#if DEBUG`，现在是不是在它的 #else 里。
            var stack: [(debug: Bool, inElse: Bool)] = []
            for (index, raw) in text.split(separator: "\n", omittingEmptySubsequences: false)
                .enumerated()
            {
                let line = raw.trimmingCharacters(in: .whitespaces)
                if line.hasPrefix("#if ") {
                    stack.append((line == "#if DEBUG", false))
                } else if line.hasPrefix("#elseif") || line == "#else" {
                    if !stack.isEmpty { stack[stack.count - 1].inElse = true }
                } else if line == "#endif" {
                    _ = stack.popLast()
                } else if line.contains("SOTTY_FAKE_EDITOR_FAILURE"), !line.hasPrefix("//") {
                    let place = "\(name):\(index + 1)"
                    found.append(place)
                    XCTAssertTrue(
                        stack.contains { $0.debug && !$0.inElse }, "\(place) is outside #if DEBUG")
                }
            }
        }
        XCTAssertEqual(found.count, 2, "\(found)")
    }

    /// 编辑器的失败在 shutdown 之后才到（NSWorkspace 的完成回调晚于退出）：回调读到的 app 已经是
    /// nil，什么也不做，不碰已经释放的 app。守住 shutdown 里"free 以后马上置 nil"的顺序。
    func testAFailureAfterShutdownIsDropped() throws {
        let runtime = try runtime()
        // 中途失败时也要放掉 app；正常走到 shutdown 以后再调一次什么也不做。
        defer { runtime.shutdown() }
        let controller = try XCTUnwrap(
            runtime.openWindow(contentSize: NSSize(width: 480, height: 320)))
        var report: (@MainActor @Sendable (String) -> Void)?
        runtime.openTextEditor = { _, failed in report = failed }
        runtime.perform(try settingsCommand(runtime), isRepeat: false)
        waitUntil(
            "OPEN_SETTINGS_WINDOW to build the window", runtime.settings.model, timeout: 5,
            step: 0.02, tick: { runtime.tick() }
        ) { $0 != nil }
        try XCTUnwrap(runtime.settings.model).openSettingsFile()
        let failed = try XCTUnwrap(report, "OPEN_TEXT_EDITOR did not reach the seam")
        runtime.shutdown()
        XCTAssertNil(runtime.app)
        failed("late")
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.1))
        XCTAssertNil(runtime.app)
        XCTAssertEqual(controller.dialogs.shownCount, 0)
    }

    /// 生产用的完成回调（silenceForTests 换掉了整个 openTextEditor，测不到它）：打开了不调 failed，
    /// 出错时在主线程上调一次，原因是路径加错误的说明。
    func testTheOpenCompletionReportsOnlyErrors() {
        final class Calls: @unchecked Sendable {
            var reasons: [String] = []
        }
        let calls = Calls()
        let url = URL(fileURLWithPath: "/tmp/sotty-test/config.toml")
        let done = Runtime.openCompletion(url) { reason in
            XCTAssertTrue(Thread.isMainThread)
            calls.reasons.append(reason)
        }
        done(nil, nil)
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.1))
        XCTAssertEqual(calls.reasons, [], "opened: no notice")

        let error = NSError(
            domain: NSCocoaErrorDomain, code: NSFileReadNoSuchFileError,
            userInfo: [NSLocalizedDescriptionKey: "No application."])
        DispatchQueue.global().async { done(nil, error) }
        waitUntil("the failure on the main thread", calls.reasons.count) { $0 > 0 }
        RunLoop.current.run(until: Date(timeIntervalSinceNow: 0.1))
        XCTAssertEqual(calls.reasons, ["/tmp/sotty-test/config.toml: No application."])
    }

    /// ⌘, 经 sotty_app_command 和 OPEN_SETTINGS_WINDOW 建出设置窗口（不显示）；改设置写进
    /// sotty_app_new 给的配置目录，状态跟着变；关了以后的事件不再写；再打开读回文件里的值。
    func testCommandCommaOpensSettingsAndWritesTheConfig() throws {
        let runtime = try runtime()
        defer { runtime.shutdown() }
        runtime.perform(try settingsCommand(runtime), isRepeat: false)
        waitUntil(
            "OPEN_SETTINGS_WINDOW to build the window", runtime.settings.window, timeout: 5, step: 0.02,
            tick: { runtime.tick() }
        ) { $0 != nil }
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

    /// 设置窗口在前面（key window 不是终端窗口）时命令走 app：作用在终端上的命令灰掉，Settings…、
    /// Quit、字号照常，没有终端窗口时 New Tab 开新窗口，⌘W 关掉的是设置窗口。窗口不真的成为 key
    /// window：换掉 MenuKeys.keyWindow。
    func testMenuCommandsWhileSettingsIsKey() throws {
        let runtime = try runtime()
        defer { runtime.shutdown() }
        let settings = runtime.settings
        settings.open()
        let window = try XCTUnwrap(settings.window)
        let spec = try XCTUnwrap(runtime.menuSpec())
        var ids: [String: UInt32] = [:]
        for case let .command(id, title, _, _, _) in spec.appItems + spec.menus.flatMap(\.items) {
            ids[title] = id
        }
        let terminal = ["Clear to Start", "Split Right"]
        let app = [
            "Settings…": ids["Settings…"], "Quit": spec.quit.id,
            "Increase Font Size": ids["Increase Font Size"], "New Tab": ids["New Tab"],
        ]
        let close = try XCTUnwrap(ids["Close"])

        let keyWindow = MenuKeys.keyWindow
        defer { MenuKeys.keyWindow = keyWindow }
        MenuKeys.keyWindow = { window }
        XCTAssertNil(runtime.keyTerminal())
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

    /// 设置窗口开着时 app 释放：窗口关掉，之后的事件不碰已经释放的 sotty_app_t。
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
