// 窗口的骨架（侧栏、搜索）和 General、Appearance、Controls 三页。控件都是系统标准组件：用 SDK 26
// 及以上编译、跑在 macOS 26 及以上时自动换成 Liquid Glass 的样子，14–15 上还是原来的样子
// （settings-pages.md §3.1、§3.2）。表单卡片是内容层，不加玻璃。

import AppKit
import CoreText
import SwiftUI

struct SettingsView: View {
    @ObservedObject var model: SettingsModel
    /// "Choose File…" 的面板挂在这个窗口上。
    var window: () -> NSWindow?
    /// 离屏性能测量用；默认不安装观测视图。
    var didLayoutPage: ((String) -> Void)? = nil

    var body: some View {
        NavigationSplitView {
            SettingsSidebar(model: model)
                // 工具栏上不放收起侧栏的按钮：侧栏是在页之间走的唯一入口（还有搜索和 Open Settings
                // File…），收起后只剩后退、前进。要写在列宽前面：写在后面时列宽到不了分栏，侧栏退回
                // 默认的 140 最小宽度，初始只有约 144pt（【实测】隐藏窗口里的 NSSplitViewItem），底部的
                // Open Settings File… 被截断。
                .toolbar(removing: .sidebarToggle)
                .navigationSplitViewColumnWidth(min: 170, ideal: 190, max: 260)
        } detail: {
            SettingsDetailHost(page: model.page ?? "", content: AnyView(detail.background {
                if let didLayoutPage {
                    SettingsLayoutProbe(page: model.page ?? "") { page in
                        if model.page == page { didLayoutPage(page) }
                    }
                }
            }))
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            // 页名在工具栏里（也是窗口标题），内容里不再画大标题。页面各在自己的 NSHostingView
            // 里（页缓存），标题和工具栏只能在这一层设。
            .navigationTitle(title(model.page ?? ""))
            .toolbar {
                ToolbarItemGroup(placement: .navigation) {
                    Button(action: model.goBack) {
                        Label(model.state.labels.back ?? "", systemImage: "chevron.left")
                    }
                    .disabled(!model.canGoBack)
                    .help(model.state.labels.back ?? "")
                    Button(action: model.goForward) {
                        Label(model.state.labels.forward ?? "", systemImage: "chevron.right")
                    }
                    .disabled(!model.canGoForward)
                    .help(model.state.labels.forward ?? "")
                }
            }
        }
        .frame(minWidth: 700, idealWidth: 780, minHeight: 480, idealHeight: 580)
    }

    @ViewBuilder private var detail: some View {
        if model.page == "general" {
            DrawnSettingsPage(model: model)
        } else if model.page == "import" {
            ImportPageView(model: model, window: window)
        } else if model.page == "shortcuts" {
            ShortcutsPage(model: model)
        } else if let page = model.state.pages.first(where: { $0.id == model.page }) {
            FormPage(model: model, page: page)
        } else {
            Color.clear
        }
    }

    private func title(_ id: String) -> String {
        model.state.pages.first(where: { $0.id == id })?.title ?? ""
    }
}

/// 只创建已访问的页；离开的页保留实例，但从原生视图树移除。
/// Form 内的原生控件不必在每次返回时重建，隐藏页也不参与输入、布局和无障碍。
private struct SettingsDetailHost: NSViewRepresentable {
    var page: String
    var content: AnyView
    func makeNSView(context: Context) -> SettingsPageContainer { SettingsPageContainer() }
    func updateNSView(_ view: SettingsPageContainer, context: Context) {
        view.selectPage(page, content: content)
    }
}

final class SettingsPageContainer: NSView {
    private var pages: [String: NSHostingView<AnyView>] = [:]
    private var current: String?
    private var switching = false
    private var pending: (String, AnyView)?

    func selectPage(_ page: String, content: AnyView) {
        // 旧输入框失焦可同步写配置、刷新模型；重入只留最新请求，等本次挂载完成。
        guard !switching else { pending = (page, content); return }
        switching = true
        defer {
            switching = false
            if let (page, content) = pending {
                pending = nil
                selectPage(page, content: content)
            }
        }
        if current == page, let host = pages[page] {
            host.rootView = content
            return
        }
        let old = current.flatMap { pages[$0] }
        current = page
        if let old, let window, belongs(window.firstResponder, to: old) {
            window.makeFirstResponder(nil)
        }
        old?.removeFromSuperview()
        let host: NSHostingView<AnyView>
        if let cached = pages[page] {
            host = cached
            host.rootView = content
        } else {
            host = NSHostingView(rootView: content)
            pages[page] = host
        }
        host.frame = bounds
        host.autoresizingMask = [.width, .height]
        addSubview(host)
        window?.recalculateKeyViewLoop()
    }

