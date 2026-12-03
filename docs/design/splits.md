# 分屏

2026-10-21，sotty-b1 执笔。下面的决定由 orchestrator（sotty-f6）在 2026-10-21 做出，用户可以推翻。渲染端的调研和测量见 `docs/research/split-render.md`。

## 1. 决定

**命名**

- 树里子节点的排列方向：`Axis { LeftRight, TopBottom }`。不用 Row/Column，这两个词容易和 vertical/horizontal 混淆。
- 用户动作按新 pane 出现的方向命名，和 Ghostty、Warp 一致：
  - split right、split down 有快捷键；
  - split left、split up 只放在菜单里。

**行为**

- **失焦变暗**（默认值由用户按对比图定："0.7 可以的，浅色主题也是变暗"）：
  - 设置项 `window.unfocused_split_opacity`，默认 0.7，范围 0.15–1.0，1 表示不变暗。
  - 设置项 `window.unfocused_split_fill`：变暗层的颜色，可选，默认 `"#000000"`。取值是 `"#rrggbb"` 或 `"background"`；`"background"` 跟当前主题的背景色（`theme.terminal.bg`），自动明暗切换时也跟着变。深色、浅色主题都一样，叠加强度是 1 − opacity。
  - 所有失焦 pane 用同一种颜色：程序用 OSC 11 改过背景的 pane，也往主题背景压，不跟它自己的背景走。理由：多个 pane 时清屏已经用主题背景，这里跟着统一；程序改过背景的 pane 往主题背景压，照样看得出变暗；每个 pane 一种颜色要改接口，换来的差别很少有人注意到。
  - 和 Ghostty 的差异：Ghostty 的 `unfocused-split-fill` 默认是背景色，浅色主题上没有焦点的 pane 只会变淡；Sotty 默认黑色，浅色主题上也是变暗。【事实】Ghostty 没设这一项时取配置里的 `background`，不跟 pane 用 OSC 11 改过的背景走，和 Sotty 的 `"background"` 一样（`src/config/Config.zig` 的 `unfocused-split-fill`，macOS 的 `Ghostty.Config.swift` 的 `unfocusedSplitFill`，commit 765ea37）。
  - 只有一个 pane 时不变暗。
- **缩放字号**：v1 不支持单个 pane 缩放字号，⌘+ / ⌘- 照旧作用于整个窗口。原因是字形缓存是整个渲染器一份。
- **新 pane 的工作目录**：和新 tab 一样，走 `new_tab_cwd`（`app.rs:3817`），从活动 pane 推断，推断不出就用家目录。
- **放大（zoom）**：
  - 放进 v1，⌘⇧↩ 切换；
  - 放大时布局只返回一个 pane；
  - 切换焦点、分屏、关闭任何一个 pane，都会先退出放大。
  - ⌘⌃方向键、⌘⌃= 也先退出放大再执行，不在用户看不到的时候改布局（orchestrator 定）。`PaneTree::nudge`、`equalize` 自己会退出放大，app 不用另外处理。
- **切换焦点**：
  - ⌘[ ⌘] 按树的顺序（叶子从左到右、从上到下），首尾相接；
  - ⌘⌥方向键按方向。
- **调整大小**：
  - ⌘⌃方向键：每次一格；
  - ⌘⌃= 和双击分隔线：等分。
- **关闭**：
  - ⌘W 先关当前 pane，最后一个 pane 关掉时关 tab；
  - 有运行中进程时的确认按 pane 来，走 dialog 的 sheet 队列。
- **鼠标**：
  - 点击切换焦点。左键点没有焦点的 pane 只切焦点，这一下按下和对应的松开都不交给程序、不开始选区；右键、中键先切焦点，再照常处理（右键菜单作用于新的焦点 pane）。【事实】左键这样做和 Ghostty 一致（`SurfaceView_AppKit.swift` 的 `localEventLeftMouseDown`，窗口已经是 key 时把这一下吃掉，并吞掉对应的 mouseUp，commit 765ea37）；
  - 焦点不跟随鼠标移动；
  - 滚轮给指针下的 pane，不一定是焦点 pane（macOS 的滚动视图也是这样）；指针在分隔线上或者没有位置时给焦点 pane；
  - 悬停链接按指针下的 pane 查，状态条摆在链接所在的 pane 里；Cmd+点击先切焦点，再点一下才打开；
  - 没按键时的移动上报（1003）只报给指针下的焦点 pane。和 Ghostty 不同：Ghostty 报给指针下的 surface，不管有没有焦点（`Surface.zig` 的 `cursorPosCallback` 不看焦点）。Sotty 只有一份鼠标手势状态，焦点以外的 pane 不收移动（sotty-99 提出，sotty-f6 2026-10-21 确认）；
  - 按下以后的手势（拖选、给程序上报的拖动、自动滚动、滚动条）都属于焦点 pane，拖到它外面时坐标贴在它的边上，所以选区不跨 pane。
