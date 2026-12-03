# 快捷键编辑页契约

阶段三，2026-10-27。已整合 main 的 `2ef8610b`，后续在独立开发分支完成。

## 状态与事件

继续使用 sotty_config_open / sotty_config_event，不新增 C ABI 函数。Settings 根状态新增 `shortcuts`，旧客户端可忽略；页列表改为 General、Appearance、Keyboard & Mouse（id=controls）、Shortcuts（id=shortcuts）、Import。Keyboard & Mouse 只保留鼠标选择与 macOS Text Editing 开关。

```json
{
  "shortcuts": {
    "revision": 1,
    "editable": true,
    "problem": null,
    "commands": [{"id":"new_tab","title":"New Tab","group":"Windows & Tabs","bindings":[{"value":"cmd+t","display":"⌘T"}],"customized":false}],
    "result": null,
    "labels": {}
  }
}
```

revision 是本次设置窗口的乐观并发标记，与 Session 内部 revision 不同；文件路径/原文或有效快照发生变化就失效。不会把用户配置原文发给 Swift。语法错误、shortcuts/keyboard 配置错误或磁盘与有效绑定不同步时 editable=false，显示 problem，保留打开文件入口。

修改事件（request_id 是 Swift 生成的字符串，每次请求唯一）：

```json
{"action":"shortcuts_set","request_id":"r1","revision":1,"command":"new_tab","shortcuts":["cmd+d"],"replace_conflicts":false}
{"action":"shortcuts_restore","request_id":"r2","revision":1,"command":"new_tab","replace_conflicts":false}
{"action":"shortcuts_restore_all","request_id":"r3","revision":1}
```

解绑是 set 的空数组；移除一条是 set 的剩余数组；恢复默认必须删除配置覆盖。Restore All 在 UI 确认后发出。开始录制不写盘；录到合法组合后由 Swift 直接发 set（2026-10-28 起不再有 Save 这一步，见文末"原生化修订"）。

result 固定有 request_id、status、message、can_replace；status 为 saved、conflict、invalid、stale、save_failed。conflict 的 message 列出所有被移走组合的命令，并说明最后一个组合被移除的情况。can_replace=true 才显示 Replace；再次发送同一候选与 revision、replace_conflicts=true（新request_id），Rust 只接受曾预览过的相同提案。文件或快照变化时拒绝旧确认，不自动重试。saved 后清理编辑候选；conflict 保留候选直到用户在提示框里选完；invalid、stale、save_failed 丢掉候选、在行下方显示 message，用户再点这一行时按 Rust 当前的 revision 重新开始。

录制通过同一通道交 Rust 归一化，事件：

```json
{"action":"shortcuts_record","request_id":"r4","key":{"action":1,"mods":8,"keycode":17,"text":"t","unshifted_codepoint":116}}
```

key 字段与现有 KeyFields / sotty_key_s 相同（action 取 SOTTY_ACTION_PRESS）；FFI 转换逻辑键后调用核心解析。result.status 为 recorded 或 invalid；recorded 另外有 binding={value,display}。不持久化、不改变当前有效绑定。录制仅在控件为 firstResponder 时进行；裸 Esc 取消，裸 Tab/Shift+Tab 导航，单独修饰键与重复事件不完成录制。Command 组合在控件 performKeyEquivalent 中拦下，不触发菜单或终端。

## labels（由 Rust 提供，Swift 不拼产品文案）

shortcuts.labels 提供字符串（2026-10-28 起）：show、all、customized、unassigned、change、add、remove_one、unbind、restore、restore_all、record_prompt、record_hint、cancel、replace、conflict_title、restore_all_title、restore_all_confirm、restore_all_message、scope_note、terminal_note、open_file、no_results。`remove_one` 是模板（"Remove {shortcut}"），Swift 把 `{shortcut}` 换成那条组合的 display。labels 是字典，缺的键在 Swift 里是空串，旧 fixture 照样解得开；空串不作为真实产品文案。去掉了不再用的 intro、search、save、more、change_title、remove。