    private func belongs(_ responder: NSResponder?, to host: NSView) -> Bool {
        guard let view = responder as? NSView else { return false }
        if view.isDescendant(of: host) { return true }
        // 共享 field editor 的宿主可能在窗口层级，用它正在编辑的控件判断归属。
        if let editor = view as? NSTextView, let control = editor.delegate as? NSView {
            return control.isDescendant(of: host)
        }
        return false
    }
}

/// 页的图标：彩色圆角方块里的白色 SF Symbol，每页一个系统色（深浅色下系统色自己换）。
func settingsIcon(_ page: String) -> (symbol: String, color: NSColor) {
    switch page {
    case "general": return ("gearshape.fill", .systemGray)
    case "appearance": return ("circle.lefthalf.filled", .systemBlue)
    case "controls": return ("computermouse.fill", .systemTeal)
    case "shortcuts": return ("command", .systemIndigo)
    case "import": return ("square.and.arrow.down.fill", .systemGreen)
    default: return ("circle", .systemGray)
    }
}

struct SettingsSidebarIcon: View {
    var page: String

    var body: some View {
        let icon = settingsIcon(page)
        Image(systemName: icon.symbol)
            .font(.system(size: 11, weight: .semibold))
            .foregroundStyle(.white)
            .frame(width: 20, height: 20)
            .background(Color(nsColor: icon.color).gradient,
                in: RoundedRectangle(cornerRadius: 5, style: .continuous))
            .accessibilityHidden(true)
    }
}

struct SettingsSidebar: View {
    @ObservedObject var model: SettingsModel

    var body: some View {
        // 点空白处不会取消选中：总有一页。
        List(selection: Binding(get: { model.page }, set: { if let page = $0 { model.page = page } })) {
            if model.query.trimmingCharacters(in: .whitespaces).isEmpty {
                ForEach(model.state.pages) { page in
                    Label {
                        Text(page.title)
                    } icon: {
                        SettingsSidebarIcon(page: page.id)
                    }
                    .tag(Optional(page.id))
                }
            } else {
                ForEach(model.results) { result in
                    Button {
                        model.jump(result)
                    } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(result.title)
                            if result.id != result.page {
                                Text(result.pageTitle).font(.caption).foregroundStyle(.secondary)
                            }
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                }
            }
        }
        .overlay {
            if !model.query.trimmingCharacters(in: .whitespaces).isEmpty && model.results.isEmpty {
                ContentUnavailableView.search(text: model.query)
            }
        }
        // 占位符用 Rust 给的英文；不给时系统按系统语言写 "搜索"。
        .searchable(
            text: $model.query, placement: .sidebar,
            prompt: model.state.labels.search.map { Text(verbatim: $0) })
        .safeAreaInset(edge: .bottom) {
            Button(model.state.shortcuts?.label("open_file") ?? model.state.import.labels.openSettingsFile,
                action: model.openSettingsFile)
                .frame(maxWidth: .infinity).padding(12)
        }
    }
}

/// 配置文件读不了时，能改的项（带 `key` 的）灰掉。快捷键、说明、"Open Settings File" 和配置文件
/// 的内容无关，不灰。另外 Rust 标了 `disabled` 的、系统里没有 `requires_class` 这个 Objective-C
/// 类的也灰掉：按类名查，不按系统版本号。
func isDisabled(_ item: Item, in state: WindowState) -> Bool {
    if state.problem != nil && item.key != nil { return true }
    if item.disabled == true { return true }
    if let name = item.requiresClass {
        return NSClassFromString(name) == nil
    }
    return false
}

/// 一页设置：每节一张卡片。页名在窗口的工具栏里。
struct FormPage: View {
    @ObservedObject var model: SettingsModel
    var page: Page

    private func disabled(_ item: Item) -> Bool { isDisabled(item, in: model.state) }

