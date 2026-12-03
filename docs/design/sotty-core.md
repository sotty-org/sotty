# sotty-core 接口定稿记录

> 作者：orchestrator · 2026-10-20 · 代码：`crates/sotty-core`
> 合并了三份草案：`sotty-vt.md` §5、`sotty-render.md` §6–7、`sotty-app.md` §8。以代码为准，这里只记取舍。

## crate 边界

| crate | 负责 | 负责人 |
|---|---|---|
| sotty-core | 接口类型和 `TerminalCore` trait，只依赖 bitflags | orchestrator |
| sotty-vt | 纯内核：不带锁，不碰 PTY 和时钟 | sotty-52 |
| sotty-vt-difftest | 差分测试：alacritty 是 dev 依赖，libghostty 放在 `ghostty` feature 后面 | sotty-52 |
| sotty-term | 宿主：PTY（从 alacritty vendor 的 tty 模块）、线程、FairMutex、事件分发 | sotty-aa |
| sotty-term 的 alacritty 后端 | 联调期的临时内核，用 feature 隔开，最终不进产品构建 | sotty-31 |
| sotty-render | 快照 → 像素，不依赖 winit | sotty-31 |
| sotty-app、sotty-ipc、sotty-cli、sotty-agents | 窗口、输入、tab、socket、CLI、agent 识别 | sotty-aa |
| sotty-rec | PTY 录制器（应答 `OSC 7501;?`） | orchestrator 派 subagent |
| sotty-platform | 原生外壳：菜单栏、右键菜单、确认框、通知、Services、无障碍；平台差异都收在这里 | sotty-aa |

## 取舍

1. **Cell 16 B（采用 sotty-render 方案，没有采用 sotty-vt 的 24 B）**。下划线颜色和超链接在一屏格子里的占比很小（超链接本身很常用，Claude Code 的文件路径和 URL 都走 OSC 8），所以和多码点 grapheme 一起放进行内的 `extras` 表；同一个链接的连续格子共用一条记录（`Row::push_extra` 会自动合并）。grapheme 存成 `Row::text` 里的一段 `TextRange`，稳态下不分配内存。
2. **快照是视口的完整镜像，按行存储（采用 sotty-vt 方案）**。没有采用 sotty-render 后来改的"扁平存储 + 只放脏行"，理由有两个：
   - 渲染端自己也要重建行（选区、光标闪烁、悬停），所以手里必须有所有行的数据；
   - 整屏滚动时，镜像只要 `Vec<Row>::rotate_left`，不用搬动格子数据。
3. **damage 由内核追加、渲染端清除**。这是新增的约定，替代"每份快照必须被完整消费"：
   - 渲染端没来得及吸收的变化会累加到下一次快照里，结构上就不会丢更新；
   - 滚动的合并规则写在 `Damage::merge_scroll` 里，有单元测试，两个后端共用；
   - 整屏滚动，以及从第 1 行开始、把行推进 scrollback 的局部滚动区（底部有状态栏）报 scroll，后者另把滚动区底部和下面的行标脏；其他局部滚动区把区域里的行标脏。不变量写在 `snapshot.rs` 的约定第 3 条。`full` 只留给尺寸、切屏、调色板、RIS 这几种情况。
4. **快照和终端一一对应**，靠 `source = (terminal id, seq)` 校验。对不上时内核整份重写，这样新建 pane、切换后端都不用靠调用方记得调 reset。
5. **IME 预编辑不进内核，也不进快照**，用 `Renderer::set_preedit` 交给渲染端画（sotty-render §5.8）。
6. **选区归内核**：app 用 `SelectOp` 传视口坐标，内核换算成自己的位置记录；快照只给视口坐标下的 `SelectionSpan`。
7. **调色板数据归内核，解析归渲染端**。光标颜色只放在 `Palette` 里一处。
8. **超链接**：快照里只有 `HyperlinkId`，URI 用 `hit_test` 查。没有采用 sotty-vt 的 `new_links` 列表。
9. **KeyEvent** 按 winit 0.30 的 logical_key、key_without_modifiers、physical_key、location、state、text 设计，但不依赖 winit。新增 `encode_text`，给输入法提交的文本用。
10. **锁的约定**写在 trait 文档里：PTY 侧每次持锁最多 64 KiB；渲染侧持锁时只调用 `snapshot`；内核不在持锁时回调任何东西。

## 采纳 sotty-vt 补充的验收标准

- g：除 `parser/` 以外不写 `unsafe`。采纳。
- h：用录制器确认 Claude Code 和 Codex 运行时没有宽度错位或闪烁。采纳，等 sotty-rec 好了再做。

## UI 方案（2026-10-20 用户拍板：混合模式）

依据是 `docs/research/ui-approaches.md`。

- **原生**：窗口、菜单栏、右键菜单、确认框、通知、输入法、无障碍，放在 sotty-platform。
- **wgpu 自绘**：tab 栏、侧栏、会话面板、命令面板。sotty-render 提供 UI 图层 API（矩形加文字 run，和网格共用同一个图集），没有采用"迷你快照"方案，因为 agent 状态图标、角标、关闭按钮都不是按格子排的。
- 菜单栏、右键菜单、命令面板和快捷键共用一份命令表。
- 第一版不做图形设置页，只用配置文件。

## 内嵌图片（2026-10-20 用户拍板：进第一版）

协议用 kitty graphics，包括 Unicode placeholder，这是 Claude Code 实际探测和使用的方式。类型定义在 `sotty_core::image`。

- **内核**：
  - 解析 APC `G`，管理图片仓库，按 `ImagePolicy` 限制内存和尺寸；
  - 摆放位置锚定在存储层，跟着滚动走，scrollback 修剪时一起删掉；
  - 把 placeholder 换算成 `ImagePlacement`，被占住的格子标上 `CellFlags::IMAGE_PLACEHOLDER`；
  - 正确应答 `a=q` 查询，应答排在 DA1 之前。
  - **不解码 PNG**：持锁时不做重活，只校验文件头、取出宽高。
- **快照**：`RenderSnapshot::images` 是视口里所有摆放，按 (layer, z) 排序，每次有变化就整份重写，同时设置 `damage.images`。每个摆放直接带着 `Arc<ImageData>`，不另外维护"新图片"清单，所以不会因为漏掉一帧而丢图。
- **渲染端**：在 worker 里解码 PNG，按 `ImageId` 缓存纹理，按 layer 和 z 跟网格叠在一起画。纹理还没就绪时先不画，等就绪后再重画。
- **安全**：默认不允许 `t=f`、`t=t`、`t=s`，因为程序输出能借此让终端去读本地文件或共享内存。总内存上限 320 MiB，单边上限 8192 px（和常见 GPU 的纹理上限一致，渲染端还要按设备实际上限缩小）。
- **验证**：libghostty 实现了 kitty graphics，可以作为差分参照；另外用 `chafa -f kitty` 和真实的 Claude 会话录制来检查。kitty 本身是 GPL，只能照着规范实现，不能对照它的代码翻译。