大小写（AGENTS.md）：菜单项、按钮、筛选的选项、"Show" 是 title-style；record_prompt、record_hint、scope_note、terminal_note、restore_all_message、no_results 是句子；conflict_title 是提示框标题，整句，带句号；restore_all_title 是短语，title-style，不带标点。`settings.rs` 的 `labels_are_title_style` 测试按这个分类检查。

scope_note 说明：所有组合在焦点终端生效；其他窗口仅使用菜单主组合。terminal_note 说明：自定义组合会优先于终端程序处理，只能检测Sotty已知冲突。此阶段不声称检测系统保留组合。

## 搜索与交互

（2026-10-28 起，旧的键帽、"···" 菜单和 Save/Cancel 的描述见"行内编辑修订"一节，留作记录。）

Shortcuts 页是分组的表单（`Form { Section }.formStyle(.grouped)`），每个 group 一节，节标题是组名；第一节是 All / Customized / Unassigned 的筛选（menu 样式的 Picker）。页内没有搜索框：侧栏全局搜索按命令名、稳定 ID、组名和组合（display 和 value，例如 "⌘C"、"cmd+c"）命中，跳转稳定 ID；跳入时把筛选换回 All，避免藏住目标。Open Settings File 固定侧栏底部。

每行左边是命令名，右边用次要颜色的文字列出组合（"⌘=, ⌘+, ⇧⌘="），没有组合时显示 unassigned。点整行，或者行有键盘焦点时按 Space / Return，就在右边换成录制框：有组合时换掉主组合，没有时新增。录到合法组合直接发 shortcuts_set。录到和原来一样的组合不发；换主组合时录到的是本来就有的另一条，那一条挪到主位置，不出现两条一样的。Esc、录制框右边的取消按钮、点录制框外任何地方、设置窗口失去 key（切到别的 app）、失焦（Tab 走开）、切页、关窗取消录制，不写盘；点别的行就切到那一行录制。conflict 弹挂在设置窗口上的提示框；其他错误显示在行下方。增删和恢复在行的右键菜单里，同一份也挂在 VoiceOver 的操作里。测试不显示真实窗口、不注入系统键鼠。

## 持久化接口（内部）

先定义后分工：

- `sotty_import::edit::replace_section(base: &[u8], section: &str, snippet: &str) -> Result<String, EditError>`：snippet 仅包含目标顶层表；删除目标表里未出现的键，合并其余值。保留其他节与注释/换行；删键关联注释转为独立注释，不能静默丢失。支持普通顶层表；点号、内联及嵌套目标表明确拒绝，并提示打开配置文件修改，避免损坏配置。
- `config_write::replace_section_checked(path, expected: Option<&sotty_import::edit::Config>, section, snippet, check, before_write) -> Result<(), SaveError>`：expected 为预览时读到的真实路径和原文；重读有变返回 Changed。合并、整份校验、备份、再次比较、一次原子文件替换。无文件时也检查是否被并发创建；保持符号链接。保存失败不发布快照。

## 验收边界

自动验证使用临时配置文件、进程内按键事件和不显示的测试窗口。真实窗口、非 US 键盘布局与输入法需手动验收，未完成前不记为通过。

手动验收集中为一批：

1. 打开 Settings → Shortcuts，用名称和组合搜索；侧栏全局搜索命中后应跳到对应命令。切换 Customized / Unassigned，确认结果与绑定一致。
2. 修改 New Tab 的主组合并添加备用组合。录制时组合不执行菜单；Save 前不生效，Save 后菜单及焦点终端立即同步。取消、离开录制控件、关闭窗口不写盘。
3. 给 New Tab 设置 Split Right 已占用的组合。首次 Save 显示被影响命令和解绑后果，Cancel 保持原样；再次操作并 Replace 才迁移组合。
4. 移除一条组合、整条解绑、恢复单项及恢复全部；重开 Settings 验证保存结果。恢复默认后配置不应留下该命令的覆盖。
5. 保留编辑候选时从外部编辑器修改 config.toml，再 Save 应提示已变化并保留候选，不覆盖外部修改。修复配置语法错误后刷新，应恢复可编辑。
6. 在中文输入法组字状态、非 US 键盘布局、普通文本字段及 Settings 窗口分别检查焦点行为。应用备用组合仅在焦点终端生效，其他窗口使用菜单主组合。

