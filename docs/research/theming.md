# Sotty 主题、外观与配置调研

> 查证日期：**2026-10-20**。
>
> **资料来源**
> - 源码：
>   - Ghostty：本机 `experiments/.tools/ghostty`，版本 `765ea37`；
>   - WezTerm：`e2a98e1`，浅克隆；
>   - Alacritty：`5421470`，浅克隆；
>   - iTerm2-Color-Schemes：`86a776d`，818 个 `.itermcolors` 下载到 scratchpad 统计；
>   - winit 0.30.13：本机 cargo registry。
> - 官方文档：各项目官网。
> - 本机实验：CoreText 回退测试，以及本机安装的 Ghostty 1.3.1 和 Otty 1.5.4 的文件。
>
> **许可边界**：kitty、iTerm2（GPL）和 Warp、Zed（AGPL/GPL 或闭源），只读了文档、changelog 和 issue，**没有看源码**。Otty 是闭源软件，只读了用户自己机器上的配置文件。
>
> **标注**
> - 【事实】有一手出处，附 URL 或文件路径；
> - 【观察】本机实测或统计得到的结果；
> - 【推断】没有直接证据的判断。
>
> **关系**：`docs/design/sotty-shell.md`（分支 `dev/sotty-shell`）第 1–7 节已经定了标题栏方案 A 和 tab 布局，第 8、9 节等本文。本文不重复那边的实测，只补主题、外观、配置和导入。

---

## 0. TL;DR

1. **主题的范围分两派。**
   - 只管终端调色板：Ghostty 自带的主题、Alacritty、iTerm2 的 `.itermcolors`、Windows Terminal 的 `schemes`。
   - 调色板加 UI token：WezTerm 的 `colors.tab_bar`、kitty、Zed、Warp（只有 `accent` 和 `details`）、Windows Terminal 的 `themes`、Otty 的 `.ottytheme`。
   - 【推断】Sotty 应该是"调色板必填，UI token 可省，省掉的从调色板推导"。这样几百个只有调色板的现成主题都能直接用。
2. **浅色/深色配对的写法已经收敛。** 都是"一个名字"或"一对名字"：Ghostty 的 `light:X,dark:Y`，Windows Terminal 和 Zed 的 `{light, dark}`，Warp 的 `selected_system_themes`。【推断】Sotty 用 TOML 的 `theme = "X"` 或 `theme = { light = "X", dark = "Y" }`。
3. **2031 / DSR 996 的语义有分歧。**
   - 【事实】Ghostty 报告的是系统外观；Windows Terminal 维护者认为应该报告当前配色的明暗，并以此为由拒了实现 PR。
   - 【推断】Sotty 报告**当前生效主题的明暗**：主题固定时不受系统影响，跟随系统时两者一致。
4. **整套 iTerm2-Color-Schemes 和 Symbols Nerd Font 打包前都要审批。**
   - 【事实】前者的 LICENSE 写明单个主题的权利归各作者。后者混合了 MIT、Apache-2.0、OFL-1.1、CC BY 4.0 和 Unlicense。
   - 【观察】starship 的 nerd-font 预设有 128 个图标，其中 51 个（40%）来自非 MIT/Apache 的图标集，所以只裁剪出 MIT 部分不够用。
5. **tofu 的根因已经确认。**
   - 【观察】CoreText 的系统回退对 BMP 私用区（U+E000–F8FF）一律返回 LastResort，即使本机装了 Maple Mono NF CN 也一样。
   - `dev/sotty-render` 的 `9fe19ac` 已经加了 `[font] fallback`。用户当前在配置里写 `fallback = ["Maple Mono NF CN"]` 就能解决。
6. **标题栏没有新问题。** 方案 A（透明 + 铺满 + 隐藏标题）已经审过。本文补一个坑：【事实】winit 在窗口设过显式 appearance 后就不再发 `ThemeChanged`。sotty-shell §2.6 已经按这一点设计。
7. **配置导入：做一次性的 `sotty import`，不在运行时读别家的配置。** v1 支持 Otty、Ghostty 和 `.itermcolors` 三种来源。键名保持 Sotty 现有的 TOML 分节和 snake_case，不学 Ghostty 的扁平 kebab 键（§9.5）。

---

## 1. 主题文件格式和范围

| 项目 | 主题格式 | 范围 | 怎么选 | 浅色/深色 | 部分覆盖 | 热重载 |
|---|---|---|---|---|---|---|
| **Ghostty** | 主题文件就是一份 config（`key = value`） | 【事实】主题可以设任何配置项，但不能设 `theme`、`config-file`（`src/config/Config.zig:575-586`）。【观察】自带的 463 个主题只设了 `palette`、`background`、`foreground`、`cursor-color`、`cursor-text`、`selection-*` 七种键（统计 `Ghostty.app/Contents/Resources/ghostty/themes`） | `theme = 名字` 或绝对路径 | `theme = light:X,dark:Y`，两边都必须写（`Config.zig:590-596`） | 【事实】配置里再写 `background`、`palette` 等，会覆盖主题（`Config.zig:587-588`） | 手动：`reload_config`，默认 ⌘⇧,（`Config.zig:6662-6665`）。【观察】源码里没有监视文件的代码 |
| **WezTerm** | TOML scheme 文件，或 Lua 里的 `color_schemes` | 【事实】`Palette` 包含 `tab_bar`，所以 scheme 能带 tab 栏颜色；`window_frame`（标题栏）在 `Palette` 之外（`config/src/color.rs:130-182, 363-392, 575-614`） | `color_scheme = "名字"` | Lua 里调 `wezterm.gui.get_appearance()` 自己选 | 【事实】`colors` 叠在 scheme 上，`ansi`/`brights` 整组替换，`indexed` 按键合并（`color.rs:187-240`） | 自动：`automatically_reload_config` 默认 true，用 notify 监视 |
| **Alacritty** | TOML，`[general] import` | 只有终端（primary、cursor、selection、normal/bright/dim、indexed、search、hints）（`extra/man/alacritty.5.scd:294-493`） | import 主题文件 | 不支持，维护者拒绝了（#5999、#7723） | 表递归深合并，数组追加（`src/config/serde_utils.rs:9-33`） | `live_config_reload` 默认 true |
| **kitty** | `.conf`，`include` | 调色板加 UI：`active_tab_*`、`tab_bar_background`、`macos_titlebar_color`（https://sw.kovidgoyal.net/kitty/conf/） | `kitten themes` 生成 `current-theme.conf` 并 include | `light-theme.auto.conf` / `dark-theme.auto.conf` / `no-preference-theme.auto.conf`（0.38.0，https://sw.kovidgoyal.net/kitty/kittens/themes/） | 后写的覆盖先写的 | `auto_reload_config`；也可以 ⌃⌘, 或 SIGUSR1 |
| **iTerm2** | `.itermcolors`（plist） | 只有终端颜色；tab 栏颜色由 Appearance 的 Theme（Regular、Minimal、Compact 等）决定（https://iterm2.com/documentation-preferences-appearance.html） | 在 profile 里导入 preset | profile 勾选 "Use separate colors for light and dark mode" | 只能在 profile 里逐项改 | Dynamic Profiles 目录一有变化就整体重载（https://iterm2.com/documentation-dynamic-profiles.html） |
| **Warp** | YAML，`~/.warp/themes/` | `accent`、`background`、`foreground`、`details: darker|lighter`、`terminal_colors`、背景图；UI 只有 accent 一个粗粒度入口（https://docs.warp.dev/terminal/appearance/custom-themes） | 设置界面，或 `settings.toml` | `[appearance.themes] system_theme` 加 `selected_system_themes = {dark, light}`（https://docs.warp.dev/terminal/settings/all-settings/） | 无 | 保存即生效 |
| **Windows Terminal** | JSON：`schemes` 和 `themes` 分开 | `schemes` 只有终端颜色；`themes` 管 `window.applicationTheme`、`tabRow.background`、`tab.background` 等，支持特殊值 `terminalBackground`、`accent`（https://learn.microsoft.com/en-us/windows/terminal/customize-settings/themes） | `colorScheme`、`theme` | 两者都可以写成 `{ "light": .., "dark": .. }` | profile 里的 `foreground` 等覆盖 scheme | 保存即重载 |
| **Zed** | JSON 主题族 | UI 和终端都有（`title_bar.background`、`tab_bar.background`、`terminal.ansi.*`）（https://zed.dev/schema/themes/v0.2.0.json） | `"theme": "名字"` | `{"mode": "system", "light": .., "dark": ..}` | `theme_overrides` 按主题名分键（https://zed.dev/docs/themes） | 实时生效 |
| **Otty** | TOML `.ottytheme` | 【观察·本机文件】`[meta]`、`[terminal]`、`[token]`，以及 `[titlebar]`、`[tab-bar]`、`[tab]`、`[tab.active]`、`[tab.hover]`、`[sidebar]`、`[panel]`、`[window]`、`[divider]`、`[container]`；用户的 25 个主题里有 12 个只有 `[meta]` 和 `[terminal]` | `theme`、`theme-dark` | `auto-theme-dark-mode` | 主配置的 `foreground`、`palette-N` 等覆盖主题 | 未验证 |
| Terminal.app | `.terminal` profile | 只有终端颜色 | 选 profile | 【事实】自定义 profile 不会跟随系统外观（https://support.apple.com/guide/terminal/change-profiles-text-preferences-trmltxt/mac；"Basic 跟随"这一点只来自搜索摘要） | — | — |

