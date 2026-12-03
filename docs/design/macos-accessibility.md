# macOS 外壳的无障碍（VoiceOver）计划

状态：计划，sotty-ac 起草，sotty-f6 审过（2026-10-23，定下的事见 §6）。ABI 改动只是草案，号码合并时再分。A1 做完了，做了什么见 §5 下面的说明；A2 的 Rust 侧（A2a）合进了 main；A2b 的计划和做了什么见 §7。
范围：Swift 外壳（macos-shell.md）。winit 前端不在内（mac first，2026-10-22 用户定）。

## 0. 读过的资料

| 资料 | 许可 | 读了什么 |
|---|---|---|
| Ghostty `765ea37a`，`macos/Sources/Ghostty/Surface View/SurfaceView_AppKit.swift`（`experiments/.tools/ghostty`） | MIT | 终端 view 的 AX 实现：角色、可见文本缓存、选区通知的去抖 |
| Ghostty 同一版本里 `accessibilityLabel` 的其他用法（split、divider、进度条） | MIT | 只看用法，没有移植代码 |
| macOS SDK 头文件（Xcode 自带）：`NSAccessibilityProtocols.h`、`NSAccessibilityConstants.h`、`NSAccessibility.h`、Accessibility.framework 的 `AXCustomContent.h` | Apple SDK | 协议要求、通知、优先级、可用版本 |
| Sotty 自己的：sotty.h 的文本查询、`sotty-appcore/src/view_text.rs`、sotty-app.md §3.6（winit 补丁实验）、sotty-e2 的 504aeaf0（TabStrip） | 本项目 | 现状 |

没读的：iTerm2 的用户文档、Terminal.app 的行为（没有开 VoiceOver 实际听）、Apple 的网页文档和示例代码。下面凡是"Terminal.app 怎么做"的说法都没有，需要的地方标【待验证】。iTerm2 的代码按 AGENTS.md 不读。

## 1. 终端区

### 1.1 现状

- 【事实】`TerminalView` 没有任何 AX 方法，`sotty_window_visible_text` 在 Swift 里没有调用点（macos-shell.md §3.4 "无障碍这次没接"）。
- 【事实】Rust 侧已有：`visible_text`（读上一帧快照，不拿内核锁；200x50 约 12–35 µs，1000x300 约 0.24–0.51 ms，sotty.h 的实测）、`selection_text`（拿内核锁，Select All 加满回滚时 2.4–3.6 ms）、`has_selection`（读快照）。
- 【事实】快照（`RenderSnapshot`）里有 `cursor` 和 `selection`，所以光标和选区在可见文本里的位置也能不拿锁算出来。

### 1.2 角色的选项

| 选项 | 做法 | 好处 | 代价 |
|---|---|---|---|
| A. `textArea`（推荐） | TerminalView 本身是元素，value 是可见文本，加插入点、按行和按范围的查询 | VoiceOver 按字、词、行读，回显光标移动；Ghostty 和 Sotty 的 winit 补丁实验都是它；TerminalView 本来就实现 NSTextInputClient，"可编辑的文本区"名副其实 | 要回答 range、line、frame 这一组查询，需要 §2 的新查询 |
| B. `staticText`（NavigableStaticText） | 只读文本 | 协议要求少一些 | VoiceOver 不把它当可输入的区域；【推断】打字时的回显和插入点体验差 |
| C. group，每行一个 staticText 子元素 | 每行一个 `NSAccessibilityElement` | 逐行导航天然 | 元素随滚动全换，cat 一下几百次 layoutChanged；行内导航仍要另做 |

推荐 A。分屏时（§1.6）每个 pane 一个 textArea。

### 1.3 可见文字和光标

- `accessibilityValue`：可见文本（`visible_text`，行间 `\n`，行尾空白去掉）。
- 缓存：Ghostty 缓存 500 ms。Sotty 改成按帧失效：画完一帧才作废，下次被问时再取。【推断】这样不用定时器，空闲时零开销，内容也不会比屏幕新或旧。
  - 线程：【事实】两条出帧的路都在主线程上。display link 加在 main run loop 上（`FrameLink.swift`：`link.add(to: .main, forMode: .common)`），回调里经 TWC 的帧闭包调 `sotty_window_frame`。`sotty_app_tick` 由 `TickDriver` 挂在 `CFRunLoopGetMain()` 上。AX 的查询 AppKit 也在主线程上问。所以作废标记不用加锁。
  - 放在哪：放在 TWC 的 `drawFrame` 闭包里（注释写着"两条路都经过它"），`sotty_window_frame` 返回以后作废。【事实】改尺寸时 Rust 在 `sotty_window_resize` 里就画好了这一帧，不经过 `drawFrame`（TWC `resize(size:scale:)` 的注释），所以 `resize` 返回以后也要作废。A1 里再查一遍有没有别的出帧点。另一个办法是让 Rust 在 `a11y_view` 里带上快照的写入次数（`source.1`），Swift 比较它，不在 Swift 里找出帧点。A1 先用前一种，漏了再换。
