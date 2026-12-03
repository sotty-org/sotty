# Settings 全窗口自绘：本轮接口

用户已确定独立窗口、左侧分类、窗口内全部自绘，并复用终端设计原语。HTML 定稿见 `design/sotty-settings-prototype` 的 `docs/design/settings-prototype/`。

本轮沿用 `sotty_settings_page_*` 句柄和 ABI 签名。`update` 的整窗配置 JSON 带 Rust 生成的 `chrome`（窗口配色），可附加 `_ui`：`recording_command`（string/null）、`recording_index`（number/null，正在替换的绑定下标，null 表示新增）、`capturing`（bool）、`shortcut_notice`（{command,message}/null）、`fonts`（string[]，宿主列出的字体）、`unavailable_classes`（string[]）。Rust 持有分类、搜索、展开、滚动和表单草稿；快捷键录制会话沿用现有 Swift 模型，校验、冲突和持久化仍由 Rust 处理。

## 窗口配色

`chrome` 由 `SettingsWindow::view` 按当前终端主题生成，Swift 原样转发，不自己拼颜色：

- `mode`：`system` 时窗口按宿主明暗在 `light`、`dark` 里选一整套；`fixed` 时按 `appearance` 选，宿主明暗不参与。
- `light`、`dark`：`background`、`panel`、`hover`、`separator`、`text`、`text_dim`、`accent`、`error`、`overlay`、`overlay_border`、`overlay_text`、`terminal_bg`、`terminal_fg`，都是 `#rrggbb`。

缺字段或解析失败时 Rust 退回自带的 Sotty Light/Dark，不阻塞窗口。配色只影响这一页的绘制，写入配置仍走原有事务。

## 输入与返回

原有 pointer/key/scroll/focus/activate 保留；FFI 拦截 `{type:"retry_renderer"}` 重建失败的绘制目标以支持关窗重开重试；布局坐标为整个内容 view 左上角。内容包括 40 pt 顶部拖动带，系统红绿灯预留左上角 90×40 pt；默认侧栏 220 pt，窄窗口最少 160 pt。

新增输入：

- `{type:"edit_changed",id,text,selection:[location,length],marked:[location,length]}`：UTF-16 索引，实时搜索或表单草稿；无 marked 时 `[0,0]`。
- `{type:"edit_pointer",id,x,extend}`：x 是编辑框内局部 pt；Rust 按实际文字度量和水平滚动量计算 UTF-16 索引，返回 `host:"text_index",id,index,extend`，Swift 归整到组合字符边界并更新系统选区。
- `{type:"edit_commit",id,text}`：完成编辑；number 解析与范围校验在 Rust；失焦与 Return 均提交。
- `{type:"edit_cancel",id}`：放弃草稿。
- `{type:"navigate",page}`：程序化导航/回归测试；用户导航由 Rust 点击生成。

返回仍为 `{redraw,event}`。`event` 为既有配置 action 或宿主命令：

- `{host:"edit",id,text,rect:[x,y,w,h],select_all:true|false}`：Swift 开启不显示的系统文本编辑状态，窗口控件仍由 Rust 绘制；编辑更新传回 Rust。
- `{host:"drag_window"}`：仅响应真实的当前 mouseDown，隐藏窗口不得执行。
- `{host:"choose_import_file"}`、`{host:"reveal_import"}`。
- `{host:"shortcut_edit",command,index?:number}`：index 缺省为新增，指定为替换某条；`shortcut_change` 表示替换第一条/无绑定时新增。
- `{host:"shortcut_remove",command,index?:number}`、`{host:"shortcut_restore",command}`、`{host:"shortcut_restore_all"}`、`{host:"shortcut_cancel"}`。
- 原有 `focus_next`、`focus_previous` 保留。

Swift 处理宿主事件后可同步更新模型，必须在 FFI input 返回后执行。所有配置写入沿用 `SettingsModel.send`，不能在布局或绘制时写入。

## 下拉与缩略图

`popup` 控件点开后在控件下方锚定一个菜单（右侧对齐、不超出内容区）；下方放不下就翻到上方，列表超出高度时在菜单里滚动，主题这类长列表顶部带 `picker_filter` 过滤框。菜单用不透明的 `overlay` 底色、圆角和阴影；点菜单外或按 Escape 关闭，不再有整屏面板和 `picker_close` 控件。

`window.tab_position` 不再是下拉，而是三张 `role:"layout"` 的窗口缩略图（top/left/right），id 为 `window.tab_position/{value}`，activate 返回原来的配置 action。

## 无障碍与编辑

全部节点保留，屏外节点可请求 focus_item 滚动到可见区域。role 增加 `textbox`（value 为文本，rect 为编辑框）、`layout`（缩略图，Swift 映射成 radioButton）；开始编辑由 activate 返回 host edit。Swift 只存输入法/文本系统所需的临时编辑状态，文本、选择和 marked 状态同步回 Rust 绘制。返回数据中缺少当前编辑节点时取消编辑，避免已离开页面的编辑提交到另一控件。

## 显示

正式窗口直接承载自绘 NSView，不再把它放进 SwiftUI Form/NavigationSplitView。绘制调度必须覆盖打开、重开、resize、backing scale、appearance 和重新可见；隐藏窗口测试不可创建/获取真实 drawable。白屏的真窗口结果仍需人工验收，自动测试必须覆盖宿主调度与实际挂载尺寸，而非只覆盖 Rust 图元。