- **拖分隔线**：拖动期间的 resize 要合并，和侧栏拖宽度用同一套（`grid_changed` / `apply_pending_grid`，`app.rs:570-579`）。
- **最小 pane**：
  - 10 列 × 3 行；
  - 分屏后放不下就不执行，不响铃；
  - 拖分隔线、⌘⌃方向键、⌘⌃= 和双击分隔线等分，都不能把任何一个 pane 压到最小以下，包括嵌套在里面的：被压小的那边，里面同方向的 split 会重新分。等分时，同方向连着的一排成员一起分：先每个等分，分到的比自己最小尺寸小的就固定在最小尺寸，剩下的在其余成员之间再等分，直到不变。所以某个成员（例如下面又分了好几个的一列）放不下时，缺口由其余成员平摊，和它排在第几个无关（orchestrator 定）；
  - 最多嵌套 32 层（`MAX_DEPTH`），再分像放不下一样不执行；
  - 菜单项也不禁用，免得每次都要算。
- **tab**：
  - 标题用焦点 pane 的；
  - 状态图标汇总所有 pane，有一个 pane 需要注意就显示。

**以下三条由 sotty-b1 提出，orchestrator 已同意**

- **双击分隔线**：只等分这条分隔线所在的那个 split，以及它下面同方向的子树。⌘⌃= 等分整棵树。
- **关闭后焦点给谁**：给兄弟子树里离被关 pane 最近的叶子。被关的是 a 时，给兄弟子树的第一个叶子；被关的是 b 时，给最后一个叶子。
- **焦点框**：默认不画。
  - 有失焦变暗、有焦点的 pane 是实心光标、没焦点的是空心框，这已经够了，Ghostty 也不画焦点框。
  - `unfocused_split_opacity = 1` 时没有别的提示，这时在焦点 pane 四周画 1 pt 的强调色边框。

## 2. 快捷键

| 动作 | macOS | 菜单 |
|---|---|---|
| Split right | ⌘D | Shell |
| Split down | ⌘⇧D | Shell |
| Split left | 无 | Shell |
| Split up | 无 | Shell |
| 上一个 / 下一个 pane（树的顺序） | ⌘[ / ⌘] | Window |
| 按方向切换 pane | ⌘⌥← → ↑ ↓ | Window |
| 移动分隔线一格 | ⌘⌃← → ↑ ↓ | Window |
| 等分 | ⌘⌃= | Window |
| 放大 / 还原 | ⌘⇧↩ | Window |
| 关闭 pane（最后一个时关 tab） | ⌘W | Shell |

- orchestrator 已经核对过，这些键在 Sotty 里都没有被占用。
- 菜单标题（title-style）【已做，3.4】：Split Right / Down / Left / Up；Close（⌘W）；Select Previous Pane / Select Next Pane；Select Pane on the Left / on the Right / Above / Below；Move Divider Left / Right / Up / Down；Equalize Panes；Zoom Pane。
- ⌘W 的菜单项叫 "Close"，和 iTerm2、Ghostty 一样：它关的是 pane，只剩一个 pane 时才关 tab。"Close Tab" 留在 Shell 菜单里，不配快捷键，不管有几个 pane 都关整个 tab。设置窗口在前面时，⌘W 关设置窗口（`commands::elsewhere` 的 `CloseKeyWindow` 跟着 ⌘W 挪到了 Close 上）。
- 菜单上的 key equivalent【实测，进程内合成 NSEvent 走 `NSMenu::performKeyEquivalent`，sotty-platform `tests/macos_menu.rs` 的做法，没提交】：
  - ⌘⇧D 要写成大写 "D" 加 Shift。写成 "d" 加 Shift 的话，按 ⌘⇧D 匹配不上（和 "<"、"{" 一样），按 ⌘D 反而会触发它（AppKit 不检查事件少了 Shift，sotty-e2 实测）；
  - ⌘⌥方向键、⌘⌃方向键、⌘⌃= 不会和 ⌘↑、⌘= 互相抢：Option、Control 是严格比的；
  - AppKit 不检查事件少了 Shift：带 Shift 的 "{" 项，不带 Shift 的 "{" 事件也触发。所以 ⌘⇧↩ 装到菜单上的话，⌘↩ 也会放大。【已做】sotty-platform 的 `SottyMainMenu` 严格比较 Shift（sotty-shell.md §10.3），Zoom Pane 的菜单项显示 ⌘⇧↩。