- 插入点：`accessibilitySelectedTextRange` 没有选区时是 `(光标下标, 0)`，`accessibilityInsertionPointLineNumber` 是光标所在行。下标是 UTF-16（NSRange 的单位），由 Rust 算（§2）。
- 行和范围：`accessibilityLine(for:)`、`accessibilityRange(forLine:)`、`accessibilityString(for:)`、`accessibilityFrame(for:)`、`accessibilityRange(for: point)`。frame 要知道宽字符和组合字符占几格，交给 Rust，不在 Swift 里按字符数估。
- 只暴露视口，不暴露回滚。【事实】Ghostty 的 value 取的是 `GHOSTTY_POINT_SCREEN`（含回滚）。【推断】Sotty 回滚默认 50 MiB（没压的大小），每次被问都拼整份太贵；用户滚动视口就能读回滚。
- 光标移动时发 `.selectedTextChanged`，去抖 100 ms（Ghostty 对选区变化这么做）。只在 VoiceOver 开着时发（`NSWorkspace.shared.isVoiceOverEnabled`，macOS 10.13 起，可以 KVO）。

### 1.4 新输出的播报

VoiceOver 不会自己读 value 的变化。新输出要用 `NSAccessibility.post(element: NSApp, notification: .announcementRequested, userInfo: [.announcement: 文字, .priority: …])`。【事实】头文件说这个通知要发给 application 元素，并且每次都要带 priority（Low 10、Medium 50、High 90）。

规则（数字是起点，手动验收时再调）：

- 只在 VoiceOver 开着时做。Swift 把开关推给 Rust（§2 的 `sotty_app_set_screen_reader`），关着时 Rust 不收集，零开销。
- 收集在 Rust，只收活动 tab 的活动 pane。怎么收见下面"收集的两种做法"，先用做法一。
- 合并：距上次播报不到 500 ms 时攒着；一次最多 500 个字符，多出来的只播前几行再加一句 "42 more lines"（CLI 的输出照普通句子写，这里是播报文案，sentence-style，英文）。`cat` 一个大文件时，每 500 ms 最多一条，内容是截断后的。
- 回显：用户打的字 VoiceOver 自己会读（键盘回显）。【推断】光标所在行、在按键之后 300 ms 内出现的字不播，避免读两遍；换行结束的行、提示符（静下来 300 ms 以后的最后一行）照常播。这是猜的，要手动验收（§4.2）。
- 备用屏（vim、htop、全屏 TUI）：不播流水，【推断】只在退出备用屏时播一句当前行。全屏程序要靠用户自己用 VoiceOver 读屏。
- tab 状态（Sotty 独有，价值最高）：Swift 比较前后两份 `TABS_CHANGED`，状态变成 blocked 或 error 时用 High 播 "claude, Waiting for you"（标题加逗号加 tooltip，和 §3 的 label 同一种写法），变成 done 时用 Medium。同一个 tab 2 秒内最多一条，窗口内来的排着、只留最新的，窗口到了再播（sotty-f6 定，2026-10-23）。不用改 ABI。

收集的两种做法：

- 做法一（先用）：在 appcore 里比快照，sotty-vt 一行不改。
  - 【事实】快照的 damage 只由内核追加、由渲染端清除（`snapshot.rs` 的约定第 2、3 条）。`damage.scroll_up = N` 表示内容整体上移了 N 行，变了的行都在 `damage.rows` 里。appcore 在 `Pane::refresh_snapshot`（锁内写快照）之后、交给渲染端之前（`renderer.rs` 的 `pane` 吸收完就 `damage.clear()`）能读到这一帧的 damage。
  - 做法：VoiceOver 开着时，appcore 留一份上次视口各行的文字。每帧按 `scroll_up` 对齐新旧两份，比较脏行：新露出的行整行算新文字；原地改写的行，新文字以旧文字开头时只取多出来的部分（提示符后面打的字、进度条），否则整行算新的。
  - 成本：关着时一个分支。开着时每帧最多拼一遍视口的脏行，和 `visible_text` 同一个量级（200x50 几十 µs），不拿额外的锁。
  - 不够的地方：
    - 一帧里滚过超过一屏时，damage 报 `full`，中间滚出视口的行拿不到，只能播 "N more lines"。条数用 `viewport.history` 的差算。【待验证】回滚满了以后 history 不再变，条数也就没有了。`cat` 大文件本来就要截断，【推断】影响不大。
    - 一帧里同一行改了几次，只看得到最后一次。【推断】对进度条反而合适。
    - 不从第 1 行开始的滚动区不报 scroll，只把整个区域标脏。主屏上用滚动区的程序会被当成整区改写，要靠和上次的文字比较去重。
    - 跟着出帧走。窗口不出帧时（最小化、被挡住，【待验证】Rust 这时画不画）damage 攒着，下次画的时候一起算，不会丢，只是晚。
- 做法二（做法一不够用时才做）：在内核里加钩子，写字的时候记下纯文本。改的是 sotty-vt 的热路径，要先和 sotty-7e 对齐，还要用 frame_bench 和 cat 场景量开、关两种的数字。

现在看不出做法一不够用的地方，A3 先用做法一。做完以后照 §4.2 的第 3 步手动验收。

### 1.5 选区

- `accessibilitySelectedText`：`selection_text`（拿锁，大选区几毫秒），只在 VoiceOver 问的时候取，不缓存进每帧。
- `accessibilitySelectedTextRange`：选区在可见文本里的范围，由 Rust 从快照算（§2）。选区一部分在视口外时截到视口里。
- 选区变化发 `.selectedTextChanged`，和 Ghostty 一样去抖 100 ms，拖选时只读一次。
- 第一版不支持 VoiceOver 设置选区（`setAccessibilitySelectedTextRange`）。