检查结果另记完成的受检树和日志；没有跑完的项目保持待验证。

## 阶段三完成与验证（2026-10-27）

已在 `dev/shortcuts-core` 完成，尚未合入 main。最终实现提交 `3fd1d663`，受检树 `290715011e89ce3b3cef147ea182ab83d1a9c118`，冻结主分支基线 `2ef8610b`。受检之后本分支仅补验证文档。其他会话随后更新的 main 不在本次验证结论内。

独立复查修复了三处行为问题：显式覆盖默认组合也应允许恢复；重新打开 Settings 清理旧候选，普通刷新仍保留；开启 macOS Text Editing 与自定义组合冲突时拒绝写入。另补齐跨语言 fixture 中非空录制结果的覆盖。

已完成的检查：

- Rust workspace 检查采用 quick（相对冻结基线未改 core/vt/rec/Cargo，仅跳过 sotty-vt-difftest）：2,442 passed、0 failed、21 ignored。依赖锁、格式、全特性 clippy、release ffi-cli、许可证与 snapshot_bench 均通过，最终 `VERDICT ok`。
- macOS 首次全套受检树 `f71203102d67457715ad39adf4149399d4040a63`：344 passed、1 failed、2 skipped。唯一失败是 fixture 的录制结果始终为空，现已补齐；两个跳过用例为运行时性能测量。
- 修复后在最终受检树定向重跑 SettingsUITests、SettingsShortcutsTests、SettingsTests：31 passed、0 failed、0 skipped。未把首次全套与定向数字相加作为新的全套计数。构建有既有 Relaunch.swift actor 隔离及 Xcode 诊断警告，没有编译错误。

原始日志与逐用例结果保存在 `/tmp/sotty-shortcuts-editor-review/logs/`；独立复查说明为 `/tmp/sotty-shortcuts-editor-review/review.md`。自动测试只使用隐藏窗口、进程内事件和离屏检查，没有注入系统键鼠或打开真实窗口。上面的真窗口手动验收仍待完成。

## 行内编辑修订（2026-10-27，用户真窗口反馈）

用户反馈组合按钮过于厚重，修改应在原位置完成，避免弹窗打断浏览；同时报告切换设置页有卡顿。本轮保持已有 Rust 保存事务和版本校验，调整 Swift 呈现与页面切换路径。

交互要求：

- 组合使用紧凑键帽样式，统一高度、轻描边和适度间距；多组组合各自保留，不把不同按键语义静默合并。
- 点击键帽就在该位置开始录制，强调色描边标出活动位置。候选与有效值分离，Save 前不写盘。
- 当前行下方展开保存、取消、错误与冲突替换，不使用 sheet。Restore All 在页内确认。
- 切换页面清理候选、撤销录制焦点；隐藏页面不能截获快捷键。Tab 导航、Esc 取消仍保留。
- 用隐藏窗口和离屏布局验证切页路径，区分首次进入与重复切换。测量至少三轮，未复现的真实窗口现象不得写成已解决。

实现已包括原位编辑、行级惰性列表、已访问页实例复用，以及随候选消费一次的录制焦点许可。非当前页从原生视图树移除，旧页 field editor 结束，侧栏输入焦点保留。菜单事件也会拒绝已过期命令快照，不能用旧菜单覆盖新配置。

功能验证记录：

- 行内编辑初版受检树 `47fd51a888994cfa2607b811524e5fa4f91cd81a`：Swift 全套 348 passed、0 failed、2 skipped。
- 含惰性列表、缓存和焦点保护的产品树 `f578f90eb76d43bd23483dc45f0055fae0137074`：SettingsUITests、SettingsShortcutsTests、SettingsTests、SettingsPageCacheTests 共 40 passed、0 failed、0 skipped。本轮未改 Rust，未重复运行前阶段已通过的 Rust 全套。
- 补充真实缓存跨页与离屏预览测试后，受检树 `00f8a6b5512638adf09382a4cb0487b556b7b018`：2 passed、0 failed、0 skipped。截图在实际窗口背景上合成透明内容，普通、录制与冲突状态已目视检查；这是测试捕获修正，没有改变产品配色。
- 日志分别在 `/tmp/sotty-shortcuts-inline-review/`、`/tmp/sotty-shortcuts-inline-final/` 与 `/tmp/sotty-shortcuts-inline-capture/`。稳定的测试 app 位于 `/tmp/sotty-shortcuts-inline-preview/Sotty.app`，构建身份由该目录内 `build-tree.txt` 记录；没有自动启动或替换用户正在运行的 app。

