# 设置窗口分页：调研、分组和接口草案

> 初稿由 sotty-e2 写，2026-10-21 起由 sotty-ac 接手。接口草案（§4）还没和 sotty-f6 定。

sotty-e2，2026-10-21。用户原话（sotty-f6 转述）："然后现在setting菜单没有做详细呀，general、control这些都可以做一下"。这一步只做调研、原型和接口草案，不写 Swift，也不改 appcore。原型：`docs/research/settings-pages.html`（本地打开，不是 Artifact）。

标注：【事实】是文档、页面或代码里明确写的；【推断】是根据截图、零散描述或经验推出来的；【待验证】是还没确认的。

## 1. 别的终端怎么分

来源：sotty-e2 派的子 agent 读官方文档、官网和手册写的调研（2026-10-21），没有看源码。iTerm2、Warp 只看界面文档。子 agent 用 WebFetch 读网页，拿到的是摘要，所以**设置项的英文名不是逐字核对的**，照抄文案前要回原页面对一遍。sotty-ac 抽查了 5 条，原页面都对得上，下面标"核对过"的就是这 5 条。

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
- 子 agent 的完整调研（241 行，每条带 URL）留在 sotty-e2 的 scratchpad 里，没有进仓库。

### 1.2 对 Sotty 的启发（都是【推断】）

1. **不做 profile 这一层**。iTerm2、Terminal.app 把字体、配色、光标、shell 放进 Profiles 的子页签，因为它们支持多个 profile。Sotty 只有一份配置，照 Warp 的做法把它们拍平到 Appearance 页即可。
2. **字体、主题、光标挨在一起**。有 GUI 的几家都这样放。Sotty 把字体和文字放在 Appearance 页里的 Font、Text 两节（见 §2）。分屏变暗放在 Appearance，和 iTerm2、Warp、WezTerm 一致。
3. **快捷键单独一页**。只读列表在没有 GUI 的几家里很常见（WezTerm、Alacritty 的默认绑定页，Ghostty 的 CLI）。Warp 的可编辑、可搜索、带冲突提示，是以后改快捷键时的参考。Sotty 第一版先做可搜索的只读列表。
4. **GUI 和文本配置共存**，Warp 是最接近的先例：双向同步、热重载、"Open settings file"、出错时的横幅。原型里的语法错误横幅和它是同一个做法。
5. **Import 放在设置窗口里是 Sotty 自己的选择**。别家要么没有导入，要么入口在命令面板。但 Warp 的"先预览、再逐项确认"和 Sotty Import 页的做法一致。
6. **"General" 现在内容很少**：只有 tab 位置、侧栏宽度、shell integration 和配置文件。别家 General 页上常见的启动行为、关闭前确认、新 tab 的工作目录、选中即复制，Sotty 都还没有 config 键（见 §2 的候选表）。

## 2. Sotty 现在有哪些设置可以放进 GUI

【事实】`config.rs` 的 `KNOWN` 一共 11 个键，加上 `[colors.*]` 覆盖项。分屏要新增两个键（dev/sotty-render ceb9c0a4 的 splits.md §1，取值由 sotty-f6 2026-10-21 定）：`window.unfocused_split_opacity`（默认 0.7，0.15–1.0，1 表示不变暗、改画焦点框）和 `window.unfocused_split_fill`（`"#rrggbb"` 或 `"background"`，默认 `"#000000"`），由 sotty-99 在分屏第 3 阶段解析。快捷键是 `commands.rs` 的命令表，v1 写死、不可配置（sotty-shell.md §10.4 只定了以后放哪）。

**页面**（第 4 版，用户 2026-10-21 定）：只列有东西可放的页，一共 4 页：General、Appearance、Controls、Import。截图里的 Agents、Recipes、Editor 这些，Sotty 现在没有对应的功能，不放。第 2 版曾把字体和文字单独拆成 Font 页，用户定了并回 Appearance，作为里面的 Font、Text 两节。

**大小写**（AGENTS.md，main 2790d09e，用户定）：标签、按钮、页面标题、节标题用 title-style（"Tab Position"、"Settings File"），说明文字是完整的句子，用 sentence-style。下表的控件名照这个写。

**便捷优先**（用户原话："侧边栏的宽度我希望是用户能直接hover到分隔处拖动而不是要到settings里调整，我希望你设计的时候考虑一下用户使用的便捷性"）：每一项先看能不能在窗口里直接改。只能就地改的不放控件；两边都能改的，说明里写出就地改的方法（"Also: …"）。