### 1.6 分屏

- 第一版：TerminalView 一个元素，内容是活动 pane（和现在的 `ViewText` 一样）。
- 第二版：每个 pane 一个 `NSAccessibilityElement`（textArea，frame 是 pane 的矩形），`accessibilityChildren` 按 pane 顺序给。需要 Rust 给 pane 列表和每个 pane 的查询（§2 的 `pane` 参数）。

## 2. 要 Rust 提供的

A2 的三个查询 sotty-f6 审过（2026-10-23），原文以 sotty.h 的"无障碍"一节为准。A3、A4 的还是草案。

```c
#define SOTTY_PANE_ACTIVE UINT64_MAX   /* pane 的编号从 0 起，"活动 pane"用最大值 */

/* sotty_a11y_view_s: size 48, align 8 */
typedef struct {
    sotty_string_s text;    /* 可见文本；光标那一行的行尾空白保留到光标为止 */
    uint64_t stamp;        /* 快照的编号：每刷新一次就换 */
    uint64_t cursor;       /* UINT64_MAX：藏起来或不在视口里 */
    uint64_t sel_location; /* 没有选区时 UINT64_MAX，sel_length 0 */
    uint64_t sel_length;
} sotty_a11y_view_s;

bool sotty_window_a11y_view(sotty_window_t win, uint64_t pane, sotty_a11y_view_s *out);
bool sotty_window_a11y_range_rect(sotty_window_t win, uint64_t pane, uint64_t stamp, uint64_t loc,
                                 uint64_t len, sotty_rect_s *out);
bool sotty_window_a11y_index_at(sotty_window_t win, uint64_t pane, uint64_t stamp, double x,
                               double y, uint64_t *index);
```

- 一次调用把文本、光标和选区一起给，三样出自同一份快照。行表（第几行、每行的范围、光标在哪行）由 Swift 从 text 按 `\n` 切出来，原来草案里的 `line_range` 和 `lines`、`cursor_line` 不要了。
- 下标都是 text 里的 UTF-16 下标。宽字符的占位格给前面那个字符；落在 surrogate pair 或 cluster 中间时算整个字符。
- 光标那一行保留到光标为止的空白：不然光标停在提示符 "$ " 后面时，它在去掉空白的行尾以后，下标只能夹到行尾。别的行照旧去掉行尾空白，光标藏起来时整份和 `visible_text` 一样（Rust 测试核对了这一点）。
- stamp：快照每刷新一次（`Pane::refresh_snapshot`，不管内核写没写）就从一个所有 pane 共用的计数器取新号，所以换 pane 时也不一样。不用内核的写入次数（`source`）：【事实】拖滚动条时 `mouse_move` 直接刷新快照（`session.rs` 的滚动条拖动），只滚动视口时写入次数不一定变，改尺寸、换 pane 也一样（sotty-f6 指出）。`range_rect`、`index_at` 带着它，对不上就返回 false，Swift 丢掉缓存、重取一次。Rust 测试覆盖了"只滚动、没有新输出时 stamp 会变"。
- `range_rect` 几行时给并集的外框（SDK 说 `accessibilityFrame(for:)` 是包住整个范围的矩形）。`len` 为 0 时是插入点那一格；`loc` 可以等于 text 的长度（光标在文本末尾），末尾本身不算超出。包含行尾的 `\n` 时算上文字后面那一格；一行写满时那一格是最后一格。
- 坐标是点，原点在 view 左上角，y 向下，和鼠标一样；padding、tab 栏、分屏时 pane 的位置都算在里面，scale 由 Rust 换算。
- 只能在主线程调；效果回调里可以，宿主的同步回调（clipboard_*）里不行（debug panic，release 返回 false）。
- `sotty_window_visible_text` 在 A2 留着，Swift 不再调，A4 时删（sotty-f6 定）。

画帧的途中会不会回调 Swift（原来的【待验证】）：

- 【事实】效果不会。`sotty_window_frame` → `App::call_window`：`s.frame()` 在 `with_session` 里跑完，效果由 `settle()` 在 `with_session` 返回以后才派发（sotty-ffi `app.rs` 的 `call_window`）。那时 `frame.pane` 对快照的可变借用已经结束。
- 【事实】宿主的同步回调（clipboard_*）里调 a11y 的查询：查询经 `App::view_text` 或 `with_session` 借 Session，debug 构建当场 panic，release 构建返回 false。【推断】clipboard_* 只在粘贴、复制的路径上调，不在画帧的路径上。
- 所以 `a11y_view` 返回 false 实际上只有两种情况：没有活动 pane，在宿主的同步回调里调。快照正借给渲染端只是兜底。视口是 0 行时返回 true，text 是 {NULL, 0}。

A3、A4 还要的（草案，没对齐）：

```c
/* 无障碍：VoiceOver 开着没有。关着时 Rust 不收集新输出。没变时什么也不做。 */
void sotty_app_set_screen_reader(sotty_app_t app, bool on);
/* 那个 pane 的可见文本。A4 用。 */
sotty_string_s sotty_window_a11y_text(sotty_window_t win, uint64_t pane);
/* 效果：新输出要播报。data.string 是合并、截断好的文字（只在回调期间有效），优先级在
 * data.announce.priority 里。只在 screen_reader 开着时发，Rust 自己限频（§1.4）。 */
SOTTY_EFFECT_ANNOUNCE
```