【事实】Ghostty 的文档提醒，主题文件能设任何配置项，所以不要用来源不可信的主题（`Config.zig:575-579`）。
【推断】Sotty 的主题文件只能包含颜色，不能包含行为配置。这样主题可以放心从网上下载，也方便将来做主题分享。

---

## 2. 自带主题库和许可

Sotty 的白名单是 MIT、Apache-2.0、BSD、ISC、Zlib（`deny.toml`）。

| 来源 | 许可 | 规模 | Sotty 能否打包 |
|---|---|---|---|
| iTerm2-Color-Schemes | 【事实】MIT，但正文后面附了一句 "The copyright/license for each individual theme belongs to the author of that theme"；CREDITS.md 只有署名，没有逐个写许可（https://github.com/mbadolato/iTerm2-Color-Schemes/blob/master/LICENSE） | 818 个 scheme | **要审批**。【事实】Ghostty（镜像了上游的 `ghostty-themes.tgz`，见 `build.zig.zon:121`）和 WezTerm（`scheme_data.rs` 里约 1001 个，只在 metadata 里写作者和来源）都整套打包了。【推断】这只说明业界这么做，不等于许可上没问题 |
| tinted-theming（base16/base24） | MIT（https://github.com/tinted-theming/schemes/blob/spec-0.11/LICENSE） | 361 + 210 | 可以，单个 yaml 只有 `author` 字段 |
| Catppuccin | MIT（https://github.com/catppuccin/palette/blob/main/LICENSE） | 4 种 | 可以 |
| Dracula、Nord、Solarized、Rosé Pine、One Dark、GitHub (Primer)、Kanagawa、Everforest | 都是 MIT（URL 见 §11） | — | 可以 |
| Gruvbox | morhetz 原仓库**没有 LICENSE 文件**；gruvbox-community 是 MIT | — | 用 gruvbox-community 那份 |
| Tokyo Night（folke） | Apache-2.0，没有 NOTICE | — | 可以 |
| Otty 的主题 | 闭源产品自带的文件 | — | **不能打包**，只能导入用户本机的文件（§9） |

【推断】不管从哪里取配色，都应该**从各项目官方仓库取值**，不要从 iTerm2-Color-Schemes 转一手。原因有两个：
- 【事实】它的 `gen.py` 在生成时"may adjust colors … to meet the minimum contrast threshold (1.75:1)"（https://github.com/mbadolato/iTerm2-Color-Schemes 的 README），所以转出来的颜色不一定等于原作。
- 每个主题的许可要能追溯到原作者。

---

## 3. 跟随系统外观

| 项目 | 检测方式 | 切终端调色板 | 2031 / DSR 996 | OSC 10/11/4 查询 |
|---|---|---|---|---|
| **Ghostty** | 【事实】对 `NSApp.effectiveAppearance` 做 KVO，再调 `ghostty_app_set_color_scheme`（`macos/Sources/App/AppDelegate.swift:312-326`），然后软重载配置（`src/App.zig:416-439`） | 是，`light:/dark:` 主题跟着切 | 支持。【事实】报告的是 `conditional_state.theme`，也就是**系统外观**，不看实际背景（`src/termio/Termio.zig:777-790`）。配置变化、RIS、外观变化时都会主动推送（`stream_handler.zig:133, 945`；`Surface.zig:4869`） | 支持 |
| **WezTerm** | 【事实】`viewDidChangeEffectiveAppearance` 触发 `config::reload()`（`window/src/os/macos/window.rs:2228-2235`；`wezterm-gui/src/termwindow/mod.rs:923-935`） | 由用户的 Lua 决定 | **不支持**（#6454 和 PR #7723 都还开着） | 支持（`term/src/terminalstate/performer.rs:946-1031`） |
| **Alacritty** | 【事实】忽略 `ThemeChanged`（`alacritty/src/event.rs:2055`） | 否 | 不支持 | 支持 |
| **kitty** | 文档没写机制 | 是，`*.auto.conf` | 【事实】0.38.1 起支持（https://sw.kovidgoyal.net/kitty/changelog/；Contour 规范的采用者表） | 支持。另有自己的 OSC 21 |
| **iTerm2** | — | 是，profile 的浅色/深色两套颜色 | 3.6.6 起支持（来源只有搜索摘要：https://iterm2.com/appcasts/full_changes.txt） | 支持 |
| **Windows Terminal** | — | `colorScheme {light, dark}` 跟着切 | 【事实】不支持。PR #20335 于 2026-07 被拒，维护者认为规范定义不清，应该报告**配色**的明暗，而不是系统的（https://github.com/microsoft/terminal/pull/20335） | 支持（PR #17729） |
| **Warp** | — | 是 | 不支持（#9425） | 不明确（#15229） |
| **Zed** | — | 是 | 【事实】内置终端不通知 TUI（#55453 仍开着） | 未查到 |

**规范**：【事实】`CSI ? 2031 h/l` 开关推送，`CSI ? 996 n` 查询，回复 `CSI ? 997 ; 1 n` 表示深色、`; 2 n` 表示浅色。规范要求"调色板更新时"才推送，用户手动换配色也算（https://contour-terminal.org/vt-extensions/color-palette-update-notifications/）。规范没有定义怎么判定明暗。