- 【待定】别的平台：命令表（`commands.rs`）在别的平台用 Ctrl+Shift，分屏的键要到做 Windows/Linux 时再定。
- 方向键调整大小的规则：
  - 找焦点 pane 在这个方向上最近的、方向对得上的分隔线（← → 找 LeftRight，↑ ↓ 找 TopBottom）；
  - 把分隔线往箭头方向移一格；
  - 找不到这样的分隔线就不动。

## 3. 渲染

调研的结论（`split-render.md`）：

- 渲染器已经能在一帧里画多个 pane（`Frame::pane(view, snap, rect)`），图集共用。
- 【实测】5K 下 4 个 pane 同时整屏刷新，代价和 1 个 pane 相同。

要改的三处（sotty-render）：

1. **`PaneView::set_focused(bool)`**：
   - 实际是否有焦点 = 窗口有焦点（`Renderer::set_focused`）且 pane 有焦点；
   - 没有焦点的 pane 画空心框，不闪。
2. **背景和清屏色不同的 pane，先用自己的默认背景色填满 `rect`**：
   - padding 和"宽度除不尽格宽"的边缘因此跟着 pane 走；
   - 清屏色：一个 pane 时用它的背景，多个 pane 时用主题的 `terminal.bg`（见 `sotty-render.md`）。所以只有程序用 OSC 11 改过背景的 pane 要填，背景是主题背景的 pane 不填，单 pane 的常见情况也不为此分配。
3. **`Frame` 的统计改成所有 pane 的合计**：现在只剩最后一个 pane 的。

画在 UI 层、由 appcore 生成 `UiList` 的（新文件，不动 `chrome.rs`）：

- **分隔线**：1 pt，颜色取主题的 UI 颜色。可以拖动的范围比画出来的宽，两边各 3 pt。
- **失焦变暗**：在没有焦点的 pane 上，盖一层 `unfocused_split_fill` 色（默认黑色）的半透明矩形，alpha = 1 − `unfocused_split_opacity`。
- **焦点框**：默认不画，只有 `unfocused_split_opacity = 1` 时才画（见 §1）。

## 4. appcore 接口

新文件 `crates/sotty-appcore/src/pane_tree.rs`。它是纯数据结构，不持有 PTY、内核和 `PaneView`，可以单独测试。