成本：

- `a11y_view` 走一遍视口，拼文本的同时记下每格的下标。【实测，release 构建，2026-10-23，取 50 次里最快的，机器负载 12–18（别的会话在编译）】200x50：`a11y_view` 的排布约 23 µs，`visible_text` 约 13 µs；1000x300：约 585 µs 对 316 µs。约是 `visible_text` 的 1.8 倍。只在 VoiceOver 开着、缓存作废以后被问时才算，每帧最多一次（`view_text.rs` 的 `a11y_view_cost`，手动跑）。
- `range_rect`、`index_at` 每次重新排一遍那份快照（Rust 不缓存），VoiceOver 导航时才问。【待验证】VoiceOver 实际的调用频率，A2 的 Swift 侧做完以后在 debug 构建里数一下；太频繁再在 Rust 里按 stamp 缓存排布。
- 新输出的收集：见 §1.4 的做法一。关着时一个分支，开着时每帧比一遍脏行。【待验证】开着时 cat 场景的开销，用 frame_bench 量开、关两种。

## 3. 原生控件的现状

| 控件 | 现状（【事实】读代码） | 缺什么 |
|---|---|---|
| 顶部 tab 条（504aeaf0，在审） | 整条 `tabGroup`，label "Tabs"；每格 `radioButton` + `tabButtonSubrole`，label 是标题，value 是 tooltip，selected 是活动 tab；自定义动作 "Close Tab"；press 选中 | 【事实】头文件里 `NSAccessibilityRadioButton` 要求 value 是 NSNumber（选没选中）。value 放 tooltip 字符串不合协议，状态要换地方（见下面的统一写法） |
| 侧栏列表（78f200f4，没交审） | `NSTableView`（source list），label "Tabs"；每行的 cell 设成 `button`，label 是标题，value 是 tooltip；× 是子按钮 "Close Tab"；选中靠表格的选中行 | cell 不该是 button（表格里应该是 row 和 cell）【推断】；没有 "Close Tab" 自定义动作；状态的写法要和 tab 条一致 |
| 状态图标 | 不是 AX 元素，tooltip 只在图标上 | 不缺：状态由所在的那一格读 |
| toolbar 的 New Tab、侧栏开关 | 侧栏开关是系统的 toggleSidebar；New Tab 在 504aeaf0 里 | 【待查】New Tab 按钮的 label：ac9 在审 504aeaf0，结果由 sotty-f6 转告 |
| 就地改名的输入框（InlineField） | `NSTextField`，没有设 AX | label，"Tab Name"（title-style） |
| 分隔条 | 系统的 NSSplitView | 【推断】系统给 `AXSplitter`，不用管，手动验收确认 |
| 提示框、确认 sheet | NSAlert | 系统的，不用管 |
| 设置窗口 | SwiftUI，部分自定义控件已经有 label | 不在这次范围 |
| 终端区 | 什么都没有 | §1 |

统一写法（顶部 tab 条和侧栏一起改，各自保留平台习惯的角色）：

- 角色：tab 条是 tabGroup + radioButton（和 Safari 的 tab 栏同类，【推断】）；侧栏是表格的行（source list 的习惯）。
- label：标题。有状态时 label 写成 "claude, Waiting for you"，第二行（"Permissions bypassed"）也接上。
  - 为什么不放 value：radio 的 value 是选中状态；表格的行没有文字 value。
  - 为什么不放 help：VoiceOver 的提示可以被用户关掉，【推断】关掉以后就听不到状态了。
  - 另一个选项是 AXCustomContent（Accessibility.framework，macOS 11 起；`accessibilityCustomContentBlock` 14 起）：label 更短，但要用户按"更多内容"才读。【待验证】VoiceOver 在 Mac 上读不读，读的话怎么读。先用 label，有需要再换。
- 动作：两边都有 "Close Tab" 自定义动作；press 或选中行就是切过去。
- 状态变化时：label 变了，发 `.titleChanged`（【待验证】VoiceOver 会不会重读）；另外按 §1.4 播报。

## 4. 验证

### 4.1 进程内（自动测试）

- 直接调 AX 方法读属性：TerminalView 的 `accessibilityRole()`、`accessibilityValue()`、`accessibilitySelectedTextRange()`、`accessibilityInsertionPointLineNumber()`、`accessibilityLine(for:)`、`accessibilityRange(forLine:)`、`accessibilityFrame(for:)`。这些要真的 Rust（RuntimeTests：真的 zsh，打印已知文字，等画出来再问）。宽字符、组合字符、emoji 的下标和格子单独测（sotty-ffi 的 Rust 测试更合适：快照可以手造）。
- 通知：`NSAccessibility.post` 换成可替换的静态闭包（照 `liveResizeC` 的办法），测试里记下发了什么、发给谁、带什么 priority。限频（500 ms 一条、截断、回显不播、备用屏不播）用 Rust 测试测，Swift 只测转发。
- 原生控件：读 `accessibilityRole`、`accessibilityLabel`、`accessibilityCustomActions`，执行自定义动作看有没有调 `TabActions.close`。
- 测不到的：VoiceOver 实际读出什么、读的顺序、系统从进程外经 AXUIElement 看到的树（【推断】要辅助功能权限，测试不申请）。