| 页 | 节 | 控件 | config 键 | 取值（`config.rs`） | 就地入口 |
|---|---|---|---|---|---|
| General | Tabs | Tab Position：下拉 Top / Left / Right；说明 "Also: right-click the tab bar." | `window.tab_position` | `"top"`、`"left"`、`"right"` | 【事实】tab 栏右键菜单的 "Move Tabs to …"（`context_menu.rs:75-77`） |
| General | Tabs | Sidebar：**不放控件**，只有一行说明 "Drag the edge of the sidebar to resize it. Press ⌃⌘S to hide or show it."；tab 在上面时不显示 | （`window.sidebar_width` 只当配置文件里的默认值） | — | 拖侧栏边缘、⌃⌘S。【事实】db595f0a 只有模型，还没接线，要等侧栏第 2 批 |
| General | Shell | Shell Integration：开关，说明里写只影响新开的 tab | `shell.integration` | bool | 无 |
| General | Settings file | 路径加 "Open Settings File" 按钮 | — | — | ⌘, 打开的就是这个窗口 |
| Appearance | Theme | Match System Appearance：开关 | `theme` 是表还是字符串 | `{ light, dark }` ↔ 名字 | 无 |
| Appearance | Theme | Light Theme、Dark Theme（开关开着时），或者 Theme（关着时）：下拉，带色块 | `theme.light`、`theme.dark`、`theme` | 自带主题 + `~/.config/sotty/themes/` | 无。【推断】以后可以在 View 菜单加主题子菜单 |
| Appearance | Cursor | Blink Cursor：开关 | `cursor.blink` | bool | 无 |
| Appearance | Splits | Dim Unfocused Splits：滑块 0–85%，0 显示 "Off"；说明写 Off 时改画焦点框 | `window.unfocused_split_opacity`（新增） | 0.15–1.0，默认 0.7；滑块显示 1 − opacity，写回时换算 | 无 |
| Appearance | Splits | Dim Color：下拉 Black / Theme Background / Custom…，Custom 才弹颜色面板；变暗为 Off 时灰掉 | `window.unfocused_split_fill`（新增） | `"#rrggbb"` 或 `"background"`，默认 `"#000000"` | 无 |
| Appearance | Font | Font：下拉 | `font.family` | 字体名 | 无 |
| Appearance | Font | Size：数字框；说明 "Also: ⌘+ and ⌘− change the size for now. ⌘0 goes back to this size." | `font.size` | 4–200 pt | 【事实】⌘+ / ⌘- 只改内存里的字号、不写文件，⌘0 回到配置的值，配置里的字号变了也会覆盖临时字号（`session.rs:933-935`、`1145`） |
| Appearance | Font | Line Height：滑块 | `font.cell_height` | 0.8–2.0 倍 | 无 |
| Appearance | Font | Fallback Fonts：列表，可以删、可以加 | `font.fallback` | 字体名数组 | 无 |
| Appearance | Text | Minimum Contrast：滑块 | `text.minimum_contrast` | 1–21 | 无 |
| Appearance | Text | Show Bold Text in Bright Colors：开关 | `text.bold_is_bright` | bool | 无 |
| Controls | 按菜单分节 | 只读列表；用侧栏的搜索框找 | — | 命令表的标题和 macOS 快捷键 | 菜单栏上本来就写着快捷键 |
| Import | — | 现在的 Import 页，换成卡片样式 | — | settings-window.md §4 | 无 |

- **去掉了 Sidebar width 滑块**（用户要求）。侧栏宽度只在窗口里拖，存进状态文件；config 里的 `sidebar_width` 只当配置文件里的默认值，不在 GUI 里出现。General 页留一行说明，这样搜 "sidebar" 也能找到怎么调。
- `[colors.terminal]`、`[colors.ui]` 的单色覆盖不放进 GUI：键很多（16 色调色板加 UI token），用户多半是改主题文件。【推断】
- 失焦变暗的滑块不直接映射 opacity：标签是 "Dim"，往右拉却变亮会让人困惑。所以显示的是变暗程度 1 − opacity（0–85%，步长 5%），拉到 0 显示 "Off"，写回 1.0。（sotty-f6 的建议，最后由用户定）
- Controls 页的分屏快捷键（splits.md §2）先标成"随分屏第 3 阶段加入"，标题是我起的占位（比如 "Select next split"），以 sotty-99 写进命令表的为准。有分屏以后 ⌘W 先关 pane，"Close tab" 这一行的标题也会变。
- Controls 页只有快捷键。鼠标、指针相关的设置（复制选中、Option 当 Meta、点击链接要不要按 ⌘）现在没有 config 键，不放。（后来加了选中即复制，见 4.4。）

**可能要新增的 config 键**（这一版都不做，列出来供以后排期，新增前和 sotty-f6 对齐）：

| 候选 | 放哪页 | 别的终端（见 §1） |
|---|---|---|
| 关窗口、退出时有进程在跑要不要确认 | General | iTerm2：General > Closing（Confirm Quit）和 Profiles > Session（Prompt before closing）；Terminal.app：Profiles > Shell（Ask before closing） |
| 新 tab 的工作目录（继承当前 tab、家目录） | General | Terminal.app：General（New tabs open with）；iTerm2：Profiles > General（Initial Directory） |
| Option 当 Meta | Controls | Terminal.app：Profiles > Keyboard（Use Option as Meta key）；iTerm2：Profiles > Keys（Left/Right Option Key）；Ghostty：`macos-option-as-alt` |
| 选中即复制 | Controls | iTerm2：General > Selection；Ghostty：`copy-on-select`；Alacritty：`selection.save_to_clipboard` |
| 窗口留白（padding） | Appearance | Ghostty：`window-padding-x`（Import 时被标成"Sotty 没有这一项"）；WezTerm：Window Padding；Alacritty：`window.padding` |

右列来自 §1 的调研，除了 §1 里标"核对过"的几条，设置项名称都没有逐字核对。

## 3. 原型

`docs/research/settings-pages.html`（第 4 版：4 页，Font 并回 Appearance；大小写照 Apple HIG）。照 macOS 系统设置的样子画（第 2 版起），第 3 版按用户的要求用上 Liquid Glass（用户原话："现在apple 喜欢liquid glass，尽量用上呗"）：