```rust
pub struct PaneId(u64);

/// 分配 PaneId，全局一份
pub struct PaneIds { .. }
impl PaneIds { pub fn alloc(&mut self) -> PaneId; }

/// 子节点的排列方向：LeftRight 是左右排（竖分隔线），TopBottom 是上下排（横分隔线）
pub enum Axis { LeftRight, TopBottom }

/// 新 pane 出现在哪一边。Left、Up 时新 pane 放在 a 的位置
pub enum SplitDir { Right, Down, Left, Up }

pub enum Direction { Left, Right, Up, Down }

/// 布局需要的参数，逻辑像素
pub struct LayoutParams {
    pub area: Rect,
    /// 物理像素 / 逻辑像素。布局按物理像素取整，网格 origin 和分隔线都落在整像素上
    pub scale: f32,
    /// 分隔线的粗细
    pub divider: f32,
    /// 一个 pane 的最小尺寸（10 列 × 3 行，加上 padding），由 app 按格子大小算好
    pub min: (f32, f32),
}

pub struct PaneTree { /* root、focused、zoomed */ }

impl PaneTree {
    pub fn new(first: PaneId) -> PaneTree;
    pub fn focused(&self) -> PaneId;
    pub fn len(&self) -> usize;
    /// 树的顺序（叶子从左到右、从上到下）
    pub fn panes(&self) -> Vec<PaneId>;

    /// 把 target 一分为二，新 pane 在 dir 那一边，各占一半，焦点移到新 pane，并退出放大。
    /// 分完以后有 pane 小于 min，或者嵌套超过 MAX_DEPTH（32）层时什么都不改，返回 false
    pub fn split(&mut self, target: PaneId, dir: SplitDir, new: PaneId, p: &LayoutParams) -> bool;
    /// 关掉一个 pane，兄弟占满它的位置，并退出放大
    pub fn close(&mut self, id: PaneId) -> CloseOutcome;

    /// 切换焦点，并退出放大。id 不在树里时返回 false
    pub fn focus(&mut self, id: PaneId) -> bool;
    /// ⌘[ ⌘]：delta 为 1 是下一个，-1 是上一个，首尾相接
    pub fn focus_cycle(&mut self, delta: isize);
    /// ⌘⌥方向键：按几何位置找相邻的 pane：只看另一个方向上和当前 pane 重叠的，
    /// 先比间隔（近的优先），再比重叠长度（长的优先）。没有就返回 false
    pub fn focus_dir(&mut self, dir: Direction, p: &LayoutParams) -> bool;

    /// ⌘⌃方向键：先退出放大，再把焦点 pane 在 dir 方向上最近的分隔线挪 step（逻辑像素，一格）。
    /// 会让某个 pane（包括嵌套在里面的）小于 min 时只挪到刚好不小于 min 的位置。
    /// 返回布局变没变（退出了放大或者挪了线）
    pub fn nudge(&mut self, dir: Direction, step: f32, p: &LayoutParams) -> bool;
    /// 拖分隔线：把它挪到 pos（沿着它的法线方向，逻辑像素），同样受 min 限制
    pub fn drag(&mut self, divider: DividerId, pos: f32, p: &LayoutParams);
    /// ⌘⌃=：先退出放大，再把整棵树等分（同方向嵌套的 split 按叶子数分），不突破 min
    pub fn equalize(&mut self, p: &LayoutParams);
    /// 双击分隔线：只等分这个 split 和它下面同方向的子树，不突破 min
    pub fn equalize_at(&mut self, divider: DividerId, p: &LayoutParams);

    /// ⌘⇧↩：只有一个 pane 时不做任何事
    pub fn toggle_zoom(&mut self);
    pub fn zoomed(&self) -> bool;

    /// 算布局。放大时只有焦点 pane，没有分隔线
    pub fn layout(&self, p: &LayoutParams, out: &mut Layout);
}

pub enum CloseOutcome {
    /// 关掉了，带上新的焦点
    Closed(PaneId),
    /// 这是最后一个 pane：树不变，由调用方关 tab
    Last,
    /// id 不在树里（比如已经关过）：什么都不改，调用方也不要关 tab
    NotFound,
}

pub struct Layout {
    /// 树的顺序
    pub panes: Vec<(PaneId, Rect)>,
    pub dividers: Vec<Divider>,
}

impl Layout {
    /// 鼠标下的 pane；落在分隔线上时是 None
    pub fn pane_at(&self, x: f32, y: f32) -> Option<PaneId>;
    /// 鼠标下可以拖动的分隔线；交叉处取树里最深的那条（dividers 按中序排，不能按位置取）
    pub fn divider_at(&self, x: f32, y: f32) -> Option<&Divider>;
    pub fn rect_of(&self, id: PaneId) -> Option<Rect>;
}

/// 分隔线在树里的编号（split 节点的路径），树改了以后会失效，拖动期间树不会变
pub struct DividerId(..);

pub struct Divider {
    pub id: DividerId,
    pub axis: Axis,
    /// 画出来的矩形
    pub rect: Rect,
    /// 可以拖动的范围（比 rect 宽）
    pub hit: Rect,
}
```

- 实现在 `crates/sotty-appcore/src/pane_tree.rs` 和 `split_chrome.rs`。
- **chrome 的 `UiList` 生成**（`split_chrome::build`）：
  - 输入：`Layout`、焦点 pane、`unfocused_split_fill`、`unfocused_split_opacity`、主题的 UI 颜色；
  - `unfocused_split_fill` 是一个 `Rgb`，所有失焦 pane 共用。设置是 `"background"` 时由 app 每帧用 `theme.terminal.bg` 解析成颜色再传进来，主题切换后自然跟上；
  - 输出：分隔线、变暗层和焦点框；
  - 只有一个 pane（或者放大）时输出为空。