### 4.2 手动（交给用户，开 VoiceOver：⌘F5）

终端区：

1. 启动 Sotty，VoiceOver 读出 "Sotty, terminal, text area" 之类，能读到提示符。
2. 打 `echo hello` 回车：读一次 "hello"；打字时每个键只读一次，没有和输出的回显重复。
3. `seq 30`：读出数字，不卡；`cat` 一个几千行的文件：每半秒左右最多一条，最后有 "… more lines"，播完 VoiceOver 不再追着读。
4. VO 加方向键按行、按字读屏幕；VO 光标的框和屏幕上的格子对齐，中文和 emoji 也对齐。
5. 拖选一段：读出选中的文字一次。
6. 跑 `vim`：不读流水；退出 vim 回到提示符，读出当前行。
7. 等着输入密码（`sudo -k; sudo true`）：读出 "Password:"。接着打密码：终端关了回显，屏幕上没有字，Sotty 自己不播报任何东西。VoiceOver 读不读按键是系统的键盘回显设置决定的，不归 Sotty 管。

AI 状态：

8. 在一个后台 tab 跑 Claude Code，让它停下来等你：VoiceOver 读出 "claude, Waiting for you"；做完时读出 "Done"。同一个 tab 很快地来回变，2 秒内只读一次，最后的状态到 2 秒时补读；变回刚读过的状态就不再读。

原生控件：

9. VO 移到顶部 tab 条：读 "Tabs, tab group"，每个 tab 读标题和状态，读出哪个选中；VO 加 ⌘ 加空格（动作菜单）里有 Close Tab，执行后关掉。
10. tab 放左边，同样检查侧栏：每行读标题和状态、哪个选中、Close Tab 动作。
11. 双击 tab 改名：输入框读 "Tab Name"。
12. 拖分隔条：VoiceOver 读出 splitter。

每一步记下实际读出的原话；和上面不一样的，写进这个文档的附录。

## 5. 分批

| 批 | 内容 | ABI |
|---|---|---|
| A1 | TerminalView：textArea、value（按帧失效的缓存）、选区文字；原生控件按 §3 统一（包括 TabStrip 的 value）；tab 状态播报（Swift 比 TABS_CHANGED） | 不改 |
| A2 | 插入点、按行和范围的查询、frame、选区范围；`.selectedTextChanged` 去抖 | `sotty_window_a11y_*`（带 pane 参数，先只传 0） |
| A3 | 新输出播报：`sotty_app_set_screen_reader`、`SOTTY_EFFECT_ANNOUNCE`，收集用 §1.4 的做法一，限频和回显规则在 Rust | 加效果 |
| A4 | 分屏：每个 pane 一个元素 | 加 pane 列表、`sotty_window_a11y_text`，其余不改 |

A1 做了什么（dev/sotty-a11y-1）：

- 终端区（`TerminalAccessibility.swift`）：role 是 textArea，label 是 "Terminal"，value 是 `visible_text`，另有 numberOfCharacters、visibleCharacterRange（整个 value）、selectedText（有选区时才调 `selection_text`）。
  - 缓存存在 `TerminalView.accessibilityText`。TWC 在两个地方作废它：`drawFrame` 闭包里 `sotty_window_frame` 返回以后，`resize` 里 `sotty_window_resize` 返回以后。【事实】sotty.h 里只有这两个函数会画帧（REQUEST_FRAME 是让 Swift 去调 frame）。
  - 【事实】`sotty_window_visible_text` 在两种情况下返回 `{NULL, 0}`：快照正借给渲染端，或者没有活动 pane（`view_text.rs` 的 `visible`、`strings::give` 把空串给成 NULL）。屏幕是空的时不会这样：几行空行拼起来是 `"\n\n…"`，不是空串。A1 遇到 NULL 就当空串，没有像 §2 写的那样沿用缓存。因为画完一帧缓存就作废了，没有旧值可用。【推断】AppKit 不会在画帧的途中问 AX，这一条只是兜底。等 A2 的 `a11y_view` 返回 false 时，再一起处理。
- tab（`TabAccessibility.swift`）：
  - `TabItem.accessibilityLabel` 是标题接上 tooltip 的每一行，用逗号隔开。tab 条和侧栏都用它，都不设 value。
  - 同一个 tab 的 label 变了时发 `.titleChanged`。第一次设 label、侧栏的格子拿去给别的 tab 用，这两种情况不发。
- 侧栏的格子：role 从 button 改成 cell，加了 "Close Tab" 自定义动作。
- 播报（`TabAnnouncer`，每个窗口一个，TWC 收到 TABS_CHANGED 时先交给它）：
  - 状态变成 blocked、error 时用 High，变成 done 时用 Medium，文字就是上面的 label。
  - 同一个 tab 2 秒内最多一条。窗口内来的不丢，排着，只留最新的一条（last wins），窗口到了再播：blocked 以后 1 秒就 done，2 秒时播 "Done"。排着的和上一条播过的状态一样（blocked → working → blocked）就不播。到点时按当时的状态再看一次，已经变回 working、Idle 的不播。tab 关掉了、VoiceOver 关掉了、窗口关了（TWC.detach 取消定时器），排着的都不播。定时器只在确实排着东西时建，VoiceOver 关着时不建。sotty-f6 定（2026-10-23），原来是多出来的直接丢掉，"Done" 会被吞掉。
  - 定时器加在 main run loop 的 common modes，开着菜单的时候也会播。
  - VoiceOver 关着时不播，但照样记状态。
  - 第一份快照、新出现的 tab 都不播。
  - 通知都经过 `Accessibility.post`，测试里换成记录的闭包。
