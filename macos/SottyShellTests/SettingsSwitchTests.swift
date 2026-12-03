import AppKit
import CSotty
import SwiftUI
import XCTest

@testable import SottyShell

/// 只测隐藏窗口的主线程切页与布局，不显示窗口，不发送系统事件。
@MainActor
final class SettingsSwitchTests: XCTestCase {
    func testPageSwitchLatency() throws {
        guard let path = ProcessInfo.processInfo.environment["SOTTY_SETTINGS_PERF_OUT"] else {
            throw XCTSkip("Set SOTTY_SETTINGS_PERF_OUT to measure hidden settings page switches.")
        }
        NSApplication.shared.setActivationPolicy(.prohibited)
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("sotty-settings-perf-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let names = ["HOME", "XDG_CONFIG_HOME", "XDG_STATE_HOME"]
        let old = names.map { ($0, ProcessInfo.processInfo.environment[$0]) }
        for name in names { setenv(name, dir.path, 1) }
        defer {
            for (name, value) in old {
                if let value { setenv(name, value, 1) } else { unsetenv(name) }
            }
            try? FileManager.default.removeItem(at: dir)
        }
        let runtime = try XCTUnwrap(Runtime(argvJSON: HostPaths.argvJSON(
            bundle: Bundle(for: Self.self), configDir: dir.appendingPathComponent("config"),
            stateDir: dir.appendingPathComponent("state"))))
        runtime.silenceForTests()
        defer { runtime.shutdown() }
        runtime.settings.open()
        let model = try XCTUnwrap(runtime.settings.model)
        let window = try XCTUnwrap(runtime.settings.window)
        var laidOut = ""
        window.contentViewController = NSHostingController(rootView: SettingsView(
            model: model, window: { [weak window] in window }, didLayoutPage: { laidOut = $0 }))
        window.setContentSize(NSSize(width: 780, height: 580))
        let view = try XCTUnwrap(window.contentView)
        func finishLayout(_ page: String) throws {
            let deadline = CACurrentMediaTime() + 2
            repeat {
                _ = CFRunLoopRunInMode(.defaultMode, 0.001, false)
                view.layoutSubtreeIfNeeded()
            } while laidOut != page && CACurrentMediaTime() < deadline
            XCTAssertEqual(laidOut, page, "target page did not reach layout before deadline")
            XCTAssertLessThanOrEqual(CACurrentMediaTime(), deadline, "page layout exceeded its deadline")
            guard laidOut == page, CACurrentMediaTime() <= deadline else { throw NSError(domain: "SettingsLayout", code: 1) }
        }
        try finishLayout("general")
        let themes = model.state.pages.flatMap(\.sections).flatMap(\.items).compactMap(\.themes).flatMap { $0 }.count
        var rows: [[String: Any]] = []
        for lap in 0..<4 {
            for page in ["appearance", "controls", "shortcuts", "import", "general"] {
                let start = CACurrentMediaTime()
                model.page = page
                try finishLayout(page)
                let elapsed = (CACurrentMediaTime() - start) * 1000
                rows.append(["lap": lap, "page": page, "ms": elapsed, "themes": themes])
                XCTAssertEqual(model.page, page)
                XCTAssertFalse(window.isVisible)
            }
        }
        let data = try JSONSerialization.data(withJSONObject: rows, options: [.prettyPrinted, .sortedKeys])
        try data.write(to: URL(fileURLWithPath: path))
        let warm = rows.filter { ($0["lap"] as? Int ?? 0) > 0 }
        let maxTime = warm.compactMap { $0["ms"] as? Double }.max() ?? 0
        // 超过 50 ms 的同步切页足以超过几个刷新周期；只在专用测量时启用。
        XCTAssertLessThan(maxTime, 50, "a warm page switch blocked the main thread for \(maxTime) ms")
    }
}