**Sotty 现状**：
- 【事实】sotty-vt 已经记录 mode 2031，DECRQM 能正确应答（`crates/sotty-vt/src/modes.rs:70`；`terminal/tests.rs:69`），但 997 推送和 OSC 10/11 还没做（`terminal/dispatch.rs:167` 的注释写着 M2）。
- 【事实】录制显示 Claude Code 会开 2031，Codex 启动时会查 `OSC 10;?`、`OSC 11;?`（`docs/research/recordings-2026-10-20.md`）。

**winit 的坑**：【事实】窗口设过显式 `appearance` 之后，winit 收到 `effectiveAppearance` 变化会直接 return，不发 `ThemeChanged`（`winit-0.30.13/src/platform_impl/macos/window_delegate.rs:462-466`）。sotty-shell §2.6 的对策是：跟随系统时 `set_theme(None)`，主题固定时 `set_theme(Some(..))`。

---

## 4. 可读性保护

| 项目 | 最低对比度 | 粗体 |
|---|---|---|
| Ghostty | 【事实】`minimum-contrast`，默认 1（关闭），按 WCAG 2.0 计算，不作用于 emoji 和图片（`Config.zig:773-784`）。实现很粗暴：低于阈值就直接换成纯黑或纯白（`src/renderer/shaders/shaders.metal:111-124`） | `bold-color = bright` 或指定颜色，默认不提亮（`Config.zig:3903-3920`） |
| WezTerm | `text_min_contrast_ratio`，**只有 nightly**，调前景亮度，建议值 4.5 | `bold_brightens_ansi_colors`，默认 true，只作用于 0–7 号色 |
| Alacritty | 无 | `draw_bold_text_with_bright_colors`，默认 false |
| kitty | `text_fg_override_threshold`，默认 0；可写 `4.5 ratio` 或百分比 | 不提亮，维护者拒绝加这个选项（#197） |
| iTerm2 | Minimum contrast 滑块，往黑或白推；Smart cursor color | Brighten bold text（原文因限流没读到） |
| Windows Terminal | `adjustIndistinguishableColors`：always / indexed / never（官方页没写默认值） | `intenseTextStyle`，默认 `bright` |
| Warp | `enforce_minimum_contrast`，默认 `only_named_colors` | 不提亮（#5566） |
| Zed | `terminal.minimum_contrast`，默认 45，用 APCA 算法 | 无 |

【推断】有两点可以借鉴：
- 只调整"主题里的命名色"（Warp、Windows Terminal 的 indexed 模式），不动程序用真彩色指定的颜色，避免改掉用户刻意选的颜色。
- 调亮度、不直接换黑白（WezTerm 的做法），比 Ghostty 的硬切更不突兀。

【事实】Sotty 已经用测试守住主题本身的对比度：浅色主题前景对背景 ≥ 7，ANSI 色 ≥ 3；深色主题的 4 号蓝 ≥ 4.5（`crates/sotty-render/src/theme.rs` 的测试）。

---

## 5. macOS 标题栏和 tab 栏融合

| 项目 | 做法 | AppKit 机制 |
|---|---|---|
| **Ghostty** | `macos-titlebar-style = native / transparent（默认） / tabs / hidden`（`Config.zig:3420-3457`）。transparent 让标题栏跟终端背景同色，并会实时跟随 OSC 11 | 【事实】`titlebarAppearsTransparent = true`；按背景亮度设 `NSAppearance(.aqua/.darkAqua)`；给私有视图 `NSTitlebarContainerView`、`NSTitlebarView` 的 layer 上色；macOS 26 以后还要隐藏 `NSVisualEffectView` 和 glass 视图（`macos/Sources/Features/Terminal/Window Styles/TransparentTitlebarTerminalWindow.swift:61-131`）。【推断】要碰私有视图，是因为它用了原生 NSWindow tab。Sotty 没用原生 tab，所以不需要这些 |
| **WezTerm** | `window_decorations = "INTEGRATED_BUTTONS|RESIZE"`，fancy tab bar 画进标题栏 | 【事实】`NSFullSizeContentViewWindowMask`、`setTitlebarAppearsTransparent_`、`setTitleVisibility_(Hidden)`、隐藏 `NSTitlebarContainerView`。**窗口上不调 `setAppearance`**；红绿灯不挪，只在左边留 70px（源码注释写着 `FIXME: determine exact width`）（`window/src/os/macos/window.rs:1449-1511`；`fancy_tab_bar.rs:376-449`） |
| **Alacritty** | `decorations = "Transparent" / "Buttonless"` | winit 的 `with_titlebar_transparent`、`with_fullsize_content_view`、`with_title_hidden`；Buttonless 再加 `with_titlebar_buttons_hidden`（`alacritty/src/display/window.rs:346-357`） |
| **kitty** | `macos_titlebar_color = system / background / 颜色`；`hide_window_decorations titlebar-only` | 只读了文档，没有机制细节 |
| **iTerm2** | Minimal、Compact 主题下 tab 放进标题栏；tab 在底部或左侧时，鼠标移到左上角才显示红绿灯（https://iterm2.com/documentation-preferences-appearance.html） | 只读了文档 |
| **Warp** | tab 栏就在标题栏位置；`workspace_decoration_visibility = on_hover` 时，窗口模式下不显示红绿灯（https://docs.warp.dev/terminal/appearance/tabs-behavior/） | 只读了文档 |

**Sotty**：方案 A 已经审过（sotty-shell §0、§2.3）：
- winit 的三个参数：透明标题栏、内容铺满、隐藏标题；
- tab 栏高度等于系统标题栏高度，本机实测 32 pt；
- 用 `set_theme` 设置 NSWindow 的 appearance；
- 窗口背景色设成主题背景色；
- 不碰私有视图。

本文对这一节没有异议，只补两点：
1. **标题栏颜色 = 主题的 chrome 背景色**，也就是 tab 栏和侧栏的底色，不另设"titlebar 色"。标题栏区域本来就是我们自己画的，多一个 token 反而容易让两者不一致。
2. ~~【推断】`NSWindow.backgroundColor` 建议用 chrome 背景色，不用终端背景色。~~ 被 `docs/research/liquid-glass.md` §4.2 取代：orchestrator 定 `NSWindow.backgroundColor` 一律用 `terminal.bg`，第 4a 阶段前后、macOS 26+ 和 14/15 都一样。理由：改尺寸时新露出来的是右边和下边，挨着终端网格，不是 tab 栏；26+ 的原生 chrome 上 chrome 背景色本来就不起作用；一条规则最简单。

---

## 6. tab 位置