- InlineField 的 label 是 "Tab Name"。
- 顶部 tab 条的格子是 radio button：value 是 NSNumber 的 YES、NO（选中没有），变了发 `.valueChanged`。ac9 复查时指出 SDK 要求 radio 有 value（`NSAccessibilityProtocols.h`）。
- 按范围取文字（`accessibilityString(for:)`、`accessibilityAttributedString(for:)`）在缓存的屏幕文字上截。按行的查询还是 A2。
- 局限：
  - 【事实】窗口完全被挡住或最小化时 Rust 不画帧（`sotty_window_set_occluded`，`frame.rs` 的 `wake_plan`），VoiceOver 读到的是最后画出来的那一帧，不是现在的输出。
  - 【事实】2026-10-24 起 Drawn 模式的窗口也发 TABS_CHANGED（`session/native_tabs.rs` 的 `sync_native_chrome_of`，不发 TAB_LAYOUT_CHANGED），tab 回到 Rust 自绘以后 Swift 照这份快照建无障碍元素、播报状态。之前 Drawn 不发，没有状态播报。
- 手动验收的步骤在 macos-shell.md §5.2 的"VoiceOver 第一批"。

## 6. 已定（sotty-f6，2026-10-23）

1. 终端区用 textArea（§1.2 的 A）。
2. 只暴露视口，不暴露回滚（§1.3）。
3. 状态写进 label，label 和播报都写成 "claude, Waiting for you"。TabStrip 的 value 写法不在 4a-3 里返工，等 4a-3 合进 main 以后在 A1 里改，改之前先告诉 sotty-e2。
4. 播报规则在 Rust。500 ms、500 字符、300 ms 回显窗口先当起点。新输出的收集先用 appcore 比快照的做法（§1.4 的做法一），不动内核。
5. 顺序是 A1 → A2 → A3 → A4，都由 sotty-ac 做，包括 A2、A3 在 Rust 侧（sotty-ffi、appcore）的部分。A1 等 4a-2（侧栏）合进 main 以后再开工，因为侧栏行的 AX 要一起改。

## 7. A2b 计划（2026-10-26，sotty-ac 起草，接口待 sotty-10 核）

A2b 分两步。第一步不改 ABI，可以先做；第二步要新 ABI，sotty.h 的注释原文 sotty-10 核过才写代码。

### 7.1 第一步：终端区接上 A2 的查询（不改 ABI）

- `sotty_window_a11y_view` 换掉 `visible_text`：插入点（`accessibilitySelectedTextRange`、`accessibilityInsertionPointLineNumber`）、按行的查询、`accessibilityFrame(for:)`、`accessibilityRange(for: point)`、选区范围。行表由 Swift 从 text 按 `\n` 切。
- `.selectedTextChanged` 合并 100 ms：只在 VoiceOver 开着、画过帧以后才建 timer；测试断言 VoiceOver 关着时不建。
- `accessibilityString(for:)` 截之前先用 `rangeOfComposedCharacterSequences(for:)` 对齐到完整的字符（ac9 的建议）。
- tab 的 `detail`（TABS_CHANGED，sotty-9c 的 9f2014e5）：`RawTab` 加 `detail: String?`，设成 tab 元素的 help。不进 label，不播报。可能带路径，不写日志。
- 实测两件事（afb 复查 A2a 时提的），在 debug 构建里数：
  1. stamp 每画一帧都换（`render.rs` 每帧都 `refresh_snapshot`），光标闪烁、hover 这类不改内容的帧也会让 Swift 的缓存作废，作废后要重取 `a11y_view`（1000x300 约 585 µs）。数出 VoiceOver 开着时每秒作废几次、重取几次，再决定要不要改成只在内容、视口、尺寸、光标、选区变了时才换号。
  2. `range_rect`、`index_at` 每调一次都重排整份快照。数出 VoiceOver 导航时每秒调几次，太多再按 stamp 缓存排布。
- macos-shell.md §5.2 补一步：Sotty 完全被挡住一分钟以后，记下从 agent 做完到听到 "Done" 隔了多久（App Nap 可能推迟定时器，ac9 的建议）。

### 7.2 第二步：tab 条和侧栏的元素（新 ABI）

【事实】main 2cfc9e5f 上，tab 条和侧栏由 Rust 画在终端的 view 里，没有 AX 元素，VoiceOver 只能靠菜单和快捷键切 tab。ABI 19 删掉 TAB_LAYOUT_CHANGED 以后，Swift 也不知道 tab 条在上方还是在侧栏。

元素树（不嵌套，按画出来的顺序排）：

