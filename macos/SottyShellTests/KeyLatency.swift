// 按键延迟的输入那一半（G11 B）：合成的 keyDown 经 window.sendEvent 交给隐藏、不是 key window 的
// 终端窗口，量到 sendEvent 返回。替换 winit 前端的 keylat（crates/sotty-app/src/keylat.rs）。
// 输出那一半（PTY 的字到屏幕上）另量，见 experiments/latency-probe。
//
// 量的是什么、不包括什么：
// - 起点是 window.sendEvent，不是系统事件队列：WindowServer、NSApp.sendEvent、主菜单的
//   performKeyEquivalent 都不在里面；
// - 窗口不显示、不是 key window，app 不激活（.prohibited）。真的输入法只和活动 app 的 key window
//   打交道，所以 interpretKeyEvents 走的是没有输入法的路径：结果里记下每个键走的是
//   insertText（攒在 keyTextAccumulator 里）还是直接按键，以及 inputContext 在不在；
// - 终点是 sendEvent 返回：包括 keyBegan、interpretKeyEvents、sotty_window_key（编码、交给 PTY 线程、
//   滚回底部、请求重画），不包括之后的出帧。
//
// 默认跳过：SOTTY_KEYLAT=1 才跑（经 xcodebuild 时写成 TEST_RUNNER_SOTTY_KEYLAT=1）。可选：
// SOTTY_KEYLAT_N（量多少个键，默认 1000）、SOTTY_KEYLAT_GAP_MS（两个键之间让 run loop 转多久，默认 10）、
// SOTTY_KEYLAT_OUT（结果 JSON 写到这个文件）。

import AppKit
import XCTest

@testable import SottyShell

@MainActor
enum KeyLatency {
    static let env = ProcessInfo.processInfo.environment
    static var enabled: Bool { env["SOTTY_KEYLAT"] == "1" }

    /// 一个键的记录，时间是纳秒。
    struct Sample {
        /// sendEvent 前到返回。
        var whole: UInt64
        /// interpretKeyEvents 里。
        var interpret: UInt64
        /// TerminalInput.key（sotty_window_key）里，几次加起来。
        var toRust: UInt64
        var keyCalls: Int
        /// interpretKeyEvents 里调了 insertText（文字攒在 keyTextAccumulator 里）。
        var inserted: Bool
    }

    static func now() -> UInt64 { clock_gettime_nsec_np(CLOCK_UPTIME_RAW) }

    /// 按 count 个键（a s d f 轮流），每 40 个键按一次 ⌃U 清掉这一行（不计）。返回记录和
    /// interpretKeyEvents 时 inputContext 在不在。
    static func run(_ controller: TerminalWindowController, count: Int, gap: TimeInterval)
        -> (samples: [Sample], hadInputContext: Bool)
    {
        let view = controller.view
        let window = controller.window
        let timed = TimedInput(controller)
        view.input = timed
        defer { view.input = controller }
        let interpret = view.interpret
        var interpretNs: UInt64 = 0
        var inserted = false
        var hadInputContext = true
        view.interpret = { [unowned view] e in
            hadInputContext = hadInputContext && view.inputContext != nil
            let t = now()
            interpret(e)
            interpretNs = now() - t
            inserted = !(view.keyTextAccumulator ?? []).isEmpty
        }
        defer { view.interpret = interpret }

        func key(_ chars: String, _ code: UInt16, _ flags: NSEvent.ModifierFlags = []) -> NSEvent {
            NSEvent.keyEvent(
                with: .keyDown, location: .zero, modifierFlags: flags, timestamp: 0,
                windowNumber: window.windowNumber, context: nil, characters: chars,
                charactersIgnoringModifiers: flags.contains(.control) ? "u" : chars,
                isARepeat: false, keyCode: code)!
        }
        let keys = [key("a", 0), key("s", 1), key("d", 2), key("f", 3)]
        let clear = key("\u{15}", 32, .control)
        var samples: [Sample] = []
        samples.reserveCapacity(count)
        for i in 0..<count {
            if i % 40 == 0 {
                window.sendEvent(clear)
                _ = CFRunLoopRunInMode(.defaultMode, gap, false)
            }
            timed.reset()
            (interpretNs, inserted) = (0, false)
            let t0 = now()
            window.sendEvent(keys[i % keys.count])
            let whole = now() - t0
            samples.append(
                Sample(
                    whole: whole, interpret: interpretNs, toRust: timed.keyNs,
                    keyCalls: timed.keyCalls, inserted: inserted))
            _ = CFRunLoopRunInMode(.defaultMode, gap, false)
        }
        return (samples, hadInputContext)
    }

