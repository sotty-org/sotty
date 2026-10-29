# Settings 全窗口自绘

分支：`dev/kelp-settings-drawn`。采用独立窗口和左侧分类，窗口内的标题、导航、搜索、表单、选择弹层、快捷键列表和预览均由 Rust 绘制。系统窗口按钮、拖动、输入法、文件选择与提示框由平台层承接。

## 职责与接口

- `kelp-appcore::settings` 继续负责配置校验、保存和运行时应用。
- `kelp-appcore::settings_ui` 持有页面、布局、命中、搜索、编辑草稿、键盘导航和无障碍语义；输入返回动作，不在交互期间回调宿主。
- `kelp-render` 绘制 UiList，设置业务不进入渲染器。
- `kelp-ffi::settings_page` 持有独立窗口模型与渲染器；C ABI 保持不变，JSON 输入扩展见 `settings-drawn-contract.md`。
- Swift 直接挂载 DrawnSettingsView，以 FrameLink 按需绘制；隐藏窗口只布局。不可见 NSTextView 提供文本编辑与组字状态，像素仍由 Rust 绘制。
- 录制快捷键暂时沿用 SettingsModel 的会话、冲突与确认流程；配置动作仍进入原有 Rust 配置事务。

## 视觉与交互

General、Appearance、Controls、Shortcuts、Import 全部使用同一套布局。侧栏默认 220 pt、导航行 30 pt、圆角 6 pt，沿用终端的语义配色和 UI 文字绘制。页内展示终端预览；不增加常驻右侧预览栏。

支持搜索、数字输入与增减、字体/主题过滤弹层、回退字体、快捷键录制与恢复、导入预览。Tab/Shift-Tab 导航，Space/Return 激活，方向键选择，Escape 取消。配置未返回保存成功前不伪装成已保存。

## 显示与验证边界

打开、重开、窗口重新可见、尺寸和缩放变化都明确请求绘制。临时 surface 失败继续重试；持续失败或设备丢失进入错误反馈，重新打开可重建渲染器。

原 SwiftUI 承载布局的隐藏窗口检查未复现用户白屏，因此不能把布局或停帧风险写成已经证明的根因。全窗口替换后的实际显示仍需用户手动验收。自动测试不显示窗口、不注入系统事件，使用进程内输入、假渲染器、隐藏窗口和离屏截图。

## 当前限制

- 首次可见才创建独立 GPU context；未与主窗口共享 GPU 资源，首次打开耗时与性能收益尚未测量。
- UI 排版后端与输入适配仍依赖 macOS；Rust 的状态/布局/动作可复用，不代表 Windows/Linux 已能直接运行。
- 保存沿用同步配置事务，未改变磁盘 I/O 调度。
- 旧原生页面代码保留供已有测试使用，正式窗口不再挂载它们。

## 手动验收（集中执行）

1. 首次打开、关闭后重开 Settings，切换五个分类；确认无白屏，窗口按钮和拖动正常。
2. 搜索并修改数字、字体和主题；输入中文、粘贴、选区、撤销、取消，再检查重开后的保存结果。
3. 录制快捷键（包括 Cmd+W）、制造冲突并取消；确认只在录制时拦截按键。
4. 检查导入预览与文件选择；确认前核对目标文件，避免用真实配置做破坏性试验。
5. 深浅色、缩小窗口、滚动、跨屏缩放和 VoiceOver 遍历/聚焦/激活。

## 历史验证：General 内容区阶段（2026-10-29）

代码对应的复查树：`84ba45b2620753289e61de7ae790f3868442acd7`。之后仅补本文档并整理本分支提交。

- Rust quick 全套：2670 passed、0 failed，release 构建、许可检查、snapshot_bench 通过。初轮 clippy 报告的新增代码写法已修正，保留原 `VERDICT FAIL` 日志，不把初轮记成全过。
- 修正后：workspace 全目标、全 feature clippy 和 fmt 通过；Settings 匹配的单元测试 9 项、离屏集成测试 1 项通过，补查 `VERDICT ok`。
- Swift 全套：418 passed、0 failed、3 skipped；xcresult 为 Passed，无运行期警告。已有 Relaunch.swift 并发警告未改。
- 已目视检查浅色默认态、深色展开态的离屏 PNG，未见文字裁切或控件重叠。这不等同于真窗口验收。
- 未运行 App、未安装、未注入系统事件；没有测量性能收益。

本分支的 `target/settings-preview/` 保留了签名核验通过的 `Kelp.app` 和两张 PNG。复查日志：`/tmp/kelp-settings-review-rust.log`、`/tmp/kelp-settings-review-supplement-2.log`、`/tmp/kelp-settings-review-swift-3.log`。
