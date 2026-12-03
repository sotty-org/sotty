# Settings 全窗口自绘

分支：`dev/sotty-settings-drawn`。采用独立窗口和左侧分类，窗口内的标题、导航、搜索、表单、选择弹层、快捷键列表和预览均由 Rust 绘制。系统窗口按钮、拖动、输入法、文件选择与提示框由平台层承接。

## 职责与接口

- `sotty-appcore::settings` 继续负责配置校验、保存和运行时应用。
- `sotty-appcore::settings_ui` 持有页面、布局、命中、搜索、编辑草稿、键盘导航和无障碍语义；输入返回动作，不在交互期间回调宿主。
- `sotty-render` 绘制 UiList，设置业务不进入渲染器。
- `sotty-ffi::settings_page` 持有独立窗口模型与渲染器；C ABI 保持不变，JSON 输入扩展见 `settings-drawn-contract.md`。
- Swift 直接挂载 DrawnSettingsView，以 FrameLink 按需绘制；隐藏窗口只布局。不可见 NSTextView 提供文本编辑与组字状态，像素仍由 Rust 绘制。
- 录制快捷键暂时沿用 SettingsModel 的会话、冲突与确认流程；配置动作仍进入原有 Rust 配置事务。

## 视觉与交互

General、Appearance、Controls、Shortcuts、Import 全部使用同一套布局。侧栏默认 220 pt、导航行 30 pt、圆角 6 pt，沿用终端的语义配色和 UI 文字绘制。

窗口配色跟随当前终端主题：`SettingsWindow::view` 输出 `chrome`，固定主题按主题自己的明暗，跟随系统时按宿主明暗选一边，`[colors.ui]` 的覆盖项也算进去；侧栏、内容、控件、菜单和页内预览都用同一套 `UiColors`，不再固定用 Sotty Light/Dark 的内置色。

侧栏五个分类各有自绘图标（齿轮、调色板、鼠标、键盘、导入托盘），搜索框左侧是放大镜。`window.tab_position` 用三张窗口示意图（Top / Left / Right）代替下拉，选中项用强调色描边。

下拉控件（主题、光标样式、字体）改成锚定在控件下方的菜单：右侧对齐、放不下时翻到上方、长列表带过滤框并可在菜单内滚动。菜单用主题的 `overlay` 底色、圆角和阴影，点外部或按 Escape 关闭。

Shortcuts 每条命令一行：左边名称，右边按键胶囊（点按进入录制）、移除 `×`、新增 `+` 和 `Restore Default`；没有绑定时显示 `Add Shortcut`。`Restore Default` 和 `Customized` 筛选按“实际绑定与内置默认是否不同”判断，配置文件里写了和默认相同的显式项不算自定义。录制时被改的胶囊原地变成 `Press keys…`，Cancel 在同一行，不再另起提示行；出错信息仍单列在行下。分组标题和行分隔线保留。

焦点环只在键盘导航（Tab、方向键、VoiceOver 定位）时出现；鼠标点击按键胶囊、`×`、`+` 和 `Restore Default` 不再留下蓝色描边。

支持搜索、数字输入与增减、字体/主题过滤、回退字体、快捷键录制与恢复、导入预览。Tab/Shift-Tab 导航，Space/Return 激活，方向键在菜单内选择，Escape 取消。配置未返回保存成功前不伪装成已保存。

## 显示与验证边界

打开、重开、窗口重新可见、尺寸和缩放变化都明确请求绘制。临时 surface 失败继续重试；持续失败或设备丢失进入错误反馈，重新打开可重建渲染器。

原 SwiftUI 承载布局的隐藏窗口检查未复现用户白屏，因此不能把布局或停帧风险写成已经证明的根因。全窗口替换后的实际显示仍需用户手动验收。自动测试不显示窗口、不注入系统事件，使用进程内输入、假渲染器、隐藏窗口和离屏截图。

## 当前限制

- 首次可见才创建独立 GPU context；未与主窗口共享 GPU 资源，首次打开耗时与性能收益尚未测量。
- UI 排版后端与输入适配仍依赖 macOS；Rust 的状态/布局/动作可复用，不代表 Windows/Linux 已能直接运行。
- 保存沿用同步配置事务，未改变磁盘 I/O 调度。
- 旧原生页面代码保留供已有测试使用，正式窗口不再挂载它们。

## 手动验收（集中执行）

1. 首次打开、关闭后重开 Settings，切换五个分类；确认无白屏，窗口按钮和拖动正常，配色与终端当前主题一致（固定主题时不受系统明暗影响）。
2. 逐个打开主题、光标样式、字体下拉；确认菜单贴着控件、能在窗口内滚动、点外部或 Escape 关闭；改 Tab Position 的示意图后终端布局随之变化。
3. 搜索并修改数字、字体和主题；输入中文、粘贴、选区、撤销、取消，再检查重开后的保存结果。
4. 抽查 Shortcuts 列表：每条命令只占一行，按键胶囊、`×`、`+`、`Restore Default` 不互相挤压；录制时胶囊原地变成 `Press keys…`、Cancel 同行；鼠标点按键不出现焦点环，Tab 导航时才出现；录制（包括 Cmd+W）、制造冲突并取消；确认只在录制时拦截按键。
5. 检查导入预览与文件选择；确认前核对目标文件，避免用真实配置做破坏性试验。
6. 深浅色、缩小窗口、滚动、跨屏缩放和 VoiceOver 遍历/聚焦/激活（Tab Position 三张图读作单选项）。

