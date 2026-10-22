// kelp-settings-ui 的入口：Rust（winit 前端）经 C ABI 调进来开设置窗口，见 src/lib.rs。窗口和界面
// 在 macos/KelpShell/ 下和 Swift 外壳共用（SettingsModel.swift 等，build.rs 一起编），这里只有
// @_cdecl 的入口和测试钩子。第 6 阶段随这个 crate 一起删掉（docs/design/macos-shell.md §5）。
//
// 字符串的内存：两个方向都是"调用方拥有，只在这次调用里有效"。
// - Rust → Swift：`json` 是 Rust 的 CString，调用返回前 Swift 用 String(cString:) 拷一份；
// - Swift → Rust：回调的参数来自 withCString，只在回调期间有效，Rust 在回调里拷一份。
// 所以谁也不用释放对方分配的内存。

import AppKit
import SwiftUI

/// Rust 给的回调，参数是一段 JSON（UTF-8，NUL 结尾）。
public typealias KelpSettingsCallback = @convention(c) (UnsafePointer<CChar>) -> Void

/// 事件经 Rust 的回调交回去。Rust 在回调里调 kelp_settings_update 给新的状态。
private func sender(_ callback: @escaping KelpSettingsCallback) -> (String) -> Void {
    { text in text.withCString { callback($0) } }
}

@MainActor private var settingsWindow: NSWindow?
@MainActor private var settingsModel: SettingsModel?

/// 打开设置窗口；已经开着时带到前面。`json` 是整窗的状态。`show` 为 false 时只建好窗口、
/// 不显示（测试和测量用，不抢焦点）。必须在主线程上调。
@_cdecl("kelp_settings_open")
public func kelpSettingsOpen(_ json: UnsafePointer<CChar>, _ callback: KelpSettingsCallback, _ show: Bool) {
    let text = String(cString: json)
    MainActor.assumeIsolated {
        if let model = settingsModel {
            model.update(json: text, send: sender(callback))
        } else {
            let model = SettingsModel(json: text, send: sender(callback))
            settingsModel = model
            let window = makeSettingsWindow(model: model)
            NotificationCenter.default.addObserver(
                forName: NSWindow.didBecomeKeyNotification, object: window, queue: .main
            ) { _ in
                MainActor.assumeIsolated { settingsModel?.refresh() }
            }
            settingsWindow = window
        }
        if show, let settingsWindow {
            showSettingsWindow(settingsWindow)
        }
    }
}

/// 换成新的整窗状态（Rust 处理完一个事件之后调）。窗口还没建时什么也不做。必须在主线程上调。
@_cdecl("kelp_settings_update")
public func kelpSettingsUpdate(_ json: UnsafePointer<CChar>) {
    let text = String(cString: json)
    MainActor.assumeIsolated {
        settingsModel?.update(json: text)
    }
}

#if KELP_TEST_HOOKS
/// 测试用（只在非 release 构建里有）。SwiftUI 的控件是自己画的（不是 NSButton），窗口不显示时
/// 辅助功能树也是空的，进程内按不到，所以直接调控件背后的方法；控件本身留给手动验证。
///
/// 先按 `action` 调对应的方法，再排好窗口的内容，把内容的大小写进 `width`、`height`。`arg`：
/// select 的序号、choose_file 的路径、page 的页 id、search 的搜索词、jump 的结果 id、set 的
/// `{"key", "value"}`；空字符串的 action 只排版。窗口要先用 kelp_settings_open 建好，否则返回
/// false。必须在主线程上调。
@_cdecl("kelp_settings_test_perform")
public func kelpSettingsTestPerform(
    _ action: UnsafePointer<CChar>,
    _ arg: UnsafePointer<CChar>,
    _ width: UnsafeMutablePointer<Double>,
    _ height: UnsafeMutablePointer<Double>
) -> Bool {
    let action = String(cString: action)
    let arg = String(cString: arg)
    return MainActor.assumeIsolated {
        guard let view = settingsWindow?.contentView, let model = settingsModel else { return false }
        switch action {
        case "select": model.select(Int(arg) ?? -1)
        case "choose_file": model.chooseFile(arg)
        case "import": model.importNow()
        case "open_settings_file": model.openSettingsFile()
        case "refresh": model.refresh()
        case "page": model.page = arg
        case "search": model.query = arg
        case "jump":
            if let result = model.results.first(where: { $0.id == arg }) { model.jump(result) }
        case "set":
            if let data = arg.data(using: .utf8),
               let event = try? JSONSerialization.jsonObject(with: data, options: [.fragmentsAllowed]) as? [String: Any],
               let key = event["key"] as? String, let value = event["value"] {
                model.set(key, value)
            }
        default: break
        }
        view.layoutSubtreeIfNeeded()
        width.pointee = Double(view.fittingSize.width)
        height.pointee = Double(view.fittingSize.height)
        return true
    }
}

/// 测试用：`what` 是 "state" 时，Swift 解码出来的状态再编成 JSON（snake_case）；是 "ui" 时，
/// Swift 自己的状态（选中的页、高亮的行、搜索结果的 id、灰掉的行）。写进 `buffer`（NUL 结尾），
/// 返回需要的字节数（不含 NUL）。比 `capacity` 大时什么也不写。
@_cdecl("kelp_settings_test_state")
public func kelpSettingsTestState(
    _ what: UnsafePointer<CChar>, _ buffer: UnsafeMutablePointer<CChar>, _ capacity: Int
) -> Int {
    let what = String(cString: what)
    return MainActor.assumeIsolated {
        guard let model = settingsModel else { return 0 }
        let data: Data?
        if what == "ui" {
            let ui: [String: Any] = [
                "page": model.page ?? NSNull(),
                "highlight": model.highlight ?? NSNull(),
                "results": model.results.map(\.id),
                "disabled": model.state.pages.flatMap { page in
                    page.sections.flatMap { section in
                        section.items.filter { isDisabled($0, in: model.state) }.map { rowID(page, section, $0) }
                    }
                },
            ]
            data = try? JSONSerialization.data(withJSONObject: ui, options: [.sortedKeys])
        } else {
            let encoder = JSONEncoder()
            encoder.keyEncodingStrategy = .convertToSnakeCase
            encoder.outputFormatting = [.sortedKeys]
            data = try? encoder.encode(model.state)
        }
        guard let data else { return 0 }
        let bytes = [UInt8](data)
        if bytes.count < capacity {
            bytes.withUnsafeBufferPointer { src in
                UnsafeMutableRawPointer(buffer).copyMemory(from: src.baseAddress!, byteCount: bytes.count)
            }
            buffer[bytes.count] = 0
        }
        return bytes.count
    }
}
#endif
