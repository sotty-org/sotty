// 设置窗口（docs/design/settings-window.md）。Rust 经 C ABI 调进来，见 src/lib.rs。
//
// 这里只负责画：显示什么由 Rust 决定（kelp-appcore 的 settings 模块），整页的状态编成 JSON 交过来
// （kelp_settings_open、kelp_settings_update）；按钮之类的操作编成 JSON 事件经回调发回去，Rust
// 处理完再调 kelp_settings_update。给用户看的文案都在 Rust 一侧写好，这里不拼字符串。
//
// 字符串的内存：两个方向都是"调用方拥有，只在这次调用里有效"。
// - Rust → Swift：`json` 是 Rust 的 CString，调用返回前 Swift 用 String(cString:) 拷一份；
// - Swift → Rust：回调的参数来自 withCString，只在回调期间有效，Rust 在回调里拷一份。
// 所以谁也不用释放对方分配的内存。

import AppKit
import SwiftUI
import UniformTypeIdentifiers

/// Rust 给的回调，参数是一段 JSON（UTF-8，NUL 结尾）。
public typealias KelpSettingsCallback = @convention(c) (UnsafePointer<CChar>) -> Void

/// Rust 交过来的整页状态。字段名是 snake_case，解码时转换。
struct PageState: Codable, Equatable {
    struct SourceRow: Codable, Equatable {
        var name: String
        var detail: String
        var enabled: Bool
        var selected: Bool
        var choose: Bool
    }

    struct Row: Codable, Equatable {
        var label: String
        var value: String?
        var note: String?
    }

    struct Section: Codable, Equatable {
        var title: String
        var style: String
        var rows: [Row]
    }

    struct PreviewState: Codable, Equatable {
        var error: String?
        var sections: [Section]?
        var readFrom: [String]?
        var files: [String]?
        var notice: String?
        var summary: String?
    }

    struct Status: Codable, Equatable {
        var error: Bool
        var text: String
        var reveal: String?
    }

    var sources: [SourceRow] = []
    var preview: PreviewState?
    var canImport = false
    var status: Status?

    static func decode(_ json: String) -> PageState {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return (try? decoder.decode(PageState.self, from: Data(json.utf8))) ?? PageState()
    }
}

final class SettingsModel: ObservableObject {
    @Published var state = PageState()
    private var callback: KelpSettingsCallback

    init(json: String, callback: @escaping KelpSettingsCallback) {
        self.callback = callback
        update(json: json, callback: callback)
    }

    /// 每次 open 都用新的状态和回调：窗口关了只是隐藏，再打开时 Rust 会重新探测。
    func update(json: String, callback: @escaping KelpSettingsCallback) {
        self.callback = callback
        update(json: json)
    }

    func update(json: String) {
        let next = PageState.decode(json)
        if next != state {
            state = next
        }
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

    /// "Open settings file" 按钮。
    func openSettingsFile() {
        send(["action": "open_settings_file"])
    }

    func reveal() {
        guard let path = state.status?.reveal else { return }
        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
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
    /// "Choose file…" 的面板挂在这个窗口上。
    var window: () -> NSWindow?

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: 12) {
                Text("Import from another terminal").font(.headline)
                Text("Pick a source to see what would change. Nothing is written until you click Import.")
                    .foregroundStyle(.secondary)
                SourceList(model: model, choose: chooseFile)
            }
            .padding(20)
            Divider()
            ScrollView {
                PreviewView(preview: model.state.preview)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .padding(20)
            }
            Divider()
            footer.padding(.horizontal, 20).padding(.vertical, 14)
        }
        .frame(minWidth: 560, idealWidth: 620, minHeight: 460, idealHeight: 560)
    }

    private var footer: some View {
        VStack(alignment: .leading, spacing: 10) {
            if let status = model.state.status {
                HStack(alignment: .firstTextBaseline, spacing: 12) {
                    Text(status.text)
                        .foregroundStyle(status.error ? Color.red : Color.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                    Spacer()
                    if status.reveal != nil {
                        Button("Show in Finder", action: model.reveal)
                    }
                }
            }
            HStack(spacing: 12) {
                Button("Open settings file", action: model.openSettingsFile)
                Spacer()
                Button("Import", action: model.importNow)
                    .keyboardShortcut(.defaultAction)
                    .disabled(!model.state.canImport)
            }
        }
    }

    private func chooseFile() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = true
        panel.canChooseDirectories = false
        panel.allowsMultipleSelection = false
        if let type = UTType(filenameExtension: "itermcolors") {
            panel.allowedContentTypes = [type]
        }
        let done: (NSApplication.ModalResponse) -> Void = { response in
            if response == .OK, let url = panel.url {
                model.chooseFile(url.path)
            }
        }
        if let window = window() {
            panel.beginSheetModal(for: window, completionHandler: done)
        } else {
            done(panel.runModal())
        }
    }
}

struct SourceList: View {
    @ObservedObject var model: SettingsModel
    var choose: () -> Void