    var body: some View {
        ScrollViewReader { proxy in
            Form {
                if model.state.problem != nil || model.state.notice != nil {
                    Section {
                        if let problem = model.state.problem {
                            Label(problem, systemImage: "exclamationmark.triangle")
                                .foregroundStyle(.red)
                                .textSelection(.enabled)
                        }
                        if let notice = model.state.notice {
                            Label(notice, systemImage: "exclamationmark.circle")
                                .foregroundStyle(.red)
                                .textSelection(.enabled)
                        }
                    }
                }
                ForEach(page.sections, id: \.title) { section in
                    Section(section.title) {
                        ForEach(section.items, id: \.title) { item in
                            let id = rowID(page, section, item)
                            ItemRow(model: model, item: item)
                                .disabled(disabled(item))
                                .id(id)
                                .listRowBackground(
                                    model.highlight == id ? Color.accentColor.opacity(0.18) : nil)
                        }
                    }
                }
            }
            .formStyle(.grouped)
            .onChange(of: model.highlight, initial: true) { _, id in
                guard let id else { return }
                withAnimation { proxy.scrollTo(id, anchor: .center) }
            }
        }
    }
}

/// 设置项的名字，下面是说明和（红字的）问题。
struct ItemLabel: View {
    var title: String
    var note: String?
    var problem: String?

    init(_ item: Item, title: String? = nil) {
        self.title = title ?? item.title
        note = item.note
        problem = item.problem
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(title)
            if let note {
                Text(note).font(.caption).foregroundStyle(.secondary)
            }
            if let problem {
                Text(problem).font(.caption).foregroundStyle(.red)
            }
        }
    }
}

struct ItemRow: View {
    @ObservedObject var model: SettingsModel
    var item: Item

    var body: some View {
        switch item.kind {
        case "toggle":
            Toggle(isOn: Binding(
                get: { item.value?.bool ?? false },
                set: { model.set(item.key ?? "", $0) }
            )) { ItemLabel(item) }
            .toggleStyle(.switch)
        case "choice":
            Picker(selection: Binding(
                get: { item.value?.string ?? "" },
                set: { model.set(item.key ?? "", $0) }
            )) {
                ForEach(item.options ?? [], id: \.value) { Text($0.title).tag($0.value) }
            } label: { ItemLabel(item) }
            .pickerStyle(.menu)
        case "number":
            if item.control == "slider" {
                SliderRow(model: model, item: item)
            } else {
                StepperRow(model: model, item: item)
            }
        case "font":
            FontRow(model: model, item: item)
        case "font_list":
            FontListRow(model: model, item: item)
        case "theme":
            ThemeRows(model: model, item: item)
        case "file":
            LabeledContent {
                HStack(spacing: 8) {
                    Text(item.value?.string ?? "")
                        .foregroundStyle(.secondary)
                        .lineLimit(1)
                        .truncationMode(.middle)
                        .textSelection(.enabled)
                    Button(item.button ?? "", action: model.openSettingsFile)
                }
            } label: { ItemLabel(item) }
        case "shortcut":
            LabeledContent(item.title) {
                Text(item.value?.string ?? "").foregroundStyle(.secondary)
            }
        default:
            // "text"：只有一行说明。
            VStack(alignment: .leading, spacing: 2) {
                Text(item.title)
                Text(item.value?.string ?? "").font(.caption).foregroundStyle(.secondary)
            }
        }
    }
}

/// 设置项的数值，在 Rust 给的范围里。
private func clamped(_ item: Item, _ value: Double) -> Double {
    Swift.min(Swift.max(value, item.min ?? value), item.max ?? value)
}

/// 数字框加步进器：回车、失焦、点步进器时发。
struct StepperRow: View {
    @ObservedObject var model: SettingsModel
    var item: Item
    @State private var draft = 0.0
    @FocusState private var focused: Bool

    private var current: Double { item.value?.number ?? 0 }

    var body: some View {
        LabeledContent {
            HStack(spacing: 6) {
                TextField("", value: $draft, format: .number)
                    .labelsHidden()
                    .multilineTextAlignment(.trailing)
                    .frame(width: 56)
                    .focused($focused)
                    .onSubmit(commit)
                if let unit = item.unit, !unit.isEmpty {
                    Text(unit).foregroundStyle(.secondary)
                }
                Stepper("", onIncrement: { step(+1) }, onDecrement: { step(-1) })
                    .labelsHidden()
            }
        } label: { ItemLabel(item) }
        .onAppear { draft = current }
        .onChange(of: item.value) { _, _ in draft = current }
        .onChange(of: focused) { _, now in if !now { commit() } }
    }