性能结论：**待验证，不能宣布卡顿已解决。** 最初测量脚本遗漏了拿共享锁后刷新全源 mtime，无法排除混入其他分支旧产物；旧 baseline、inline 与 cache 探测数字已全部作废，包括此前口头报告的耗时。修正后的重测因共享锁持续被其他任务占用，达到排队上限后只停止了自身任务，未得到可信三轮结果。

保留的复测入口为 `bash /tmp/sotty-settings-switch/trusted/run.sh`：一次获取全锁，分别固定 baseline/final 源树，每次换树 touch 全源并预构建；再等低负载稳定 60 秒，启动三个独立测试进程。测量通过实际目标页 NSView 布局回调确认完成，使用真实 Runtime 的完整设置数据，只反映隐藏窗口主线程布局，不等同于屏幕呈现延迟。后续结论只能使用可信重测的新日志。

2026-10-27 用户另提出跨平台 UI 选型问题。本轮没有改变平台分层或迁移 Settings 渲染技术；共享 UI 底座仍是后续需要单独决策与验证的工作。

## 原生化修订（2026-10-28，dev/settings-native）

用户 2026-10-28 定的方向：Settings 的页名和导航放进窗口工具栏；Shortcuts 页改成和其他页同一种分组表单，每行是命令名加组合文字，编辑在行内完成。本轮只改 Swift 的呈现和交互、加 Rust 的 labels；保存事务、冲突判定和 C ABI 没改。窗口骨架的改动见 `settings-window.md` §4.2。

### 交互

