// 设置窗口（docs/design/settings-window.md）。Rust 经 C ABI 调进来，见 src/lib.rs。
//
// 字符串的内存：两个方向都是"调用方拥有，只在这次调用里有效"。
// - Rust → Swift：`json` 是 Rust 的 CString，调用返回前 Swift 用 String(cString:) 拷一份；
// - Swift → Rust：回调的参数来自 withCString，只在回调期间有效，Rust 在回调里拷一份。
// 所以谁也不用释放对方分配的内存。

import AppKit
import SwiftUI

/// Rust 给的回调，参数是一段 JSON（UTF-8，NUL 结尾）。
public typealias KelpSettingsCallback = @convention(c) (UnsafePointer<CChar>) -> Void

final class SettingsModel: ObservableObject {
    @Published var exampleSetting = false
    @Published var title = "Settings"
    private var callback: KelpSettingsCallback

    init(json: String, callback: @escaping KelpSettingsCallback) {
        self.callback = callback
        update(json: json, callback: callback)
    }

    /// 每次 open 都用新的参数：窗口关了只是隐藏，再打开时设置可能已经变了。
    func update(json: String, callback: @escaping KelpSettingsCallback) {
        let object = (try? JSONSerialization.jsonObject(with: Data(json.utf8))) as? [String: Any]
        title = object?["title"] as? String ?? "Settings"
        exampleSetting = object?["example_setting"] as? Bool ?? false
        self.callback = callback
    }

    /// "Open settings file" 按钮。
    func openSettingsFile() {
        send(["action": "open_settings_file", "example_setting": exampleSetting])
    }

    private func send(_ event: [String: Any]) {
        guard
            let data = try? JSONSerialization.data(withJSONObject: event, options: [.sortedKeys]),
            let text = String(data: data, encoding: .utf8)
        else { return }
        text.withCString { callback($0) }
    }
}

struct SettingsView: View {
    @ObservedObject var model: SettingsModel

    var body: some View {
        Form {
            Toggle("Example setting", isOn: $model.exampleSetting)
            Button("Open settings file", action: model.openSettingsFile)
        }
        .formStyle(.grouped)
        .frame(width: 420)
        .fixedSize(horizontal: false, vertical: true)
    }
}

@MainActor private var settingsWindow: NSWindow?
@MainActor private var settingsModel: SettingsModel?

/// 打开设置窗口；已经开着时带到前面。`show` 为 false 时只建好窗口、不显示（测试和测量用，
/// 不抢焦点）。必须在主线程上调。
@_cdecl("kelp_settings_open")
public func kelpSettingsOpen(_ json: UnsafePointer<CChar>, _ callback: KelpSettingsCallback, _ show: Bool) {
    let text = String(cString: json)
    MainActor.assumeIsolated {
        if let model = settingsModel {
            model.update(json: text, callback: callback)
            settingsWindow?.title = model.title
        } else {
            let model = SettingsModel(json: text, callback: callback)
            settingsModel = model
            let controller = NSHostingController(rootView: SettingsView(model: model))
            let window = NSWindow(contentViewController: controller)
            window.title = model.title
            window.styleMask = [.titled, .closable]
            window.isReleasedWhenClosed = false
            window.center()
            settingsWindow = window
        }
        if show {
            settingsWindow?.makeKeyAndOrderFront(nil)
        }
    }
}

#if KELP_TEST_HOOKS
/// 测试用（只在非 release 构建里有）：排好窗口的内容，把内容的大小写进 `width`、`height`，再调 "Open settings file" 按钮
/// 的方法。SwiftUI 的按钮是自己画的（不是 NSButton），窗口不显示时辅助功能树也是空的，进程内
/// 按不到它，所以直接调按钮背后的方法；按钮本身留给手动验证。窗口要先用 kelp_settings_open
/// 建好，否则返回 false。必须在主线程上调。
@_cdecl("kelp_settings_test_open_settings_file")
public func kelpSettingsTestOpenSettingsFile(
    _ width: UnsafeMutablePointer<Double>,
    _ height: UnsafeMutablePointer<Double>
) -> Bool {
    MainActor.assumeIsolated {
        guard let view = settingsWindow?.contentView, let model = settingsModel else { return false }
        view.layoutSubtreeIfNeeded()
        width.pointee = Double(view.fittingSize.width)
        height.pointee = Double(view.fittingSize.height)
        model.openSettingsFile()
        return true
    }
}
#endif
