# 滚动缓冲搜索：appcore 和查找栏（S1）

状态：appcore 部分已实现（`crates/sotty-appcore/src/find.rs`、`session/find.rs`），接口是 sotty.h 的 `sotty_window_find_*` 和 `SOTTY_EFFECT_FIND_*`（ABI 23）。内核部分见 `sotty-vt-search.md`，高亮的画法见 `sotty-render.md`。Swift 查找栏见 §4。

## 1. 行为

- 查的是活动 tab 的焦点 pane（放大着就是放大的那个）。它变了就用同一个查询串在新 pane 上整个重查；新 pane 不支持搜索时收起查找栏，查询串留着。
- ⌘F 打开或重新聚焦；⌘G、⇧⌘G 下一个、上一个，到头循环。查找栏关着时按 ⌘G，用记着的查询串打开、整个重扫，扫完从收起时的位置跳一步。
- ⌘E 把选区的第一行设成查询串。
- Esc 或关闭按钮：当前项设成选区，关了能直接 ⌘C。查找栏开着时，不带修饰键的 Esc 不管焦点在输入框还是终端都关查找栏，这次按键（连同按住时的重复）不交给终端程序，所以 vim 里第一次 Esc 只关查找栏；查找栏关着、或者带修饰键时，Esc 照常交给程序。拖着 tab 时 Esc 先取消拖动。查询串只含空白时不设，原来的选区留着（`selection_text` 去掉行尾空白，复制出来会是空的）。
- 跳到匹配时先 `Reveal`；当前项有格子落在查找栏下面的话，再往回看几行，让它落到查找栏下面第一行。
- 有两个以上 pane 或者放大着时，pane 顶边有抓手，查找栏的区域让出它的命中区（24 pt）。

## 2. 线程和锁

- 状态（查询串、匹配、当前项）都在主线程。一个 app 一个后台扫描线程，QoS 是 user-initiated。
- 后台线程一块一块地调内核的 `find`：每块 2000 行，每次调用最多报 256 处，一次调用只持一次锁，块与块之间放锁。新任务一来，同一个窗口的旧任务在下一块之前停。
- 整个重扫从视口最后一行开始往上，再扫它下面的，所以离视口近的匹配先到。每个查找会话最多留 1000 处。
- 有新输出时只从上次扫到的地方（`live_from`）往后增量重扫。任务在飞时新输出先攒着，扫完再起，所以一直有输出时每次唤醒最多重扫一次。增量的结果先暂存，扫完一次换进去，中途不报变少了的计数。

## 3. 实测

【实测】`cargo test --release -p sotty-appcore --lib -- find::tests::measure_scan --ignored --nocapture`，代码 8ac136a4，80×24，scrollback 设成 64 MiB（留得住 100,001 行），持锁 `SOTTY_LOCK_ALL`，跑 3 轮，每轮每种查询串扫 5 遍。四种查询串：

| 查询串 | 匹配 | 扫完一遍（中位数，3 轮） | 最大 | 每遍 `find` 调用 | 每次持锁最大 | 有人抢锁时等锁最长 |
|---|---|---|---|---|---|---|
| every | 每 100 行一处，正好 1000 处 | 21.9–23.4 ms | 24.97 ms | 50 | 0.596 ms | 0.519 ms |
| fox | 每行都有，第一块就超过上限 | 0.47–0.49 ms | 0.54 ms | 8 | 0.069 ms | 0.073 ms |
| rare | 10 处 | 23.3–23.5 ms | 23.93 ms | 51 | 0.515 ms | 0.483 ms |
| absent | 0 处 | 22.9–23.7 ms | 24.13 ms | 51 | 0.578 ms | 0.988 ms |

- 每次持锁最大 0.596 ms，离 5 ms 的预算很远。
- fox 那种：往上的块要扫完整块（2000 行），多出来的从旧的那头截掉，所以交回 1999 处、调 8 次。同一把锁里轮流跑的旧代码（c84a0ad5，凑够 1000 处就停）是 4 次、中位数 0.22–0.25 ms，旧代码留下的是离视口最远的那批。
- 【推断】测试进程从终端启动，线程的 QoS 被压到 31，设不到 user-initiated。在 app 里跑可能更快。
- 【实测】10 MiB scrollback（当时的默认）在 80 列下只留得住 15,669 行。默认现在是 50 MiB，【推断】约 7.8 万行。