    private func step(_ direction: Double) {
        draft = clamped(item, draft + direction * (item.step ?? 1))
        commit()
    }

    private func commit() {
        draft = clamped(item, draft)
        if draft != current { model.set(item.key ?? "", draft) }
    }
}

/// 滑块：拖动时只改显示的数，松手时按步长取整再发。不用 Slider 的 step 参数：步长 0.05、0.1 时
/// 会画出一排密密的刻度。
struct SliderRow: View {
    @ObservedObject var model: SettingsModel
    var item: Item
    @State private var draft = 0.0
    @State private var dragging = false

    private var current: Double { item.value?.number ?? 0 }

    var body: some View {
        LabeledContent {
            HStack(spacing: 8) {
                Slider(value: $draft, in: (item.min ?? 0)...(item.max ?? 1)) { editing in
                    dragging = editing
                    if !editing { commit() }
                }
                .frame(minWidth: 140)
                Text(shown)
                    .monospacedDigit()
                    .foregroundStyle(.secondary)
                    .frame(minWidth: 44, alignment: .trailing)
            }
        } label: { ItemLabel(item) }
        .onAppear { draft = current }
        .onChange(of: item.value) { _, _ in if !dragging { draft = current } }
    }

    private var rounded: Double {
        let step = item.step ?? 0
        let base = item.min ?? 0
        let value = step > 0 ? base + ((draft - base) / step).rounded() * step : draft
        return clamped(item, value)
    }

    private var shown: String {
        String(format: "%.\(item.decimals ?? 1)f", rounded) + (item.unit ?? "")
    }

    private func commit() {
        draft = rounded
        if abs(draft - current) > 1e-9 { model.set(item.key ?? "", draft) }
    }
}

/// 系统里的字体族：等宽的给主字体用，全部给回退字体用。第一次用到时才列，按名字排序。
///
/// 等宽的口径：字体族里只要有一个字重是等宽的就列出来（终端的字体选择器里，有一个等宽字重
/// 就该能选）。原来的写法只看第一个字重。
///
/// 用 CoreText 查：NSFontManager 列字体族、再逐个建 NSFont 看 isFixedPitch，207 个字体族要约
/// 90 ms，CoreText 列全部加按等宽特征查一共约 14 ms，结果相同（settings-pages.md §4.4）。
enum Fonts {
    static let all: [String] = sorted((CTFontManagerCopyAvailableFontFamilyNames() as? [String]) ?? [])

    static let monospaced: [String] = {
        let traits = [kCTFontSymbolicTrait: CTFontSymbolicTraits.traitMonoSpace.rawValue] as CFDictionary
        let descriptor = CTFontDescriptorCreateWithAttributes([kCTFontTraitsAttribute: traits] as CFDictionary)
        let collection = CTFontCollectionCreateWithFontDescriptors([descriptor] as CFArray, nil)
        let found = CTFontCollectionCreateMatchingFontDescriptors(collection) as? [CTFontDescriptor] ?? []
        let families = found.compactMap { CTFontDescriptorCopyAttribute($0, kCTFontFamilyNameAttribute) as? String }
        return sorted(Array(Set(families)))
    }()

    private static func sorted(_ names: [String]) -> [String] {
        names.sorted { $0.localizedStandardCompare($1) == .orderedAscending }
    }
}

struct FontRow: View {
    @ObservedObject var model: SettingsModel
    var item: Item

    var body: some View {
        let current = item.value?.string ?? ""
        // 文件里写的字体不是等宽的、或者没装，也要能显示出来。
        let names = Fonts.monospaced.contains(current) ? Fonts.monospaced : [current] + Fonts.monospaced
        Picker(selection: Binding(get: { current }, set: { model.set(item.key ?? "", $0) })) {
            ForEach(names, id: \.self) { Text($0).tag($0) }
        } label: { ItemLabel(item) }
        .pickerStyle(.menu)
    }
}

struct FontListRow: View {
    @ObservedObject var model: SettingsModel
    var item: Item

