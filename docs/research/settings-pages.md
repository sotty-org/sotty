# 设置窗口分页：调研、分组和接口草案（WIP）

> WIP：初稿，kelp-e2 写，2026-10-21 起交给 kelp-ac 继续。第 1 节等调研结果；接口草案（§4）还没和 kelp-f6 定。

kelp-e2，2026-10-21。用户原话（kelp-f6 转述）："然后现在setting菜单没有做详细呀，general、control这些都可以做一下"。这一步只做调研、原型和接口草案，不写 Swift，也不改 appcore。原型：`docs/research/settings-pages.html`（本地打开，不是 Artifact）。

标注：【事实】是文档、页面或代码里明确写的；【推断】是根据截图、零散描述或经验推出来的；【待验证】是还没确认的。

## 1. 别的终端怎么分

【待补】调研还在跑（Ghostty、iTerm2、Terminal.app、WezTerm、Alacritty、Warp 的分页和每页内容），结果出来后补进这一节。

## 2. Kelp 现在有哪些设置可以放进 GUI

【事实】`config.rs` 的 `KNOWN` 一共 11 个键，加上 `[colors.*]` 覆盖项。分屏那边要新增 `window.unfocused_split_fill`（kelp-f6 给的键名，类型和含义等分屏那边定）。快捷键是 `commands.rs` 的命令表，v1 写死、不可配置（kelp-shell.md §10.4 只定了以后放哪）。

| 页 | 分组 | 控件 | config 键 | 取值（`config.rs`） |
|---|---|---|---|---|
| General | Tabs | Tab position：分段控件 Top / Left / Right | `window.tab_position` | `"top"`、`"left"`、`"right"` |
| General | Tabs | Sidebar width：滑块，Top 时灰掉 | `window.sidebar_width` | 160–400 pt |
| General | Shell | Shell integration：开关，注明只影响新开的 tab | `shell.integration` | bool |
| General | Settings file | 路径和 "Open settings file" 按钮 | — | 保留现在 ⌘, 打开配置文件的功能 |
| Appearance | Theme | Match system appearance：开关 | `theme` 是表还是字符串 | `{ light, dark }` ↔ 名字 |
| Appearance | Theme | Light theme、Dark theme（开关开着时），或者 Theme（关着时）：下拉，带色块 | `theme.light`、`theme.dark`、`theme` | 自带主题 + `~/.config/kelp/themes/` |
| Appearance | Font | Font：下拉 | `font.family` | 字体名 |
| Appearance | Font | Size：数字框 | `font.size` | 4–200 pt |
| Appearance | Font | Line height：滑块 | `font.cell_height` | 0.8–2.0 倍 |
| Appearance | Font | Fallback fonts：列表，可以删、可以加 | `font.fallback` | 字体名数组 |
| Appearance | Text | Minimum contrast：滑块 | `text.minimum_contrast` | 1–21 |
| Appearance | Text | Show bold text in bright colors：开关 | `text.bold_is_bright` | bool |
| Appearance | Cursor | Blink cursor：开关 | `cursor.blink` | bool |
| Appearance | Splits | Dim unfocused splits | `window.unfocused_split_fill` | 【待定】分屏那边定 |
| Controls | Keyboard shortcuts | 只读列表，按菜单分组，可以搜索 | — | 命令表的标题和 macOS 快捷键 |
| Import | — | 现在的 Import 页原样搬进来 | — | settings-window.md §4 |

- `[colors.terminal]`、`[colors.ui]` 的单色覆盖不放进 GUI：键很多（16 色调色板加 UI token），用户多半是改主题文件，这一版只在 Appearance 页说明可以在配置文件里改。【推断】
- 侧栏宽度有两处来源（kelp-shell.md §4.2）：拖侧栏边缘写的是状态文件，这里的滑块改的是 config 里的默认值，按已定的规则会同时覆盖状态文件里的宽度。滑块的说明写 "You can also drag the edge of the sidebar."。
- Controls 页只有快捷键。鼠标、指针相关的设置（复制选中、Option 当 Meta、点击链接要不要按 ⌘）现在没有 config 键，不放。

**可能要新增的 config 键**（这一版都不做，列出来供以后排期，新增前和 kelp-f6 对齐）：

| 候选 | 放哪页 | 别的终端（见 §1） |
|---|---|---|
| 关窗口、退出时有进程在跑要不要确认 | General | 【推断】iTerm2、Terminal.app 都有 |
| 新 tab 的工作目录（继承当前 tab、家目录） | General | 【推断】常见 |
| Option 当 Meta | Controls | 【推断】Terminal.app、iTerm2 都有 |
| 选中即复制 | Controls | 【推断】常见 |
| 窗口留白（padding） | Appearance | 【事实】Import 时 Ghostty 的 `window-padding-x` 被标成"Kelp 没有这一项" |

## 3. 原型

`docs/research/settings-pages.html`：

- 四页：General、Appearance、Controls、Import。页签是 macOS 设置窗口的工具栏样式：图标在上、名字在下，窗口标题跟着当前页（settings-window.md §4 原来说"加第二页时再加页签"）。图标是朴素的齿轮、半圆、键盘、下载箭头，没有 sparkles。
- 浅色、深色两个窗口是同一份状态，改一边另一边跟着变。
- 黄色小框是给我们看的注释，可以关掉。
- "模拟 config.toml 有语法错误"：General、Appearance 顶上出现红框，说明哪一行错了，给 "Open settings file" 按钮，控件都灰掉。Controls 和 Import 不受影响（Import 自己会报 Blocked）。
- 页面下方实时列出 Swift 会发给 Rust 的 action（§4），用来看接口：滑块只在松手时发一次，数字框回车或失焦时发。