- **布局怎么交给渲染器**：不加新的渲染接口。app 每帧这样画：
  1. `begin_frame`；
  2. `ui(tab 栏)`；
  3. 对 `layout.panes` 里的每一项：`view.set_focused(id == focused)`，然后 `pane.draw(&mut frame, rect, ..)`；
  4. `ui(分屏 chrome)`；
  5. `ui(滚动条)`、`ui(状态栏)`；
  6. `present`。
- **布局变了**（分屏、关闭、拖动、放大、改窗口尺寸）时：
  - 对每个 pane 按新矩形调 `grid_size_for(rect)`；
  - 再调 `core.resize`，和现在一样合并到下一帧。
- **存放**：
  - `TabList` 不用改；
  - pane 树挂在 tab 上：`HashMap<TabId, PaneTree>` 加 `HashMap<PaneId, Pane>`；
  - `PaneId` 全局唯一，以后把 pane 拖到别的 tab 时不用换号。
  - 【已做，3.1】这两张表在 `crates/sotty-appcore/src/panes.rs` 的 `Panes` 里，Session 只经它取 pane。作用在 tab 上的操作（键盘、粘贴、标题、tab 栏）落在 tab 的焦点 pane 上；PTY 线程的消息（`Wakeup`、`CoreEvents`、`ChildExit`）、进程探测的结果和按着的键（`HeldKeys`）按 `PaneId` 走，tab 层面的事再经 `Panes::tab_of` 找回 tab。确认框（关 tab、粘贴、改名）和 Dock 提醒还按 tab，按 pane 确认关闭在 3.4 做。
  - 【已做，3.2–3.4】按 tab 和按 pane 分别是：
    - 布局：每帧按活动 tab 的树算（`layout_params`：整个网格区域、1 pt 分隔线、最小 10 列 × 3 行加留白，按物理像素取整，和 `grid_size_for` 一致）。网格区域的矩形变了、或者树改了布局（`GridState::invalidate`），下一帧给所有 tab 的每个 pane 按自己的矩形 resize；放大的 tab 只 resize 放大的那个 pane。
    - 关 tab 的确认看 tab 里所有的 pane，有一个在跑就问；退出的确认数的是有 pane 在跑的 tab 个数，文案说的是 tab。
    - ⌘W 关 pane：tab 里还有别的 pane 时，pane 在跑就问 "Close pane?"（`Pending::ClosePane`）；只剩一个 pane 时走关 tab 的确认。pane 关掉时撤掉针对它的确认（`Sheets::pane_closed`）。
    - 粘贴的确认记住发起时的 pane（`Pending::Paste` 带 `pane`），确认期间焦点换到别的 pane 也粘到原来那个；切走 tab 照旧作废。
    - 改名作用于 tab：tab 里每个 pane 都设上这个名字，分屏出来的新 pane 也跟着设，所以焦点换到哪个 pane 都显示它。
    - tab 栏：标题用焦点 pane 的；状态图标取所有 pane 里最要紧的（Blocked > 没看过的 Done > Error > Working > 看过的 Done，`TabStatus::summary`，sotty-f6 定：Error 看过了也不会消失，没看过的 Done 才是新消息，否则一个旧的 Error 会一直盖住它）；所有 pane 都退出了才算退出；bypass 只看显示出来的那个状态所属的 pane：那个 pane 在绕过权限确认，状态图标的 tooltip 才加一行 bypass，免得 "Waiting for permission" 后面跟着别的 pane 的 "Permissions bypassed"（sotty-f6 2026-10-22 定；没有状态图标时看不出来）。
    - Dock：角标按 tab 数、按 pane 判断：tab 里有一个用户看不到的 pane 是 Blocked 或没看过的 Done 就算这个 tab，不看汇总出来的那一个状态（`attention::badge_count`）。"跳一下"按 pane 记（`Attention<PaneId>`），同一个 tab 里另一个 pane 新变成 Blocked 也算新的一次。
    - "用户看得到"在角标、跳一下和已读里是同一个定义（`session::shown`）：窗口有焦点、活动 tab 里画出来的 pane，放大时只有放大的那个，藏起来的算没在看。布局变了（还原放大、关 pane）也会把新露出来的 pane 的 Done 算已读，不只是切焦点的时候。
    - 子进程退出的 pane 里按普通键只关这个 pane（`closes_exited_pane`），兄弟 pane 照常跑；最后一个 pane 时连 tab 一起关。
    - session list 列出每一个 pane，`active` 只给活动 tab 的焦点 pane。
    - 【已做，3.5】鼠标（规则见 §1"鼠标"）：鼠标事件按活动 tab 的树当场算布局（`Session::active_layout`），不用上一帧画的那份，树改了还没画帧时也对。每个 pane 的格子换算按它的矩形（`PaneGeom`，和 `apply_pending_grid` 用同一个 `grid_size_for`）。分隔线：指针在可拖的范围里（画出来的线两边各 3 pt）时是左右或上下箭头；按下开始拖（`SplitDrag`，和侧栏分隔条一样只管拖），移动时 `PaneTree::drag`，挪动了才重排，resize 在这一轮事件结束时应用（`tick` 里的 `apply_pending_grid`，和侧栏拖宽度一样）；双击等分这一处（`equalize_at`）：两下都要按在同一条线上，自己数（前端给的 clickCount 跨目标累加，只用来再确认一次）；拖动过、点了 tab 栏或标题栏、按了右键或中键都打断计数；拖分隔线不改焦点。关 pane 时结束拖动，免得分隔线的编号指到别的 split 上。连击计数在焦点换了 pane 后重新开始。
    - 【已知，不改】分隔线可拖的范围（两边各 3 pt）和左边 pane 滚动条最右边的 3 pt 重叠，重叠处按分隔线算。这是 3 pt 热区这条规则带来的，afb 复查时提出。
    - 【待做，3.6 之后】热路径上的分配：`PaneTree::panes()` 每帧每个 tab 分配一次（经 `tab_bar_key`、`tab_shown`）；`sync_attention` 里是 O(P²)；`split_chrome::shapes` 每帧分配一个 Vec。给 `PaneTree` 加一个不分配的叶子迭代器，`shapes` 直接写进 `UiList`。
    - 【待做，3.6 之后】鼠标每次移动要算几遍活动 tab 的布局（悬停、箭头、移动上报各一遍，每遍分配两个 Vec）；拖分隔线时每挪一次经 `panes_relaid` 调一次 `mark_active_seen`，也分配两个 Vec。pane 少的时候可以忽略，和每帧的分配一起改：同一轮事件里只算一次，或者布局缓存到树改了为止。
    - tab 关掉以后才到的 OSC 52 照样写剪贴板（不改，和分屏之前一样）：`printf` 写完 OSC 52 紧接着 `exit` 这种用法要它生效。

