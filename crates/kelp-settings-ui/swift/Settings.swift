// 设置窗口（docs/design/settings-window.md、docs/research/settings-pages.md）。Rust 经 C ABI 调
// 进来，见 src/lib.rs。
//
// 这里只负责画：显示什么由 Rust 决定（kelp-appcore 的 settings 模块），整窗的状态编成 JSON 交过来
// （kelp_settings_open、kelp_settings_update）；改设置、按按钮之类的操作编成 JSON 事件经回调发
// 回去，Rust 处理完再调 kelp_settings_update。给用户看的文案都在 Rust 一侧写好，这里不拼字符串。
// 只有侧栏选了哪一页、搜索框里的字是 Swift 自己的状态。
//
// 字符串的内存：两个方向都是"调用方拥有，只在这次调用里有效"。
// - Rust → Swift：`json` 是 Rust 的 CString，调用返回前 Swift 用 String(cString:) 拷一份；
// - Swift → Rust：回调的参数来自 withCString，只在回调期间有效，Rust 在回调里拷一份。
// 所以谁也不用释放对方分配的内存。

import AppKit
import SwiftUI

/// Rust 给的回调，参数是一段 JSON（UTF-8，NUL 结尾）。
public typealias KelpSettingsCallback = @convention(c) (UnsafePointer<CChar>) -> Void

/// 搜索结果的一行：一页，或者某页里的一个设置项。
struct SearchResult: Identifiable, Equatable {
    /// 设置项是 [`rowID`]，整页是页的 id。
    var id: String
    var page: String
    var pageTitle: String
    var title: String
}

/// 表单里一行的 id，搜索结果跳过去时用。
func rowID(_ page: Page, _ section: PageSection, _ item: Item) -> String {
    "\(page.id)/\(section.title)/\(item.title)"
}

final class SettingsModel: ObservableObject {
    @Published var state = WindowState()
    /// 侧栏选中的页。
    @Published var page: String? = "general"
    @Published var query = ""
    /// 从搜索结果跳过去的那一行，高亮一会儿。
    @Published var highlight: String?
    private var callback: KelpSettingsCallback

    init(json: String, callback: @escaping KelpSettingsCallback) {
        self.callback = callback
        update(json: json, callback: callback)
    }

    /// 每次 open 都用新的状态和回调：窗口关了只是隐藏，再打开时 Rust 会重新读配置、重新探测。
    func update(json: String, callback: @escaping KelpSettingsCallback) {
        self.callback = callback
        update(json: json)
    }

    func update(json: String) {
        let next = WindowState.decode(json)
        if next != state {
            state = next
        }
    }

    /// 改一项。`value` 是 Bool、Double、String、[String] 或 [String: String]。
    func set(_ key: String, _ value: Any) {
        send(["action": "set", "key": key, "value": value])
        // Rust 拒绝时状态不变，控件也要回到原值：强制重画一次。
        objectWillChange.send()
    }

    /// 窗口回到前面时：配置文件可能在编辑器里改过。
    func refresh() {
        send(["action": "refresh"])
    }

    func select(_ index: Int) {
        send(["action": "select", "index": index])
    }

    func chooseFile(_ path: String) {
        send(["action": "choose_file", "path": path])
    }

    func importNow() {
        send(["action": "import"])
    }

    /// "Open Settings File" 按钮。
    func openSettingsFile() {
        send(["action": "open_settings_file"])
    }

    func reveal() {
        guard let path = state.import.status?.reveal else { return }
        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
    }

    /// 搜索框里的字出现在页名、设置项的名字、说明或值（快捷键、说明文字）里的。
    var results: [SearchResult] {
        let query = query.trimmingCharacters(in: .whitespaces)
        guard !query.isEmpty else { return [] }
        let matches = { (text: String?) in text?.localizedCaseInsensitiveContains(query) ?? false }
        var results: [SearchResult] = []
        for page in state.pages {
            if matches(page.title) {
                results.append(SearchResult(id: page.id, page: page.id, pageTitle: page.title, title: page.title))
            }
            for section in page.sections {
                for item in section.items
                where matches(item.title) || matches(item.note) || matches(item.value?.string) {
                    results.append(SearchResult(
                        id: rowID(page, section, item), page: page.id, pageTitle: page.title, title: item.title))
                }
            }
        }
        return results
    }

    /// 点了搜索结果：换到那一页，滚到那一行并高亮。
    func jump(_ result: SearchResult) {
        page = result.page
        guard result.id != result.page else { return }
        highlight = result.id
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { [weak self] in
            if self?.highlight == result.id { self?.highlight = nil }
        }
    }

    private func send(_ event: [String: Any]) {
        guard
            let data = try? JSONSerialization.data(withJSONObject: event, options: [.sortedKeys]),
            let text = String(data: data, encoding: .utf8)
        else { return }
        text.withCString { callback($0) }
    }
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
            model.update(json: text, callback: callback)
        } else {
            let model = SettingsModel(json: text, callback: callback)
            settingsModel = model
            let controller = NSHostingController(rootView: SettingsView(model: model, window: { settingsWindow }))
            let window = NSWindow(contentViewController: controller)
            window.title = "Settings"
            // 侧栏一直通到窗口顶上，红绿灯落在侧栏里，和系统设置一样。
            window.styleMask = [.titled, .closable, .resizable, .fullSizeContentView]
            window.titlebarAppearsTransparent = true
            window.titleVisibility = .hidden
            window.isReleasedWhenClosed = false
            window.center()
            NotificationCenter.default.addObserver(
                forName: NSWindow.didBecomeKeyNotification, object: window, queue: .main
            ) { _ in
                MainActor.assumeIsolated { settingsModel?.refresh() }
            }
            settingsWindow = window
        }
        if show {
            settingsWindow?.makeKeyAndOrderFront(nil)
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
