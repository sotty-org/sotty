# 快捷键编辑页契约

阶段三，2026-10-27。已整合 main 的 `2ef8610b`，后续在独立开发分支完成。

## 状态与事件

继续使用 kelp_config_open / kelp_config_event，不新增 C ABI 函数。Settings 根状态新增 `shortcuts`，旧客户端可忽略；页列表改为 General、Appearance、Keyboard & Mouse（id=controls）、Shortcuts（id=shortcuts）、Import。Keyboard & Mouse 只保留鼠标选择与 macOS Text Editing 开关。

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

解绑是 set 的空数组；移除一条是 set 的剩余数组；恢复默认必须删除配置覆盖。Restore All 在 UI 确认后发出。Save 前不写盘。

result 固定有 request_id、status、message、can_replace；status 为 saved、conflict、invalid、stale、save_failed。conflict 的 message 列出所有被移走组合的命令，并说明最后一个组合被移除的情况。can_replace=true 才显示 Replace；再次发送同一候选与 revision、replace_conflicts=true（新request_id），Rust 只接受曾预览过的相同提案。文件或快照变化时拒绝旧确认，不自动重试。saved 后清理编辑候选；其他结果保留候选。

录制通过同一通道交 Rust 归一化，事件：

```json
{"action":"shortcuts_record","request_id":"r4","key":{"action":1,"mods":8,"keycode":17,"text":"t","unshifted_codepoint":116}}
```

key 字段与现有 KeyFields / kelp_key_s 相同（action 取 KELP_ACTION_PRESS）；FFI 转换逻辑键后调用核心解析。result.status 为 recorded 或 invalid；recorded 另外有 binding={value,display}。不持久化、不改变当前有效绑定。录制仅在控件为 firstResponder 时进行；裸 Esc 取消，裸 Tab/Shift+Tab 导航，单独修饰键与重复事件不完成录制。Command 组合在控件 performKeyEquivalent 中拦下，不触发菜单或终端。

## labels（由 Rust 提供，Swift 不拼产品文案）

shortcuts.labels 提供字符串：intro、search、all、customized、unassigned、add、remove、restore、restore_all、change_title、record_prompt、save、cancel、replace、restore_all_title、restore_all_message、scope_note、terminal_note、open_file、no_results、more、unbind。缺省只为旧fixture解码使用，不作为真实产品文案。

scope_note 说明：所有组合在焦点终端生效；其他窗口仅使用菜单主组合。terminal_note 说明：自定义组合会优先于终端程序处理，只能检测Kelp已知冲突。此阶段不声称检测系统保留组合。

## 搜索与交互

Shortcuts 独立页按 group 分组，支持名称/稳定ID/组合搜索、All / Customized / Unassigned 筛选；行用稳定ID定位。按钮显示组合，更多菜单始终可见，支持新增、移除和恢复。侧栏全局搜索收录快捷键并跳转稳定ID；跳入时清空页内旧筛选，避免隐藏目标。Open Settings File 固定侧栏底部。

录制候选与有效绑定分开；Save 才提交。Esc、失焦、窗口关闭取消录制，不保存。冲突与保存错误保留候选；恢复操作遇到冲突同样先确认。原生控件支持键盘导航与无障碍标签；测试不显示真实窗口、不注入系统键鼠。

## 持久化接口（内部）

先定义后分工：

- `kelp_import::edit::replace_section(base: &[u8], section: &str, snippet: &str) -> Result<String, EditError>`：snippet 仅包含目标顶层表；删除目标表里未出现的键，合并其余值。保留其他节与注释/换行；删键关联注释转为独立注释，不能静默丢失。支持普通顶层表；点号、内联及嵌套目标表明确拒绝，并提示打开配置文件修改，避免损坏配置。
- `config_write::replace_section_checked(path, expected: Option<&kelp_import::edit::Config>, section, snippet, check, before_write) -> Result<(), SaveError>`：expected 为预览时读到的真实路径和原文；重读有变返回 Changed。合并、整份校验、备份、再次比较、一次原子文件替换。无文件时也检查是否被并发创建；保持符号链接。保存失败不发布快照。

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

- Rust workspace 检查采用 quick（相对冻结基线未改 core/vt/rec/Cargo，仅跳过 kelp-vt-difftest）：2,442 passed、0 failed、21 ignored。依赖锁、格式、全特性 clippy、release ffi-cli、许可证与 snapshot_bench 均通过，最终 `VERDICT ok`。
- macOS 首次全套受检树 `f71203102d67457715ad39adf4149399d4040a63`：344 passed、1 failed、2 skipped。唯一失败是 fixture 的录制结果始终为空，现已补齐；两个跳过用例为运行时性能测量。
- 修复后在最终受检树定向重跑 SettingsUITests、SettingsShortcutsTests、SettingsTests：31 passed、0 failed、0 skipped。未把首次全套与定向数字相加作为新的全套计数。构建有既有 Relaunch.swift actor 隔离及 Xcode 诊断警告，没有编译错误。

原始日志与逐用例结果保存在 `/tmp/kelp-shortcuts-editor-review/logs/`；独立复查说明为 `/tmp/kelp-shortcuts-editor-review/review.md`。自动测试只使用隐藏窗口、进程内事件和离屏检查，没有注入系统键鼠或打开真实窗口。上面的真窗口手动验收仍待完成。

## 行内编辑修订（2026-10-27，用户真窗口反馈）

用户反馈组合按钮过于厚重，修改应在原位置完成，避免弹窗打断浏览；同时报告切换设置页有卡顿。本轮保持已有 Rust 保存事务和版本校验，调整 Swift 呈现与页面切换路径。

交互要求：

- 组合使用紧凑键帽样式，统一高度、轻描边和适度间距；多组组合各自保留，不把不同按键语义静默合并。
- 点击键帽就在该位置开始录制，强调色描边标出活动位置。候选与有效值分离，Save 前不写盘。
- 当前行下方展开保存、取消、错误与冲突替换，不使用 sheet。Restore All 在页内确认。
- 切换页面清理候选、撤销录制焦点；隐藏页面不能截获快捷键。Tab 导航、Esc 取消仍保留。
- 用隐藏窗口和离屏布局验证切页路径，区分首次进入与重复切换。测量至少三轮，未复现的真实窗口现象不得写成已解决。

本节验证结果待本轮实现与独立复查完成后补记。