    /// 百分位，微秒。
    static func percentiles(_ ns: [UInt64]) -> [String: Double] {
        let v = ns.sorted()
        func at(_ p: Double) -> Double {
            v.isEmpty ? .nan : Double(v[Int(Double(v.count - 1) * p)]) / 1e3
        }
        return ["p50": at(0.5), "p90": at(0.9), "p99": at(0.99), "max": at(1)]
    }

    static func report(_ samples: [Sample], hadInputContext: Bool, gap: TimeInterval) -> [String: Any] {
        let inserted = samples.filter(\.inserted).count
        return [
            "start": "window.sendEvent, hidden window, not key, app not active",
            "keys": samples.count,
            "gap_ms": gap * 1e3,
            "inserted": inserted,
            "direct": samples.count - inserted,
            "had_input_context": hadInputContext,
            "input_source": NSTextInputContext.current?.selectedKeyboardInputSource ?? "",
            "main_qos": String(format: "0x%x", qos_class_self().rawValue),
            "whole_us": percentiles(samples.map(\.whole)),
            "interpret_us": percentiles(samples.map(\.interpret)),
            "to_rust_us": percentiles(samples.map(\.toRust)),
        ]
    }
}

/// 把 TerminalInput 原样转给 controller，key 记下次数和用时。
@MainActor
final class TimedInput: TerminalInput {
    unowned let target: TerminalWindowController
    var keyNs: UInt64 = 0
    var keyCalls = 0

    init(_ target: TerminalWindowController) { self.target = target }

    func reset() { (keyNs, keyCalls) = (0, 0) }

    func key(_ key: KeyFields) {
        let t = KeyLatency.now()
        target.key(key)
        keyNs += KeyLatency.now() - t
        keyCalls += 1
    }
    func mouseButton(press: Bool, button: UInt8, mods: UInt32, at point: CGPoint, clickCount: UInt8) {
        target.mouseButton(press: press, button: button, mods: mods, at: point, clickCount: clickCount)
    }
    func mouseMove(at point: CGPoint, mods: UInt32) { target.mouseMove(at: point, mods: mods) }
    func mouseExit() { target.mouseExit() }
    func scroll(
        at point: CGPoint, dx: Double, dy: Double, precise: Bool, phase: UInt8,
        momentumPhase: UInt8, mods: UInt32
    ) {
        target.scroll(
            at: point, dx: dx, dy: dy, precise: precise, phase: phase, momentumPhase: momentumPhase,
            mods: mods)
    }
    func resize(size: CGSize, scale: CGFloat) { target.resize(size: size, scale: scale) }
    func liveResize(_ active: Bool) { target.liveResize(active) }
    func imePreedit(_ text: String?, selected: NSRange) { target.imePreedit(text, selected: selected) }
    func imeCommit(_ text: String) { target.imeCommit(text) }
    var imeRect: NSRect? { target.imeRect }
    func keyBegan() { target.keyBegan() }
    var hasSelection: Bool { target.hasSelection }
    func selectionText() -> String? { target.selectionText() }
    func a11yView() -> A11yView? { target.a11yView() }
    func a11yRect(stamp: UInt64, range: NSRange) -> CGRect? { target.a11yRect(stamp: stamp, range: range) }
    func a11yIndex(stamp: UInt64, at point: CGPoint) -> Int? { target.a11yIndex(stamp: stamp, at: point) }
    var tabs: TabSnapshot { target.tabs }
    func a11yChrome() -> A11yChrome? { target.a11yChrome() }
    func a11yPerform(kind: UInt8, id: UInt64, action: UInt8) -> Bool {
        target.a11yPerform(kind: kind, id: id, action: action)
    }
    func dropFiles(_ urls: [URL], at point: CGPoint) -> Bool { target.dropFiles(urls, at: point) }
    func dropText(_ text: String, at point: CGPoint) -> Bool { target.dropText(text, at: point) }
    func dropHover(_ item: ChromeDrop, at point: CGPoint) -> DropHover { target.dropHover(item, at: point) }
    func dropExit() { target.dropExit() }
    func dropPerform(_ item: ChromeDrop, at point: CGPoint) -> Bool { target.dropPerform(item, at: point) }
}