- **录完即存**（有意改的交互）：以前录到组合先放进候选，按 Save 才发 set；现在录到合法组合就发 set。为什么：按下组合本身就是明确的操作，再按一次 Save 只是多一次点击；真正有后果的情况（抢走别的命令的组合）仍由冲突提示框拦一次。
- **冲突用提示框**：conflict 时在设置窗口上挂 NSAlert（sheet）。标题是 conflict_title，正文是 Rust 给的 message，按钮 Cancel（默认按钮，回车和 Esc 都是它）和 Replace（只有 can_replace=true 时有，标成破坏性操作，没有快捷键）。为什么 Cancel 作默认：回车不应该一键移走别的命令的组合。NSAlert 一个按钮只能挂一个键：Cancel 接回车，Esc 由提示框显示期间装的本地键盘监视器（`SettingsAlert.escapeCancels`，只看发给这个提示框的事件）交给 Cancel。Replace 用同一份候选和 revision、replace_conflicts=true、新的 request_id 再发；Cancel 丢掉候选，不写盘。窗口没显示、或者上面已经挂着别的 sheet 时不弹，当作 Cancel。
- **其他错误放在行下方**：invalid（录到的键不能用）、stale、save_failed 用红色 caption 显示在那一行下面，Restore All 的错误显示在那个按钮上面。不用提示框的理由：这几种不需要用户做选择；录制时按错键会连续出 invalid，每次弹框打断太重，红字留在原处、录制框还在，可以直接再按。stale、save_failed 不自动重试，用户再点这一行就是重新开始。
- **筛选放在表单第一节**，不放工具栏。理由：每页在自己的 NSHostingView 里（页缓存，`SettingsPageContainer`），页里写的 `.toolbar` 到不了窗口的工具栏；要放工具栏就得由根视图按当前页切换工具栏项，还得处理缓存页。menu Picker 和其他页的下拉是同一种控件。
- **右键菜单**：Change Shortcut（有组合时）、Add Shortcut、每条组合一项 "Remove ⌘T"、Remove All Shortcuts（两条及以上时；只有一条时就是 "Remove ⌘T"）、Restore Default（customized 时）。不能编辑时没有菜单。
- **键盘和 VoiceOver**：行是一个 plain 样式的按钮，打开"键盘导航"后 Tab 能走到，Space 按下，Return 由 `onKeyPress` 接住；VoiceOver 读命令名（label）和当前组合（value），提示是 record_hint，右键菜单的各项在 VoiceOver 的操作（VO-⌘-空格）里。没有给不开 VoiceOver 的键盘用户单独做弹出菜单的键。录制框的 VoiceOver 名字是命令名，值是 record_prompt。
- **录制框**：自绘的 NSView，里面是文本框底色和次要颜色的 record_prompt，右边是取消按钮（`xmark.circle.fill`，次要颜色，不拿键盘焦点，VoiceOver 名字和 tooltip 是 cancel）。只有真的是 first responder 时才算录制中，才画 `keyboardFocusIndicatorColor` 的环；拿不到焦点（窗口没显示或不是 key、焦点给不出去）就取消这次录制，不留下画着环却收不到键的框。⌘ 组合在 `performKeyEquivalent` 里拦下；不在窗口里（页面被切走）的录制框不拦。"焦点许可只消费一次"保留：许可已经被用过的录制框（行被重建）什么都不做，录制归拿到许可的那个框管，它离开窗口时取消。
- **结束录制的路径**（用户真窗口反馈"开始录制后不能取消"，2026-10-28 修）：点表单空白、行的文字、节标题不会改变 first responder，只靠失焦取消不了。录制期间装一个本地鼠标监视器（左、右、其他键按下，只看设置窗口里的事件，不吞事件），按在录制框外就取消；点在别的行上时先取消这一行，那一行的按钮照常开始录制。另外观察设置窗口的 didResignKey，失去 key 就取消。Esc 在 keyDown 里取消，`cancelOperation(_:)` 也取消。失去 first responder、离开窗口时取消，这两种在 AppKit 换焦点、SwiftUI 更新界面中途调到，改模型留到下一轮。所有路径都拆掉监视器和观察者。取消一律按候选 id 交给模型（`cancelRecording`），不会取消后来开始的另一次录制；在等 shortcuts_record 结果时也能取消（录到的键还没存，晚到的结果按 request_id 丢掉），已经在保存时不取消（冲突提示框弹出、设置窗口失去 key 时，等决定的候选不会被录制框的取消丢掉）。
- **取消录制的那次点击**：按下鼠标时录制框取消、行换回按钮，同一次点击的松开可能让这个新按钮执行，录制又开始，看起来还是取消不了。点击取消时记下行和鼠标事件号（按下和松开相同），行按钮的动作遇到同一次点击的松开、同一行就不开始；别的行、下一次点击、键盘照常开始。按下时行下面的红字也不清：清掉的话下面的行在按下和松开之间往上挪，松开会落到别的行上；红字等下一次开始录制时再清，和 stale、save_failed 的红字一样留在原处。
- **取消按钮的无障碍**：无障碍树里代表按钮的是它的 cell，名字要设在 cell 上，不然读的是符号图片自带的描述（【实测】中文系统下是"关闭"）。
- **Restore All Defaults…** 在最后一节的 footer 右下角，确认用提示框（restore_all_title、restore_all_message、Restore All Defaults 是默认按钮并标成破坏性操作、Cancel 接 Esc）。这里确认作默认：用户已经主动点了 Restore All Defaults…，提示框只是再确认一次；要不要也改成 Cancel 默认，待定。
- **editable=false**：第一节显示 problem（红字），行和 Restore All 灰掉，没有右键菜单，不显示录制框；侧栏底部的 Open Settings File 照旧可用。录制中途或等冲突决定时变成不能编辑（例如外部把 config.toml 改出语法错误，Rust 下一份状态 editable=false）：候选丢掉、不发 set，行回到有效组合，原因看第一节的 problem。复查发现的问题，2026-10-28 修。

### 列表里的标题和分组（2026-10-28 修）

列表（以及侧栏搜索结果）里的标题由 `settings/shortcuts.rs` 的 `list_title` 给，菜单栏照旧用 `Command::title`。逐个看过 56 条命令的标题，改了这些：