    var body: some View {
        VStack(spacing: 0) {
            ForEach(Array(model.state.sources.enumerated()), id: \.offset) { index, source in
                if index > 0 { Divider() }
                HStack(spacing: 10) {
                    // 选来源的部分合成一个辅助功能元素；"Choose file…" 放在它外面，VoiceOver 才能
                    // 单独按到。
                    HStack(spacing: 10) {
                        Image(systemName: source.selected ? "largecircle.fill.circle" : "circle")
                            .foregroundStyle(source.enabled ? Color.accentColor : Color.secondary)
                            .accessibilityHidden(true)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(source.name)
                            Text(source.detail)
                                .font(.callout)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                        Spacer(minLength: 0)
                    }
                    .contentShape(Rectangle())
                    .onTapGesture {
                        if source.enabled { model.select(index) }
                    }
                    .accessibilityElement(children: .combine)
                    .accessibilityAddTraits(source.selected ? [.isButton, .isSelected] : .isButton)
                    .accessibilityAction { if source.enabled { model.select(index) } }
                    if source.choose {
                        Button("Choose file…", action: choose)
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .opacity(source.enabled || source.choose ? 1 : 0.5)
            }
        }
        .background(RoundedRectangle(cornerRadius: 8).fill(Color(nsColor: .controlBackgroundColor)))
        .overlay(RoundedRectangle(cornerRadius: 8).stroke(Color(nsColor: .separatorColor)))
    }
}

struct PreviewView: View {
    var preview: PageState.PreviewState?

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            if let preview {
                if let error = preview.error {
                    Text(error).foregroundStyle(.red)
                }
                if let notice = preview.notice {
                    Text(notice).foregroundStyle(.red)
                }
                if let summary = preview.summary {
                    Text(summary).foregroundStyle(.secondary)
                }
                ForEach(Array((preview.sections ?? []).enumerated()), id: \.offset) { _, section in
                    if !section.rows.isEmpty {
                        SectionView(section: section)
                    }
                }
                FileList(title: "Read from", files: preview.readFrom ?? [])
                FileList(title: "Files to write", files: preview.files ?? [])
            } else {
                Text("No source selected.").foregroundStyle(.secondary)
            }
        }
    }
}

/// 一组路径，空的不显示。
struct FileList: View {
    var title: String
    var files: [String]

    var body: some View {
        if !files.isEmpty {
            VStack(alignment: .leading, spacing: 4) {
                Text(title).font(.subheadline.weight(.semibold))
                ForEach(files, id: \.self) { Text($0).font(.callout.monospaced()).textSelection(.enabled) }
            }
        }
    }
}

struct SectionView: View {
    var section: PageState.Section

    private var color: Color {
        switch section.style {
        case "imported": return .green
        case "approximate": return .orange
        default: return .secondary
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack(spacing: 6) {
                Circle().fill(color).frame(width: 8, height: 8).accessibilityHidden(true)
                Text("\(section.title) (\(section.rows.count))").font(.subheadline.weight(.semibold))
            }
            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 16, verticalSpacing: 4) {
                ForEach(Array(section.rows.enumerated()), id: \.offset) { _, row in
                    GridRow {
                        Text(row.label).font(.callout.monospaced())
                        VStack(alignment: .leading, spacing: 2) {
                            if let value = row.value {
                                Text(value).font(.callout.monospaced())
                            }
                            if let note = row.note {
                                Text(note).font(.callout).foregroundStyle(.secondary)
                            }
                        }
                    }
                }
            }
            .textSelection(.enabled)
        }
    }
}

@MainActor private var settingsWindow: NSWindow?
@MainActor private var settingsModel: SettingsModel?

/// 打开设置窗口；已经开着时带到前面。`json` 是整页的状态。`show` 为 false 时只建好窗口、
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
            window.styleMask = [.titled, .closable, .resizable]
            window.isReleasedWhenClosed = false
            window.center()
            settingsWindow = window
        }
        if show {
            settingsWindow?.makeKeyAndOrderFront(nil)
        }
    }
}

/// 换成新的整页状态（Rust 处理完一个事件之后调）。窗口还没建时什么也不做。必须在主线程上调。
@_cdecl("kelp_settings_update")
public func kelpSettingsUpdate(_ json: UnsafePointer<CChar>) {
    let text = String(cString: json)
    MainActor.assumeIsolated {
        settingsModel?.update(json: text)
    }
}

#if KELP_TEST_HOOKS
/// 测试用（只在非 release 构建里有）。SwiftUI 的按钮是自己画的（不是 NSButton），窗口不显示时
/// 辅助功能树也是空的，进程内按不到，所以直接调按钮背后的方法；按钮本身留给手动验证。
///
/// 排好窗口的内容，把内容的大小写进 `width`、`height`；再按 `action` 调对应的方法（`arg` 是
/// select 的序号或 choose_file 的路径，空字符串表示只排版）。窗口要先用 kelp_settings_open 建好，
/// 否则返回 false。必须在主线程上调。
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
        view.layoutSubtreeIfNeeded()
        width.pointee = Double(view.fittingSize.width)
        height.pointee = Double(view.fittingSize.height)
        switch action {
        case "select": model.select(Int(arg) ?? -1)
        case "choose_file": model.chooseFile(arg)
        case "import": model.importNow()
        case "open_settings_file": model.openSettingsFile()
        default: break
        }
        return true
    }
}

/// 测试用：Swift 解码出来的状态再编成 JSON（snake_case），写进 `buffer`（NUL 结尾），返回需要
/// 的字节数（不含 NUL）。比 `capacity` 大时什么也不写。用来确认两边对 JSON 的理解一致。
@_cdecl("kelp_settings_test_state")
public func kelpSettingsTestState(_ buffer: UnsafeMutablePointer<CChar>, _ capacity: Int) -> Int {
    MainActor.assumeIsolated {
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        encoder.outputFormatting = [.sortedKeys]
        guard
            let state = settingsModel?.state,
            let data = try? encoder.encode(state)
        else { return 0 }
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
