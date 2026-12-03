// 设置数据契约、配置动作和正式自绘窗口的隐藏布局测试。
// fixture 由 sotty-appcore 生成；导航/布局验证走 Rust 自绘接口，旧模型辅助方法仍独立验证。
// 测试只建隐藏窗口，绝不显示窗口或注入系统输入。

import AppKit
import SwiftUI
import XCTest

@testable import SottyShell

@MainActor
final class SettingsUITests: XCTestCase {
    var model: SettingsModel!
    var window: NSWindow!
    /// 控件发出的事件（JSON 文本）。
    var events: [String] = []

    /// sotty-appcore 生成的整窗状态：全是默认值；侧栏、文件里不能用的值、用户的主题、被拒绝的修改；
    /// 语法错误；没有配置路径。
    static let views = fixture("settings-views.json")
    /// Import 页的状态：导入前、导入后、配置有语法错误、没找到来源、没有配置目录。
    static let imports = fixture("import-views.json")

    /// 仓库里 fixture 所在的目录：从这个文件往上找到仓库根（有 Cargo.toml 和 macos/ 的那一层）。
    static let fixtureDir = "crates/sotty-appcore/tests/fixtures"

    static func fixture(_ name: String) -> [JSONValue] {
        var dir = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
        let files = FileManager.default
        while dir.path != "/",
            !(files.fileExists(atPath: dir.appendingPathComponent("Cargo.toml").path)
                && files.fileExists(atPath: dir.appendingPathComponent("macos").path))
        {
            dir.deleteLastPathComponent()
        }
        let url = dir.appendingPathComponent(fixtureDir).appendingPathComponent(name)
        guard let data = try? Data(contentsOf: url),
            case .array(let items) = try? JSONDecoder().decode(JSONValue.self, from: data)
        else {
            XCTFail("can't read \(url.path)")
            return []
        }
        return items
    }

    /// 整窗状态换上一份 Import 页的状态。
    static func withImport(_ view: JSONValue, _ page: JSONValue) -> JSONValue {
        guard var object = view.object else { return view }
        object["import"] = page
        return .object(object)
    }

    static func text(_ value: JSONValue) -> String {
        String(decoding: (try? JSONEncoder().encode(value)) ?? Data(), as: UTF8.self)
    }

    var before: JSONValue { Self.withImport(Self.views[0], Self.imports[0]) }
    var after: JSONValue { Self.withImport(Self.views[0], Self.imports[1]) }

    override func setUp() async throws {
        NSApplication.shared.setActivationPolicy(.prohibited)
        XCTAssertEqual(Self.views.count, 4)
        XCTAssertEqual(Self.imports.count, 5)
        events = []
        model = SettingsModel(json: Self.text(before), send: { [unowned self] in events.append($0) })
        window = makeSettingsWindow(model: model)
    }

    override func tearDown() async throws {
        // 只能事后发现：窗口要是真的显示出来，这时已经显示过了（抢过焦点），这条挡不住，只让用例失败、
        // 好找到是谁。不显示靠的是 makeSettingsWindow 只建不显示。
        XCTAssertTrue(NSApp.windows.allSatisfy { !$0.isVisible }, "a window became visible")
        window.close()
        window = nil
        model = nil
    }

    // MARK: 比较

    /// 去掉值为 null 的字段：Swift 编码时省略空的可选字段，Rust 写的是 null。数在 JSONValue 里都是
    /// Double（Rust 写 13.0，Swift 写 13）。
    static func normalized(_ value: JSONValue) -> JSONValue {
        switch value {
        case .object(let map):
            return .object(map.filter { $0.value != .null }.mapValues(normalized))
        case .array(let items):
            return .array(items.map(normalized))
        default:
            return value
        }
    }