| id | 菜单里的标题 | 列表里的标题 | 分组（原 → 新） | 原因 |
|---|---|---|---|---|
| group_tabs_none | None（Group Tabs 子菜单） | Don't Group Tabs | Application → Windows & Tabs | 离开子菜单看不懂；是 tab 的事 |
| group_tabs_by_status | By Status（同上） | Group Tabs by Status | Application → Windows & Tabs | 同上 |
| group_tabs_by_folder | By Project（同上） | Group Tabs by Project | Application → Windows & Tabs | 同上 |
| toggle_sidebar | Show Sidebar / Hide Sidebar（随状态变） | Show or Hide Sidebar | Application → View | 列表里没有状态，写出两种结果，不用 "Toggle" |
| toggle_full_screen | Enter Full Screen / Exit Full Screen | Enter or Exit Full Screen | Application → View | 同上 |
| increase_font_size、decrease_font_size、reset_font_size | 不变 | 不变 | Application → View | 和菜单栏的 View 菜单对应 |

已有的 Quit Sotty、Restart Sotty 保持。Application 组里剩 Settings…、Reload Configuration、Quit Sotty、Restart Sotty。新加了 View 组，组按名字排序：Application、Editing、Navigation、Panes、View、Windows & Tabs。

看过但没改的：Find 子菜单里的 Find…、Find Next、Find Previous、Use Selection for Find 离开子菜单也看得懂；"Close"（⌘W：先关 pane，最后一个 pane 时关 tab，别的窗口里关窗口）和 "Clear to Start"（清掉提示符以上的内容）在菜单里同样简短，不是子菜单造成的问题；要不要在列表里改写待定（见汇报），没自己定名字。

### 行是不是按需建的

【实测，2026-10-28，debug 构建，没拿共享锁，机器负载约 6，只跑了 1 次进程、每种 4 轮，**待验证**】隐藏窗口 590×580 里放 56 条命令：分组的 `Form` 第一次排版就建了全部 56 行（每行的 onAppear 都触发了）；同样的行放进 `List { Section }` 只建了 20 行。首次排版用时 Form 227 / 65 / 54 / 52 ms，List 80 / 40 / 39 / 38 ms（第一轮含 SwiftUI 冷启动）。所以"grouped Form 底下是列表、本身按需建行"在 macOS 上**不成立**。页缓存还在，只有第一次进 Shortcuts 页付这份代价。是否改用 List（按需建行，但外观不是分组卡片）待定，见汇报。测量用的临时测试没有提交。

### 验证

- Swift：SettingsUITests、SettingsShortcutsTests、SettingsTests、SettingsPageCacheTests、SettingsSwitchTests（无环境变量时跳过）、InlineFieldTests、MenuBarTests。新流程的测试：录制后直接发 set 并带开始编辑时的 revision、新增和重复组合、冲突提示框的按钮和 Replace 重发、Cancel 和窗口没显示时不写、invalid 留住录制框、stale/save_failed 不重试、右键菜单各项背后的方法、Restore All 的确认、Esc（直接给录制框，也经真设置窗口的 sendEvent）、cancelOperation、取消按钮、点框外（经 app 事件队列派发，先过本地监视器；别的窗口里的点击不算）、点别的行切过去（不显示的窗口里 SwiftUI 的按钮不响应合成的点击【实测】，测试里按下由监视器取消，按钮这一步直接调它的 action）、窗口失去 key、失焦取消（只取消自己那次）、等录制结果时取消、冲突提示框让窗口失去 key 时候选还在且 Replace 照常重发、监视器不吞事件（在窗口的 sendEvent 上数；不显示的窗口不把鼠标按下交给视图）、取消录制的那次点击不让同一行重新开始、点击取消时红字留到下次录制、取消按钮在无障碍树里可达且名字是 cancel、拿不到焦点时不留在录制状态、每条结束路径都拆掉监视器和观察者、切页后缓存页不复活候选、不在窗口里的录制框不拦 ⌘ 组合、前进后退的历史。`SettingsTests.testRecordedShortcutSavesAndConflictAsksThroughTheAlert` 经真的 Rust 走一遍：⌘D 和 Split Right 冲突，窗口没显示时当作取消、Cancel 不写、Replace 写进 config.toml，录制中关窗口不写。
- 右键菜单、提示框本身是 SwiftUI / AppKit 画的，进程内点不到，只测了背后的方法和提示框的按钮。
- 截图：`SettingsShortcutsTests.testWindowStatesLayOutInAHiddenWindow` 设了 `TEST_RUNNER_SOTTY_SETTINGS_PREVIEW_DIR` 时把整窗浅色、深色各导出一套。侧栏的行在透到窗口后面的材质上，不显示的窗口里画不出来（深色时搜索框也画成一块白），所以图标另外排一列导出；侧栏真实的样子要手动看。

