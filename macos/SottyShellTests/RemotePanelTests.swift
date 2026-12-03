// Share to iPhone 面板：状态 JSON 到界面上每一处显示什么（RemotePanelContent）、模型发出的事件、
// 二维码随 pairing 和缩放重画、分段控件点了报什么（RemotePanelModelTests，不链接 Rust）；入口接
// sotty_remote_*、OPEN_REMOTE_PANEL 和 REMOTE_STATE 的派发、Reset 的确认（RemotePanelTests，链接真的
// libsotty_ffi.a，配对身份只在内存里）。窗口只建不显示，确认的 sheet 不真的挂。测试里不选网络：选了
// Rust 会在本机的局域网或 Tailscale 地址上监听。

import AppKit
import CSotty
import XCTest

@testable import SottyShell

/// 状态 JSON，没给的键用 off 的值。
func remoteStateJSON(_ fields: [String: Any] = [:]) -> String {
    var state: [String: Any] = [
        "network": NSNull(), "phase": "off", "message": NSNull(), "detail": NSNull(),
        "host": NSNull(), "address": NSNull(), "port": NSNull(),
        "available": ["lan": true, "tailscale": false], "devices": [], "can_reset": false,
        "can_stop": false, "pairing": NSNull(),
    ]
    state.merge(fields) { $1 }
    let data = try! JSONSerialization.data(withJSONObject: state, options: [.sortedKeys])
    return String(decoding: data, as: UTF8.self)
}

@MainActor
final class RemotePanelModelTests: XCTestCase {
    static let pairing = QRCodeTests.samples[1].payload

    func content(_ fields: [String: Any]) -> RemotePanelContent {
        RemotePanelContent(RemoteState.decode(remoteStateJSON(fields)))
    }

    func notice(_ message: String, _ detail: String? = nil) -> RemotePanelContent.Center {
        .notice(.init(message: message, detail: detail))
    }

    func testOffSelectsNothingAndShowsTheMessage() {
        let c = content(["message": "Choose how your iPhone reaches this Mac."])
        XCTAssertNil(c.selected)
        XCTAssertEqual(c.center, notice("Choose how your iPhone reaches this Mac."))
        XCTAssertNil(c.warning)
        XCTAssertEqual(c.status, "Stopped")
        XCTAssertNil(c.host)
        XCTAssertNil(c.port)
        XCTAssertFalse(c.canReset)
        XCTAssertFalse(c.canStop)
    }

    func testLoadingAndWaitingShowTheNoticeInPlaceOfTheCode() {
        let loading = content([
            "network": "lan", "phase": "loading", "message": "Waiting for keychain access.", "can_stop": true,
        ])
        XCTAssertEqual(loading.selected, .lan)
        XCTAssertEqual(loading.center, notice("Waiting for keychain access."))
        XCTAssertEqual(loading.status, "Starting")
        XCTAssertTrue(loading.canStop)
        XCTAssertFalse(loading.canReset)

        let waiting = content([
            "network": "tailscale", "phase": "waiting", "message": "Tailscale isn't connected.",
            "detail": "Connect to Tailscale on this Mac.", "can_stop": true, "can_reset": true,
            "available": ["lan": true, "tailscale": false],
        ])
        XCTAssertEqual(waiting.selected, .tailscale)
        XCTAssertEqual(waiting.center, notice("Tailscale isn't connected.", "Connect to Tailscale on this Mac."))
        XCTAssertNil(waiting.warning)
        XCTAssertEqual(waiting.status, "Waiting for Network")
        XCTAssertTrue(waiting.canReset)
    }

    func testErrorShowsTheMessageAndKeepsTheSegment() {
        let c = content([
            "network": "lan", "phase": "error", "message": "Port 9237 is in use by another app.",
            "detail": "Quit the other app, or reset the pairing to choose another port.", "can_stop": true,
            "can_reset": true,
        ])
        XCTAssertEqual(c.selected, .lan)
        XCTAssertEqual(
            c.center,
            notice(
                "Port 9237 is in use by another app.",
                "Quit the other app, or reset the pairing to choose another port."))
        XCTAssertEqual(c.status, "Not Sharing")
        XCTAssertTrue(c.canStop)
        XCTAssertTrue(c.canReset)
    }