## 5. app 这一侧按 pane 存的状态

| 状态 | 分屏后 |
|---|---|
| 光标闪烁 | 只有焦点 pane 的光标闪；别的 pane 是空心框 |
| 文字闪烁（SGR 5） | 所有可见 pane 共用一个相位；任何一个可见 pane 有闪烁的字，就要定时唤醒 |
| 预编辑、IME 区域 | 只有焦点 pane 有预编辑。组字时切换焦点，要先结束组字，清掉旧 pane 的预编辑 |
| 滚动条 | 只画在焦点 pane 上，几何和点击测试按它的矩形算（【已做，3.5】状态只有一份：换焦点 pane 时 `scroll_seen` 认出是另一个 pane，不算滚动） |
| 选区、拖选 | 拖选限制在按下时的那个 pane 里，自动滚动按这个 pane 的矩形算；没有焦点的 pane 保留选区 |
| 鼠标换算格子 | 先按布局找到鼠标下的 pane，再按它的矩形换算 |
| 悬停链接的状态栏 | 按悬停的那个 pane 的矩形摆放 |
| 无障碍文本 | 焦点 pane |

## 6. 分阶段

| 阶段 | 内容 | 谁 | 前提 |
|---|---|---|---|
| 1 | 渲染端三处改动；golden 加一张 2x2 分屏图（焦点、空心光标、两种背景色、变暗） | sotty-b1 | 无 |
| 2 | `pane_tree.rs` 和测试；分屏 chrome 的 `UiList` 生成和测试 | sotty-b1 | 无 |
| 3 | app：pane 改成按 `PaneId` 存，画帧的循环，键盘、鼠标、IME 和焦点的路由，拖分隔线，命令表加分屏的命令，设置项 `window.unfocused_split_opacity` 和 `window.unfocused_split_fill` 的解析，按 pane 确认关闭，tab 标题和状态汇总 | sotty-99 | Session 拆分的第 7 步和粘贴的接线做完 |
| 4 | Swift 外壳：一个 view、一个 surface 画所有 pane，不用改 | — | — |