### 手动验收（真窗口，交给用户）

1. 工具栏：标题是当前页名，Window 菜单里的窗口名跟着变；点侧栏 General → Appearance → Shortcuts，后退两次回到 General，前进回到 Appearance；第一页时后退是灰的，新点一页后前进变灰；侧栏搜索点结果也算一次访问。工具栏上没有收起侧栏的按钮。
2. 侧栏图标：彩色圆角方块里的白色符号，浅色、深色各看一次，选中行时图标不变色。侧栏搜索框的占位符是英文 "Search"（中文系统上也是）。
2a. 侧栏宽度：第一次打开（没有记住的窗口大小时）窗口约 780×580、侧栏约 190pt，底部 "Open Settings File…" 不截断；把侧栏拖到最窄（170pt）时看按钮文字是否截断；关掉再开，窗口和侧栏的大小是否保持。
3. 内容里不再有大标题（General、Appearance、Controls、Shortcuts、Import 五页）。
4. Shortcuts 录制：点 New Tab 一行，右边出现带强调色环的录制框；按 ⌘D 以外的未占用组合（比如 ⌃⌥⌘T）立即生效，菜单里的 New Tab 跟着变；录制时按 ⌘W、⌘Q、⌘, 不关窗、不退出、不开设置，录进去的是这个组合。
5. 冲突：给 New Tab 录 ⌘D，弹出挂在设置窗口上的提示框，正文写明 Split Right 会失去 ⌘D，Cancel 是高亮的默认按钮；按回车、按 Esc 都是 Cancel，config.toml 不变；再录一次点 Replace，New Tab 变成 ⌘D、Split Right 没有它。
5a. 录制中途改坏配置：开始录 New Tab，在编辑器里把 config.toml 改出语法错误并保存，回到设置窗口按 ⌘D：不写盘，行回到原来的组合，第一节出现红字。
6. 取消：开始录制后分别试——按 Esc、点录制框右边的取消按钮、点表单空白处、点这一行的名字、点节标题、点侧栏、点工具栏、切到别的 app（⌘Tab 或点别的窗口）、按 Tab、切到别的页、⌘W 关窗——每次录制框都消失、行回到原来的组合，不写盘。点别的行：这一行取消，那一行开始录制（录制框带焦点环）。点这一行自己的名字：录制框消失后不会立刻又出现（同一次点击的松开不重新开始），再点一次才开始。先按一个无效键让行下面出现红字，再点它下面的另一行：开始录的是点的那一行。VoiceOver 移到取消按钮读 "Cancel"。录制框只在真的能收键时画焦点环。
7. 右键菜单：有两个组合的行（Increase Font Size）菜单里有 Change Shortcut、Add Shortcut、每条一项 "Remove ⌘="、Remove All Shortcuts；改过的行有 Restore Default；Restore All Defaults… 弹确认框。
8. VoiceOver：行读出命令名和组合（例如 "Increase Font Size, ⌘=, ⌘+, ⇧⌘="），VO-⌘-空格能看到和右键菜单一样的操作；录制框读出命令名和提示。打开"键盘导航"后 Tab 能走到行，Space、Return 开始录制。
9. 中文输入法：切到拼音，在录制框里按普通字母键看会不会出候选窗、会不会录进组字中的键；按 ⌘ 组合是否正常录制。【推断】录制框不是文本输入客户端，输入法不应介入，但没验证。
10. 配置有语法错误时：第一节有红字，行和 Restore All 灰掉、没有右键菜单，侧栏 Open Settings File 可用。