    /// Swift 解码出来的状态再编成 JSON（snake_case），和交给它的逐项相同。
    func assertSwiftSees(_ view: JSONValue, file: StaticString = #filePath, line: UInt = #line) {
        let encoder = JSONEncoder()
        encoder.keyEncodingStrategy = .convertToSnakeCase
        guard let data = try? encoder.encode(model.state),
            let seen = try? JSONDecoder().decode(JSONValue.self, from: data)
        else {
            XCTFail("can't encode the state", file: file, line: line)
            return
        }
        XCTAssertEqual(Self.normalized(seen), Self.normalized(view), file: file, line: line)
    }

    /// 出现过的字段（`.a.b`，数组不算一层）分成两份：所有的，和至少有一次值不是 null 的。
    static func fields(_ value: JSONValue, _ path: String, _ all: inout Set<String>, _ set: inout Set<String>) {
        switch value {
        case .object(let map):
            for (key, item) in map {
                let path = "\(path).\(key)"
                all.insert(path)
                if item != .null { set.insert(path) }
                fields(item, path, &all, &set)
            }
        case .array(let items):
            for item in items { fields(item, path, &all, &set) }
        default:
            break
        }
    }

    /// 比较前去掉了 null，一直是 null 的字段改了名也比不出来：fixture 里每个字段都要至少有一次值。
    func testEveryFixtureFieldIsSetSomewhere() {
        for (views, skip) in [(Self.views, ".import"), (Self.imports, "")] {
            var all = Set<String>(), set = Set<String>()
            Self.fields(.array(views), "", &all, &set)
            let never = all.subtracting(set).filter { skip.isEmpty || !$0.hasPrefix(skip) }.sorted()
            XCTAssertEqual(never, [], "always null in the fixture")
        }
    }

    // MARK: 灰掉的行