| 项目 | 位置 | 配置键 | 竖排时长标题和状态 |
|---|---|---|---|
| kitty | 上、下、左、右（0.48.0 起支持左右，2026-07） | `tab_bar_edge`、`tab_bar_style` | 【事实】`tab_title_max_length`、`tab_title_max_lines`（只对竖排生效，默认 1）、`tab_title_wrap`（换行，最后一行加省略号）；状态写在 `tab_title_template` 里，比如 `{bell_symbol}{activity_symbol}` |
| iTerm2 | 上、下、左、右 | Appearance → Tab bar location | 活动指示、蓝点表示有新输出；标题支持基本 HTML；文档没写怎么截断 |
| Warp | 横排，或左侧竖排 | `[appearance.vertical_tabs] enabled` | 【事实】有 Compact（一行标题加一行副标题）和 Expanded（另加 cwd、branch、diff、PR）两种模式；状态徽标叠在图标右下角，进行中、完成、出错、取消、阻塞各用一种颜色；Claude Code、Codex 显示品牌图标；未读用 accent 色圆点；悬停卡片显示完整信息（https://docs.warp.dev/terminal/windows/vertical-tabs） |
| WezTerm | 上、下 | `tab_bar_at_bottom` | 不支持竖排（#3537 仍开着） |
| Windows Terminal | 只有上 | — | 竖排需求 #835 仍开着；长标题靠 `tabWidthMode` |
| Ghostty | 原生 tab，只在上方 | — | #2548（竖排 tab）创建后 1 分钟被关掉 |
| Zed | 终端面板可以停靠在下、左、右，面板内只有横排 tab | `terminal.dock` | — |

【推断】Warp 的竖排 tab 和 Sotty 的目标最接近：agent 状态徽标、两行信息、悬停显示完整内容。kitty 的"最多 N 行，超出部分在最后一行加省略号"是长标题最简单的处理办法。

---

## 7. 字体回退和 Nerd Font

**本机实验**【观察】：用 Swift 调 `CTFontCreateForString`，主字体设为 Menlo，结果如下：

| 码位 | 所属图标集 | 回退结果 |
|---|---|---|
| U+E0A0、E0B0 | Powerline | LastResort |
| U+F07B、F0E7 | Font Awesome | LastResort |
| U+F418 | Octicons | LastResort |
| U+E725、E7A8 | Devicons | LastResort |
| U+F0001 | MDI（补充私用区 A） | **MapleMono-NF-CN-Regular** |
| U+4E2D（中） | — | PingFangSC-Regular |

- 结论：BMP 私用区里的码位，系统回退不会选用户装的字体；补充私用区里的码位会。主字体换成 Maple Mono NF CN 后，上面所有码位它自己都有。
- 【事实】`dev/sotty-render` 的 `9fe19ac` 修了这个问题：查找顺序改成主字体 → `[font] fallback` 列表 → 系统回退，并且私用区码位不再交给系统回退。提交说明里还提到，U+E0A0 曾经被 STIX Two Math 抢走，画出来是错的符号。
- 【事实】Powerline 的 U+E0B0–E0BF 由 sotty-render 程序化绘制，不依赖字体（`crates/sotty-render/src/sprite/powerline.rs`）。

**其他终端怎么做**：
- 【事实】Ghostty 把 `SymbolsNerdFont-Regular.ttf`（v3.4.0）用 `@embedFile` 编进程序，放在内置 JetBrains Mono 之后、Apple Emoji 之前，作为回退（`src/font/embedded.zig:12`；`src/font/SharedGridSet.zig:320-333`；`build.zig.zon:112`）。
- 【事实】`src/font/res/README.md` 的许可列表里没有这个字体。
- 【事实】WezTerm 自带 `SymbolsNerdFontMono-Regular.ttf`（3.3.0）。它的 `LICENSE.md` 说只取"clearly distributed under the terms of the OFL 1.1"的图标集，并且排除了 Pomicons。
- 【观察】实际统计 WezTerm 这个字体文件，它包含 Pomicons 11 个、Font Awesome 1487 个、Codicons 439 个、Font Logos 130 个，覆盖范围和上游完整版几乎一样。所以它的许可说明和文件内容不符。

**Nerd Fonts Symbols Only v3.4.0 的许可构成**【事实】：
- release zip 里的 `LICENSE` 是 MIT。
- 字体 name 表没有 License 字段。
- 但字体里实际合并了多套图标集，各自许可不同（https://github.com/ryanoasis/nerd-fonts/blob/master/src/glyphs/README.md，license-audit.md）：

| 图标集 | 许可 | 在不在白名单 | starship nerd-font 预设用到几个【观察】 |
|---|---|---|---|
| Seti-UI + Custom、Devicons、Octicons、Powerline、Powerline Extra、IEC Power、Font Awesome Extension | MIT | 在 | 24 + 21 + 5 + 0 + 0 + 0 + 2 |
| Material Design Icons | Apache-2.0 | 在 | 25 |
| Font Awesome 6.5.1 | **CC BY 4.0**（SVG 图标） | 不在 | 13 |
| Codicons | **CC BY 4.0** | 不在 | 3 |
| Weather Icons、Pomicons（保留字体名 "Pomicons"） | **OFL-1.1** | 不在 | 0 |
| Font Logos | **Unlicense**（品牌图标是各公司的商标） | 不在 | 35 |

【观察】starship 的 nerd-font 预设一共用了 128 个不同的图标，其中 51 个（40%）来自非白名单的图标集（`starship/starship` 仓库 `docs/public/presets/toml/nerd-font-symbols.toml`）。

【推断】只裁剪出 MIT 和 Apache 的部分，提示符图标仍会有四成缺失。要么打包完整字体（需要审批 OFL-1.1、CC BY 4.0、Unlicense，三者都允许商业分发，要求是署名或附带许可文本），要么不打包，靠用户自己装的字体。

【事实】用户装的 Maple Mono 是 OFL-1.1（https://github.com/subframe7536/maple-font/blob/v7/OFL.txt）。只读取用户已安装的字体，不牵涉打包。

---

## 8. 配置文件约定

| 项目 | 位置 | 格式 | 重载 | 报错 |
|---|---|---|---|---|
| Ghostty | 【事实】先读 `$XDG_CONFIG_HOME/ghostty/config.ghostty`，macOS 再读 `~/Library/Application Support/com.mitchellh.ghostty/config.ghostty`，两份都存在就都加载（`src/config/Config.zig:4245-4290`）。1.3.0 前的文件名是 `config` | `key = value` | 手动 ⌘⇧, | 弹原生窗口列出错误，提供 Ignore 和 Reload Configuration 两个按钮（`macos/Sources/Features/Settings/ConfigurationErrorsView.swift`）；另有 `ghostty +validate-config` |
| WezTerm | 【事实】`--config-file` → `$WEZTERM_CONFIG_FILE` → `~/.wezterm.lua` → `$XDG_CONFIG_HOME/wezterm/wezterm.lua`。**源码顺序和文档流程图相反**，以源码为准（`config/src/config.rs:1028-1056`） | Lua | 自动，用 notify | 失败时保留旧配置，弹一个错误文本窗口（`mux/src/connui.rs:444-453`） |
| Alacritty | `$XDG_CONFIG_HOME/alacritty/alacritty.toml` → `~/.config/alacritty/alacritty.toml` → `~/.alacritty.toml`。0.13 从 YAML 改成 TOML，YAML 文件仍然能读，同时提示迁移 | TOML | 自动，去抖 10 ms | 窗口底部的 message bar；失败时保留旧配置 |
| kitty | `~/.config/kitty/kitty.conf` | 自有的 `key value` 格式 | 自动或手动 | 文档没写 |
| iTerm2 | plist，加上 `~/Library/Application Support/iTerm2/DynamicProfiles` | plist/JSON | 目录变化时重载 | 只要有一个文件坏了，整个目录都不处理 |
| Warp | `~/.warp/settings.toml` | TOML | 保存即生效 | 顶部出现警告横幅，出错的项回退到默认值，横幅上有 "Open settings file" 按钮（https://docs.warp.dev/terminal/settings） |
| Windows Terminal | `%LOCALAPPDATA%\Packages\…\LocalState\settings.json` | JSON | 自动 | 弹窗提示，回退到默认值 |
| Zed | `~/.config/zed/settings.json` | JSON（允许注释） | 实时 | 通知（只有搜索摘要佐证） |
| **Sotty 现状** | 【事实】`~/.config/sotty/config.toml`（`crates/sotty-app/src/config.rs`，main 分支 `e57b516`） | TOML，现在只有 `[font] family/size/fallback` | 还没做 | 不崩溃，用默认值启动；不认识的键只提示，不算错；单项值越界时只把那一项换成默认值 |

