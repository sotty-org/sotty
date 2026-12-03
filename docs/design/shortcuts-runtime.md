# 快捷键运行时接入

2026-10-27。本文保留阶段二实现与验证记录。当时通过配置文件改键，Controls 页只读显示有效组合；阶段三原生编辑页与新的页面结构见 [编辑页契约](shortcuts-editor.md)。

## 配置与生效

```toml
[shortcuts]
new_tab = ["cmd+t", "ctrl+shift+t"]
split_right = []
restart = ["ctrl+cmd+r"]
```

未写出的命令继承默认值；空数组解绑；删除该命令的覆盖条目恢复默认。沿用原有空文件保护：如果删除后文件完全为空，会保留旧配置；恢复时保留空的 `[shortcuts]` 表或一行注释。按键语法与冲突规则见 [核心契约](shortcuts-core.md)。不支持多步序列或物理键位。没有 Command 的组合只在焦点终端的按键路径执行，不安装为原生菜单快捷键。本阶段备用 Command 组合也仅在焦点终端执行；Settings 等非终端窗口仍使用菜单上显示的主组合。原生编辑器阶段需明确展示或补齐这一作用范围。

配置解析先恢复类型错误的普通设置，再一起校验 shortcuts 与 macOS Text Editing。快捷键语法、类型、未知命令或冲突导致整份映射失效：启动时使用默认映射与默认兼容编辑状态，重载时同时保留这两者的上一份有效值。无关的有效配置项仍可更新。

Session 持有唯一有效快照与 revision，正常输入、Command 优先路径、菜单栏、右键菜单和运行中的 Settings 均读取它。更换映射时先更新 Session，再发 ShortcutsChanged；重复加载相同快照不重复通知。单个窗口不保存自己的绑定副本。

## 跨层接口

ABI 从 28 升为 29，数据结构布局不变，追加：

- `SOTTY_EFFECT_SHORTCUTS_CHANGED = 48`：无数据。Swift 在效果回调中重读菜单 JSON，按命令 ID 原位更新快捷键，保留 Services 和系统窗口菜单。随后刷新已经打开的 Settings，不开新窗口、不改变焦点。
- `sotty_window_perform_key_equivalent(win, key)`：终端 view 为 firstResponder 时，在 `performKeyEquivalent` 先尝试 Command press/repeat。未绑定返回 false，不发 PTY；命中返回 true，执行或按可用性/重复规则吞掉，前端不再把同一事件送到菜单或 keyDown。release、无 Command、修饰键单独事件拒绝。组字时兼容文字编辑映射交回输入法。
- 菜单 JSON `native_edit_commands`：Copy/Paste/SelectAll 的命令身份。原生文本框的操作由身份决定，不能从可配置快捷键猜测。文本框的标准 Command+C/V/X/A 独立于终端自定义绑定。
- 菜单 JSON `restart.shortcut` 现在可携带实际组合，Restart 开放配置覆盖。

Settings 先释放窗口模型借用，再同步配置重载。刷新效果重入时可以读取最新快照；相同快照不再产生刷新效果，避免递归循环。文件中有快捷键错误时显示错误，快捷键行保留运行时实际使用的值。

## 实现位置

- `config.rs`：解析、整组回退、模板说明。
- `session/config_apply.rs`、`session/input.rs`：快照切换、Command 优先与一般输入分发。
- `context_menu.rs`：右键菜单有独立 ID，先映射 Action 再查快捷键。
- `settings.rs`：有效快捷键和错误展示，含备用组合及 Unassigned。
- `sotty-ffi`：ABI、菜单序列化、Settings 同步入口。
- Swift `TerminalView` / `TerminalWindowController`：焦点判断与事件转发。
- Swift `MenuBar` / `Runtime` / `SettingsWindowController`：原生编辑路由、原位菜单刷新及 Settings 更新。

## 验证与人工验收

自动验证使用纯函数、Session 假内核、离屏窗口及进程内 NSEvent，不注入系统事件，不显示真实窗口。验证结果待检查完成后填写，不能把静态复查当作通过。

后续真窗口验收合成一批，不需要用户逐项配合开发：

1. 保存配置，新组合和备用组合均触发一次；菜单与 Controls 页同步，无需重启。
2. 解绑后旧组合交给终端；删除覆盖后恢复默认。
3. 写入冲突/无效组合，显示错误并保留旧键；其他有效设置照常更新。
4. 两个终端窗口使用同一映射；Settings 打开、关闭、重新聚焦不改变原生文本框复制粘贴。
5. 中文组字、非美式键盘布局下验证主组合和备用组合；原生菜单中的 Shift 符号需实机确认。
6. 在设置框和查找/重命名输入框中编辑，标准复制粘贴不触发被重绑到相同组合的终端命令。

以上实际窗口和输入法行为仍待验证；本阶段不宣称全键盘布局兼容。

## 已完成的验证（2026-10-27）

【已验证】独立复查先修正了带修饰 Escape 的重复触发问题并补回归测试。检查冻结在基线 `44a3802ec4751eee9978c8a327ca2f158784dfa8`，未将检查期间新合入 main 的其他开发线混进结论。最终受检树为 `675c470909865fb3d9765a07ea11097c35136f82`（对应代码提交 `a9a4b47f`）；之后仅补写本验证记录。

| 检查 | 结果与范围 |
| --- | --- |
| 首轮 Rust quick 全套 | 2384 passed、1 failed；clippy 还报一处 question_mark；原日志保留 exit 1 / VERDICT FAIL |
| 修正后补 clippy | rc 0 |
| 修正后模板一致性测试 | 1 passed、0 failed |
| 修正后 sotty-import 全 features 测试 | 126 passed、0 failed |
| fmt、release ffi-cli、licenses、snapshot_bench | 首轮通过 |
| 冻结修复树 Swift | 331 passed、0 failed、7 skipped，脚本 exit 0 |

首轮问题分别是配置模板测试副本未同步和等价分支的 Clippy 写法，均已修复并通过对应补检，没有重复跑全套。新增的 7 项 Swift 测试在 xcresult 中全部为 Passed，跳过项不包含它们。

补检首次因共享 target 混入另一开发线产物而编译失败；按仓库规则在锁内 touch 整棵导出树后重跑受影响项，得到上述补检结果。没有为缓存问题修改源码。自动验证没有显示真实窗口或注入系统键鼠事件。

原始证据（本机临时目录）：

- `/tmp/sotty-shortcuts-review-c5eb4b2/logs/rust.log`：首次全套，保留失败历史。
- `/tmp/sotty-shortcuts-review-c5eb4b2/logs/fix2.verdict.log`、`fix2.clippy.log`、`fix2.template.log`、`fix2.import.log`：最终补检查。
- `/tmp/sotty-shortcuts-review-c5eb4b2/logs/swift.log`、`swift-tests.json`：Swift 检查和逐项结果。

【待验证】本分支尚未与最新 main 整合；下一阶段先处理集成，再接原生快捷键编辑页。上文的真实窗口、非美式布局和输入法验收仍待最后统一完成。
