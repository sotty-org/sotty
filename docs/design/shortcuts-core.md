# 快捷键：绑定核心与接入契约

状态：2026-10-27，阶段一核心已完成；阶段二已接入配置和运行时，见 [运行时记录](shortcuts-runtime.md)。下文保留阶段一契约与验证范围，阶段三原生编辑页见 [编辑页契约](shortcuts-editor.md)。各阶段验证范围分别记录。

界面提案见 [Settings 设计稿](shortcuts-settings.html)。阶段一没有接入 `[shortcuts]`；阶段二已开放配置文件改键，阶段三继续接入原生编辑控件。

## 1. 已实现的核心

`sotty-appcore::shortcuts` 提供：

- `Stroke::parse`：组合键语法与输入保护；组合使用逻辑键，忽略 Caps Lock / Num Lock，不忽略多按的其他修饰键。
- `Overrides::parse`：读取 TOML 的 shortcuts 值；省略命令表示继承默认，空列表表示明确解绑。未知命令、类型错误、兼容文字编辑命令不可覆盖，都返回错误。
- `Snapshot::compile`：默认值与覆盖合并，兼容文字编辑开关参与编译；整份检查通过才返回快照。
- `Snapshot::lookup / dispatch / menu_bar / mac_shortcut`：从同一份有效绑定生成键盘匹配与菜单标注，沿用命令原有的启用条件、重复规则和不可用时消费行为。
- `Snapshot::edit`：Set、Restore、RestoreAll 返回新快照，旧快照不变。Replace 移除其他命令上实际冲突的组合，保留它们的其他组合。最后一条被移除时保存空列表，避免重新继承默认。
- `Overrides::to_table`：返回需要持久化的覆盖值；Restore 删除覆盖，不能用“显式写入当前默认值”代替。

不新增依赖，不改 sotty.h、不改现有跨 crate 调用。核心自身不操作文件、菜单或窗口，也不建立全局可变单例。

## 2. 配置契约

拟接入的形状：

```toml
[shortcuts]
new_tab = ["cmd+t", "ctrl+shift+t"]
split_right = []
```

修饰键支持 cmd / command / super、ctrl / control、alt / option / opt、shift，以及单独的 ⌘ / ⌃ / ⌥ / ⇧ token。使用 `+` 分隔，组合中的加号键写 `plus`。序列不支持；`cmd+k, cmd+c` 不解释为连续两次按键。

命名键支持 enter / return、tab、escape / esc、backspace、delete、insert、home、end、pageup、pagedown、up、down、left、right、space、plus、f1–f35。delete 表示向前删除，backspace 表示退格。不暴露媒体键、锁定键或物理扫描码。

可打印字符必须带 Command、Control 或 Option；裸 Esc / Tab 和 Shift+Esc / Tab 留给取消、导航。Control / Option 可能覆盖终端程序的用途，后续 UI 需提示。配置字符串中 ASCII 字母大小写及 modifier 顺序不影响语义，重复 modifier 报错；重复组合归一化后合并，保留第一次的顺序。

配置将带 Shift 的基础符号与对应符号归一化，例如 `shift+1` 与 `shift+!`、`shift+[` 与 `shift+{`；覆盖常见 ASCII Shift 符号对。生成菜单时转换回 AppKit 需要的带 Shift 字符。**待验证**：非美式布局下这些逻辑符号与当前 Swift 输入转换路径是否完全一致；未验证前不得宣布全布局支持；该规则不解释物理扫描码。AppKit 功能键私用字符不接受为字符绑定，必须使用命名键，避免同一原生组合绕过冲突校验。

## 3. 冲突与作用域

所有可配置命令在终端窗口内有重叠的作用域，因此同一个组合只能属于一个命令。不能因为当前没选区、没分屏或 tab 数量少就允许重复。Settings 与原生输入框的处理由接入层负责，不能用编译快照替代焦点判断。

原生菜单固定组合 cmd+h、cmd+alt+h、cmd+m、cmd+z、cmd+shift+z 参与冲突校验；用户的 Replace 不能把它们删除。macOS Text Editing 开启时，五个兼容文字编辑组合也参与校验，不能静默关闭整组；关闭后才可复用相应组合。

这里只检测 Sotty 内部已知占用，不声称能列出系统设置、输入法、第三方应用注册的全局快捷键。Swift 接入时仍需处理原生文本编辑的 responder 优先级，保证设置页和文本框中的 Copy / Paste / Select All 不被终端改键影响。

阶段一暂不接受 Restart 覆盖；阶段二已升级 MenuBarSpec.restart 与 FFI JSON 投影，开放该命令。

菜单显示该命令第一个能安装为 Command key equivalent 的组合；无 Command 的组合仅走终端分发。多个组合不是多个菜单项。其他 Command 组合必须由终端视图路由补上，否则它们在输入法之前的行为会与主组合不同。

## 4. 下一阶段接入顺序

### 4.1 先对齐跨层契约

在修改 sotty.h 或 JSON 调用之前，由 orchestrator 对齐以下完整流程。已有 `sotty_app_menu_spec(app)` 可改为读取 Session 快照，函数签名无需变化；菜单刷新通知如何交给 Swift 要和现有 effect 协议一起确定。