【推断】有两种报错做法值得照搬：
- 出错的项回退到默认值，其他项照常生效（Warp、Sotty 现在的做法）；
- 重载失败时保留旧配置（WezTerm、Alacritty）。

iTerm2 那种"一个错就整体不生效"不可取。

---

## 9. 配置导入和互通

### 9.1 公共核心的映射

| 概念 | Ghostty | Otty【本机文件】 | `.itermcolors` | Alacritty | WezTerm | kitty | Windows Terminal |
|---|---|---|---|---|---|---|---|
| 前景 / 背景 | `foreground` / `background` | 同 Ghostty | `Foreground Color` / `Background Color` | `colors.primary.foreground/background` | `colors.foreground/background` | `foreground` / `background` | scheme 的 `foreground` / `background` |
| 16 色 | `palette = N=#hex`，重复 16 行 | 主配置是 `palette-0`…`palette-15`；主题文件里是 `palette = [16 个]` | `Ansi 0 Color`…`Ansi 15 Color` | `colors.normal.*` 加 `colors.bright.*`，按颜色名分键 | `colors.ansi` 和 `colors.brights`，各 8 个 | `color0`…`color15` | `black`…`brightWhite` |
| 光标 | `cursor-color`、`cursor-text` | `cursor` | `Cursor Color`、`Cursor Text Color` | `colors.cursor.cursor/text` | `cursor_bg`、`cursor_fg`、`cursor_border` | `cursor`、`cursor_text_color` | `cursorColor` |
| 选区 | `selection-background/foreground` | `selection-background` | `Selection Color`、`Selected Text Color` | `colors.selection.background/text` | `selection_bg/fg` | `selection_background/foreground` | `selectionBackground` |
| 字体 | `font-family`，可重复，后面的是回退 | `font-family = "Maple Mono NF CN Medium"` | 不含字体 | `font.normal.family` | Lua 的 `wezterm.font(..)` | `font_family` | `font.face` |
| 字号 | `font-size`（pt） | `font-size` | — | `font.size`（pt） | `font_size` | `font_size` | `font.size` |
| 行高 | `adjust-cell-height`：整数是 px，`20%` 是百分比（`Config.zig:414-427`） | `adjust-cell-height = "15%"` | — | `font.offset.y`，整数 px | `line_height = 1.2`，倍数 | `modify_font cell_height`，单位可以是 px、%、pt | 【未查到】官方 appearance 页没有 cellHeight |
| 浅色/深色 | `theme = light:X,dark:Y` | `theme`、`theme-dark`、`auto-theme-dark-mode` | 9 个文件有 `Ansi N Color (Light)/(Dark)` 双套键【观察】 | 无 | 写 Lua 代码 | `*.auto.conf` 文件 | `colorScheme: {light, dark}` |

**精度和色彩空间**【观察】，基于 818 个 `.itermcolors` 的统计：
- 分量是 0–1 的浮点，通常保留 4–5 位小数。【推断】1/255 ≈ 0.0039，所以 4 位小数足够让 8 bit 值往返无损。
- `Color Space` 有三种取值：
  - 多数文件是 `sRGB`；
  - **29 个文件用 `P3`**，**27 个用 `Calibrated`**；
  - **147 个文件没有这个键**。
- 【推断】
  - P3 的颜色要转换到 sRGB，超出色域的部分会被裁剪；或者 Sotty 以后支持 P3 输出（Ghostty 有 `window-colorspace = display-p3`，`Config.zig:2202-2212`）。
  - Calibrated 和缺键的情况应当按 generic/calibrated RGB 处理，在 macOS 上用 `NSColor.usingColorSpace(.sRGB)` 转换。这一点**待验证**：iTerm2 对缺键文件的解释没有查到文档。
- 其他格式都用 8 bit hex，没有精度问题。【事实】Ghostty 还接受 X11 颜色名（`Config.zig:604`），导入时需要一张名称表。
- 字体名：Otty 写的 `Maple Mono NF CN Medium` 是"族名 + 字重"。【实测】CoreText 按这个全名找到的就是 Medium 字重（f4a23cee，见 `docs/design/sotty-render.md`），导入时原样写进 `family`，不拆字重。

### 9.2 映射不干净的部分

| 类别 | 差异 | 值不值得做 best-effort 映射 |
|---|---|---|
| 快捷键 | 语法完全不同：Ghostty 是 `keybind = super+t=new_tab`，带 `global:`、`unconsumed:` 前缀和 `a>b` 序列（`Config.zig:1776-1941`）；kitty 是 `map cmd+t new_tab`；Alacritty 是 `[[keyboard.bindings]]`；WezTerm 是 Lua 表；Windows Terminal 是 `actions` 数组。动作名也各家自定 | 【推断】v1 **不导入**，只在报告里列出来。值得映射的只有十来个通用动作（新 tab、关 tab、切 tab、复制粘贴、字号），等 Sotty 的命令表稳定后再说 |
| UI chrome token | 只有 Otty、WezTerm（`tab_bar`、`window_frame`）、kitty（`*_tab_*`）、Windows Terminal（`themes`）有，粒度各不相同；Ghostty 的 `window-titlebar-*` 只在 GTK 上生效 | 【推断】**只对 Otty 做**。它是用户正在用的来源，`[tab-bar]`、`[tab.active]`、`[tab.hover]`、`[sidebar]`、`[titlebar]` 的 background/foreground 能对上 Sotty 的 ui token；`radius`、`shadow`、`material`、`padding` 这类不映射。其他来源的 UI 一律从调色板推导 |
| 行为选项 | scrollback、光标样式、option-as-alt、复制即选、shell integration、`open-with-app`、`sidebar-width` 等，各家语义不同 | 【推断】只映射 Sotty 已有、语义相同的几项（以后会有 `tab_position`、侧栏宽度），其余进报告 |
| 主题引用 | 导入时主题名不一定在 Sotty 里有，比如用户的 `theme = "Catppuccin Mocha"` | 【推断】Sotty 自带同名主题就引用；没有就把颜色展开写进导入结果 |

### 9.3 iTerm2-Color-Schemes 是事实上的交换中心

- 【事实】源格式是 YAML，扩展自 Gogh 格式；`tools/gen.py` 按模板生成其他格式（README 的 "Have a theme in another format?" 一节）。
- 【事实】生成的格式有：iTerm2、Terminal.app、Ghostty、**Otty**、kitty、Alacritty、WezTerm、Windows Terminal、Konsole、foot、Rio、Xresources、VS Code、vim、termux 等 40 多个目录。`otty/` 和 `schemes/` 一样，都是 818 个文件（GitHub tree API，`86a776d`）。
- 【事实】许可见 §2：外层是 MIT，单个主题的权利归各作者。
- 【推断】
  - 对 Sotty 来说，读懂 Ghostty 格式和 `.itermcolors` 两种，就能吃下这个仓库的全部内容。
  - 以后可以给上游提一个 Sotty 模板，让 Sotty 格式也被批量生成。这比自己打包整套更好，因为许可问题留在上游，用户自己下载。

