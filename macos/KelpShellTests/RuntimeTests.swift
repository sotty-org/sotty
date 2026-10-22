// 链接真的 libkelp_ffi.a：建 app 和窗口，按键和改尺寸走到 Rust 里。配置和状态文件都在临时目录，
// 不调 kelp_app_start（不开 tab、不建命令行目录和 socket）。窗口只建不显示。

import AppKit
import CKelp
import XCTest

@testable import KelpShell

@MainActor
final class RuntimeTests: XCTestCase {
    var dir: URL!

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("kelp-runtime-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    }

    override func tearDown() async throws {
        try? FileManager.default.removeItem(at: dir)
    }

    func testTheLibraryMatchesTheHeader() {
        XCTAssertEqual(kelp_abi_version(), UInt32(KELP_ABI_VERSION))
    }

    func testAWindowTakesKeysAndResizes() throws {
        let argv = HostPaths.argvJSON(
            bundle: Bundle(for: Self.self),
            configDir: dir.appendingPathComponent("config"),
            stateDir: dir.appendingPathComponent("state"))
        let runtime = try XCTUnwrap(Runtime(argvJSON: argv))
        defer { runtime.shutdown() }
        runtime.pushSystemState()
        let controller = try XCTUnwrap(
            runtime.openWindow(contentSize: NSSize(width: 480, height: 320)))
        XCTAssertNotNil(controller.handle)
        XCTAssertFalse(controller.window.isVisible)
        // kelp_window_new 返回前已经派发了背景色：窗口背景不再是系统默认的。
        XCTAssertNotEqual(controller.window.backgroundColor, NSColor.windowBackgroundColor)

        controller.pushGeometry()
        controller.window.setContentSize(NSSize(width: 520, height: 360))
        let a = NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: controller.window.windowNumber, context: nil, characters: "a",
            charactersIgnoringModifiers: "a", isARepeat: false, keyCode: 0)!
        controller.window.sendEvent(a)
        runtime.tick()
        XCTAssertEqual(runtime.windows.count, 1)
        // 没开 tab，没有任务在跑：当场放行，不问。
        XCTAssertEqual(runtime.shouldTerminate(), .terminateNow)
    }
}
