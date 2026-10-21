# 设置窗口分页：调研、分组和接口草案

> 初稿由 kelp-e2 写，2026-10-21 起由 kelp-ac 接手。接口草案（§4）还没和 kelp-f6 定。

kelp-e2，2026-10-21。用户原话（kelp-f6 转述）："然后现在setting菜单没有做详细呀，general、control这些都可以做一下"。这一步只做调研、原型和接口草案，不写 Swift，也不改 appcore。原型：`docs/research/settings-pages.html`（本地打开，不是 Artifact）。

标注：【事实】是文档、页面或代码里明确写的；【推断】是根据截图、零散描述或经验推出来的；【待验证】是还没确认的。

## 1. 别的终端怎么分

来源：kelp-e2 派的子 agent 读官方文档、官网和手册写的调研（2026-10-21），没有看源码。iTerm2、Warp 只看界面文档。子 agent 用 WebFetch 读网页，拿到的是摘要，所以**设置项的英文名不是逐字核对的**，照抄文案前要回原页面对一遍。kelp-ac 抽查了 5 条，原页面都对得上，下面标"核对过"的就是这 5 条。

### 1.1 各家怎么分

| | 有没有设置窗口 | 顶层分页 | 字体、配色、光标放在哪 | 快捷键 |
|---|---|---|---|---|
| Ghostty | 没有。⌘, 用文本编辑器打开配置文件；原话 "Presently, the text-based configuration is the only way to configure Ghostty"，计划以后在文本配置之外加原生 GUI（核对过，[config](https://ghostty.org/docs/config)） | 参考文档是一份按常用程度排的平铺列表，没有分类标题 | `font-*`、`theme`、`cursor-*`，都在列表前部 | `keybind = trigger=action`；`ghostty +list-keybinds --default` 列出默认绑定 |
| iTerm2 | 有 | General、Appearance、Profiles、Keys、Arrangements、Pointer、Shortcuts、Advanced（核对过，[preferences](https://iterm2.com/documentation-preferences.html)） | 在 Profiles 的子页签里：Text（字体、光标）、Colors（配色、Minimum contrast） | Keys 页（全局）、Profiles > Keys（按 profile）、Shortcuts 页，都能编辑 |
| Terminal.app | 有 | General、Profiles、Window Groups、Encodings（核对过，[Apple 手册](https://support.apple.com/guide/terminal/change-settings-trml789a1819/mac)） | 都在 Profiles > Text；profile 本身就是"主题" | Profiles > Keyboard 是可编辑的按键映射；没有菜单快捷键页 |
| WezTerm | 没有，Lua 配置，热重载 | 文档分节：Colors & Appearance、Launching Programs、Fonts、Key Binding、Default Key Assignments、Mouse Binding… | Colors & Appearance、Fonts 各一节；光标选项散在平铺列表里 | Default Key Assignments 是只读表；`wezterm show-keys --lua` |
| Alacritty | 没有，`alacritty.toml` | 顶层分节：general、env、window、scrolling、font、colors、bell、selection、cursor、terminal、mouse、hints、keyboard、debug | `[font]`、`[colors]`、`[cursor]` | `[keyboard] bindings`；默认绑定有一页只读参考 |
| Warp | 有，和 `settings.toml` 双向同步：面板里改的写进文件，手改文件也反映到面板，存盘即生效；面板底部有 "Open settings file"，文件出错时的横幅里也有这个按钮（核对过，[settings](https://docs.warp.dev/terminal/settings)） | 官方文档出现过 Account、Appearance、Features、Keyboard shortcuts、Agents（或 AI）、Code、Warpify、Privacy、Shared blocks；完整顺序【未找到】 | 都在 Appearance：Themes、Text（字体、字号、行高）、Cursor、Window、Tabs、Panes（暗化非活动 pane）… | Keyboard shortcuts 页：可搜索，可设置、清除、恢复默认，冲突标橙色 |

- 失焦 pane 变暗：iTerm2 在 Appearance > Dimming（"Dim inactive split panes"），Warp 在 Appearance > Panes，WezTerm 在 Colors & Appearance 的 "Styling Inactive Panes"。三家都放在外观页里。【事实，子 agent 摘录，未逐字核对】
- 导入别的终端：只有 Warp 能做，只读 iTerm2 的默认 profile。入口在命令面板（"Import External Settings" → "iTerm2 Profile: Default"），不在设置页；导入前有预览，可以逐项选择保留或跳过（核对过，[Warp 迁移指南](https://docs.warp.dev/getting-started/migrate-to-warp/migrate-to-warp-from-iterm2)）。iTerm2 和 Terminal.app 只能导入自家格式（`.itermcolors`、`.terminal`）。
- 子 agent 的完整调研（241 行，每条带 URL）留在 kelp-e2 的 scratchpad 里，没有进仓库。

### 1.2 对 Kelp 的启发（都是【推断】）

1. **不做 profile 这一层**。iTerm2、Terminal.app 把字体、配色、光标、shell 放进 Profiles 的子页签，因为它们支持多个 profile。Kelp 只有一份配置，照 Warp 的做法把它们拍平到 Appearance 页即可。
2. **字体、主题、光标放同一页**。四家有 GUI 或分节的都把它们放在一起，Kelp 的 Appearance 页正是这样。分屏变暗也放 Appearance，和 iTerm2、Warp、WezTerm 一致。
3. **快捷键单独一页**。只读列表在没有 GUI 的几家里很常见（WezTerm、Alacritty 的默认绑定页，Ghostty 的 CLI）。Warp 的可编辑、可搜索、带冲突提示，是以后改快捷键时的参考。Kelp 第一版先做可搜索的只读列表。
4. **GUI 和文本配置共存**，Warp 是最接近的先例：双向同步、热重载、"Open settings file"、出错时的横幅。原型里的语法错误横幅和它是同一个做法。
5. **Import 放在设置窗口里是 Kelp 自己的选择**。别家要么没有导入，要么入口在命令面板。但 Warp 的"先预览、再逐项确认"和 Kelp Import 页的做法一致。
6. **"General" 现在内容很少**：只有 tab 位置、侧栏宽度、shell integration 和配置文件。别家 General 页上常见的启动行为、关闭前确认、新 tab 的工作目录、选中即复制，Kelp 都还没有 config 键（见 §2 的候选表）。

## 2. Kelp 现在有哪些设置可以放进 GUI

【事实】`config.rs` 的 `KNOWN` 一共 11 个键，加上 `[colors.*]` 覆盖项。分屏要新增两个键（dev/kelp-render ceb9c0a4 的 splits.md §1，取值由 kelp-f6 2026-10-21 定）：`window.unfocused_split_opacity`（默认 0.7，0.15–1.0，1 表示不变暗、改画焦点框）和 `window.unfocused_split_fill`（`"#rrggbb"` 或 `"background"`，默认 `"#000000"`），由 kelp-99 在分屏第 3 阶段解析。快捷键是 `commands.rs` 的命令表，v1 写死、不可配置（kelp-shell.md §10.4 只定了以后放哪）。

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
| Appearance | Splits | Dim unfocused splits：滑块 0–85%，0 显示 "Off" | `window.unfocused_split_opacity`（新增） | 0.15–1.0，默认 0.7；滑块显示 1 − opacity，写回时换算 |
| Appearance | Splits | Dim color：下拉 Black / Theme background / Custom…，Custom 才弹颜色面板；变暗为 Off 时灰掉 | `window.unfocused_split_fill`（新增） | `"#rrggbb"` 或 `"background"`，默认 `"#000000"` |
| Controls | Keyboard shortcuts | 只读列表，按菜单分组，可以搜索 | — | 命令表的标题和 macOS 快捷键 |
| Import | — | 现在的 Import 页原样搬进来 | — | settings-window.md §4 |

- `[colors.terminal]`、`[colors.ui]` 的单色覆盖不放进 GUI：键很多（16 色调色板加 UI token），用户多半是改主题文件，这一版只在 Appearance 页说明可以在配置文件里改。【推断】
- 侧栏宽度有两处来源（kelp-shell.md §4.2）：拖侧栏边缘写的是状态文件，这里的滑块改的是 config 里的默认值，按已定的规则会同时覆盖状态文件里的宽度。滑块的说明写 "You can also drag the edge of the sidebar."。
- 失焦变暗的滑块不直接映射 opacity：标签是 "Dim"，往右拉却变亮会让人困惑。显示的是变暗程度 1 − opacity（0–85%，步长 5%），拉到 0 显示 "Off"、写 1.0。（kelp-f6 的建议，最后由用户定）
- Font size 显示的是配置文件里的值，不是 ⌘+ / ⌘- 临时缩放后的字号。【推断】临时缩放不写文件，两者分开才不会互相覆盖；说明文字要不要提这一点，看用户。
- Controls 页的分屏快捷键（splits.md §2）先标成"随分屏第 3 阶段加入"，标题是我起的占位（比如 "Select next split"），以 kelp-99 写进命令表的为准。有分屏以后 ⌘W 先关 pane，"Close tab" 这一行的标题也会变。
- Controls 页只有快捷键。鼠标、指针相关的设置（复制选中、Option 当 Meta、点击链接要不要按 ⌘）现在没有 config 键，不放。

**可能要新增的 config 键**（这一版都不做，列出来供以后排期，新增前和 kelp-f6 对齐）：

| 候选 | 放哪页 | 别的终端（见 §1） |
|---|---|---|
| 关窗口、退出时有进程在跑要不要确认 | General | iTerm2：General > Closing（Confirm Quit）和 Profiles > Session（Prompt before closing）；Terminal.app：Profiles > Shell（Ask before closing） |
| 新 tab 的工作目录（继承当前 tab、家目录） | General | Terminal.app：General（New tabs open with）；iTerm2：Profiles > General（Initial Directory） |
| Option 当 Meta | Controls | Terminal.app：Profiles > Keyboard（Use Option as Meta key）；iTerm2：Profiles > Keys（Left/Right Option Key）；Ghostty：`macos-option-as-alt` |
| 选中即复制 | Controls | iTerm2：General > Selection；Ghostty：`copy-on-select`；Alacritty：`selection.save_to_clipboard` |
| 窗口留白（padding） | Appearance | Ghostty：`window-padding-x`（Import 时被标成"Kelp 没有这一项"）；WezTerm：Window Padding；Alacritty：`window.padding` |

右列来自 §1 的调研，除了 §1 里标"核对过"的几条，设置项名称都没有逐字核对。

## 3. 原型

`docs/research/settings-pages.html`：

- 四页：General、Appearance、Controls、Import。页签是 macOS 设置窗口的工具栏样式：图标在上、名字在下，窗口标题跟着当前页（settings-window.md §4 原来说"加第二页时再加页签"）。图标是朴素的齿轮、半圆、键盘、下载箭头，没有 sparkles。
- 浅色、深色两个窗口是同一份状态，改一边另一边跟着变。
- 黄色小框是给我们看的注释，可以关掉。
- "模拟 config.toml 有语法错误"：General、Appearance 顶上出现红框，说明哪一行错了，给 "Open settings file" 按钮，控件都灰掉。Controls 和 Import 不受影响（Import 自己会报 Blocked）。
- 页面下方实时列出 Swift 会发给 Rust 的 action（§4），用来看接口：滑块只在松手时发一次，数字框回车或失焦时发。
- Appearance 页的 Splits 一节（kelp-ac 补）：变暗程度滑块和 Dim color 下拉，选 Custom… 时出现颜色框。Controls 页列出了分屏的快捷键，标着"随分屏第 3 阶段加入"。
- 【实测，kelp-ac】用无头 Chrome 截过 Appearance、Controls 两页的浅色和深色，排版正常。滑块、下拉发出的 action 没有自动测过，是看代码写的。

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
  - **取值规则只放在一处**（kelp-ac 的提议）：键名白名单就是 `KNOWN`；范围和类型不在 settings 里另写一份，而是合并以后用 `config::parse(合并后的全文)` 解析一遍，`config::problem_keys(problems)` 里出现了这个键就拒绝、不写。状态里给 Swift 的 min/max 直接引用 `config.rs` 的常量（`MIN_FONT_SIZE` 已经是 pub，`MIN_CELL_HEIGHT`、`MIN_CONTRAST` 和侧栏的 `chrome::MIN_SIDEBAR` 要改成 pub，或者由 config.rs 给一个 `range(key)`）。这是 appcore 的接口改动，要 kelp-f6 同意。
  - 文件里已经写了一个非法值（比如 `size = 900`）时，`Config` 里是默认值，`problems` 里有这个键。状态里这一项给 `"problem": "…"`（复用 config.rs 的那句话），Swift 在控件下面用红字写出来；用户在 GUI 里改一次就会把它换成合法值。
  - Import 的 4 种 action 不变。
- **写回 config.toml**：走 kelp-import 现有的 `edit::read` → `edit::merge` → `write::replace`；文件不存在时，先按模板写出来再合并（`write::install_new`），和 tab 右键菜单的 "Move tabs to …"（`tab_position.rs`）是同一条路。
  - 【事实】`edit::merge` 用 toml_edit，只动要改的键：保留注释、空行、键的顺序和用户自己加的键；模板里注释掉的 `# key = …` 直接填进那一行；值相同的不写（settings-window.md §3）。
  - 【事实】`merge_tables` 在两边都是表时才递归进去，否则整个值替换。所以 `theme` 在字符串和 `{ light, dark }` 内联表之间切换，就是换一个值。
  - 【实测，kelp-ac，scratchpad 里的小程序直接调 `edit::merge`，基于 5da30936】
    - 用户写的是 `[theme]` 节、改成 `theme = "Dracula"`：结果是合法的 TOML，`theme` 读出来是字符串，`[theme]` 节整个没了，别的节和行尾注释都在。但有两处难看：输出是 `theme= "Dracula"`（等号前少一个空格），而且这一行排到了文件最前面、文件开头的注释 `# my notes` 上面。实现 `set` 时要修（给新值补上 decor，根级的键放到开头那段注释后面，`commented.rs` 已有类似的规则），并补测试。
    - `[theme]` 节里只改 dark（片段写成内联表）：只换了 `dark` 那一行，节的写法不变。
    - 字符串改回 `{ light, dark }`、点号写法 `theme.light = …` 改成字符串、`fallback` 数组整个替换（行尾注释保留）：结果都正确。
  - 生效靠热重载：写完文件，现有的文件监视读到改动，走 `reload` 重新应用。设置窗口的状态在重载之后由 Rust 重新推一次。用户在编辑器里改了文件，窗口里的值也跟着变。
  - **备份**：建议改单个键时不备份，和 "Move tabs to …" 一样。理由是每次只改一个键，注释和格式都保留，用户在文件里一眼看得出改了什么；滑块、开关点几下就会攒出一堆备份文件。Import 一次改很多键，照旧先备份。kelp-ac 同意不备份：写入前会再读一次文件并比较（见下），不会盖掉用户的手改，最坏的结果只是一个键的值不对，在窗口里就能改回来。【待定】kelp-f6 定。
  - **写的频率**：滑块只在松手时写，数字框在回车或失焦时写，开关和下拉每次改都写。【实测】Import 合并加写入一次 2–4 ms（settings-window.md §4.1，barrier fsync），主线程同步做可以。
  - 合并或写入失败（文件被改成语法错误、不是普通文件、没有写权限）：不写，状态里给 `problem`，那一项回到文件里的值。
  - **写之前再读一次**：照 `tab_position::save` 的做法（读 → 合并 → 再读一次、和第一次比 → `write::replace`），变了就报 `Changed`、不写，免得盖掉用户刚在编辑器里存的内容。建议把 `tab_position::save` 推广成 `config_write::set(path, snippet)`，右键菜单和设置窗口共用，`SaveError` 原样沿用。
  - **写完马上推状态，不等热重载**：Rust 在回调里同步处理 `set`，写成功后直接用合并后的全文 `config::parse` 出新的状态推给 Swift；之后文件监视触发的重载再推一次，内容相同，Swift 那边不会跳。【推断】不这样的话，从松手到热重载之间（监视的去抖时间）控件会先弹回旧值再跳到新值。
- **以后要加的**（不在第一版）："恢复默认"要从文件里删掉一个键，kelp-import 现在没有这个操作，要加 `edit::remove(base, key)`；改快捷键要先有 kelp-shell.md §10.4 说的配置格式。
- **代码放哪**：`settings.rs` 现在在 kelp-app。第 0 阶段已经把 Session 挪进了 appcore，设置窗口的状态（`SettingsWindow`，包含 `ImportPage`）也应该一起挪过去，和 kelp-99 的拆分对齐以后再动。

### 4.3 测试

- Rust：每个键的 `set` 转成的片段、拒绝的情况（不认识的键、类型错、越界）、模板里注释掉的行被填上、语法错误时不写、写完以后重载出来的值等于设的值。都用临时目录。
- Rust 和 Swift 对 JSON 的理解：沿用 Import 页的 fixture 做法（`tests/fixtures/import-views.json` → 扩成整窗的几份状态），Swift 解码再编码，和原文比较。
- 手动验证：每个控件改一次，看配置文件里只改了那一行、终端马上按新设置重绘；在编辑器里改文件，窗口里的值跟着变；配置文件有语法错误时控件灰掉、红框里写着哪一行。