### 9.4 Ghostty 配置语法里，写解析器要注意的地方

【事实】出处是 `src/cli/args.zig:1440-1500` 和 `src/config/Config.zig`：

1. **逐行解析**：先去掉首尾空白和 CR，空行跳过；**只有行首是 `#` 才算注释**，没有行尾注释。在第一个 `=` 处切开，键和值各自去空白；值两端都是 `"` 时去掉引号。
2. **重复键**：
   - 列表类型（`font-family`、`palette`、`keybind`、`config-file`）是追加；标量是后写的覆盖先写的。
   - `font-family = ""` 这样的空值会清空列表（`Config.zig:164-170`）。
   - 后写的 `font-family` 是前面的回退字体，不是覆盖。
3. **include**：
   - `config-file = 路径` 可以写多次，相对路径以所在文件为基准；路径前加 `?` 表示文件不存在时不报错；有环就报错。
   - **被 include 的文件在当前文件读完之后才加载**，所以不管 `config-file` 这一行写在哪里，被 include 文件里的值都会覆盖当前文件里的同名项（`Config.zig:2578-2605`）。
4. **主题查找**：
   - 写绝对路径时只读那个文件；
   - 写名字时，先找 `~/.config/ghostty/themes/`，再找 `Ghostty.app/Contents/Resources/ghostty/themes/`，区分大小写，名字里不能有路径分隔符（`Config.zig:556-573`）。
5. **浅色/深色**：`theme = light:X,dark:Y`，顺序不限，两边都要写，空白会被去掉（`Config.zig:590-596`）。
6. **两个默认位置都会加载**：XDG 先读，App Support 后读（§8）。
   - 【观察·本机文件】用户的 `~/Library/Application Support/com.mitchellh.ghostty/config.ghostty` 是空的。
7. **键名和 CLI 的 `--key=value` 一一对应**，所以导入器可以复用同一个"键 → 值"解析器。

【观察·本机文件】Otty 的 `~/.config/otty/config.toml` **不是合法的 TOML**：`open-with-app` 写了两次，Python `tomllib` 报 "Cannot overwrite a value"。它实际上是 Ghostty 风格的"重复键就是列表"。【推断】Otty 导入器要用按行读取的宽松解析器，不能直接交给 `toml` crate。`.ottytheme` 文件是合法的 TOML，可以用 `toml` crate 解析（用户的 25 个主题用 `tomllib` 全部解析成功）。

### 9.5 建议【推断/建议】

1. **一次性转换，不在运行时读别家配置。**
   - 做 `sotty import ghostty|otty|itermcolors [路径]`：读取源文件，写出 `~/.config/sotty/config.toml` 的片段，以及 `~/.config/sotty/themes/*.toml`。最后打印一份报告，分"已映射""近似映射（比如单位换算）""未映射"三栏列出每个键。
   - 已有配置时不覆盖，先输出到 stdout 或 `.imported.toml`，让用户自己合并。
   - 理由：
     - 运行时读别家配置会有两份真相；
     - 别家的格式会变，比如 Ghostty 1.3 改了文件名，Otty 的格式没有公开规范；
     - 用户改了 Ghostty 配置，却在 Sotty 里看到效果，这会让人困惑。
2. **键名保持 Sotty 现在的 TOML 分节和 snake_case**（`[font] family`、`[window] tab_position`），不学 Ghostty 的扁平 kebab 键。
   - 【事实】sotty-aa 已经发布了 `[font]` 分节，sotty-shell §5 也定了 snake_case。
   - 【观察】Otty 学了 Ghostty 的键名，代价是文件不是合法 TOML，主配置和主题文件里调色板的写法也不一样（`palette-N` 和数组）。
   - 【推断】迁移的便利交给导入器来解决，比在键名上迁就更彻底。
3. **v1 的导入器**：
   - **Otty**：用户的实际来源。导入主题、`theme-dark`、`auto-theme-dark-mode`、字体族、字号、行高、颜色覆盖，再加 `.ottytheme` 的 `[terminal]` 和部分 UI token。
   - **Ghostty**：生态最大，而且是 iTerm2-Color-Schemes 的 Ghostty 输出格式。导入同样这几项，以及 `theme = light:,dark:`。
   - **`.itermcolors`**：只导入主题，覆盖所有老主题。
   - Alacritty、kitty、WezTerm 放到以后。WezTerm 的 Lua 没法静态解析，只能导入它的 TOML scheme 文件。
   - 另一种更轻的做法：Sotty 的 `theme` 直接接受 Ghostty 格式的主题文件路径，只读颜色类的键。好处是用户从网上下载的 Ghostty 主题可以直接用。**交给用户决定**（§10.10）。

---

## 10. Sotty 的建议方案【推断/建议】

本节全部是建议，供用户和 orchestrator 决定。

### 10.1 配置文件

- 主配置沿用已经发布的 `~/.config/sotty/config.toml`，格式 TOML。`$XDG_CONFIG_HOME` 是绝对路径时优先用它（a63d413 已实现）。不用 `~/Library/Application Support`：dotfiles 用户习惯 `~/.config`，Alacritty、kitty、WezTerm、Zed 都在这里，Ghostty 也兼容。
- 用户主题放 `~/.config/sotty/themes/<名字>.toml`；自带主题打进 app bundle 的 Resources。同名时用户主题优先。
- 键名用 snake_case 和分节（sotty-shell §5）。
- **热重载**：
  - 监视主配置文件、`themes/` 目录和当前生效的主题文件，加 100 ms 去抖。
  - 重读后和旧的 `Config` 比较，只重建变化的部分（`config.rs` 的模块注释已经预留了这个做法）。
  - 再加一个菜单命令 "Reload Configuration"（⌘⇧,，和 Ghostty 一致）。
  - 【待验证】文件监视用 FSEvents（sotty-platform）还是 `notify` crate，要先用 `cargo deny` 查 notify 的许可。
- **报错**：
  - 解析失败时保留旧配置（启动时就用默认值）；
  - 在窗口顶部用自绘浮层提示 "Config has 2 problems"，附 "Open config file" 按钮；
  - 文案用英文，大小写按 AGENTS.md，不加感叹号；
  - 另外提供 `sotty validate-config`（sotty-cli）。

### 10.2 主题文件 schema

