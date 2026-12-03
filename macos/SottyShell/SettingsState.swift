// Rust 交过来的整窗状态（sotty-appcore 的 `SettingsWindow::view`）。字段名是 snake_case，解码时
// 转换。这里只描述形状，不做校验：范围、取值、文案都由 Rust 给。

import Foundation

/// 任意 JSON 值。设置项的 `value` 可以是 bool、数、字符串、字符串数组，或者主题的
/// `{light, dark}`。
enum JSONValue: Codable, Equatable {
    case null
    case bool(Bool)
    case number(Double)
    case string(String)
    case array([JSONValue])
    case object([String: JSONValue])

    init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        // JSONDecoder 不会把 1 当成 true，也不会把 true 当成 1，所以先试 Bool 没问题。
        if c.decodeNil() {
            self = .null
        } else if let v = try? c.decode(Bool.self) {
            self = .bool(v)
        } else if let v = try? c.decode(Double.self) {
            self = .number(v)
        } else if let v = try? c.decode(String.self) {
            self = .string(v)
        } else if let v = try? c.decode([JSONValue].self) {
            self = .array(v)
        } else {
            self = .object(try c.decode([String: JSONValue].self))
        }
    }

    func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        switch self {
        case .null: try c.encodeNil()
        case .bool(let v): try c.encode(v)
        case .number(let v): try c.encode(v)
        case .string(let v): try c.encode(v)
        case .array(let v): try c.encode(v)
        case .object(let v): try c.encode(v)
        }
    }

    var bool: Bool? {
        if case .bool(let v) = self { return v }
        return nil
    }

    var number: Double? {
        if case .number(let v) = self { return v }
        return nil
    }

    var string: String? {
        if case .string(let v) = self { return v }
        return nil
    }

    var strings: [String]? {
        if case .array(let v) = self { return v.compactMap(\.string) }
        return nil
    }

    var object: [String: JSONValue]? {
        if case .object(let v) = self { return v }
        return nil
    }
}

struct WindowState: Codable, Equatable {
    /// Settings 窗口自己弹的提示框的文案。
    struct Labels: Codable, Equatable {
        /// 打不开配置文件时的标题（整句）。
        var openFailed = ""
        var ok = ""
        /// 工具栏后退、前进按钮的名字，侧栏搜索框的占位符。旧的状态里没有。
        var back: String?
        var forward: String?
        var search: String?
    }

    /// 配置文件读不了、有语法错误：能改的项（带 `key` 的）灰掉。
    var problem: String?
    /// 上一次改设置没成功的原因。
    var notice: String?
    var shortcuts: ShortcutsState?
    var pages: [Page] = []
    var `import` = ImportState()
    var labels = Labels()
    /// 当前终端主题推导出的窗口配色；Rust 自绘用，Swift 只负责原样保留。
    var chrome: JSONValue?

    /// 解不开时（两边的形状对不上，是 bug）窗口是空的，原因写进系统日志。
    static func decode(_ json: String) -> WindowState {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        do {
            return try decoder.decode(WindowState.self, from: Data(json.utf8))
        } catch {
            NSLog("Sotty settings window: can't decode the state from Rust: %@", "\(error)")
            return WindowState()
        }
    }
}

struct Page: Codable, Equatable, Identifiable {
    var id: String
    var title: String
    var sections: [PageSection]
}

struct PageSection: Codable, Equatable {
    var title: String
    var items: [Item]
}

/// 一个设置项。`kind` 决定怎么画，见 sotty-appcore 的 settings 模块和 settings-pages.md §4.4。
struct Item: Codable, Equatable {
    struct Option: Codable, Equatable {
        var value: String
        var title: String
    }

    struct Labels: Codable, Equatable {
        var follow: String?
        var light: String?
        var dark: String?
        var remove: String?
    }

    struct ThemeInfo: Codable, Equatable {
        var name: String
        var appearance: String
        var background: String
        var foreground: String
        var palette: [String]
    }

    var kind: String
    var key: String?
    var title: String
    var value: JSONValue?
    var note: String?
    var problem: String?
    /// Rust 判断这一项现在不起作用（比如背景不透明时的模糊），灰掉。
    var disabled: Bool?
    /// 系统里没有这个 Objective-C 类时灰掉（Swift 用 NSClassFromString 判断）。
    var requiresClass: String?
    /// choice
    var options: [Option]?
    /// number
    var min: Double?
    var max: Double?
    var step: Double?
    var control: String?
    var unit: String?
    var decimals: Int?
    /// file、font_list 上按钮的名字。
    var button: String?
    /// theme、font_list
    var labels: Labels?
    /// theme：打开 "Match System Appearance" 时要写的 `{light, dark}`。
    var system: JSONValue?
    var themes: [ThemeInfo]?
}

/// Import 页（sotty-appcore 的 `ImportPage::view`）。
struct ImportState: Codable, Equatable {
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

    /// 页上固定的文案。
    struct Labels: Codable, Equatable {
        var title = ""
        var intro = ""
        var chooseFile = ""
        var noSource = ""
        var readFrom = ""
        var files = ""
        var reveal = ""
        var openSettingsFile = ""
        var `import` = ""
    }

    var labels = Labels()
    var sources: [SourceRow] = []
    var preview: PreviewState?
    var canImport = false
    var status: Status?
}