- 【推断】工作量：阶段 1 约 1 天，阶段 2 约 3 天，阶段 3 约 3–4 天。
- 放进电池那一轮测：
  - 4 个 pane 时的帧 p99（安静窗口）；
  - 一个 pane 在变时整窗重画的功耗。

## 7. 验收

- **自动**：
  - `pane_tree` 的单元测试：分、关、焦点、放大、等分、最小尺寸、取整；
  - chrome 生成的测试；
  - 渲染的 golden 2x2 分屏图。
- **用户手动**（窗口相关，不能自动做）。先 `cargo run -p sotty-app --release`；每一步写了预期，和预期不同就记下步骤号：
  1. **分屏**：⌘D 往右分，⇧⌘D 往下分。Shell 菜单里 Split Left、Split Up 各点一次。新 pane 拿到焦点，工作目录和原来那个一样（`pwd`）。
  2. **放不下**：把窗口缩到很小，再按 ⌘D，什么都不发生，也不响铃。
  3. **变暗**：失焦的 pane 变暗，光标是空心框，焦点 pane 的光标在闪。浅色主题下也是变暗。
  4. **点击切焦点**：在一个失焦的 pane 里开 `vim`，`:set mouse=a`，回到别的 pane，再点 vim 那个 pane。焦点切过去，vim 的光标不动（这一下没发给 vim）；再点一下，vim 的光标才挪过去。
  5. **分隔线**：指针移到竖线上变成左右箭头，移到横线上变成上下箭头。两边各开一个 `htop`，拖分隔线，两边跟着改尺寸、不闪烁，焦点不变。双击分隔线，两边等分。
  6. **鼠标落点**：
     - 在右边的 pane 里拖选区，一直拖到左边的 pane 上，选区停在右边 pane 的左边缘；
     - 指针放在没有焦点的 pane 上滚滚轮，滚的是它，焦点不变；
     - 右边 pane 里 `printf '\e]8;;https://example.com\e\\link\e]8;;\e\\\n'`，指针悬停在 link 上，左下角显示的地址摆在右边 pane 里；
     - 焦点 pane 有滚动历史时，滚动条贴着它的右边，点轨道翻一页、拖滑块都滚它。
  7. **键盘切焦点、调大小**：⌘⌥方向键按方向切，⌘[ ⌘] 按顺序切、首尾相接。⌘⌃方向键每次挪一格，⌘⌃= 整个 tab 等分。
  8. **放大**：⇧⌘↩ 放大焦点 pane，再按一次还原。放大时按 ⌘] 先退出放大。
  9. **输入法**：在一个 pane 里用中文输入法打到一半，按 ⌘]，预编辑消失；在新的焦点 pane 里组字，候选窗跟着它。
  10. **关闭**：
      - 在一个 pane 里跑 `sleep 100`，按 ⌘W，问 "Close pane?"；取消后什么都没关，确认后只关它；
      - 没在跑任务的 pane，⌘W 直接关；
      - 关到只剩一个 pane 时，⌘W 关 tab（有任务在跑就先问 tab）；
      - Close Tab 菜单项一次关掉整个 tab，任何一个 pane 有任务在跑都会先问。
  11. **退出的 pane**：在一个 pane 里 `exit`，再按任意字母键，只关这个 pane，兄弟 pane 里的程序照常跑。
  12. **tab 级的东西**：
      - Rename Tab 以后，⌘] 切到别的 pane，tab 名字不变；
      - 往一个 pane 粘贴多行文字，弹出确认时按 ⌘] 换焦点，再确认，文字粘进原来那个 pane；
      - 后台 tab 里一个 pane 跑完 agent（Done），Dock 角标加一，tab 图标是 Done；切过去以后角标消失。
  13. **设置**：设置文件里 `[window]` 写 `unfocused_split_opacity = 0.4`，保存后立刻更暗，不用等输出。改成 `unfocused_split_fill = "background"`，再切换明暗外观，变暗层跟着主题背景走。改成 `1`，不变暗，焦点 pane 四周有一圈 1 pt 的强调色边框。
  14. **尺寸跟着走**：拖窗口边、拖侧栏宽度、⌘+ ⌘- 改字号，每个 pane 里的 `tput cols; tput lines` 都跟着变，分隔线位置按比例保持。
  15. 【待 vt 第 6 步合进 main】在一个 pane 里往回翻看历史、选中一段文字，再拖窗口：视口停在正在看的内容上，选区跟着内容走。