```toml
# ~/.config/sotty/themes/catppuccin-mocha.toml   —— 只允许颜色，不允许行为配置
[meta]
name = "Catppuccin Mocha"
appearance = "dark"            # light | dark；省略时按 background 的亮度计算

[terminal]                     # 必填：foreground、background、palette
foreground = "#cdd6f4"
background = "#1e1e2e"
palette = ["#45475a", "#f38ba8", "#a6e3a1", "#f9e2af", "#89b4fa", "#f5c2e7", "#94e2d5", "#bac2de",
           "#585b70", "#f37799", "#89d88b", "#ebd391", "#74a8fc", "#f2aede", "#6bd7ca", "#a6adc8"]
cursor = "#f5e0dc"             # 以下可省
cursor_text = "#1e1e2e"
selection_background = "#585b70"
selection_foreground = "#cdd6f4"
# indexed = { 16 = "#…" }      # 16–255 默认是 xterm 色立方

[ui]                           # 全部可省，缺的从 [terminal] 推导
chrome_background = "#181825"  # tab 栏、侧栏、标题栏区域（同一个 token）
chrome_background_inactive = "#1e1e2e"   # 窗口失焦
tab_active_background = "#313244"
tab_hover_background = "#252536"
text = "#cdd6f4"
text_dim = "#9399b2"
border = "#313244"             # 分隔线、侧栏边线
accent = "#89b4fa"             # 焦点、未读圆点
status_blocked = "#f9e2af"
status_done = "#89b4fa"
status_error = "#f38ba8"
overlay_background = "#181825"
overlay_border = "#45475a"
overlay_text = "#cdd6f4"
```

- `[ui]` 和现在的 `UiColors` 一一对应：`tab_bar_bg` → `chrome_background`，`separator` → `border`，其余同名。新增 `chrome_background_inactive` 和 `accent`。token 怎么增减要先和 sotty-31 对齐（sotty-shell §2.6）。
- **推导规则**：
  - `chrome_background` = background 往 text 方向混 4%（深色主题）或往黑色方向混 4%（浅色主题）；
  - `text_dim` = foreground 和 background 混 40%；
  - `accent` = palette[4]；
  - 三个状态色分别取 palette[3]、palette[4]、palette[1]，取完再用对比度测试兜底。
  - 推导结果要满足 §4 的对比度测试，不满足时按 WCAG 往黑或白方向调亮度。

### 10.3 选主题、浅色/深色和覆盖

```toml
theme = { light = "Sotty Light", dark = "Sotty Dark" }   # 跟随系统；或 theme = "Catppuccin Mocha" 固定

[colors.terminal]          # 局部覆盖，键和主题文件相同，全部可省
palette = { 4 = "#5c8aff" }   # 覆盖时用"下标 → 颜色"的表，只改一个色
[colors.ui]
accent = "#5c8aff"

[text]
minimum_contrast = 1.1     # WCAG 比值，1 为关闭
bold_is_bright = false
```

- `theme` 写成字符串表示固定主题：`set_theme(Some(主题的 appearance))`，红绿灯、菜单这些原生控件跟着主题走。写成表表示跟随系统：`set_theme(None)`，在 `ThemeChanged` 时切换（sotty-shell §2.6）。
- `theme` 的值可以是名字，也可以是绝对路径。
- `minimum_contrast` 只作用于主题里的命名色（16 色和默认前景、背景），不动程序指定的真彩色，不动 emoji、图片和程序化字形。实现上调亮度，不直接换成纯黑白。默认 1.1，只防止"完全看不见"。
- 粗体默认不提亮，和 Ghostty、Alacritty、kitty 一致。

### 10.4 自带主题

- **v1 自带**：Sotty Dark、Sotty Light（自有），加上一份精选，配色值都从各项目官方仓库取，全部是 MIT 或 Apache-2.0，**不需要审批**：
  - Catppuccin（Latte、Frappé、Macchiato、Mocha）
  - Dracula
  - Nord
  - Solarized（Light、Dark）
  - Rosé Pine（三种）
  - One Dark
  - GitHub（Light、Dark，取自 Primer）
  - Gruvbox（Light、Dark，取自 gruvbox-community）
  - Tokyo Night（Night、Day，Apache-2.0）
  - Kanagawa
  - Everforest

  共约 20 个，每一个都在 `scripts/third-party-licenses.sh` 的 `vendored` 列表里登记来源和 LICENSE。
- **整套 iTerm2-Color-Schemes 不打包**（要审批）。用户想要更多主题时，自己下载 Ghostty 格式或 `.itermcolors`，再用 §9.5 的导入器或直接引用。
- 2026-11-12 用户决定：装了 Ghostty 的用户，`sotty import ghostty --themes` 从本机的 Ghostty.app 读它自带的这套主题，转进用户自己的 `~/.config/sotty/themes/`；Ghostty 配置里引用的自带主题也这样转。Sotty 仍然不打包、不分发（sotty-shell §9.3）。

### 10.5 标题栏

沿用 sotty-shell 已审过的方案 A，主题这边只补三点：
- 标题栏区域画 `ui.chrome_background`，失焦时画 `chrome_background_inactive`；
- `NSWindow.appearance` 由主题的 `appearance` 决定；
- 窗口背景色用 `chrome_background`，和 sotty-shell §2.6 写的 `terminal.bg` 不同，见 §5 第 2 点，待用户看效果后定。

### 10.6 tab 位置

```toml
[window]
tab_position = "top"      # top | left | right
sidebar_width = 220       # 竖排时，160–400

[tabs]
title_lines = 2           # 竖排时标题最多几行，超出部分在最后一行末尾加省略号
```

竖排 tab 的样式（参考 Warp 和 kitty）：
- 第一行是标题，第二行是 cwd 或 agent 的 msg，用 `text_dim` 色；
- 状态徽标叠在左侧图标上，blocked、done、error 各用一种状态色，bypass 用锁形图标；
- 悬停显示完整标题；
- 不用 sparkles 一类的图标。

### 10.7 字体回退

1. **现在**：`[font] fallback` 已经实现（`9fe19ac`）。用户在 `config.toml` 写下面任意一种即可：
   - `family = "Maple Mono NF CN"`，自带 PUA 和中文字形，推荐；
   - `fallback = ["Maple Mono NF CN"]`。
2. **开箱即用**，二选一，交给用户决定：
   - (a) **不打包，自动探测**：私用区码位在主字体和 fallback 里都找不到时，在已安装字体里找名字含 "Nerd Font"、"NF" 或 "Symbols Nerd Font" 的字体族，只查一次，结果缓存。找不到就画 LastResort 方框，并提示一次 "Install a Nerd Font or set font.fallback"。不需要审批。
   - (b) **打包 Symbols Nerd Font**：需要 orchestrator 审批 OFL-1.1、CC BY 4.0 和 Unlicense 三种许可。附上 Nerd Fonts 的 MIT LICENSE，再加一份按图标集列出的许可清单。不要照抄 WezTerm 那种和文件内容不符的声明。
   - 只裁剪出 MIT 部分的做法不推荐，见 §7 的统计。
3. 这一节只放行高（`[font] cell_height`）的提案，因为导入 Otty 时会用到 `adjust-cell-height = "15%"`；实现不在主题范围内。要不要做，交给用户（§10.10）。

### 10.8 2031 和 OSC

- **DSR 996 总是应答**，返回**当前生效主题**的 appearance（`[meta] appearance`，没写就按背景亮度算），不返回系统外观。所以主题固定时，结果不受系统设置影响。这一点和 Ghostty 不同，和 Windows Terminal 维护者的看法一致，也满足 Contour 规范"调色板更新时推送"的要求。
- **开了 mode 2031 时，以下情况推送 `CSI ? 997 ; 1|2 n`**：
  - 生效主题换了（系统外观切换，或配置重载换了主题）；
  - 颜色变了（同一主题改了覆盖项）。

  即使明暗没变也推送，因为 Claude Code 这类程序收到通知后会重新查 OSC 11。