## 4. Swift 查找栏

状态：已实现（`macos/SottyShell/FindBar.swift`，接线在 `TerminalWindowController`、`TerminalView`）。

- 原生控件，叠在终端 view 上，不改网格大小。从左到右：输入框（占位文字 "Find"）、计数、Match Case、Previous Match、Next Match、Close。高 32 pt，离区域上边、右边 8 pt，宽 360 pt；区域窄时缩到 240 pt 为止，再窄就右边对齐、往左伸出，但不超出 view。
- 效果：
  - `FIND_SHOW`：没有查找栏就建一个，先放在整个 view 的右上角；换文字和 Match Case 开关；带 focus 时输入框成为第一响应者并全选。
  - `FIND_FRAME`：放到区域的右上角，再用 `sotty_window_find_bar_rect` 报实际占的矩形。
  - `FIND_STATUS`：按 sotty.h 的表出计数文字，数字按英文千分位（"1,000 of 1,000+"）；计数那一格按最宽的文字留宽，数字变了查找栏不抖。带 `STEPPED` 时用 VoiceOver 播报一次计数。
  - `FIND_HIDE`：焦点在输入框里时还给终端 view，再移走；焦点已经在终端上（点了终端以后按 Esc）时不动焦点。Esc 和 Close 按钮只告诉 Rust，收起只听这个效果。
- 输入：每次编辑交一次 `sotty_window_find_query`。有没确认的字（输入法组字中）时不交，确认以后交。程序设文字（`FIND_SHOW`）时不交：有没确认的字时先丢掉，因为这时设 `stringValue` 会发一次文字变了的通知，带着刚丢掉的字（【实测】`testShowingDropsMarkedText`）。Return 下一个，Shift-Return 上一个，Esc 关。输入框里的 ⌘A、⌘C、⌘V、⌘X 由 `MenuKeys` 交给输入框；⌘G、⇧⌘G、⌘E 照常走菜单命令。
- 按钮不接焦点（`refusesFirstResponder`）：点 Match Case、Previous Match、Next Match 以后焦点还在输入框，Esc、Return 照样归查找栏，接着打字也不用点回去。代价是开着键盘导航时 Tab 走不到这几个按钮；它们的事 Return、Shift-Return、Esc 都能做，只有 Match Case 没有按键。
- 鼠标：点在查找栏的空白处不落到终端上；指针在查找栏上是箭头。终端 view 的 `mouseMoved` 看到指针在叠在上面的子视图上时报一次离开，Rust 不改光标、不显示链接悬停。
- 查询串可能是用户的输入，不写日志。
- 测试：
  - `FindBarTests`（12 个）：计数文字、摆放、输入和组字、Return 和 Esc、按钮（包括点了以后焦点还在输入框）、播报、鼠标。
  - `RuntimeTests/testTheFindBarSearchesTheScreen`：接真库，tab 里是真的 zsh。Find… 打开查找栏，输入提示符里的字，Rust 报 "1 of 1"；Return 跳一步、播报一次；查不到时 "No Matches"；Esc 收起、焦点回到终端，当前项成了选区；关着时 Find Next 用记着的查询串再打开。
  - `RuntimeTests/testEscapeInTheTerminalClosesTheFindBar`：接真库，tab 里跑 `cat -v`。打开查找栏后把焦点放回终端，按 Esc：查找栏当场收起，焦点留在终端，接着打的字前面没有 `^[`；查找栏关着时 Esc 照常交给程序（`^[`）。
  - `TerminalViewTests`：指针移到叠在上面的子视图上时只报一次离开。
  - 变异：查找栏 20 个抓到 19 个；没抓到的是去掉"先丢掉没确认的字"，测试里没有真的输入法，留给手动验证（`macos-shell.md` §5.2）。接真库的测试另做了 3 个（不处理 `FIND_STATUS`、Return 不交给 Rust、收起时不还焦点），都抓到了。