【待验证】原型是 HTML，只是近似 SwiftUI `Form` 的 `.grouped` 样式。真实的控件外观以 SwiftUI 为准，比如 Picker 会是弹出菜单，色块要自己画。

## 4. 接口草案（跨 crate，先给 kelp-f6 定，不动 appcore）

### 4.1 现状

【事实】（settings-window.md §4.1、`kelp-app/src/settings.rs`）`ImportPage` 是一个状态 JSON 加 4 种 action：`select`、`choose_file`、`import`、`open_settings_file`。状态由 Rust 拼好全部文案，Swift 只画。

### 4.2 提议

- **整个窗口一个状态 JSON，每页一节**：

  ```json
  {
    "problem": null,
    "general": { "settings": [ … ] },
    "appearance": { "settings": [ … ], "themes": [ … ] },
    "controls": { "groups": [ { "title": "Edit", "items": [ { "title": "Copy", "shortcut": "⌘C" } ] } ] },
    "import": { …现在的 ImportPage 状态，不变… }
  }
  ```

  - 每个设置项都由 Rust 给出键和当前值，Swift 不做校验，也不写死范围：

    ```json
    { "key": "font.size", "value": 13, "default": 13, "min": 4, "max": 200, "step": 1, "in_file": false }
    ```

    `in_file` 表示配置文件里有没有写这一项。以后做"恢复默认"时要用：没写就不显示"恢复"。
  - `themes`：名字、外观、背景色、前景色、6 个调色板颜色，用来画色块。列表来自 `themes.rs`，包括自带主题和用户目录里的主题。
  - 字体列表不经 Rust：Swift 用 NSFontManager 取等宽字体。【推断】这样快，也省得 Rust 列一遍系统字体。
  - `problem`：config.toml 读不了或有语法错误时，是一句给用户看的话（含行号）。这时 General、Appearance 的控件灰掉。
  - 页签选了哪一页是 Swift 自己的状态，不发给 Rust。Import 的预览照现在的做法，打开窗口时就做（【实测】1–3 ms，settings-window.md §4.1）。
- **改设置统一一种 action**：`{"action":"set","key":"font.size","value":14}`。
  - `value` 是 JSON 的 bool、数字、字符串、字符串数组，或者 `theme` 用的 `{ "light": …, "dark": … }`。Rust 按键名查表，转成 TOML 片段，比如 `[font]\nsize = 14\n`。
  - 不认识的键、类型不对、超出范围的值一律拒绝：不写文件，状态里那一项回到原值。【推断】Swift 的控件本来就限制了范围，这里只是防 bug。
  - Import 的 4 种 action 不变。
- **写回 config.toml**：走 kelp-import 现有的 `edit::read` → `edit::merge` → `write::replace`；文件不存在时，先按模板写出来再合并（`write::install_new`），和 tab 右键菜单的 "Move tabs to …"（`tab_position.rs`）是同一条路。
  - 【事实】`edit::merge` 用 toml_edit，只动要改的键：保留注释、空行、键的顺序和用户自己加的键；模板里注释掉的 `# key = …` 直接填进那一行；值相同的不写（settings-window.md §3）。
  - 【事实】`merge_tables` 在两边都是表时才递归进去，否则整个值替换。所以 `theme` 在字符串和 `{ light, dark }` 内联表之间切换，就是换一个值。【待验证】用户用 `[theme]` 节的写法时，换成字符串之后能不能排到所有表的前面，实现时补测试。
  - 生效靠热重载：写完文件，现有的文件监视读到改动，走 `reload` 重新应用。设置窗口的状态在重载之后由 Rust 重新推一次。用户在编辑器里改了文件，窗口里的值也跟着变。
  - **备份**：建议改单个键时不备份，和 "Move tabs to …" 一样。理由是每次只改一个键，注释和格式都保留，用户在文件里一眼看得出改了什么；滑块、开关点几下就会攒出一堆备份文件。Import 一次改很多键，照旧先备份。【待定】kelp-f6 定。
  - **写的频率**：滑块只在松手时写，数字框在回车或失焦时写，开关和下拉每次改都写。【实测】Import 合并加写入一次 2–4 ms（settings-window.md §4.1，barrier fsync），主线程同步做可以。
  - 合并或写入失败（文件被改成语法错误、不是普通文件、没有写权限）：不写，状态里给 `problem`，那一项回到文件里的值。
- **以后要加的**（不在第一版）："恢复默认"要从文件里删掉一个键，kelp-import 现在没有这个操作，要加 `edit::remove(base, key)`；改快捷键要先有 kelp-shell.md §10.4 说的配置格式。
- **代码放哪**：`settings.rs` 现在在 kelp-app。第 0 阶段已经把 Session 挪进了 appcore，设置窗口的状态（`SettingsWindow`，包含 `ImportPage`）也应该一起挪过去，和 kelp-99 的拆分对齐以后再动。

### 4.3 测试

- Rust：每个键的 `set` 转成的片段、拒绝的情况（不认识的键、类型错、越界）、模板里注释掉的行被填上、语法错误时不写、写完以后重载出来的值等于设的值。都用临时目录。
- Rust 和 Swift 对 JSON 的理解：沿用 Import 页的 fixture 做法（`tests/fixtures/import-views.json` → 扩成整窗的几份状态），Swift 解码再编码，和原文比较。
- 手动验证：每个控件改一次，看配置文件里只改了那一行、终端马上按新设置重绘；在编辑器里改文件，窗口里的值跟着变；配置文件有语法错误时控件灰掉、红框里写着哪一行。