1. Session 持有 macOS 有效快照与递增 revision；没有终端窗口时仍可读取应用命令。
2. 配置解析器整体解析 `[shortcuts]`，并将兼容编辑开关与快捷键一起校验。冷启动无效时使用默认快照并报错；热重载无效时保留上一份有效快照及与其对应的兼容编辑状态，其他不相关设置仍可生效。
3. Settings 状态与菜单由有效快照派生，不从一个尚未生效的配置候选生成“当前快捷键”。错误配置内容另行显示。
4. 编辑请求带预期 revision、目标命令 ID、候选组合列表和是否已确认 Replace；revision 失配则要求重新预览冲突，不自动覆盖用户刚在文件里做的变更。
5. 持久化前重读文件，保留其他配置和注释；Replace 的两条命令在同一次文件替换中保存。Restore 需要真正删除键，当前只会合并片段的 config_write::set 不能直接满足。
6. 保存失败保留运行时旧快照与候选输入；成功后同一主线程事件周期更新 Session 快照、菜单、Settings，再接收下一次按键，所有终端窗口共用该快照。

### 4.2 再接输入与菜单

需要逐项替换的静态读取点：

- `session/input.rs` 的 commands::dispatch；
- `sotty-ffi/src/lib.rs` 的 sotty_app_menu_spec；
- `context_menu.rs` 的 mac_shortcut；
- `settings.rs::controls` 的菜单投影；
- Swift MenuBar / 终端视图中的主组合、备用组合、原生输入框路由。

`Snapshot::dispatch` 仅供已确认是终端输入的调用方使用；组字状态不送到该方法。Application/Terminal 作用域及 Close 在非终端窗口的特例继续遵守已有 commands::elsewhere，不在本阶段改变。

### 4.3 最后接快捷键页

展示列表使用稳定命令 ID 作标识；编辑候选只在浮层中保留，不提前写盘。录制状态需要在本进程内截住菜单快捷键，失焦/关闭时取消。跨 Swift / Rust 的事件形状、错误种类与提示文案先定，再做原生控件。

## 5. 验证范围

核心测试覆盖默认表与别名兼容、菜单一致性、覆盖序列化、类型错误、字符保护、占用冲突、原子替换、解绑持久化、恢复冲突、兼容编辑开关、修饰键和分发规则。

本阶段不做性能测量、不打开真实窗口、不运行系统合成键鼠。原生控件、输入法、非美式布局、快捷键录制和多个窗口热更新均仍待接入后验证。全套检查只由复查员在合并树执行一次；本阶段定向测试结果另记，不等同于全套通过。

## 6. 拟议 Settings JSON（下一阶段对齐，不是当前 API）

查询状态沿用现有 settings 状态通道，新增 shortcuts 数据：

```json
{
  "revision": 12,
  "commands": [{
    "id": "new_tab",
    "title": "New Tab",
    "group": "windows_tabs",
    "shortcuts": ["cmd+t"],
    "default_shortcuts": ["cmd+t"],
    "customized": false,
    "editable": true
  }]
}
```

界面负责符号排版，机器值始终使用规范组合字符串。revision 在有效绑定或兼容文字编辑状态改变时递增；保存请求仍须校验磁盘内容，revision 不能代替文件并发检查。Restart 和兼容文字编辑项要么不列为可编辑命令，要么显式标明不能编辑及原因。

候选提交和恢复分开，防止用空列表误表达恢复：

```json
{"action":"shortcuts_set","revision":12,"command":"new_tab","shortcuts":["cmd+d"],"replace_conflicts":false}
{"action":"shortcuts_restore","revision":12,"command":"new_tab"}
{"action":"shortcuts_restore_all","revision":12}
```

冲突返回机器可读 command、owner、stroke 与展示文案；确认后使用同一个 revision 和候选，以 replace_conflicts=true 再提交。期间 revision 或磁盘内容变化，返回 stale 状态并重新显示冲突；不能沿用用户针对旧占用关系给出的 Replace 确认。单条恢复遇到冲突也需要同样的确认流程，最终事件字段在实现时统一。

错误至少区分 invalid、conflict、stale、save_failed。保存成功前，Settings 不显示成功，菜单也不先换；当前有效绑定与候选始终分开。配置文件有语法错误时禁止编辑，保留 Open Settings File 入口。

## 7. 本阶段验证记录

2026-10-27，在 dev/shortcuts-core 独立工作树、workspace 根目录运行：

- `cargo test --locked -p sotty-appcore shortcuts:: --lib`：15 passed，0 failed，1207 filtered out；仅本模块定向测试，不是全套通过。
- `cargo fmt --all --check` 与 `git diff --cached --check`：通过。
- 独立静态复查后修正了 Shift 符号、功能键私用字符、菜单 ID 误用、Restart 菜单契约和默认菜单投影测试；复核未发现新的阶段内阻断项。

测试遵守共享编译锁，没有创建真实窗口或注入系统键鼠事件。尚未合入 main，未运行合并树全套检查。Config / Session / FFI / Swift 接入及真窗口验证仍未完成。