- 左边是侧栏，红绿灯在侧栏里；顶上是搜索框，下面是页面列表，每项一个单色图标加名字，选中项用圆角高亮。
- 右边是大号页面标题，下面是分组的圆角卡片：每行左边是标签、右边是控件，有说明的行在标签下面用小号灰字写一行；卡片之间有小标题。
- 没有工具栏页签。大小写照 AGENTS.md：标签、按钮、标题用 title-style，说明文字用 sentence-style。
- 搜索按设置项的标签、说明、关键词和节名过滤，快捷键也能搜到。结果列在侧栏里，每条写"标签"和"页 › 节"；点一下，或者回车选第一个，跳到那一页并高亮那一行约 1.4 秒。地址里可以带 `#appearance`、`#q=split`、`#jump=size`、`#general&classic`（14–15 的样子）。
- 页面顶上可以在 "macOS 26+（Liquid Glass）" 和 "macOS 14–15" 之间切换。26+ 是用 CSS `backdrop-filter` 近似画的：侧栏是浮在内容上的玻璃面板，窗口和卡片的圆角更大、行更高，下拉、按钮、搜索框是胶囊形，开关更宽。页面上写明了"近似效果，实际由系统绘制"。
- 其他：语法错误的模拟、注释开关、页面下方的 action 日志，都和前两版一样。浅色、深色两个窗口共用一份状态。
- 【实测，sotty-ac】用无头 Chrome 截过各页（两种系统样式各截了几页；第 4 版又截了 General、Appearance、Controls），加上搜索 "split" 和跳到 Size 两个状态，浅色、深色都正常。控件发出的 action 没有自动测，是看代码写的。

### 3.1 Liquid Glass 用在哪

**【事实】Apple 的原文**（2026-10-21 取自 developer.apple.com 文档站页面背后的 JSON；网页本身靠 JS 渲染，WebFetch 读不到正文）：