- 窗口的 contentView（`TerminalContainer`，Backdrop.swift）的子元素：tab 条或侧栏的容器、终端区（`TerminalView`，textArea）。查找栏是 `TerminalView` 的 subview，照旧。AX 的代码放进新文件 ChromeAccessibility.swift，`TerminalContainer` 只加覆盖 AX 方法的 extension。
- `TerminalView` 的 AX frame 改成终端区的矩形，不再是整个 view。`TerminalContainer` 的 hit test 先看 chrome 上的元素。
- 容器：tab group，label "Tabs"，按方向设 `accessibilityOrientation`（tab 在上方时水平，侧栏时垂直）。侧栏的 "Tabs" 那一行（`Layout.section`）不单做元素，就是容器的 label：再做一个会读两遍。
- 容器的子元素按画的顺序：侧栏时是加号、开关（头部，按 x 排），分组按钮（节标题那一行），然后是组标题和 tab；上方时是组标签和 tab，最后是加号。
- tab：radio button，label 照 A1（`TabItem.accessibilityLabel`），value 是选没选中，help 是 detail。press 切过去（`sotty_tab_select`），自定义动作 "Close Tab"。每个 tab id 对应同一个元素对象，tab 换组、挪位置时 VoiceOver 的光标跟着走；顺序变了发 `.layoutChanged`。
- 组标题（侧栏）和组标签（上方）：一种元素，label 是 "Needs Attention, 3 tabs, Waiting for you"（组名, 个数, 状态；一个时 "1 tab"；没有状态时不加第三段），组名永远完整，不跟着画面截断。展开、收起用 `accessibilityExpanded`，不写进 label。press 收起或展开。状态那一段用 `TabStatus::tooltip` 的第一行，文字由 Rust 拼好给 Swift，文案只有一份。
- 收起的组里的 tab 不在子元素里，当前 tab 除外（sidebar-groups.md §7）。
- 分组按钮：pop-up button，label "Group Tabs"，value 是现在的分组方式的显示名（"By Status"、"By Project"，不是存下的 "folder"）。press 弹分组菜单（`Session::open_group_menu`）。
- 加号："New Tab"。侧栏开关："Hide Sidebar" 或 "Show Sidebar"（不带快捷键）。
- 滚出可见区的 tab 和组标签照样在子元素里，标成不在屏上；"滚进可见区"的动作 tab 和组标签都有。
- 拖 tab 时：系统拖动期间被拖的 tab 在原位（sotty-d9 的第 2 步）；tab 条里拖动排序时给原位还是跟着指针的位置，做的时候再定。

Rust 要给的（草案，原文以发给 sotty-10 核的 sotty.h 为准）：

- 一个查询：按画出来的顺序列出 chrome 上的元素，每个带种类、编号、矩形（点，view 左上角为原点，y 向下，和 A2a 一样）、看不看得见，组标题带 label 和展开没有，按钮带 label，分组按钮带 value；再加方向、tab 条或侧栏的整块矩形、终端区的矩形。只在被问时算，不派发效果，和 A2a 的查询一样只在主线程调。
- 一个动作：对某个元素 press、关掉（tab）、弹菜单（tab）、滚进可见区。会派发效果（切 tab、弹菜单、确认关闭），和 `sotty_tab_select` 一样。
- 什么时候失效：Swift 和终端文字一样在画完一帧以后作废，下次被问时再取。整份结果和上次一样时不重建元素、不发通知。查询加拼 JSON 的耗时（`a11y_chrome_cost`，手动跑），低于 50 µs，所以没有另加"结构变了才换"的编号：
  - 【实测，release，2026-10-27】50 个 tab，按项目分 5 组（4108 字节）和按状态分组（3661 字节、54 项）。拿着两个锁槽，每轮开跑前等到 1 分钟负载低于 4，轮与轮之间隔 2 分钟以上，3 轮各取 50 次里最快的。每轮的负载（1/5/15 分钟）：3.40/8.66/8.10、3.58/7.21/7.68、3.83/8.43/9.46。

    | 构建 | 按项目 | 按状态 |
    |---|---|---|
    | `cargo test --release`（thin LTO，codegen-units 1） | 33.4、33.1、31.0 µs | 26.5、27.8、24.9 µs |
    | 加 `--all-features`、`CARGO_INCREMENTAL=0`（`scripts/check/run_checks.sh` 的设置） | 35.1、32.0、30.9 µs | 30.3、24.7、27.3 µs |
    | 同一个 release 二进制，`taskpolicy -b`（后台优先级） | 99.0、67.8、71.5 µs | 54.8、50.8、50.5 µs |

  - 【推断】真 app 里查询在主线程上，前台时按第一行算；后台优先级下 51–99 µs。
  - 早先的两次：2026-10-26 按项目 31–34 µs（负载 7.8–9.6）；另有一次测得 65–70 µs（负载 7.9），当时机器上可能有并发编译，原因没有确认。