    func testListeningShowsTheCodeAndTheAddress() {
        let c = content([
            "network": "lan", "phase": "listening", "host": "HenrydeMacBook-Pro.local",
            "address": "192.168.1.20", "port": 9237, "pairing": Self.pairing, "can_stop": true,
            "can_reset": true,
        ])
        XCTAssertEqual(c.selected, .lan)
        XCTAssertEqual(c.center, .code(Self.pairing))
        XCTAssertNil(c.warning)
        XCTAssertEqual(c.host, "HenrydeMacBook-Pro.local")
        XCTAssertEqual(c.address, "192.168.1.20")
        XCTAssertEqual(c.port, "9237")
        XCTAssertEqual(c.status, "Waiting for iPhone")
    }

    /// Tailscale 的 host 就是 IP：小字那行不重复。
    func testTheSmallAddressIsHiddenWhenItIsTheHost() {
        let c = content([
            "network": "tailscale", "phase": "listening", "host": "100.101.102.103",
            "address": "100.101.102.103", "port": 9237, "pairing": Self.pairing,
        ])
        XCTAssertEqual(c.host, "100.101.102.103")
        XCTAssertNil(c.address)
    }

    /// listening 时的 message 是提醒，显示在二维码下面，二维码照常显示。
    func testAMessageWhileListeningIsAWarningUnderTheCode() {
        let c = content([
            "network": "lan", "phase": "listening", "pairing": Self.pairing,
            "message": "Sotty couldn't save the pairing to the keychain.",
            "detail": "The pairing works until Sotty quits.",
        ])
        XCTAssertEqual(c.center, .code(Self.pairing))
        XCTAssertEqual(
            c.warning,
            .init(
                message: "Sotty couldn't save the pairing to the keychain.",
                detail: "The pairing works until Sotty quits."))
    }

    /// `sotty remote start` 开的：两段都不选，"Started from the command line." 在二维码下面。
    func testCommandLineSharingSelectsNoSegment() {
        let c = content([
            "network": "custom", "phase": "listening", "pairing": Self.pairing,
            "message": "Started from the command line.", "can_stop": true,
        ])
        XCTAssertNil(c.selected)
        XCTAssertEqual(c.center, .code(Self.pairing))
        XCTAssertEqual(c.warning?.message, "Started from the command line.")
    }

    func testStatusNamesTheConnectedPhones() {
        func status(_ names: [String]) -> String {
            content([
                "phase": "listening", "pairing": Self.pairing,
                "devices": names.map { ["name": $0, "control": false] },
            ]).status
        }
        XCTAssertEqual(status(["Henry's iPhone"]), "Connected to Henry's iPhone")
        XCTAssertEqual(status(["A", "B"]), "Connected to A and B")
        XCTAssertEqual(status(["A", "B", "C"]), "Connected to A, B, and C")
        XCTAssertEqual(status([""]), "Connected to an iPhone")
    }

    /// 拿着控制权的那台在名字后面标 (In Control)，别的不标；没有名字的也一样标。
    func testStatusMarksThePhoneInControl() {
        func status(_ devices: [(String, Bool)]) -> String {
            content([
                "phase": "listening", "pairing": Self.pairing,
                "devices": devices.map { ["name": $0.0, "control": $0.1] },
            ]).status
        }
        XCTAssertEqual(status([("Henry's iPhone", true)]), "Connected to Henry's iPhone (In Control)")
        XCTAssertEqual(status([("A", false), ("B", true)]), "Connected to A and B (In Control)")
        XCTAssertEqual(
            status([("A", true), ("B", false), ("C", false)]), "Connected to A (In Control), B, and C")
        XCTAssertEqual(status([("", true)]), "Connected to an iPhone (In Control)")
    }

    /// 在监听但没有 pairing（不该出现）：不画码，显示 message（这里没有）。
    func testListeningWithoutAPairingShowsNoCode() {
        let c = content(["phase": "listening"])
        XCTAssertEqual(c.center, notice(""))
    }

    /// 以后加的阶段照 error 显示；解不开的 JSON 什么都不显示，按钮都不能点。
    func testUnknownPhasesAndBadJSON() {
        let later = content(["phase": "later", "message": "Something new.", "can_stop": true])
        XCTAssertEqual(later.center, notice("Something new."))
        XCTAssertEqual(later.status, "Not Sharing")
        XCTAssertTrue(later.canStop)
        for bad in ["", "{", "[]", #"{"phase": 1}"#] {
            let c = RemotePanelContent(RemoteState.decode(bad))
            XCTAssertNil(c.selected, bad)
            XCTAssertEqual(c.center, notice(""), bad)
            XCTAssertFalse(c.canStop, bad)
            XCTAssertFalse(c.canReset, bad)
        }
    }