    var body: some View {
        let names = item.value?.strings ?? []
        LabeledContent {
            Menu(item.button ?? "") {
                ForEach(Fonts.all.filter { !names.contains($0) }, id: \.self) { name in
                    Button(name) { model.set(item.key ?? "", names + [name]) }
                }
            }
            .fixedSize()
        } label: { ItemLabel(item) }
        ForEach(Array(names.enumerated()), id: \.offset) { index, name in
            HStack {
                Text(name)
                Spacer()
                Button {
                    var rest = names
                    rest.remove(at: index)
                    model.set(item.key ?? "", rest)
                } label: {
                    Image(systemName: "minus.circle")
                }
                .buttonStyle(.borderless)
                .accessibilityLabel(item.labels?.remove ?? "")
                .accessibilityValue(name)
            }
        }
    }
}

/// 主题："Match System Appearance" 开着时两个下拉（浅色、深色），关着时一个。
struct ThemeRows: View {
    @ObservedObject var model: SettingsModel
    var item: Item
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        let sides = item.value?.object
        Toggle(isOn: Binding(get: { sides != nil }, set: follow)) {
            ItemLabel(item, title: item.labels?.follow ?? "")
        }
        .toggleStyle(.switch)
        if let sides {
            picker(item.labels?.light ?? "", selected: sides["light"]?.string) { name in
                model.set("theme", ["light": name, "dark": sides["dark"]?.string ?? ""])
            }
            picker(item.labels?.dark ?? "", selected: sides["dark"]?.string) { name in
                model.set("theme", ["light": sides["light"]?.string ?? "", "dark": name])
            }
        } else {
            picker(item.title, selected: item.value?.string) { model.set("theme", $0) }
        }
    }

    /// 打开时写 Rust 给的 `system`；关掉时留下现在看到的那一边。
    private func follow(_ on: Bool) {
        if on {
            let system = item.system?.object?.compactMapValues(\.string) ?? [:]
            model.set("theme", system)
        } else if let sides = item.value?.object {
            let shown = scheme == .dark ? sides["dark"] : sides["light"]
            model.set("theme", shown?.string ?? "")
        }
    }

    private func picker(_ title: String, selected: String?, pick: @escaping (String) -> Void) -> some View {
        let themes = item.themes ?? []
        let current = selected ?? ""
        return Picker(selection: Binding(get: { current }, set: pick)) {
            // 文件里写的是路径、或者主题不在列表里时也要显示出来。
            if !themes.contains(where: { $0.name == current }) {
                Text(current).tag(current)
            }
            ForEach(themes, id: \.name) { theme in
                Label {
                    Text(theme.name)
                } icon: {
                    Image(nsImage: swatch(theme))
                }
                .tag(theme.name)
            }
        } label: {
            Text(title)
        }
        .pickerStyle(.menu)
    }
}

/// 主题的色块：背景上一排调色板的颜色。画成 NSImage，菜单里才显示得出来（菜单项只认文字和图片）。
private func swatch(_ theme: Item.ThemeInfo) -> NSImage {
    let size = NSSize(width: 30, height: 14)
    return NSImage(size: size, flipped: false) { rect in
        let shape = NSBezierPath(roundedRect: rect.insetBy(dx: 0.5, dy: 0.5), xRadius: 3, yRadius: 3)
        color(theme.background).setFill()
        shape.fill()
        let width = (rect.width - 6) / CGFloat(Swift.max(theme.palette.count, 1))
        for (index, hex) in theme.palette.enumerated() {
            color(hex).setFill()
            NSRect(x: 3 + CGFloat(index) * width, y: 4, width: width, height: rect.height - 8).fill()
        }
        NSColor.separatorColor.setStroke()
        shape.stroke()
        return true
    }
}

/// "#rrggbb"。
private func color(_ hex: String) -> NSColor {
    let value = UInt32(hex.dropFirst(), radix: 16) ?? 0
    return NSColor(
        srgbRed: CGFloat((value >> 16) & 0xff) / 255,
        green: CGFloat((value >> 8) & 0xff) / 255,
        blue: CGFloat(value & 0xff) / 255,
        alpha: 1)
}

/// 在 SwiftUI 已提交目标页之后，从实际 NSView 布局回调报告身份。
private struct SettingsLayoutProbe: NSViewRepresentable {
    var page: String
    var callback: (String) -> Void
    func makeNSView(context: Context) -> Probe { Probe() }
    func updateNSView(_ view: Probe, context: Context) {
        view.page = page
        view.callback = callback
        view.needsLayout = true
    }
    final class Probe: NSView {
        var page = ""
        var callback: (String) -> Void = { _ in }
        override func layout() {
            super.layout()
            callback(page)
        }
    }
}