- **OSC 10/11/12/4 查询**：按 sotty-vt M2 的计划，从当前调色板应答，格式 `rgb:rrrr/gggg/bbbb`，终止符和查询的一样。
- **切换主题时的处理**：清掉程序用 OSC 4/10/11 设过的动态颜色（kitty 也这样做），再推送 997，让程序自己重新设置。
- 内核接口保持不变：`set_palette` 时由 app 告诉内核新的 appearance，内核负责推送。具体接口要和 sotty-vt 对齐。

### 10.9 实现顺序（建议）

1. 主题文件解析和推导：`sotty-render::theme` 加 `from_toml`，配合推导规则和对比度测试。
2. `config.toml` 增加 `theme`、`[colors]`、`[text]`、`[window]`，以及热重载。
3. 外观切换的链路：`set_theme`、`ThemeChanged`、`set_palette`、997 推送。
4. 自带主题（约 20 个）和许可登记。
5. `sotty import otty|ghostty|itermcolors`。

### 10.10 需要用户决定的问题

> **2026-10-20 用户决定：全部按建议。**
> 1. Nerd Font：自动探测本机已安装的 Nerd Font，不打包；找不到时提示一次。
> 2. 默认主题：跟随系统，`{ light = "Sotty Light", dark = "Sotty Dark" }`。
> 3. 只自带约 20 个 MIT/Apache 主题，不打包整套 iTerm2-Color-Schemes。
> 4. Ghostty 主题文件必须先导入，Sotty 只认自己的格式。
> 5. v1 做 Otty、Ghostty、`.itermcolors` 三个导入器，先做 Otty。
> 6. `minimum_contrast` 默认 1.1。
> 7. 窗口背景色用终端背景色。
> 8. 加 `[font] cell_height`。
> 9. 切换主题时清掉程序用 OSC 设的动态颜色，再推送 997。
> 另外：配置键名保持 TOML 分节加 snake_case（§9.5）。


1. **开箱时的 Nerd Font 方案**：(a) 自动探测已安装字体，不打包；还是 (b) 打包 Symbols Nerd Font（需要审批 OFL-1.1、CC BY 4.0、Unlicense）？
2. **默认主题**：默认值是 `{ light = "Sotty Light", dark = "Sotty Dark" }` 跟随系统，还是固定深色？用户的电脑是浅色模式。
3. **自带主题的范围**：§10.4 那约 20 个够不够？要不要申请整套 iTerm2-Color-Schemes？
4. **Ghostty 主题文件**：是"直接引用"（`theme = "/path/to/ghostty-theme"`），还是"只能先导入"？
5. **v1 的导入器**：是 Otty、Ghostty、`.itermcolors` 三个，还是只做 Otty？
6. **`minimum_contrast` 默认值**：1.1（只防止看不见），还是更积极的 3 或 4.5？
7. **窗口背景色**：用 chrome 背景色还是终端背景色（§5）？
8. **要不要加 `[font] cell_height`**：Otty 的配置里有 `adjust-cell-height = "15%"`。
9. **主题切换时程序设的动态颜色**：清掉（建议）还是保留？

---

## 11. 主要出处

- Ghostty（`experiments/.tools/ghostty` @765ea37）：
  - `src/config/Config.zig`
  - `src/config/file_load.zig`
  - `src/cli/args.zig`
  - `src/termio/Termio.zig`
  - `src/Surface.zig`
  - `src/App.zig`
  - `src/font/{embedded.zig,SharedGridSet.zig,res/README.md}`
  - `src/renderer/shaders/shaders.metal`
  - `macos/Sources/App/AppDelegate.swift`
  - `macos/Sources/Features/Terminal/Window Styles/`
  - `build.zig.zon`
- WezTerm @e2a98e1：
  - `config/src/{color.rs,config.rs,lib.rs}`
  - `window/src/os/macos/window.rs`
  - `wezterm-gui/src/termwindow/`
  - `LICENSE.md`
  - `assets/fonts/`
  - issue #3537、#6454
- Alacritty @5421470：
  - `extra/man/alacritty.5.scd`
  - `alacritty/src/{event.rs,display/window.rs,config/}`
  - https://github.com/alacritty/alacritty-theme
- winit 0.30.13：`src/platform_impl/macos/window_delegate.rs:440-480, 1675-1692`
- 规范：https://contour-terminal.org/vt-extensions/color-palette-update-notifications/
- kitty：
  - https://sw.kovidgoyal.net/kitty/conf/
  - https://sw.kovidgoyal.net/kitty/kittens/themes/
  - https://sw.kovidgoyal.net/kitty/changelog/
- iTerm2：
  - https://iterm2.com/documentation-preferences-appearance.html
  - https://iterm2.com/documentation-escape-codes.html
  - https://iterm2.com/documentation-dynamic-profiles.html
- Warp：
  - https://docs.warp.dev/terminal/appearance/custom-themes
  - https://docs.warp.dev/terminal/windows/vertical-tabs
  - https://docs.warp.dev/terminal/settings/all-settings/
- Windows Terminal：
  - https://learn.microsoft.com/en-us/windows/terminal/customize-settings/themes
  - https://learn.microsoft.com/en-us/windows/terminal/customize-settings/profile-appearance
  - PR #17729、#20335
  - issue #835
- Zed：
  - https://zed.dev/docs/themes
  - https://zed.dev/schema/themes/v0.2.0.json
  - https://zed.dev/docs/configuring-zed
  - issue #55453
- 许可：
  - https://github.com/mbadolato/iTerm2-Color-Schemes/blob/master/LICENSE
  - https://github.com/ryanoasis/nerd-fonts/blob/master/src/glyphs/README.md
  - https://github.com/ryanoasis/nerd-fonts/blob/master/license-audit.md
  - Catppuccin：https://github.com/catppuccin/palette/blob/main/LICENSE
  - Dracula：https://github.com/dracula/dracula-theme/blob/main/LICENSE
  - Nord：https://github.com/nordtheme/nord/blob/develop/license
  - Solarized：https://github.com/altercation/solarized/blob/master/LICENSE
  - Rosé Pine：https://github.com/rose-pine/rose-pine-theme/blob/main/LICENSE
  - One Dark：https://github.com/atom/one-dark-syntax/blob/master/LICENSE.md
  - GitHub (Primer)：https://github.com/primer/github-vscode-theme/blob/main/LICENSE
  - Gruvbox：https://github.com/gruvbox-community/gruvbox/blob/master/LICENSE.md
  - Tokyo Night：https://github.com/folke/tokyonight.nvim/blob/main/LICENSE
  - Kanagawa：https://github.com/rebelot/kanagawa.nvim/blob/master/LICENSE
  - Everforest：https://github.com/sainnhe/everforest/blob/master/LICENSE
  - base16/base24：https://github.com/tinted-theming/schemes/blob/spec-0.11/LICENSE
- Sotty：
  - `crates/sotty-app/src/config.rs`
  - `crates/sotty-render/src/theme.rs`
  - `crates/sotty-vt/src/modes.rs`
  - `docs/research/recordings-2026-10-20.md`
  - `docs/design/sotty-shell.md`（分支 `dev/sotty-shell`）
  - 提交 `9fe19ac`（分支 `dev/sotty-render`）
- 本机文件：
  - `~/.config/otty/config.toml`
  - `~/.config/otty/themes/*.ottytheme`
  - `~/Library/Application Support/com.mitchellh.ghostty/config.ghostty`
  - `/Applications/Ghostty.app/Contents/Resources/ghostty/themes`