## 全窗口阶段验证（2026-10-29）

代码提交 `23a1b6fd`，最终复查树 `84e0eebfd488da97724e5725b390a41e92e7c86a`。以下各轮分别记录，不将部分补查写成全套重跑。

- 初轮整合树 `643a04c2fc7b4b809a31141863d3569f24c7d6b6`：Rust quick 全套 2674 passed、0 failed，fmt、locked、clippy、release ffi/CLI、许可与 snapshot_bench 均通过。
- 同树 Swift 全套：415 passed、5 failed、8 skipped。5 项失败来自旧原生承载结构和旧尺寸的断言；已改为检查正式自绘根视图、导航标题、侧栏尺寸与隐藏窗口布局，未忽略失败。
- 最终树 Rust 补查：fmt，appcore/ffi 全目标、全 feature clippy 通过；settings_ui 17 passed、离屏 1 passed，0 failed。
- 最终树 Swift 补查：DrawnSettingsTests、SettingsUITests、MenuBarTests 共 37 passed、0 failed、0 skipped。
- 针对性测试还验证了重开重绘、连续失败后的重试、中文组字/UTF-16、真实撤销重做、AX 跨输入框提交、长文本水平偏移命中和弹层焦点恢复。
- 已检查五页及弹层、预览的明暗离屏截图；修复弹层透字、Close 截断。16 张预览存于 `target/settings-preview/full-window/`。
- 未显示真实窗口、未注入系统输入、未安装 App。白屏真窗口结果和性能收益仍待验证。

日志：`/tmp/sotty-settings-full-rust.log`、`/tmp/sotty-settings-full-swift.log`、`/tmp/sotty-settings-final-rust.log`、`/tmp/sotty-settings-final-swift.log`。Swift 初轮与最终 xcresult 摘要分别保存在 `/tmp/sotty-settings-full-swift-summary.json`、`/tmp/sotty-settings-final-swift-summary.json`。

最终 debug App 已复制到 `target/settings-preview/Sotty.app`，`codesign --verify --deep --strict` 通过。构建和签名日志为 `/tmp/sotty-settings-final-build.log`、`/tmp/sotty-settings-final-signature.log`。

手动构建并启动：

```sh
cd /Users/henrylo/Documents/myproject/hjdm-labs/sotty-worktrees/settings-drawn
./scripts/macos-dev.sh debug --run
```

## 配色、下拉与图标（2026-10-29）

本轮在 `dev/sotty-settings-drawn` 工作树上改，未提交。

- 窗口配色改由 `SettingsWindow::view` 的 `chrome` 提供：固定主题按主题自己的明暗，跟随系统时按宿主明暗；侧栏、内容、控件、菜单和页内预览共用这一套 `UiColors`。
- 下拉从整屏面板改成锚定菜单：右侧对齐、放不下翻到上方、长列表带过滤框并在菜单内滚动，点外部或 Escape 关闭。`window.tab_position` 改成 Top / Left / Right 三张示意图。
- 新增自绘图标：齿轮、调色板、鼠标、键盘、导入托盘、放大镜、上箭头。
- Rust：appcore lib 1433 passed、0 failed、12 ignored；settings_ui 28 passed；离屏 `settings_drawn` 2 passed，其中固定主题在宿主明暗两种取值下渲染结果逐字节相同；sotty-render 162 + 166 + 1 passed；sotty-ffi 64 passed；`cargo fmt`、clippy 全目标 `-D warnings` 通过。
- Swift 全套：425 passed、0 failed、3 skipped。日志 `/tmp/sotty-swift-all.log`。
- 合并前全量复查：workspace 2714 passed、0 failed、27 ignored；Swift 425 passed、0 failed、3 skipped；`cargo fmt --check`、workspace clippy 全目标 `-D warnings` 通过。日志 `/tmp/sotty-merge-workspace-test.log`、`/tmp/sotty-swift-merge.log`。
- 已目视检查 18 张离屏截图（General 明暗、Appearance 下拉明暗、Shortcuts 明暗及录制态、Import 亮色），存于 `/tmp/sotty-settings-new/`，未入库。
- 没有显示真实窗口、没有注入系统事件、没有安装 App；真窗口显示与性能仍未验证。

## 历史验证：General 内容区阶段（2026-10-29）

代码对应的复查树：`84ba45b2620753289e61de7ae790f3868442acd7`。之后仅补本文档并整理本分支提交。

- Rust quick 全套：2670 passed、0 failed，release 构建、许可检查、snapshot_bench 通过。初轮 clippy 报告的新增代码写法已修正，保留原 `VERDICT FAIL` 日志，不把初轮记成全过。
- 修正后：workspace 全目标、全 feature clippy 和 fmt 通过；Settings 匹配的单元测试 9 项、离屏集成测试 1 项通过，补查 `VERDICT ok`。
- Swift 全套：418 passed、0 failed、3 skipped；xcresult 为 Passed，无运行期警告。已有 Relaunch.swift 并发警告未改。
- 已目视检查浅色默认态、深色展开态的离屏 PNG，未见文字裁切或控件重叠。这不等同于真窗口验收。
- 未运行 App、未安装、未注入系统事件；没有测量性能收益。

本分支的 `target/settings-preview/` 保留了签名核验通过的 `Sotty.app` 和两张 PNG。复查日志：`/tmp/sotty-settings-review-rust.log`、`/tmp/sotty-settings-review-supplement-2.log`、`/tmp/sotty-settings-review-swift-3.log`。