    func testAvailabilityIsDecoded() {
        let state = RemoteState.decode(remoteStateJSON(["available": ["lan": false, "tailscale": true]]))
        XCTAssertEqual(state.available, .init(lan: false, tailscale: true))
    }

    /// 选网络、Stop、refresh 的事件；没在这个网络上（available 是 false）的段照样发出去。
    func testTheModelSendsEvents() throws {
        var events: [String] = []
        let model = RemotePanelModel { events.append($0) }
        model.update(json: remoteStateJSON(["available": ["lan": false, "tailscale": false]]))
        model.select(.tailscale)
        model.select(.lan)
        model.stop()
        model.refresh()
        XCTAssertEqual(
            events,
            [
                #"{"action":"select","network":"tailscale"}"#, #"{"action":"select","network":"lan"}"#,
                #"{"action":"stop"}"#, #"{"action":"refresh"}"#,
            ])
    }

    /// Reset Pairing 先问；确认了才发 reset。
    func testResetWaitsForTheConfirmation() {
        var events: [String] = []
        let model = RemotePanelModel { events.append($0) }
        var pending: [() -> Void] = []
        model.confirmReset = { pending.append($0) }
        model.reset()
        XCTAssertEqual(events, [])
        XCTAssertEqual(pending.count, 1)
        pending[0]()
        XCTAssertEqual(events, [#"{"action":"reset"}"#])
    }

    /// 二维码只在 listening 有 pairing 时有，按缩放画成 240 pt 的像素数；pairing 和缩放都没变时不重画，
    /// 面板关了就丢掉。
    func testTheCodeFollowsThePairingAndTheScale() throws {
        let model = RemotePanelModel()
        XCTAssertNil(model.code)
        let listening = remoteStateJSON(["network": "lan", "phase": "listening", "pairing": Self.pairing])
        model.setScale(2)
        model.update(json: listening)
        let first = try XCTUnwrap(model.code)
        XCTAssertEqual(first.pixels, 480)
        XCTAssertEqual(first.payload, Self.pairing)
        model.update(json: listening)
        XCTAssertTrue(try XCTUnwrap(model.code).image === first.image, "same pairing, same image")
        model.setScale(1)
        XCTAssertEqual(model.code?.pixels, 240)
        let other = QRCodeTests.samples[0].payload
        model.update(json: remoteStateJSON(["phase": "listening", "pairing": other]))
        XCTAssertEqual(model.code?.payload, other)
        model.update(json: remoteStateJSON(["network": "lan", "phase": "waiting"]))
        XCTAssertNil(model.code)
        model.update(json: listening)
        XCTAssertNotNil(model.code)
        model.clear()
        XCTAssertNil(model.code)
        XCTAssertEqual(model.content, RemotePanelContent(RemoteState()))
    }

    /// 分段控件：点哪段报哪段，点已经选中的那段也报（重试）；报完按模型的状态改回来。
    func testSegmentClicksReportEverySegment() {
        var reported: [RemoteNetwork] = []
        var current: RemoteNetwork?
        let segments = NetworkSegments(selected: nil, current: { current }) { reported.append($0) }
        let coordinator = segments.makeCoordinator()
        let control = NSSegmentedControl(
            labels: RemoteNetwork.allCases.map(\.title), trackingMode: .selectOne, target: nil, action: nil)
        XCTAssertEqual((0..<control.segmentCount).map { control.label(forSegment: $0) }, ["Local Network", "Tailscale"])
        // Rust 不接受：回到不选。
        control.selectedSegment = 1
        coordinator.clicked(control)
        XCTAssertEqual(reported, [.tailscale])
        XCTAssertEqual(control.selectedSegment, -1)
        // 接受了：留在点的那段。
        current = .lan
        control.selectedSegment = 0
        coordinator.clicked(control)
        XCTAssertEqual(reported, [.tailscale, .lan])
        XCTAssertEqual(control.selectedSegment, 0)
        // 再点一次同一段。
        coordinator.clicked(control)
        XCTAssertEqual(reported, [.tailscale, .lan, .lan])
    }

    /// 面板的界面在不显示的窗口里排得出来，各种状态都不崩。
    func testThePanelLaysOutEveryState() {
        let model = RemotePanelModel()
        let window = makeRemotePanelWindow(model: model)
        defer { window.close() }
        for fields: [String: Any] in [
            ["message": "Choose how your iPhone reaches this Mac."],
            ["network": "lan", "phase": "listening", "pairing": Self.pairing, "host": "a.local", "port": 9237],
            ["network": "lan", "phase": "listening", "pairing": Self.pairing, "message": "Sotty couldn't save the pairing."],
            ["network": "tailscale", "phase": "waiting", "message": "Tailscale isn't connected.", "detail": "Connect."],
        ] {
            model.update(json: remoteStateJSON(fields))
            window.contentView?.layoutSubtreeIfNeeded()
            let size = window.contentView?.fittingSize ?? .zero
            XCTAssertGreaterThan(size.width, QRCode.side)
            XCTAssertGreaterThan(size.height, QRCode.side)
        }
        XCTAssertFalse(window.isVisible)
    }
}

@MainActor
final class RemotePanelTests: XCTestCase {
    var dir: URL!

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        dir = FileManager.default.temporaryDirectory
            .appendingPathComponent("sotty-remote-panel-\(UUID().uuidString)")
    }

    override func tearDown() async throws {
        try? FileManager.default.removeItem(at: dir)
    }

    /// 建 app，不建终端窗口、不 start。不传 remote_store：配对身份只在内存里。用完要 shutdown。
    func runtime() throws -> Runtime {
        let argv = HostPaths.argvJSON(
            bundle: Bundle(for: Self.self), configDir: dir.appendingPathComponent("config"),
            stateDir: dir.appendingPathComponent("state"))
        XCTAssertFalse(argv.contains("remote_store"))
        let runtime = try XCTUnwrap(Runtime(argvJSON: argv))
        runtime.pushSystemState()
        runtime.silenceForTests()
        return runtime
    }

    /// 应用菜单里 Settings 那一组后面隔一条分隔线是 "Share to iPhone…"，返回它的命令 id。
    func shareCommand(_ runtime: Runtime) throws -> UInt32 {
        let items = try XCTUnwrap(runtime.menuSpec()).appItems
        let index = try XCTUnwrap(
            items.firstIndex {
                if case let .command(_, title, _, _, _) = $0 { return title == "Share to iPhone…" }
                return false
            })
        XCTAssertGreaterThan(index, 0)
        XCTAssertEqual(items[index - 1], .separator)
        guard case let .command(id, _, shortcut, _, _) = items[index] else { throw XCTSkip("unreachable") }
        XCTAssertNil(shortcut)
        return id
    }

    func openPanel(_ runtime: Runtime) throws -> RemotePanelController {
        runtime.perform(try shareCommand(runtime), isRepeat: false)
        waitUntil(
            "OPEN_REMOTE_PANEL to open the panel", runtime.remotePanel.isOpen, timeout: 5, step: 0.02,
            tick: { runtime.tick() }
        ) { $0 }
        return runtime.remotePanel
    }

    func effect(_ tag: sotty_effect_tag_e, _ text: String?, _ body: (sotty_effect_s) -> Void) {
        var effect = sotty_effect_s()
        effect.tag = tag.rawValue
        guard let text else { return body(effect) }
        let bytes = Array(text.utf8)
        bytes.withUnsafeBufferPointer {
            effect.data.string = sotty_string_s(ptr: $0.baseAddress, len: $0.count)
            body(effect)
        }
    }

    /// 菜单命令经 Rust 发 OPEN_REMOTE_PANEL：建面板（不显示），取到 off 的状态；窗口标题、不能改大小、
    /// 截屏里看不到。打开时报了一次网络环境。
    func testTheMenuItemOpensThePanel() throws {
        let runtime = try runtime()
        defer { runtime.shutdown() }
        var pushed: [String] = []
        runtime.setNetwork = { _, json in pushed.append(json) }
        let panel = try openPanel(runtime)
        let model = try XCTUnwrap(panel.model)
        XCTAssertNil(model.content.selected)
        XCTAssertEqual(
            model.content.center, .notice(.init(message: "Choose how your iPhone reaches this Mac.", detail: nil)))
        XCTAssertEqual(model.content.status, "Stopped")
        XCTAssertFalse(model.content.canStop)
        XCTAssertNil(model.code)
        let window = try XCTUnwrap(panel.window)
        XCTAssertEqual(window.title, "Share to iPhone")
        XCTAssertFalse(window.styleMask.contains(.resizable))
        XCTAssertTrue(window.styleMask.contains(.closable))
        XCTAssertEqual(window.sharingType, .none)
        XCTAssertFalse(window.isVisible)
        XCTAssertEqual(pushed, [NetworkEnvironment().json])
    }

    /// REMOTE_STATE 换上新的状态（数据当场拷下来）；面板关了以后来的不显示，二维码和 pairing 都丢掉，
    /// 关面板调了 sotty_remote_close（之后 sotty_remote_event 不认）。
    func testRemoteStateUpdatesOnlyWhileOpen() throws {
        let runtime = try runtime()
        defer { runtime.shutdown() }
        effect(SOTTY_EFFECT_REMOTE_STATE, remoteStateJSON(["phase": "error", "message": "Early."])) {
            XCTAssertTrue(runtime.handle(appEffect: $0))
        }
        XCTAssertNil(runtime.remotePanel.model, "nothing before the panel opens")
        let panel = try openPanel(runtime)
        let model = try XCTUnwrap(panel.model)
        let listening = remoteStateJSON([
            "network": "lan", "phase": "listening", "pairing": RemotePanelModelTests.pairing,
            "host": "a.local", "port": 9237, "can_stop": true,
        ])
        effect(SOTTY_EFFECT_REMOTE_STATE, listening) { XCTAssertTrue(runtime.handle(appEffect: $0)) }
        XCTAssertEqual(model.content.center, .code(RemotePanelModelTests.pairing))
        XCTAssertNotNil(model.code)
        XCTAssertEqual(model.content.port, "9237")

        try XCTUnwrap(panel.window).close()
        XCTAssertFalse(panel.isOpen)
        XCTAssertNil(model.code)
        XCTAssertEqual(model.content, RemotePanelContent(RemoteState()))
        effect(SOTTY_EFFECT_REMOTE_STATE, listening) { XCTAssertTrue(runtime.handle(appEffect: $0)) }
        XCTAssertNil(model.code, "closed: no code")
        // Rust 那边也关了：没 open 时 sotty_remote_event 返回 NULL。
        let app = try XCTUnwrap(runtime.app)
        let reply = #"{"action":"refresh"}"#.withCString { sotty_remote_event(app, $0) }
        XCTAssertNil(reply.ptr)
        sotty_string_free(reply)

        // 再打开：同一个窗口，重新取状态。
        let window = panel.window
        _ = try openPanel(runtime)
        XCTAssertTrue(panel.window === window)
        XCTAssertEqual(model.content.status, "Stopped")
    }

    /// 面板开着时界面的事件交给 sotty_remote_event，返回的状态当场换上。
    func testEventsGoToRustAndTheReplyIsShown() throws {
        let runtime = try runtime()
        defer { runtime.shutdown() }
        let panel = try openPanel(runtime)
        let model = try XCTUnwrap(panel.model)
        // 先换成别的状态，refresh 以后回到 Rust 给的 off。
        model.update(json: remoteStateJSON(["phase": "error", "message": "Stale."]))
        XCTAssertEqual(model.content.status, "Not Sharing")
        model.refresh()
        XCTAssertEqual(model.content.status, "Stopped")
    }

    /// Reset Pairing：在面板上弹确认（§3 的文案，Esc 取消、回车不确认）；Cancel 不发，Reset 才发。
    func testResetAsksOnThePanelFirst() throws {
        let runtime = try runtime()
        defer { runtime.shutdown() }
        let panel = try openPanel(runtime)
        let model = try XCTUnwrap(panel.model)
        var events: [String] = []
        model.setSend { events.append($0) }
        var shown: [(NSAlert, NSWindow, (NSApplication.ModalResponse) -> Void)] = []
        panel.presentAlert = { shown.append(($0, $1, $2)) }
        model.reset()
        XCTAssertEqual(shown.count, 1)
        let (alert, window, done) = try XCTUnwrap(shown.first)
        XCTAssertTrue(window === panel.window)
        XCTAssertEqual(alert.messageText, "Reset the pairing with your iPhone?")
        XCTAssertEqual(alert.informativeText, "Your iPhone disconnects and needs to scan the new code.")
        XCTAssertEqual(alert.buttons.map(\.title), ["Reset", "Cancel"])
        XCTAssertEqual(alert.buttons.map(\.keyEquivalent), ["", "\u{1b}"])
        XCTAssertTrue(alert.buttons[0].hasDestructiveAction)
        XCTAssertEqual(events, [])
        done(.alertSecondButtonReturn)
        XCTAssertEqual(events, [])
        done(.alertFirstButtonReturn)
        XCTAssertEqual(events, [#"{"action":"reset"}"#])

        // 面板关了不再问。
        try XCTUnwrap(panel.window).close()
        model.reset()
        XCTAssertEqual(shown.count, 1)
    }
}
