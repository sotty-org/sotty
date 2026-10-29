# Settings 自绘：第一阶段

分支：`dev/kelp-settings-drawn`。本阶段只替换 General 内容区，侧栏、工具栏和其他页保留。

## 职责与接口

- `kelp-appcore::settings` 继续负责配置校验、保存和运行时应用。
- `kelp-appcore::settings_ui` 负责 General 的布局、控件状态、命中、键盘导航、滚动和无障碍语义；输入和配置操作分开返回，不在交互处理期间回调宿主。
- `kelp-render` 继续只绘制 UiList，不加入设置业务。
- `kelp-ffi::settings_page` 持有独立页面与渲染器；接口先在 `kelp.h` 中定义，再实现两端。页面生命周期独立于配置事务。
- Swift 承接系统事件和无障碍协议；接收 Rust 返回的配置事件，经原有 SettingsModel 提交。

## 视觉与交互

沿用 General 的分组和英文文案，以行标题、说明、右侧控件呈现。深浅色都用中性背景、低对比卡片、蓝色选中和焦点；开关、选择按钮和展开选项区分悬停、按下、焦点和禁用。Tab/Shift-Tab 导航，Space/Return 激活，方向键选择，Escape 收起。错误保留为可读说明，不将尚未保存的值当成成功。

General 现有项只有 Tab Position、Shell Integration 和 Settings File；数字编辑、输入法及复杂表单留待下一阶段。页面不使用定时连续刷新，只在状态、输入、尺寸或字形完成需要时绘制。隐藏视图只布局，不取 drawable。

## 验证范围

自动验证只用 Rust 状态测试、离屏渲染和隐藏视图，不显示窗口、不注入系统事件。真实窗口的切页、滚动、VoiceOver、跨屏缩放和体感性能由用户在阶段完成后集中验证。没有实测前不报告性能收益。

## 当前阶段的限制

- General 的渲染器首次可见时才创建，目前使用独立 GPU context；尚未接到主窗口的 GPU 资源共享。首次打开的耗时需实测，不能从热切页表现推断。
- UI 文字仍使用现有 macOS 排版后端，因此本阶段不宣称 Windows/Linux 可直接编译运行；状态、动作和职责划分为后续平台适配保留接口。
- GPU 创建失败或设备丢失时回退现有原生 General 页，不留下空白页。
- 保存仍走原有同步配置事务，尚未改变磁盘 I/O 和配置应用调度。

## 手动验收（集中执行）

1. 打开 Settings，在 General 与其他页之间往返，分别观察首次打开与再次切回。
2. 用鼠标和 Tab/Shift-Tab 操作 Tab Position、Shell Integration；方向键只用于选择，不能误触开关或文件按钮。确认退出重开后配置保留。
3. 搜索 Shell Integration、Settings File 和 Sidebar（侧栏模式下），确认定位高亮；在临时配置副本中制造语法错误，检查说明、禁用和恢复。
4. 切换深浅色、缩小窗口、跨不同缩放屏幕移动；检查文字、滚动和选择区。
5. 用 VoiceOver 遍历、聚焦屏外项并激活，确认退出 General 后旧元素不能操作配置。

## 验证记录（2026-10-29）

代码对应的复查树：`84ba45b2620753289e61de7ae790f3868442acd7`。之后仅补本文档并整理本分支提交。

- Rust quick 全套：2670 passed、0 failed，release 构建、许可检查、snapshot_bench 通过。初轮 clippy 报告的新增代码写法已修正，保留原 `VERDICT FAIL` 日志，不把初轮记成全过。
- 修正后：workspace 全目标、全 feature clippy 和 fmt 通过；Settings 匹配的单元测试 9 项、离屏集成测试 1 项通过，补查 `VERDICT ok`。
- Swift 全套：418 passed、0 failed、3 skipped；xcresult 为 Passed，无运行期警告。已有 Relaunch.swift 并发警告未改。
- 已目视检查浅色默认态、深色展开态的离屏 PNG，未见文字裁切或控件重叠。这不等同于真窗口验收。
- 未运行 App、未安装、未注入系统事件；没有测量性能收益。

本分支的 `target/settings-preview/` 保留了签名核验通过的 `Kelp.app` 和两张 PNG。复查日志：`/tmp/kelp-settings-review-rust.log`、`/tmp/kelp-settings-review-supplement-2.log`、`/tmp/kelp-settings-review-swift-3.log`。