- Swift 这边：解码 JSON 比取贵，`TerminalWindowController.a11yChrome()` 记下上一份原样的字节，一样时直接用上次解出来的，不再解码（`testUnchangedChromeIsNotDecodedAgain`）。所以没变化的帧只付取的那一份、两次 4 KB 的拷贝和一次比较，没有另加"结构变了才换"的编号。【实测，复查员加的临时测试，2026-10-27】spinner 转的时候 JSON 的字节不变，每次都命中这个缓存。
  - 【实测，debug 构建，2026-10-27】真库 50 个 tab 按状态分组（4050 字节、52 项），3 轮各取 50 次里最快的，开始时机器负载 3.4：只取 294–301 µs（debug 的 Rust 库），没变化时的 `a11yChrome()` 300–302 µs，和只取一样；解码 95–98 µs；同一份用 JSONSerialization 只解析不映射 24–25 µs（`testChromeFetchAndDecodeCost`，手动跑）。`scripts/macos-test.sh` 只出 debug，release 下取的那一份按上面约 31–35 µs 算。
  - 【实测，release（`swiftc -O`）单独的小程序，同一份 JSON，3 轮，负载 7.1，数字【待验证】】JSONDecoder 93–155 µs，JSONSerialization 加手写映射 107–152 µs，两种差不多，所以没换解码方式。
  - 【推断】没加缓存时，VoiceOver 开着、spinner 一直转，每帧重取加解码约 130 µs（约 35 加约 93），60 Hz 约 8 ms/s，120 Hz 约 16 ms/s；加了以后没变化的帧约 35 µs 加两次拷贝和一次比较，60 Hz 约 2 ms/s，120 Hz 约 4 ms/s。

不做的：VoiceOver 用户挪 tab 的位置。现在没有"左移、右移 tab"的命令，拖动又不能用；有需要另提。

### 7.3 待验证

- VoiceOver 光标停在 tab 条或侧栏上时，要不要像指针停在上面一样先不重排（sidebar-groups.md §11、§15：按状态分组时，指针在 tab 条或侧栏上会冻结换组）。【待验证】AppKit 能不能知道 VoiceOver 光标在哪：试在元素上覆盖 `setAccessibilityFocused` 或 `accessibilityFocused`，看 VoiceOver 移动光标时调不调到。拿得到就加一个调用告诉 Rust，拿不到就写进局限。
- 局限要加的：scale 是 1.333、1.75 这类小数时，正好落在格子左边界的点会算到前一格（macOS 只有 1 和 2，碰不到）；tab 被整个挪到别的窗口时，排着的播报会丢掉。

### 7.4 以后再看

- 组标题、组标签上右键弹的是 tab 栏空白处的菜单（`session/menus.rs`：`tab_context_menu` 只认 tab 和 ×），组自己没有菜单，所以 group 不支持 SHOW_MENU。【推断】VoiceOver 用户在组上找"更多动作"时可能会困惑。这次不改（sotty-10 定，2026-10-26）。

### 7.5 A2b 做了什么（dev/sotty-a2b）

- 终端区（`TerminalAccessibility.swift`）：快照换成 `sotty_window_a11y_view`，缓存是 `TerminalView.accessibilityScreen`（`A11yScreen`：快照加按 `\n` 切出来的行表），作废的地方照旧（`drawFrame`、`resize` 里调 `accessibilityFrameDrawn`）。取不到时当空屏，不缓存，下次再问。
  - 插入点、选区范围、按行的查询、`accessibilityFrame(for:)`、`accessibilityRange(for: point)` 都从这份快照算；外框和下标带着它的编号问 Rust，编号过期时给 `.zero`、`NSNotFound`。
  - 光标藏起来、也没有选区时，插入点放在末尾。【推断】比放在开头合理；全屏程序实际读到什么【待验证】（§5.2 第二批）。
  - `.selectedTextChanged`：画完一帧以后排一次 100 ms 的检查，期间的帧共用这一次，选区或插入点和上次发的不一样才发。VoiceOver 关着时不建定时器；窗口关了（`detach`）取消。VoiceOver 开着时最多每 100 ms 取一次快照（1000x300 一次约 585 µs，§7.1）。
  - Debug 构建设了 `SOTTY_A11Y_STATS=1`：每 5 秒往 stderr 记一行次数（快照取了几次、作废了几次，外框、下标、chrome 各问了几次），§7.1 要数的两件事靠它。
- tab 条和侧栏（`ChromeAccessibility.swift`）：照 sotty.h 的 `sotty_window_a11y_chrome`、`sotty_window_a11y_perform`。
  - 第一次被问时才建（`TerminalView.chromeAccessibility`），画完一帧、收到 `TABS_CHANGED` 时作废。容器、每一项被问 frame、children 时都先刷新：VoiceOver 不一定先问上一层。
  - 窗口的子元素：容器（tab group，"Tabs"）在前，终端区在后；取不到时只有终端区。终端区的 AX frame 是 `grid`，hit test 先看 chrome 上的项。
  - 每项按 (kind, id) 复用同一个对象。顺序变了发 `.layoutChanged`；已有的项 label 变了发 `.titleChanged`，value、展开没有变了发 `.valueChanged`（同 A1 的 tab 条），新建的不发。
  - tab：radio，label 是 `TabItem.accessibilityLabel`，value 是选没选中，help 是 `detail`，自定义动作 "Close Tab"。组：button 加 `accessibilityExpanded`。分组按钮：pop-up button，value 是分组方式。弹菜单只有 tab 和分组按钮有。
  - 滚进可见区（AXScrollToVisible）没有对应的 `accessibilityPerform` 方法，走旧的 `accessibilityActionNames`、`accessibilityPerformAction`。【待验证】VoiceOver 移到滚出去的 tab 上时发不发它。
  - 滚出去的项在 children 里，不在 visibleChildren 里。
- tab 的 `detail` 进了 `TabItem`（`TabsModel.swift`）。
- 手动验收的步骤在 macos-shell.md §5.2 的"VoiceOver 第二批"。