    /// 按 SettingsPages.swift 的 isDisabled 的规则，这份状态里该灰掉的行（`页/节/项`）。照 JSON 另算
    /// 一遍，不调 isDisabled。结构上的字段（pages、页的 id 和 sections、节的 title 和 items、项的 title）
    /// 缺了就失败，不当成空的；problem 和项的 key、disabled、requires_class 本来就可以不写（Swift 侧
    /// 都是可选的）。
    static func disabledRows(_ view: JSONValue, file: StaticString = #filePath, line: UInt = #line) throws
        -> [String]
    {
        func field(_ object: [String: JSONValue], _ name: String) throws -> JSONValue {
            try XCTUnwrap(object[name], "missing \(name) in \(object.keys.sorted())", file: file, line: line)
        }
        func object(_ value: JSONValue) throws -> [String: JSONValue] {
            try XCTUnwrap(value.object, "not an object: \(value)", file: file, line: line)
        }
        func array(_ object: [String: JSONValue], _ name: String) throws -> [JSONValue] {
            try XCTUnwrap(field(object, name).array, "\(name) is not an array", file: file, line: line)
        }
        func string(_ object: [String: JSONValue], _ name: String) throws -> String {
            try XCTUnwrap(field(object, name).string, "\(name) is not a string", file: file, line: line)
        }
        let view = try object(view)
        let problem = view["problem"].map { $0 != .null } ?? false
        var rows: [String] = []
        for page in try array(view, "pages") {
            let page = try object(page)
            for section in try array(page, "sections") {
                let section = try object(section)
                for item in try array(section, "items") {
                    let item = try object(item)
                    let hasKey = item["key"].map { $0 != .null } ?? false
                    let off =
                        (problem && hasKey) || item["disabled"] == .bool(true)
                        || (item["requires_class"]?.string.map { NSClassFromString($0) == nil } ?? false)
                    if off {
                        rows.append("\(try string(page, "id"))/\(try string(section, "title"))/\(try string(item, "title"))")
                    }
                }
            }
        }
        return rows
    }

    /// Swift 这边灰掉的行。
    var disabled: [String] {
        model.state.pages.flatMap { page in
            page.sections.flatMap { section in
                section.items.filter { isDisabled($0, in: model.state) }.map { rowID(page, section, $0) }
            }
        }
    }

    // MARK: 排版

    /// 正式窗口由 Rust 导航；在隐藏窗口中检查实际根视图与每页 AX 标题。
    func layOutEveryPage(file: StaticString = #filePath, line: UInt = #line) {
        guard let view = window.contentView as? DrawnSettingsView else {
            return XCTFail("missing drawn settings root",file:file,line:line)
        }
        view.updateFromModel()
        for page in ["general", "appearance", "controls", "shortcuts", "import", "general"] {
            view.input(["type":"navigate", "page":page])
            view.layoutSubtreeIfNeeded()
            let size = view.bounds.size
            XCTAssertTrue(size.width >= 700 && size.height >= 480, "\(page): \(size)", file:file,line:line)
            let nodes = view.accessibilityChildren() as? [SettingsAccessibilityElement] ?? []
            let expected = model.state.pages.first { $0.id == page }?.title ?? "Settings"
            XCTAssertEqual(nodes.first { $0.id == "page-title" }?.accessibilityLabel(),expected,file:file,line:line)
            XCTAssertEqual(view.renderedFrames,0,file:file,line:line)
        }
    }

    func testFirstOpen() throws {
        let view = try XCTUnwrap(window.contentView as? DrawnSettingsView)
        XCTAssertEqual(window.minSize,NSSize(width:700,height:480))
        XCTAssertNil(window.toolbar)
        let nodes = try XCTUnwrap(view.accessibilityChildren() as? [SettingsAccessibilityElement])
        XCTAssertEqual(nodes.first { $0.id == "nav/general" }?.accessibilityValue() as? Bool,true)
        assertSwiftSees(before)
        XCTAssertTrue(disabled.contains("appearance/Window/Blur Background"), "\(disabled)")
        layOutEveryPage()
    }

    // MARK: 事件

    /// 每个控件背后的方法发出的事件：键排好序，和 Rust 那边解析的一样。
    func testControlsSendEvents() {
        model.select(1)
        model.chooseFile("/tmp/Some Preset.itermcolors")
        model.importNow()
        model.openSettingsFile()
        model.refresh()
        model.set("font.size", 14)
        model.set("cursor.blink", false)
        model.set("theme", ["light": "Sotty Light", "dark": "Sotty Dark"])
        model.set("font.fallback", ["Menlo"])
        XCTAssertEqual(
            events,
            [
                #"{"action":"select","index":1}"#,
                #"{"action":"choose_file","path":"\/tmp\/Some Preset.itermcolors"}"#,
                #"{"action":"import"}"#,
                #"{"action":"open_settings_file"}"#,
                #"{"action":"refresh"}"#,
                #"{"action":"set","key":"font.size","value":14}"#,
                #"{"action":"set","key":"cursor.blink","value":false}"#,
                #"{"action":"set","key":"theme","value":{"dark":"Sotty Dark","light":"Sotty Light"}}"#,
                #"{"action":"set","key":"font.fallback","value":["Menlo"]}"#,
            ])
    }

    // MARK: 搜索

    /// 设置项的名字、快捷键、页名都搜得到，不分大小写；点结果换页并高亮那一行。搜索不发事件。
    func testSearchAndJump() throws {
        model.query = "size"
        XCTAssertEqual(model.results.first?.id, "appearance/Font/Size")
        XCTAssertTrue(model.results.map(\.id).contains("shortcuts/increase_font_size"), "\(model.results)")
        model.query = "⌘C"
        XCTAssertEqual(model.results.map(\.id), ["shortcuts/copy"])
        model.query = "copy on"
        XCTAssertEqual(model.results.map(\.id), ["controls/Selection/Copy on Select"])
        model.query = "IMPORT"
        XCTAssertEqual(model.results.first?.id, "import")
        model.query = "no such setting"
        XCTAssertEqual(model.results, [])
        model.query = "contrast"
        let result = try XCTUnwrap(model.results.first { $0.id == "appearance/Text/Minimum Contrast" })
        model.jump(result)
        XCTAssertEqual(model.page, "appearance")
        XCTAssertEqual(model.highlight, "appearance/Text/Minimum Contrast")
        model.query = ""
        XCTAssertEqual(model.results, [])
        XCTAssertEqual(events, [], "search sent events")
    }

    // MARK: 侧栏

    /// 第一次打开使用独立窗口建议尺寸，侧栏沿用终端 220 pt 设计原语。
    func testSidebarStartsAtItsIdealWidth() throws {
        let content = try XCTUnwrap(window.contentView as? DrawnSettingsView)
        content.layoutSubtreeIfNeeded()
        XCTAssertEqual(content.bounds.size,NSSize(width:960,height:640))
        let nodes = try XCTUnwrap(content.accessibilityChildren() as? [SettingsAccessibilityElement])
        let nav = try XCTUnwrap(nodes.first { $0.id == "nav/general" })
        XCTAssertEqual(nav.rect.width + 12,220)
        XCTAssertEqual(nodes.first { $0.id == "search" }?.accessibilityLabel(),"Search Settings")
        // 只在 Group Tabs 子菜单里看得懂的标题，在列表和搜索结果里写全了。
        model.query = "group tabs"
        XCTAssertEqual(
            model.results.map(\.title),
            ["Don't Group Tabs", "Group Tabs by Status", "Group Tabs by Project"])
    }

    // MARK: 后退、前进

    /// 点侧栏、点搜索结果都算一次访问；后退、前进按历史走，新的访问清掉前进的历史；同一页、
    /// 侧栏给的 nil 不算。按钮的名字来自 Rust。
    func testBackAndForwardFollowTheVisitHistory() throws {
        XCTAssertEqual(model.state.labels.back, "Back")
        XCTAssertEqual(model.state.labels.forward, "Forward")
        XCTAssertFalse(model.canGoBack)
        XCTAssertFalse(model.canGoForward)
        model.page = "appearance"
        model.page = "appearance"
        model.page = nil
        model.page = "controls"
        XCTAssertEqual(model.backPages, ["general", "appearance"])
        model.query = "copy on"
        model.jump(try XCTUnwrap(model.results.first))
        XCTAssertEqual(model.page, "controls", "a result on the same page is not a new visit")
        model.query = "import"
        model.jump(try XCTUnwrap(model.results.first { $0.id == "import" }))
        XCTAssertEqual(model.backPages, ["general", "appearance", "controls"])
        model.goBack()
        model.goBack()
        XCTAssertEqual(model.page, "appearance")
        XCTAssertTrue(model.canGoForward)
        model.goForward()
        XCTAssertEqual(model.page, "controls")
        XCTAssertEqual(model.forwardPages, ["import"])
        model.page = "shortcuts"
        XCTAssertFalse(model.canGoForward, "a new visit drops the forward history")
        model.goForward()
        XCTAssertEqual(model.page, "shortcuts")
        model.goBack()
        model.goBack()
        model.goBack()
        XCTAssertEqual(model.page, "general")
        XCTAssertFalse(model.canGoBack)
        model.goBack()
        XCTAssertEqual(model.page, "general")
        XCTAssertEqual(events, [], "navigation sends no events")
        // 旧的状态里没有按钮的名字：解得开，名字是 nil。
        var old = try XCTUnwrap(before.object)
        old["labels"] = .object(["open_failed": .string("x"), "ok": .string("OK")])
        model.update(json: Self.text(.object(old)))
        XCTAssertEqual(model.state.labels.ok, "OK")
        XCTAssertNil(model.state.labels.back)
    }

    // MARK: 换状态

    /// Rust 处理完以后换成新的状态：导入后有状态行。
    func testAnUpdateReplacesTheState() {
        model.update(json: Self.text(after))
        assertSwiftSees(after)
        XCTAssertNotNil(model.state.import.status)
        layOutEveryPage()
    }

    /// 在 send 里同步换状态（Rust 在处理事件时就给新的状态）：不死锁，换上的是新的。
    func testAnUpdateInsideSend() {
        let after = Self.text(after)
        model.update(json: Self.text(before)) { [unowned self] event in
            events.append(event)
            model.update(json: after)
        }
        assertSwiftSees(before)
        model.importNow()
        XCTAssertEqual(events, [#"{"action":"import"}"#])
        assertSwiftSees(self.after)
    }

    /// 再开一次：用同一个模型，send 换成新的，状态也用新的。
    func testReopeningUsesTheNewSend() {
        model.update(json: Self.text(after))
        var second: [String] = []
        model.update(json: Self.text(before)) { second.append($0) }
        assertSwiftSees(before)
        model.openSettingsFile()
        XCTAssertEqual(second, [#"{"action":"open_settings_file"}"#])
        XCTAssertEqual(events, [])
    }

    /// 其余每一份状态：解码一致，灰掉的行和规则算的一样，每页都排得出来。
    func testEveryFixture() throws {
        for (i, view) in Self.views.enumerated() {
            for (j, page) in Self.imports.enumerated() {
                let view = Self.withImport(view, page)
                model.update(json: Self.text(view))
                assertSwiftSees(view)
                XCTAssertEqual(disabled, try Self.disabledRows(view), "view \(i) import \(j)")
            }
            layOutEveryPage()
        }
        // 有语法错误的那一份：带 key 的项都灰掉，确认规则真的灰掉了东西。
        XCTAssertFalse(try Self.disabledRows(Self.views[2]).isEmpty)
    }

    /// 按类名灰掉：有这个类时可点，没有时灰掉。Rust 现在没有项设 requires_class（玻璃侧栏
    /// 2026-10-25 删了），机制留着，借 Blur Background 这一项测。
    func testRowsNeedingAClass() throws {
        for (name, off) in [("NSObject", false), ("SottyNoSuchClass", true)] {
            let view = Self.withItem(before, key: "window.background_blur") { item in
                item["requires_class"] = .string(name)
                item["disabled"] = .null
            }
            model.update(json: Self.text(view))
            let rows = try Self.disabledRows(view)
            XCTAssertEqual(rows.contains("appearance/Window/Blur Background"), off, "\(name): \(rows)")
            XCTAssertEqual(disabled, rows, name)
        }
    }

    /// 改 key 为 key 的那一项。
    static func withItem(
        _ view: JSONValue, key: String, _ change: (inout [String: JSONValue]) -> Void
    ) -> JSONValue {
        func walk(_ value: JSONValue) -> JSONValue {
            switch value {
            case .object(var map):
                if map["key"] == .string(key), map["title"] != nil {
                    change(&map)
                    return .object(map)
                }
                return .object(map.mapValues(walk))
            case .array(let items):
                return .array(items.map(walk))
            default:
                return value
            }
        }
        return walk(view)
    }

    /// 解不开的 JSON 不崩，当成空窗口（原因写进系统日志）；每页照样排得出来。
    func testJSONThatDoesNotDecodeEmptiesTheWindow() throws {
        model.update(json: "not json")
        let labels = "title intro choose_file no_source read_from files reveal open_settings_file import"
            .split(separator: " ").map { "\"\($0)\":\"\"" }.joined(separator: ",")
        let empty = try JSONDecoder().decode(
            JSONValue.self,
            from: Data(
                #"{"import":{"can_import":false,"labels":{\#(labels)},"sources":[]},"labels":{"open_failed":"","ok":""},"pages":[]}"#
                    .utf8))
        assertSwiftSees(empty)
        layOutEveryPage()
    }
}

extension JSONValue {
    fileprivate var array: [JSONValue]? {
        if case .array(let v) = self { return v }
        return nil
    }
}
