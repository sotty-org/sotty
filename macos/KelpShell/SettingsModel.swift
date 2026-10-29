// 设置窗口（docs/design/settings-window.md、docs/research/settings-pages.md）的模型和窗口。和 Rust
// 通信（kelp_config_*）的是入口 SettingsWindowController.swift；这个文件和 SettingsState、
// SettingsPages、SettingsImportPage 只管界面，不 import CKelp，单元测试（SettingsUITests）不用链接
// Rust。
//
// 这里只负责画：显示什么由 Rust 决定（kelp-appcore 的 settings 模块），整窗的状态编成 JSON 交过来
// （update(json:)）；改设置、按按钮之类的操作编成 JSON 事件交给入口给的 send，Rust 处理完再给新的
// 状态。给用户看的文案都在 Rust 一侧写好，这里不拼字符串。只有侧栏选了哪一页、搜索框里的字是
// Swift 自己的状态。

import AppKit
import SwiftUI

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
    /// 原样交给 Rust 自绘内容区，避免两端重编码设置模型。
    private(set) var sourceJSON = "{}"
    /// 侧栏选中的页。换页（点侧栏、点搜索结果）记进访问历史，工具栏的后退、前进按它走。
    @Published var page: String? = "general" {
        didSet { visited() }
    }
    /// 上一次选中的页（不算 nil）。
    private var lastPage = "general"
    /// 访问历史：后退会回到的页（最近的在最后）和前进会去的页（最近的在最后）。
    @Published private(set) var backPages: [String] = []
    @Published private(set) var forwardPages: [String] = []
    /// 后退、前进自己换页时不记历史。
    private var traversing = false
    @Published var query = ""
    /// 从搜索结果跳过去的那一行，高亮一会儿。
    @Published var highlight: String?
    /// 快捷键页的筛选、正在录制或保存的候选、行下方的红字和等用户决定的冲突。
    @Published var shortcutFilter = ShortcutFilter.all
    @Published var shortcutDraft: ShortcutDraft?
    @Published var shortcutNotice: ShortcutNotice?
    @Published var shortcutConflict: ShortcutConflict?
    var shortcutKey: (NSEvent) -> [String: Any]? = { _ in nil }
    var shortcutRequest: String?
    var shortcutRecording = false
    /// 在设置窗口上弹提示框，回答"确认"（true）或"取消"（false）。入口换成挂在窗口上的 sheet；
    /// 默认（单元测试里没有窗口）当作取消，不弹任何东西。
    var presentAlert: (SettingsAlert, @escaping (Bool) -> Void) -> Void = { _, done in done(false) }
    /// 录制框所在的窗口能不能把键盘交给它（显示着并且是 key）。不能时录制直接取消。测试里的窗口
    /// 不显示，换成 true。
    var recorderWindowIsActive: (NSWindow) -> Bool = { $0.isVisible && $0.isKeyWindow }
    /// 刚才按下鼠标取消了哪一行的录制、是哪一次点击（鼠标事件号，按下和松开相同）。
    var shortcutCancellingClick: (command: String?, number: Int)?
    /// 把一个事件（JSON 文本）交给 Rust。
    private var sendEvent: (String) -> Void

    init(json: String, send: @escaping (String) -> Void) {
        sendEvent = send
        update(json: json)
    }

    /// 每次打开都用新的状态和 send：窗口关了只是隐藏，再打开时 Rust 会重新读配置、重新探测。
    func update(json: String, send: @escaping (String) -> Void) {
        sendEvent = send
        update(json: json)
    }

    func update(json: String) {
        sourceJSON = json
        let next = WindowState.decode(json)
        if next != state {
            state = next
        }
        receiveShortcutResult(next.shortcuts?.result)
        dropShortcutDraftIfNotEditable()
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
        let title = state.pages.first { $0.id == "shortcuts" }?.title ?? ""
        for command in state.shortcuts?.commands ?? [] where command.matches(query) {
            results.append(SearchResult(id: "shortcuts/" + command.id, page: "shortcuts", pageTitle: title, title: command.title))
        }
        return results
    }

    var canGoBack: Bool { !backPages.isEmpty }
    var canGoForward: Bool { !forwardPages.isEmpty }

    func goBack() {
        guard let target = backPages.popLast() else { return }
        forwardPages.append(lastPage)
        traverse(to: target)
    }

    func goForward() {
        guard let target = forwardPages.popLast() else { return }
        backPages.append(lastPage)
        traverse(to: target)
    }

    private func traverse(to target: String) {
        traversing = true
        defer { traversing = false }
        page = target
    }

    /// 换到别的页算一次访问：上一页进后退的历史，前进的历史清掉。同一页、nil 不算。
    private func visited() {
        guard let page, page != lastPage else { return }
        if !traversing {
            backPages.append(lastPage)
            forwardPages.removeAll()
        }
        lastPage = page
    }

    /// 点了搜索结果：换到那一页，滚到那一行并高亮。
    func jump(_ result: SearchResult) {
        page = result.page
        // 筛选可能把目标行藏起来。
        if result.page == "shortcuts" { shortcutFilter = .all }
        guard result.id != result.page else { return }
        highlight = result.id
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { [weak self] in
            if self?.highlight == result.id { self?.highlight = nil }
        }
    }

    func send(_ event: [String: Any]) {
        guard
            let data = try? JSONSerialization.data(withJSONObject: event, options: [.sortedKeys]),
            let text = String(data: data, encoding: .utf8)
        else { return }
        sendEvent(text)
    }
}

/// 建设置窗口（不显示）。关掉只是隐藏（isReleasedWhenClosed 为 false），入口留着它，下次打开再用。
/// 窗口回到前面（didBecomeKey）时要发 refresh：配置文件可能在编辑器里改过。这个观察者由入口
/// 自己加，SettingsModel 不是 Sendable，不能被通知的闭包捕获。
@MainActor
func makeSettingsWindow(model: SettingsModel) -> NSWindow {
    let view = DrawnSettingsView(frame: NSRect(x:0, y:0, width:960, height:640))
    let window = DrawnSettingsWindow(contentRect:view.frame,
        styleMask:[.titled, .closable, .resizable, .miniaturizable, .fullSizeContentView],
        backing:.buffered, defer:false)
    window.contentView = view
    window.title = "Settings"
    window.titleVisibility = .hidden
    window.titlebarAppearsTransparent = true
    window.isReleasedWhenClosed = false
    window.minSize = NSSize(width:700, height:480)
    window.center()
    view.connect(model:model)
    view.onFailure = { [weak model] in
        model?.presentAlert(SettingsAlert(title:"Kelp couldn't draw Settings.",
            message:"Close and reopen Settings to retry, or edit the configuration file.",
            confirm:"Open Settings File", cancel:"Cancel")) { confirmed in
                if confirmed { model?.openSettingsFile() }
            }
    }
    return window
}

/// 显示设置窗口，带到前面。第一次显示时位置和大小按 "Settings" 存进 user defaults，下次启动
/// 回到原处；存下的位置不在任何屏幕上（外接屏拔掉了）时 AppKit 读回时会拉回屏幕上（【实测】
/// 2026-10-22，两块屏，存在已经不在的屏上的位置读回后落在现有的屏上）。只建不显示的窗口（测试）
/// 不走这里，不往测试进程的 defaults 里写。
@MainActor
func showSettingsWindow(_ window: NSWindow) {
    if window.frameAutosaveName.isEmpty {
        window.setFrameAutosaveName("Settings")
    }
    window.makeKeyAndOrderFront(nil)
    (window.contentView as? DrawnSettingsView)?.windowBecameVisible()
}