- HIG Materials（[原页面](https://developer.apple.com/design/human-interface-guidelines/materials)）：
  - "Liquid Glass forms a distinct functional layer for controls and navigation elements — like tab bars and sidebars — that floats above the content layer"
  - "Don't use Liquid Glass in the content layer. … Instead, use standard materials for elements in the content layer, such as app backgrounds. An exception to this is for controls in the content layer with a transient interactive element like sliders and toggles; in these cases, the element takes on a Liquid Glass appearance to emphasize its interactivity when a person activates it."
  - "Use Liquid Glass effects sparingly. Standard components from system frameworks pick up the appearance and behavior of this material automatically. If you apply Liquid Glass effects to a custom control, do so sparingly."
- Adopting Liquid Glass（[原页面](https://developer.apple.com/documentation/technologyoverviews/adopting-liquid-glass)）：
  - "If your app uses standard components from SwiftUI, UIKit, or AppKit, your interface picks up the latest look and feel on the latest platform releases … build your app with the latest SDKs"
  - "Reduce your use of custom backgrounds in controls and navigation elements. … Make sure to check any custom backgrounds in elements like split views, tab bars, and toolbars."
  - "organizational components like lists, tables, and forms have a larger row height and padding. Sections have an increased corner radius" 和 "Use SwiftUI forms with the grouped [form style] to automatically update your form layouts."
  - "people can choose a preferred look for Liquid Glass in their device's settings, or turn on accessibility settings that reduce transparency or motion"

**【事实】本机 SDK**（`xcrun --show-sdk-version` 是 27.0，系统 27.0.1）：

- `NSGlassEffectView` 在 `AppKit/NSGlassEffectView.h` 里标着 `API_AVAILABLE(macos(26.0))`；
- SwiftUICore 的 `glassEffect(_:in:)`、`GlassEffectContainer` 标着 `@available(… macOS 26.0 …)`；
- SwiftUI 的 `GlassButtonStyle`（`.glass`）和 `.glassProminent` 也是 macOS 26.0。

**对设置窗口的做法**：

1. **表单卡片不加玻璃**，用 `Form` 的 `.grouped` 默认背景。卡片是内容层，HIG 原文不让在内容层用玻璃。
2. 侧栏、搜索框、开关、滑块、按钮、下拉都用系统标准组件，不自己画背景。用新 SDK 编译后，在 26 及以上自动换成 Liquid Glass，在 14–15 上还是原来的样子，不用写两套代码。
3. 自己加的东西只有一处要背景：Import 页底部浮在内容上的按钮条。原来写的是 `if #available(macOS 26, *) { .glassEffect(…) } else { .background(.regularMaterial) }`；2026-10-24 用户定去掉 Liquid Glass（sotty-10 转达），现在各版本都用 `.regularMaterial`，按钮用默认样式。搜索结果直接替换侧栏的列表，不另做浮层。
4. 不提高最低系统版本（还是 14）。要提高需要用户定。
5. "降低透明度"打开时，系统组件自己会退回不透明。自己加的那一处要用 `@Environment(\.accessibilityReduceTransparency)` 判断，打开时用不透明背景。【推断】系统的 `.glassEffect` 可能已经自己处理了，实现时验证。

**节标题的大小写（已定）**：Adopting Liquid Glass 原文写 "Lists, tables, and forms optimize for legibility by adopting title-style capitalization for [section headers]… Make sure to update your section headers to title-style capitalization"。这和原来 AGENTS.md 的 sentence case 冲突。用户 2026-10-21 定按 Apple 走，规则已改（main 2790d09e）。

### 3.2 每块对应的 SwiftUI 组件

macOS 13 起都有，我们打包的最低版本是 14。"26+ 的样子"指用 SDK 26 及以上编译、跑在 macOS 26 及以上的效果。

| 原型里的 | SwiftUI | 26+ 的样子 / 14–15 的退路 | 说明 |
|---|---|---|---|
| 整个窗口：侧栏加内容 | `NavigationSplitView { sidebar } detail: { page }` | 26+：侧栏是浮在内容上的玻璃面板，窗口圆角更大 / 14–15：贴边的半透明侧栏（vibrancy） | 系统自动换，不写分支。【待验证】我们是用 `NSHostingController` 放进自己建的 NSWindow（settings-window.md §2.1），不是 SwiftUI 的 `Settings` scene。红绿灯要落进侧栏，得用 `fullSizeContentView` 加透明标题栏，实现时确认两种系统上都对 |
| 页面列表（4 页） | `List(selection: $page) { ForEach(pages) { Label(name, systemImage:) } }` | 26+：选中项圆角更大 / 14–15：原来的圆角高亮 | 系统自动换 |
| 图标 | SF Symbols：`gearshape`、`circle.lefthalf.filled`、`keyboard`、`square.and.arrow.down` | 两边一样，单色，跟随强调色 | 原型里是照着画的 SVG |
| 搜索框 | `.searchable(text: $query, placement: .sidebar)` | 26+：胶囊形 / 14–15：圆角矩形 | 系统自动换。有搜索词时，侧栏的 `List` 换成结果列表 |
| 跳到一行并高亮 | `ScrollViewReader` 加 `proxy.scrollTo(id, anchor: .center)`；高亮用一个 `@State` 的 id，配 `.listRowBackground` 或 `.background` 的动画 | 两边一样，高亮色用强调色的淡色，不用玻璃 | 【待验证】`Form` 里的 `scrollTo` 在 macOS 14 上是否可靠，实现时先做个小验证 |
| 大标题 | `Form` 上面放一个 `Text(name).font(.title2.bold())` | 两边一样 | `navigationTitle` 在隐藏标题栏时不显示，【推断】要用这种写法 |
| 分组卡片 | `Form { Section("Tabs") { … } }.formStyle(.grouped)` | 26+：行更高、节的圆角更大，**不加玻璃** / 14–15：原来的 grouped 样式 | 系统自动换。卡片是内容层，见 3.1 |
| 一行：标签加说明 | `LabeledContent { control } label: { Text(label); Text(desc).font(.caption).foregroundStyle(.secondary) }` | 两边一样 | 开关、下拉直接用 `Toggle`、`Picker` 的 label 参数也行 |
| 开关、下拉、滑块、数字框 | `Toggle`（`.switch`）、`Picker`（`.menu`）、`Slider`（`onEditingChanged` 为 false 时才发）、`TextField(value:format:)` 加 `Stepper` | 26+：下拉和按钮是胶囊形，开关、滑块的钮在按下时变成玻璃 / 14–15：原来的样子 | 系统自动换。HIG 说的内容层例外就是这种：开关、滑块只在操作时变玻璃 |
| 主题色块 | `Picker` 的每一项用 `HStack { swatch; Text(name) }`，色块是几个 `Rectangle().fill(Color(hex))` | 两边一样 | 【待验证】菜单里能不能显示自定义视图；不能的话，就把色块放在 `Picker` 左边，原型就是这么画的 |
| Dim color 的 Custom… | `ColorPicker`，只在选了 Custom 时出现 | 系统自动换 | |
| 语法错误的横幅 | `Section` 里放 `Label(…, systemImage: "exclamationmark.triangle")` 加按钮，下面的 `Section` 用 `.disabled(true)` | 两边一样，不加玻璃（内容层） | |
| Controls 页 | `Form` 里每个菜单一节，每行 `LabeledContent(title) { Text(shortcut).foregroundStyle(.secondary) }` | 同"分组卡片" | 只读 |
| Import 页底部按钮条 | `HStack { Button("Open Settings File"); Spacer(); Button("Import").keyboardShortcut(.defaultAction) }`，放在 `.safeAreaInset(edge: .bottom)` 里 | 各版本：`.background(.regularMaterial)`，按钮用默认样式（原来 26+ 用 `.glassEffect` 和 `.glass`、`.glassProminent`，2026-10-24 去掉） | 我们自己加的、浮在内容上的控件条 |

## 4. 接口

### 4.0 sotty-f6 的决定（2026-10-21，用户可推翻）

下面 4.2 是原来的提议，和这里不一致的地方以这里为准。

1. 整窗一个状态 JSON、每页一节；改设置统一用 `{"action":"set","key","value"}`；Import 的 4 种 action 不变。
2. 取值规则只放在一处：不把常量逐个改成 pub，由 `config.rs` 提供 `pub fn limits(key: &str) -> Option<Limits>`（数值范围、步长、枚举取值）。`KNOWN`、`problem_keys` 和 GUI 用同一份。这是 appcore 的接口改动，sotty-f6 已批准，只加不改，在 dev/sotty-settings-pages 上做。
3. 通用的 `set(path, snippet)`，右键菜单和设置窗口共用：读 → merge → 再读一次比较 → `write::replace`。写成功后立即推状态。
4. `edit::merge` 的两个问题（`theme= "X"` 少空格、根级值排到文件开头注释的上面）由 sotty-ac 修，已修，见 4.2 的实测。
5. 备份：单键修改不每次备份。每次打开设置窗口后的**第一次写入**之前，先把原文件复制成固定名字的 `config.backup-settings.toml`，覆盖上一份。理由：写前比较能防住盖掉用户的手改，防不住我们自己的 merge 把格式弄乱（第 4 条就是例子）；文件名固定，不会越积越多。Import 照旧用带时间戳的备份。
6. 文件里的非法值：状态里带 `config.rs` 原来那句提示，Swift 用红字显示在控件下面。
7. `settings.rs` 挪进 appcore，成为 `sotty-appcore` 的新模块 `settings`，归 sotty-ac。理由：外壳走 B（Swift 拥有窗口，Rust 核心是库），页面状态必须在 appcore。第二阶段第一步就做。

第二阶段等用户看完原型再开工。

### 4.1 现状

【事实】（settings-window.md §4.1、`sotty-appcore/src/settings/import.rs`）`ImportPage` 是一个状态 JSON 加 4 种 action：`select`、`choose_file`、`import`、`open_settings_file`。状态由 Rust 拼好全部文案，Swift 只画。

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
  - **取值规则只放在一处**（sotty-ac 的提议）：键名白名单就是 `KNOWN`；范围和类型不在 settings 里另写一份，而是合并以后用 `config::parse(合并后的全文)` 解析一遍，`config::problem_keys(problems)` 里出现了这个键就拒绝、不写。状态里给 Swift 的 min/max 直接引用 `config.rs` 的常量（`MIN_FONT_SIZE` 已经是 pub，`MIN_CELL_HEIGHT`、`MIN_CONTRAST` 和侧栏的 `chrome::MIN_SIDEBAR` 要改成 pub，或者由 config.rs 给一个 `range(key)`）。这是 appcore 的接口改动，要 sotty-f6 同意。
  - 文件里已经写了一个非法值（比如 `size = 900`）时，`Config` 里是默认值，`problems` 里有这个键。状态里这一项给 `"problem": "…"`（复用 config.rs 的那句话），Swift 在控件下面用红字写出来；用户在 GUI 里改一次就会把它换成合法值。
  - Import 的 4 种 action 不变。
- **写回 config.toml**：走 sotty-import 现有的 `edit::read` → `edit::merge` → `write::replace`；文件不存在时，先按模板写出来再合并（`write::install_new`），和 tab 右键菜单的 "Move Tabs to …"（`tab_position.rs`）是同一条路。
  - 【事实】`edit::merge` 用 toml_edit，只动要改的键：保留注释、空行、键的顺序和用户自己加的键；模板里注释掉的 `# key = …` 直接填进那一行；值相同的不写（settings-window.md §3）。
  - 【事实】`merge_tables` 在两边都是表时才递归进去，否则整个值替换。所以 `theme` 在字符串和 `{ light, dark }` 内联表之间切换，就是换一个值。
  - 【实测，sotty-ac，scratchpad 里的小程序直接调 `edit::merge`，基于 5da30936】
    - 用户写的是 `[theme]` 节、改成 `theme = "Dracula"`：结果是合法的 TOML，`theme` 读出来是字符串，`[theme]` 节整个没了，别的节和行尾注释都在。但有两处难看：输出是 `theme= "Dracula"`（等号前少一个空格），而且这一行排到了文件最前面、文件开头的注释 `# my notes` 上面。
      - **已修**（`edit.rs` 的 `reshape`、`header_comment_first`、`header_at_top`）：节和值互换时，清掉键按旧写法记的空白，旧写法前的注释跟着键走；根级原来没有值时，文件开头的注释（和表头隔着空行的那段）挪到新的根级值前面，紧挨着表头的注释留给那一节，和 `commented.rs` 的规则一致；唯一的根级值换成节时，去掉文件开头多出来的空行。测试见 `edit.rs` 末尾的 4 个，三处改动各自去掉时都有测试失败（变异检查）。
      - 已知的限制：值换成节（片段里写 `[theme]` 节）时，新节排在文件最后，原来值前面的注释跟着它走，包括文件开头的注释。设置窗口和 Import 生成的 `theme` 都是字符串或内联表，碰不到这种情况。
      - sotty-f6 复查后的补充（B1 和两处排版）：节换成值时只带走紧挨表头的那段注释，其余的留在原处（`leave_in_place`）；根级已有值时，带过来的注释前空一行；文件只有一段注释时，新值和它之间空一行（`commented.rs`）。测试见 `edit.rs` 末尾的 3 个，三处改动各自去掉时，都只有对应的那个测试失败。B2 只写进文档（settings-window.md §3）。
      - ac9 复查后的补充（`leave_in_place`）：后面的表头也算 `[[…]]` 表数组的每一项，原来留下的注释会跳过它跑到文件末尾；被换掉的是第一节时，留下的注释（文件开头的注释，或者根级值后面的注释）放到换成的值前面，原来会跑到值后面。测试是 `edit.rs` 末尾新加的 3 个。
    - `[theme]` 节里只改 dark（片段写成内联表）：只换了 `dark` 那一行，节的写法不变。
    - 字符串改回 `{ light, dark }`、点号写法 `theme.light = …` 改成字符串、`fallback` 数组整个替换（行尾注释保留）：结果都正确。
  - 生效靠热重载：写完文件，现有的文件监视读到改动，走 `reload` 重新应用。设置窗口的状态在重载之后由 Rust 重新推一次。用户在编辑器里改了文件，窗口里的值也跟着变。
  - **备份**：已定，见 4.0 第 5 条：不是每改一个键都备份，每次打开窗口后第一次写之前备份一次，名字固定。实现见 4.4。
  - **写的频率**：滑块只在松手时写，数字框在回车或失焦时写，开关和下拉每次改都写。【实测】Import 合并加写入一次 2–4 ms（settings-window.md §4.1，barrier fsync），主线程同步做可以。
  - 合并或写入失败（文件被改成语法错误、不是普通文件、没有写权限）：不写，状态里给 `problem`，那一项回到文件里的值。
  - **写之前再读一次**：照 `tab_position::save` 的做法（读 → 合并 → 再读一次、和第一次比 → `write::replace`），变了就报 `Changed`、不写，免得盖掉用户刚在编辑器里存的内容。建议把 `tab_position::save` 推广成 `config_write::set(path, snippet)`，右键菜单和设置窗口共用，`SaveError` 原样沿用。
  - **写完马上推状态，不等热重载**：Rust 在回调里同步处理 `set`，写成功后直接用合并后的全文 `config::parse` 出新的状态推给 Swift；之后文件监视触发的重载再推一次，内容相同，Swift 那边不会跳。【推断】不这样的话，从松手到热重载之间（监视的去抖时间）控件会先弹回旧值再跳到新值。
- **Backlog**（优先级低，都不影响设置窗口和 Import 现在写出的文件）：
  - 值换成节以后，新节夹在 `[[a.b]]` 和后面的 `[a]` 之间（ac9 复查时提出）。【实测，ac9 和 sotty-ac 各跑了一次】文件 `theme = "X"\n\n[[a.b]]\nc = 1\n[a]\nd = 1`，合并 `[theme]\nlight = "A"\n`，得到 `[[a.b]]\nc = 1\n\n[theme]\nlight = "A"\n[a]\nd = 1`：`[theme]` 排在 `[a]` 前面，`[a]` 前面也没有空行。值都对。【推断】新节没有位置，toml_edit 把它接在前一个印出的表后面印；`[a]` 的位置在 `[[a.b]]` 后面，但它是 `a` 本身，遍历时排在子表之前，`reshape` 放到"最后"的新节因此落在两者之间。
  - 【实测】用户把一节写成行内表（`a = { c = 1 }`），片段写的是 `[a]` 节时，合并进行内表，印成 `a = { c = 2 , d = 3}`，逗号前多一个空格、括号前少一个。值是对的。
- **以后要加的**（不在第一版）："恢复默认"要从文件里删掉一个键，sotty-import 现在没有这个操作，要加 `edit::remove(base, key)`；改快捷键要先有 sotty-shell.md §10.4 说的配置格式。
- **代码放哪**：`settings.rs` 现在在 sotty-app。第 0 阶段已经把 Session 挪进了 appcore，设置窗口的状态（`SettingsWindow`，包含 `ImportPage`）也应该一起挪过去（sotty-f6 已定，见 4.0 第 7 条）。

### 4.3 测试

- Rust：每个键的 `set` 转成的片段、拒绝的情况（不认识的键、类型错、越界）、模板里注释掉的行被填上、语法错误时不写、写完以后重载出来的值等于设的值。都用临时目录。
- Rust 和 Swift 对 JSON 的理解：沿用 Import 页的 fixture 做法（`tests/fixtures/import-views.json` → 扩成整窗的几份状态），Swift 解码再编码，和原文比较。
- 手动验证：每个控件改一次，看配置文件里只改了那一行、终端马上按新设置重绘；在编辑器里改文件，窗口里的值跟着变；配置文件有语法错误时控件灰掉、红框里写着哪一行。

### 4.4 第二阶段的实现（sotty-ac，dev/sotty-settings-pages）

【事实】下面是代码里实际的样子，和 4.2 不一致的地方以这里为准。

- `config::limits(key)`（79efdfd4）：`Limits::Number { min, max, step }` 或 `Limits::OneOf(&[…])`。数值直接引用解析用的常量；测试检查范围两端能解析、往外一步有问题，`OneOf` 的取值和解析认的一致。
- `config_write::set(path, snippet)`、`set_checked(path, snippet, check, before_write)`（7b745b5f，ac9 复查后改了顺序）：从 `tab_position::save` 推广而来，`tab_position::save` 改成调用它，`SaveError` 原样重新导出。顺序是：合并 → `check(合并后的全文)` → 再读一次文件、和第一次比（变了报 `Changed`）→ `before_write(原文)`（文件原来不存在时是 `None`）→ 写。两个回调返回 `Err` 时都不写。备份放在 `before_write` 里，所以文件中途被改、这次没写时，也不会算成"已经备份过"。
- `sotty_appcore::settings`：`ImportPage` 搬到 `settings/import.rs`（71a5f4c7）；`SettingsWindow` 是整个窗口。
  - 状态：`{ "problem", "notice", "pages": [general, appearance, controls], "import" }`。每页是 `{ id, title, sections: [{ title, items }] }`。
  - 设置项都带 `kind`、`title`，有键的带 `key`、`value`、`note`、`problem`。`kind` 有：`toggle`、`choice`（加 `options: [{value, title}]`）、`number`（加 `min`、`max`、`step`，来自 `limits`）、`font`、`font_list`、`theme`、`text`（只有说明）、`file`（设置文件的路径和按钮）、`shortcut`（Controls 页，`value` 是 "⌘C" 这样的写法）。
  - `theme` 项：`value` 是名字或 `{light, dark}`；`system` 是打开 "Match System Appearance" 时要写的值（固定的主题留在它自己那一边，另一边用默认的）；关掉时界面按当前明暗取 `value` 的一边。`themes` 列出自带主题加 `~/.config/sotty/themes/*.toml`，每个带明暗、背景、前景和 6 个调色板颜色。解析不了的主题文件不列。
  - 值每次 `view()` 都从文件读。`problem`：文件读不了、有语法错误、没有配置路径，这时两页的控件要灰掉。设置项的 `problem`：文件里这一项（或者这一节）不能用时 config.rs 的那句话，去掉了结尾的 "using the default"。
  - `set`：不认识的键、类型不对、超出 `limits` 的值、不在列表里的主题、空的或超过 256 个字符的名字、超过 16 个回退字体，都不写，`notice` 写 "Sotty can't set … to …."。片段合并后用 `config::parse_checked` 再读一遍，这一项有问题也不写，`notice` 是那句问题。数值最多写两位小数。
  - Import 不经过这道检查：它走 `session::apply`，不调 `check_merged`。导入的值超出范围时，加载配置的规则照常处理：不能用的项（`Report::bad`）换回默认值或旧值，能夹回范围或截短的项（`Report::note`，侧栏宽度、回退字体）照用处理过的值，两种都报出问题。
  - 问题对到哪一项（ac9 复查后改）：`parse_checked` 给出 `config::Problem { key, text }` 的列表，`key` 是 `节.键`、整节时是节名、主题的一边是 `theme.light`。这份不截断；显示用的 `Loaded::problems` 最多 16 条，原来按句子前缀匹配，一份有 16 个以上未知键的文件会把这一项的问题挤掉，二次校验和红字都失效。现在设置项取键相同、在它下面一层、或者它所在整节的问题。
  - 主题名按 `themes::normalize` 之后比（和解析配置找主题的口径一样）：文件里写 `dracula`、Import 写的文件名 `harbor-night`，界面上都显示、写回列表里的写法（`Dracula`、`Harbor Night`），下拉里不多出一项。Import 本身写进配置的仍是文件名，读出来是同一个主题，没有改。
  - 备份：每个 `SettingsWindow` 第一次真正写文件之前，把原文写进 `config.backup-settings.toml`，权限和 config.toml 一样。值没变、被拒绝、原来没有文件时都不备份。写法是同目录的临时文件加 rename（`sotty_import::write::overwrite`），备份名是符号链接时换掉链接本身：原来断掉的链接会让每次写设置都报 "File exists"，好的链接会顺着把它指向的文件覆盖掉（ac9 实测）。
  - Controls 页由 `commands::menu_bar()` 生成，按菜单分节，只列有快捷键的项。【待验证】`⇧⌘<` 这类带 Shift 的符号键，和菜单栏上 AppKit 的写法是否一样。
  - Appearance 页最后是 Window 一节（dev/sotty-appearance-window，config 归 sotty-b1）："Background Opacity"（`window.background_opacity`，滑块，范围和步长来自 limits，0–1、0.05）、"Blur Background"（`window.background_blur`）、"Liquid Glass Sidebar"（`window.sidebar_glass`）。三个键都在 `[window]` 节，写回文件时落在同一节。设置项可以多带两个字段。`disabled: true` 由 Rust 决定，用来灰掉不起作用的控件：文件里的不透明度经 sotty-render 的 `quantize_opacity` 量化后是 1 时给 blur 加上（和渲染器同一个口径，0.998 透明、0.999 不透明；全屏、减少透明度这些运行时的情况不管）；tab 在上面（没有侧栏）时给 glass 加上。`requires_class` 由 Swift 用 `NSClassFromString` 判断，glass 是 `NSGlassEffectView`，和运行时 sotty-platform 的 `glass_available` 按同一个类名查，不按版本号。两句说明都写成 "Takes effect when …"。打开"减少透明度"时 glass 不灰：sotty 自动退回纯色，关掉后恢复（sotty-b1 的建议）。灰掉的规则在 `SettingsPages.swift` 的 `isDisabled`，测试入口的 "ui" 状态列出灰掉的行，`macos_settings` 对每份 fixture 按同样的规则算一遍来比。
  - Controls 页最前面是 Selection 一节，只有 "Copy on Select" 一个开关（`selection.copy_on_select`，dev/sotty-copy-on-select，sotty-f6 定的位置）。因为 Controls 页有了能改的项，Swift 灰掉的规则从"整页（Controls 除外）"改成"带 `key` 的项"：快捷键、说明和 "Open Settings File" 都不灰；语法错误时 "Open Settings File" 原来跟着灰掉，现在能按，用来打开文件去修。问题和提示（`problem`、`notice`）每页都显示，包括 Controls。
  - 事件 `{"action":"refresh"}`：窗口每次成为 key window 时 Swift 发一次，Rust 重新读文件推状态。在编辑器里改了配置，切回设置窗口就能看到。【推断】两个窗口并排、设置窗口不是 key 时不会跟着变；要做到这一点，得在热重载时推一次状态，那是 Session 的接线（归 sotty-99）。
- Swift（第 4 步）：`swift/` 拆成 4 个文件。`State.swift` 是 Codable 的状态；`Settings.swift` 是 model、窗口和 C ABI；`Pages.swift` 是侧栏、搜索和三页表单；`ImportPage.swift` 是 Import 页。第 5 阶段（macos-shell.md）挪进了 `macos/SottyShell/`，改名为 `SettingsState.swift`、`SettingsModel.swift`（model 和建窗口）、`SettingsPages.swift`、`SettingsImportPage.swift`，C ABI 留在 crate 的 `swift/Settings.swift`。
  - 窗口用 `NavigationSplitView`：侧栏是 `List` 加 `.searchable(placement: .sidebar)`，每页一个 `Form { Section }.formStyle(.grouped)`。NSWindow 加了 `fullSizeContentView`、透明标题栏、不显示标题。
  - 选了哪一页、搜索词、高亮的行是 Swift 自己的状态。搜索匹配页名，以及设置项的名字、说明和字符串值（快捷键、说明文字）。点结果换页，`ScrollViewReader.scrollTo` 滚到那一行，用 `listRowBackground` 高亮 1.5 秒。
  - 数值项：`stepper` 是数字框加步进器，回车、失焦、点步进器时发；`slider` 松手时才发，按步长取整。不用 `Slider` 的 `step` 参数，免得画出一排密密的刻度。数值在 Rust 给的范围里夹住。
  - 主字体只列等宽字体，回退字体列全部字体，都按名字排序。主题下拉的每一项带一张 NSImage 画的色块。
  - 等宽的口径（sotty-f6 定）：字体族里只要有一个字重是等宽的就列出来。原来的写法只看第一个字重，CoreText 按 `traitMonoSpace` 查是逐个字重判断，口径不同；这台机器上两种结果相同。【实测，ac9 的机器】两种写法的集合相同，冷启动从 662 ms 降到 17 ms。
  - 列字体用 CoreText（ac9 复查时让量）。【实测，`swiftc -O` 的小程序，这台机器 207 个字体族，负载约 4.5，每种连跑 3–5 次】原来的写法是 `NSFontManager.availableFontFamilies`，再对每个字体族建一个 NSFont 看 `isFixedPitch`：列字体族 36–48 ms，筛等宽 53 ms，第一次跑一共 218 ms。换成 `CTFontManagerCopyAvailableFontFamilyNames` 只要 8.6–17.5 ms；换成 `CTFontCollection` 按 `traitMonoSpace` 查只要 5.0–8.4 ms。两种写法列出的字体族集合相同，等宽的都是 8 个。这一步在第一次打开 Appearance 页时在主线程上做。改完后 `macos_settings` 里"4 页各排一次"是 167–201 ms（3 次），改之前这一批里量到 301 ms（1 次），机器负载不同，只能算参考。
  - Import 页底部浮着的按钮条：各版本都用 `.regularMaterial`，按钮用默认样式；"降低透明度"打开时用不透明的窗口背景。原来 26 及以上用 `.glassEffect` 和 `.glass`、`.glassProminent`，2026-10-24 用户定去掉 Liquid Glass。
- 测试（`tests/macos_settings.rs`，进程内，窗口不显示）：
  - 整窗 fixture `settings-views.json`（4 份）和 Import 页 fixture（5 份）两两组合交给 Swift，解码再编回 JSON，和原文比较。比较前去掉 null，数都换成 f64。每一份都把 4 页各排一次版。
  - 也检查：每个控件背后的方法发出的事件，包括 4 种 `set` 值和 `refresh`；搜索设置项名、快捷键、页名，没有结果的情况；跳转后的页和高亮；认不出的 JSON 当成空窗口。
  - 【实测，debug 构建】第一次建窗口加排版 157–245 ms，内存 +22 MB（只有 Import 页时是 65 ms、+11.9 MB）；4 页各排一次 337–393 ms；第二次打开加点一下 0.5–11 ms。【实测，非安静窗口，负载 15.8–19.4】Swift 按 release 的 `-O` 编（临时改 build.rs 保留测试入口，没有提交；Rust 一侧仍是 debug，这个测试里它只解析 JSON），进程内连跑 5 次：第一次建窗口加排版 146–373 ms（中位数 196 ms），内存 +22.0–22.6 MB；4 页各排一次 297–800 ms；第二次打开加点一下 7.7–15 ms。和 `-Onone` 差不多，【推断】时间主要花在 SwiftUI 和 AppKit 第一次建视图上，不在我们的 Swift 代码里。真正打包的 app 首次按 ⌘, 的耗时【待验证】，要在安静的机器上量。
  - 【实测，2026-10-21，sotty-f6 排的不开窗口的测量窗口，基于 main 79f1e2bc】方法同上（Swift 用 `-O` 编，Rust 是 debug，窗口不可见），测试二进制起 10 次新进程，每次取第一次建窗口加排版的时间。10 次的中位数 155 ms，最大 371 ms。第 1 次就是最大的那次（只建窗口 321 ms）；第 2–10 次的中位数 155 ms，最大 285 ms。内存每次 +22.7–23.0 MB。1 分钟负载从 12.0 降到 10.8，接着电源。测的时候别的会话有 1–4 个 rustc 在跑（每个 97–197%），所以不算安静的机器。【推断】每次都是新进程，第 1 次慢，可能是因为系统缓存里还没有 SwiftUI、AppKit 的页面；这些缓存要 sudo purge 才能清掉，所以只有第 1 次接近真正的冷启动。
- 【待验证】，都要用户手动看（`cargo run -p sotty-app`，⌘,）：
  1. 红绿灯落在侧栏里，侧栏通到窗口顶上；macOS 14–15 和 26+ 上都要看。
  2. 搜索 "contrast"，点结果：换到 Appearance，滚到 Minimum Contrast 那一行，淡淡地高亮一下。macOS 14 上 `Form` 里的 `scrollTo` 是否可靠。
  3. 主题下拉的菜单里有没有色块。没有的话，按 §3.2 的退路，把色块放在下拉左边。
  4. Import 页底部的按钮条：26+ 是玻璃，14–15 是 material；打开"降低透明度"以后不透明。
  5. 每种控件各改一次，看 config.toml 只改了那一行、终端马上按新设置重绘；第一次改之前出现 `config.backup-settings.toml`，内容是改之前的文件。
  6. 在编辑器里把 `size` 改成 900 存盘，切回设置窗口：Size 下面出现红字 "font.size 900 is outside 4–200"。把文件改出语法错误：最上面出现红字（带行号），General、Appearance 的控件灰掉。
  7. 打开 Match System Appearance、切换深浅色、再关掉：留下的是当前外观对应的那个主题。
  8. Tab Position 改成 Left：General 页多出 Sidebar 那一行说明。
  9. 装一个 Nerd Font（比如 JetBrainsMono Nerd Font），重新打开设置窗口：它出现在 Font 的下拉里。
