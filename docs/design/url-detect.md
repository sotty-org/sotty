# 从文字里认出网址（方案）

状态：方案，还没写代码。§8 记着 2026-10-27 用户和 orchestrator 定下的几项，以及路径那一节（§1.4）还要定的。

## 0. 背景和结论

- 【实测，sotty-10】Claude Code 只在 `TERM_PROGRAM` 名单里的终端输出 OSC 8，名单里没有 Sotty，所以它输出的网址在 Sotty 里是普通文字。
- 【事实】Sotty 现在只认 OSC 8 链接：命中测试是 sotty-vt 的 `Terminal::hit`（`snapshot.rs`），悬停是 appcore 的 `link_under`（`session/pointer.rs`）。普通文字里的网址不染色，也点不开。
- 用户定的效果：认出来的网址一直显示成链接色，悬停时加下划线，⌘点击打开。打开走现有的 `Session::open_link`，要先问的链接照样先问。程序自己设了前景色的格子不改色，只是能点。
- 用户还要认图片和 HTML 文件的路径，⌘点击用系统默认的 app 打开（§1.4）。

推荐做法（理由见各节）：

1. appcore 读渲染快照来认网址。每帧只扫快照 damage 里的行，按行缓存结果。sotty-vt 的持锁路径不加任何东西。
2. sotty-render 的 `PaneView` 加一层"认出来的链接"：appcore 给出每行的列区间。渲染端建行的时候，默认前景色的格子改成链接色，悬停的那个链接画下划线。快照不动。
3. 悬停、点击、右键菜单：先问 OSC 8，没有再查缓存。打开和复制用的完整网址，在那一刻问内核，拿到整条逻辑行重新认一遍，这样折到视口外面的部分也算进去。
4. 不改 ABI，Swift 不用动。

## 1. 认什么

### 1.1 scheme

认 `http://`、`https://`、`file://`，大小写不论（2026-10-27 定，§8 Q1）。`://` 前面的 scheme 不能紧贴着字母、数字或 `_`，所以 `xhttps://a.b` 不算。`://` 后面至少要有一个字符。

- `file://` 打开时走现有的 `link_action`，和 OSC 8 的 file 链接一样：在 Finder 里显示，不是用默认 app 打开。要不要对图片、HTML 改成用默认 app 打开，见 §8 P5。
- 这次没加的：`mailto:`（没有 `//`，要另写规则）、`ftp://` `ssh://` `git://`、没有 scheme 的 `www.`、`localhost:3000` 这类本机地址。以后要加，打开时都走 `link_action`。

### 1.2 首尾怎么切

从 scheme 开始，往后一直取到停止字符为止，然后把末尾修掉。

- 停止字符：
  - 空白、控制字符；
  - `<` `>` `"` `` ` ``；
  - CJK 标点 U+3000–U+303F（`。`、`、`、`「」`、`【】`……）；
  - 全角标点（U+FF01–FF0F、FF1A–FF20、FF3B–FF40、FF5B–FF65，`，`、`：`、`（`、`）`……）；
  - 弯引号 `‘’“”` 和 `…`。
- 末尾修掉：
  - `.` `,` `;` `:` `!` `?` `'` `*`，可以连着修好几个；
  - 右括号 `)` `]` `}`：只在网址里的右括号比左括号多时才修，这样 `(https://a.b/c)` 去掉外面的括号，`https://en.wikipedia.org/wiki/Rust_(language)` 保留自己的括号。
- 非 ASCII 的字母照样算进网址，比如 `https://zh.wikipedia.org/wiki/中文`。碰到中文标点就停，所以 `官网：https://www.baidu.com。` 认出来是 `https://www.baidu.com`。主机名不是 ASCII 的（`https://例子.测试/`）也认，打开时 `link_action` 会先问（`web_link_concern` 的 host）。
- 格子带 OSC 8 链接的，当停止字符处理。所以认出来的网址不会和 OSC 8 重叠，重叠的地方 OSC 8 优先。

【实测，原型】scratchpad 里原型的 `urlproto/src/lib.rs` 的单元测试覆盖了上面几条：`官网：https://www.baidu.com。`、句末的 `.`、括号配对、`xhttps://`、`#f,`、中文路径后面跟着全角逗号、只有 `https://` 没有内容。

### 1.3 软换行

- 快照的行带 `RowFlags::WRAPPED`（这一行接到下一行）。连着的几行拼成一条逻辑行，一起认。认出来的一个网址可能跨几行，每行一段，几段共用一个 id，悬停时一起加下划线。
- 宽字符的第二格、行尾留给宽字符的空格不算文字。多码点的 grapheme 按它的完整文本算。
- 视口边上的逻辑行：
  - 第 0 行可能接着视口上面的历史，最后一行可能接到视口下面（回看历史时）。快照里只有视口，看不见这部分。
  - 染色：只按视口里的部分认。上面接过来的那截没有 scheme，所以不染色，滚动到能看见开头时才染。
  - 视口最后一行接着下面（回看历史时）：取快照的同一次持锁里，问内核要视口下面接着的几行（§6 的 `rows_below_viewport`），和视口里的几行一起认。染色、打开、复制、状态栏都用拼完整的结果，所以被视口切开的路径（看得见的那截还没有扩展名）照样染色，也不会打开半截网址。
  - 定了（§8 Q3）。方案原来写的是 `line_at`（内核拼好整条逻辑行的文字），2026-10-27 和 sotty-d9、sotty-10 改成只拷行，理由见 §6。
  - 边界：开头在视口上面的链接，露进视口的那截不染色、不能点，路径也一样（硬换行接过来的那截没有 `/` 开头）。所以只往下补，不往上拿。

### 1.4 文件路径

用户要求：图片文件和 HTML 文件的路径也要认出来，⌘点击用 `open` 打开，也就是交给系统默认的 app。截图里的例子 `/private/tmp/claude-501/…/dusk.png` 要能认出来，折行的也要。

认哪些：

- 以 `/` 开头的绝对路径，以 `~/` 开头的路径。
  - 开头前面必须是行首、空白、引号、括号、`=`，或者 §1.2 的停止字符（例如全角冒号：`截图：/private/tmp/a.png`）。所以 `a/b.png` 中间的 `/` 不算开头，网址里的路径也不会被单独认一次。网址先认，认过的格子不再按路径认。
  - 往后一直取到停止字符为止，用的是 §1.2 那一套（空白、引号、反引号、CJK 和全角标点……），末尾的标点照样修掉。
  - 修完以后必须以清单里的扩展名结尾（大小写不论），否则不算。扩展名清单见 §8 P1。
- 相对路径：第 1 阶段不认，见 §8 P2。原因：
  - 拼路径要用 pane 的 `reported_cwd`，但那是"现在"的目录，不是这行输出打出来时的目录。中间 `cd` 过，就会打开错的文件。
  - 只有 `name.png` 这样的光名字时，跟普通的词分不开。
- 远端会话：OSC 7 报的主机不是本机时（ssh 里，`Pane::cwd` 返回 None 的情况），路径一律不认，那是远端机器上的文件。没收到过 OSC 7 的 pane 照样认，因为分不出来；在 ssh 里没装 shell integration 的话，会认出远端的路径。这一点写进手动核对。

空格和引号：

- 不带引号时，空格就是结尾。`/Users/me/My Pictures/a.png` 认不出来，`/Users/me/My` 不以扩展名结尾，也不会被误认。
- 包在引号里（`'…'`、`"…"`）时，取到配对的引号为止，中间可以有空格。比如 `"/Users/me/Screen Shot 2026-10-27 at 9.00.00.png"`。
- 反引号是停止字符，所以 Markdown 里的 `` `/tmp/a.png` `` 只认中间那段。
- shell 风格的 `\ `（反斜杠加空格）算路径的一部分，打开前把 `\ ` 换回空格。
- 带空格又没加引号的，比如 macOS 截图默认的文件名，要不要认，见 §8 P3。

TCC（权限）：

- 识别和染色只看文字和扩展名，不 stat、不打开、不列目录。所以 Sotty 不会因为屏上有一个 `~/Documents/…` 的路径，就弹"想访问文稿"的权限框。
- ⌘点击时，`~/` 换成 `$HOME`，`\ ` 换回空格，先 `lstat` 一次（§8 P4）：
  - 是符号链接：用 `canonicalize` 顺着链接找到最终的文件，是普通文件才弹确认框，问过再开；
  - 不是符号链接：普通文件直接执行 `open <路径>`（`std::process::Command`，和 `launch_link` 一样）；
  - 目录（哪怕叫 `x.png`）、链接最终指向的不是普通文件、文件不存在：只记日志，什么也不开。
  - 交给 `open` 之前再查一次扩展名（`detected_open` 和 `launch_path` 各查一次）。识别结果和屏上的字对不上时（§2.2），也不会把 `.app` 这类文字当路径交给 `open`。
- 识别、悬停、右键都不碰文件系统，只有用户点了打开才 `lstat`。
- 【待验证】打开 `~/Documents`、`~/Desktop`、`~/Downloads` 下的文件时，谁会被要求授权：Sotty、`open`，还是打开它的 app，还是都不用？放进手动核对（§7）。
- 【推断】LaunchServices 会顺着符号链接按目标的类型选 app，所以一个叫 `a.png`、实际指向 `.command` 的链接，可能会被交给终端去执行。所以打开前 `lstat`，是符号链接先问（§8 P4）。确认框的正文是路径、它最终指向的文件（链接套链接时写最后一个，不写中间那个），和"The app that opens it is chosen by the file it points to, not by its name."。

折行：

- 软换行（`WRAPPED`）和网址一样，按 §1.3 拼成逻辑行，视口下面的部分在点开时用 `rows_below_viewport` 补上（§1.3）。
- 硬换行（§8 P6，第 1 阶段做）：【推断，sotty-10 读用户截图】Claude Code 的列表项 `- PNG: /private/tmp/claude-501/…/e18…` 折到下一行时，开头空两格再接 `sk.png`。这是程序按自己的框宽插的换行和缩进，内核不标 `WRAPPED`。规则：
  - 第 r 行（没有 `WRAPPED`）上的路径一直写到这一行最后一个非空的格子。不一定是终端的最后一列，因为程序的框可能比 pane 窄；
  - 第 r + 1 行开头是一个或几个空格，后面紧跟着不是停止字符的字；
  - 这条路径到第 r 行末还没以清单里的扩展名结尾；
  - 满足这三条，就把第 r + 1 行开头的空格跳过去接上，接起来以后以扩展名结尾才算。可以连着接好几行，每一行都按同样的规则判断；
  - 只对路径这样接，网址不接：网址没有扩展名可以核对，接错了看不出来；
  - 缓存：这样接起来的几行算一组，组里任何一行变了，整组重算。原来接着、现在不接了的，旧的那组也重算。
- 真窗口里的效果放进手动核对。

## 2. 在哪一层做、什么时候算

### 2.1 位置

在 appcore 的 `Pane` 里做，时机是 `Pane::draw_with_find` 里 `refresh_snapshot` 之后、`frame.pane` 之前。这时候快照已经取好，damage 还没被渲染端清掉。

不放在别的地方的原因：

- 【事实】放在 sotty-vt 写快照的时候做，扫描会落在持锁时间里。PTY 线程和主线程都会多等。
- 放在 sotty-render 里做，命中测试和打开链接要的网址又得从渲染端拿回 appcore，接口反而多。

### 2.2 什么时候算

- 缓存每行一份 `Vec<UrlSpan>`，长度等于视口行数。
- 每次画之前，按快照的 damage 更新缓存，规矩和渲染端吸收 damage 一样（sotty-core `snapshot.rs` 的约定 3）：
  - `damage.full`，或者行数变了：整份重算；
  - `damage.scroll_up = n`：缓存跟着转 n 行，再改每段记的行号；
  - `damage.rows` 里的行：把它所在的整条逻辑行重算；
  - damage 是空的（只是光标闪烁、悬停变了）：什么都不做。
- 不画的 pane 不算，比如后台 tab。快照的 damage 会一直攒着，等它下一次画的时候一起算。
- 每次重算一个 id 都换新的。悬停记的是 id，id 不见了就当没有悬停。
- 缓存记下它是按哪一份快照（快照编号）更新的。查找跳到匹配、拖滚动条、拖 tab、全选会只刷新快照不画，这时缓存里的位置是上一份快照的，按位置去新快照里取字会拼出别的文字。编号对不上时，指针下的查询（`Pane::link_at`）不认认出来的链接，所以不悬停、不打开、右键菜单里没有链接项，等下一次画。写快照只走 `Pane::fill_snapshot` 一个入口，编号在那里换。
- 悬停：画完一帧以后，窗口里有悬停着的链接，就按指针现在的位置重新查一次（`Session::recheck_hover`）。指针没动、链接被输出盖掉或者滚走时，下划线、状态栏和指针形状跟着清掉，OSC 8 的也一样。没有悬停的链接时不查，平常的帧不多锁内核。

### 2.3 滚动、resize、reflow

- 整屏滚动：`scroll_up` 转缓存，只重算新露出来的行。【事实】内核标脏的就是这几行。
- resize 和 reflow：内核会重写整份快照（`source` 对上了但行数、列数变了，`reset` 报 `full`），所以缓存整份重算。
- 回看历史（视口偏移大于 0）：【事实】内核每取一次快照都整份重写（`write_snapshot` 的 `offset > 0`），所以每帧都要整份重算。不过这时候渲染端也在整屏重建，两边一比，识别的开销小一个量级，见 §4。
- 切换主屏、备用屏：快照报 `full`。

### 2.4 派生状态

缓存是从快照算出来的。升级交接（sotty-d9 的 H3）、恢复会话时都不导出，导入以后第一次画时从快照整份重算。

## 3. 怎么画

两种做法：

| | A：渲染端另加一层（推荐） | B：appcore 改快照的前景色 |
|---|---|---|
| 怎么做 | `PaneView::set_url_spans(&[UrlSpan])`、`set_hovered_url(Option<u32>)`。建行时，默认前景色的格子落在 span 里就用 `TerminalColors::link`；悬停的那个 id 画单下划线 | appcore 在快照里，把认出来的、默认前景色的格子改成链接色 |
| 改哪 | sotty-render 的 grid（新的一层，加上建行时的判断）、主题加一种颜色 | sotty-core 的 `Color` 要加一种"链接色"，否则下次重算时分不清原来是不是默认色 |
| 程序的前景色 | 原样留着，建行时才判断 | 被覆盖，只能靠特殊颜色值还原 |
| 换主题 | 自动跟着变 | 要整份重写 |
| 悬停下划线 | 跟着 span 的 id，和 OSC 8 的 `hovered` 一样，只重建新旧两段所在的行 | 要另造假的 `HyperlinkId`，和内核的 id 混在一个空间里 |

定了 A。具体做法（2026-10-27 和 sotty-b1 对过）：

- 按行存，跟着滚动转：
  - 渲染端按行存 span，放进和 `dirty`、`pending`、`blink_rows` 同一个行环，`PaneView::scroll` 里一起 `rotate_left`。
  - `set_url_spans(generation, &spans)` 只记下新的一份；`update()` 吸收完 scroll 以后，再按行和旧的比较，变了的行标脏。
  - 这样滚动时，只有新露出来的行（内核本来就标脏）和真的变了的行重建。appcore 的缓存（§2.2）也跟着转，两边送来的行号对得上。
- 比较时只比列的范围，不比 id：颜色只取决于范围。
- 悬停：`set_hovered_url(Option<u32>)`，做法和 OSC 8 的 `hovered`、`hovered_drawn` 一样。变了的时候，把新旧两个 id 所在的行都标脏；软换行、硬换行接起来的链接跨几行，这几行都要标。
- `generation` 没变就跳过比较，平常的帧（光标闪烁）什么都不做。appcore 只在 `LinkCache::update` 返回"变了"时加一。存 span 的 Vec 重复使用，不每帧分配。
- 判断"默认前景色"：
  - 看原始的 `cell.fg == Color::DEFAULT`，并且没有 INVERSE。判断放在 `CellColors::cell` 解析之前，也就是 bold_is_bright、INVERSE 处理之前。
  - 换成链接色以后 `fg_named = true`，`min_contrast` 照常调整，DIM 照常和背景混色。
  - DECSCNM（整屏反显）时链接色照用，对比度交给 `min_contrast`。
  - 选区、实心块光标照常盖在上面。
- 链接色放在主题的 `TerminalColors` 里（主题文件的 `[terminal]` 一节，键 `link_foreground`），作为 `CellColors` 或 `BuildCtx` 的一个字段进网格。理由：
  - 不放进 `UiColors`：那是 chrome 用的；
  - 不放进 `sotty_core::Palette`：它要过内核，改它就是改接口 crate，OSC 4、10、11 也不该改到链接色。
- 下划线的颜色：用格子的前景色，也就是改过以后的链接色。程序设了下划线的格子，留着程序的样式。
- 色值（2026-10-27 和 sotty-b1 定，对比度按 WCAG 2 算【实测】）：

  | 主题 | `link_foreground` | 对背景 | 对正文 |
  |---|---|---|---|
  | Sotty Dark | `#7f95ff`（12 号） | 7.65 | 2.18 |
  | Sotty Light | `#0969da`（4 号） | 5.19 | 3.04 |

  - 都取主题调色板里的蓝，符合 Q6"跟着主题的蓝色"。Sotty Dark 不用 4 号 `#4466ff`：对背景 4.59，只比 4.5 高一点。
  - 别的内置主题，4 号色对背景够 4.5 的不写 `link_foreground`，回退到 `palette[4]`。不按对比度在 4 号、12 号里挑：solarized 的 12 号就是正文色，gruvbox-dark 的 12 号几乎是灰的，挑出来的不是蓝。
  - `min_contrast` 默认 1.1，上面这些颜色都不会被它调。
  - 回退到 `palette[4]` 以后，对背景不到 4.5 的有七个。程序输出的蓝字在这些主题里也是这个对比度。已定（10-27 用户，§8 Q7）：这七个都写 `link_foreground`，用下面的值。取法：主题里有对比度够的蓝就用它，没有就只调 4 号色的亮度（色相、饱和度不变），调到刚过 4.5。测试 `builtin_link_colors_are_readable` 检查每个内置主题的链接色对背景都不低于 4.5。

    | 主题 | 4 号色，对背景 | `link_foreground` | 对背景 | 对正文 | 来源 |
    |---|---|---|---|---|---|
    | everforest-light | `#3a94c5` 3.13 | `#2f78a0` | 4.51 | 1.15 | 4 号调暗 |
    | rose-pine-dawn | `#56949f` 3.14 | `#286983` | 5.59 | 1.19 | 主题的 2 号（pine） |
    | solarized-light | `#268bd2` 3.41 | `#2076b3` | 4.52 | 1.10 | 4 号调暗 |
    | gruvbox-dark | `#458588` 3.48 | `#509a9d` | 4.53 | 2.37 | 4 号调亮 |
    | gruvbox-light | `#458588` 3.73 | `#076678` | 5.82 | 1.76 | 主题的 12 号 |
    | solarized-dark | `#268bd2` 4.08 | `#2f93d9` | 4.50 | 1.05 | 4 号调亮 |
    | catppuccin-latte | `#1e66f5` 4.34 | `#1962f5` | 4.52 | 1.56 | 4 号调暗 |

    - 不用的同主题颜色：solarized 的 12 号是正文色，gruvbox-dark 的 12 号几乎是灰的，solarized-dark 的 6 号是青色。
    - 代价：链接对正文的对比度在六个主题里变低了。everforest-light 1.65→1.15，rose-pine-dawn 2.12→1.19，gruvbox-light 2.74→1.76，gruvbox-dark 3.08→2.37，solarized-light 1.21→1.10，catppuccin-latte 1.63→1.56。
  - 风险：链接对正文低于 1.3 的有八个主题，亮度和正文差不多，只能靠色相分辨：solarized-dark 1.05、solarized-light 1.10、one-dark 1.11、everforest-light 1.15、rose-pine-dawn 1.19，everforest-dark、rose-pine、rose-pine-moon 都是 1.29。
    - 只用颜色区分链接时，常用的要求是对正文 3:1。19 个内置主题里只有 sotty-light（3.04）和 gruvbox-dark 的 4 号色（3.08）够，按主题划界线加下划线会很随意。
    - 下划线照 §0 只在悬停时加，不常显（10-27 sotty-10 确认，不再问）。

## 4. 性能

### 4.1 怎么量

- 【实测】原型在 scratchpad 的 `urlproto`（/private/tmp/claude-501/-Users-henrylo-Documents-myproject-hjdm-labs-sotty/748c8733-1b7d-4ea0-8aae-e1ce4d0ef76d/scratchpad/urlproto），没进仓库，要留的话可以挪到 `experiments/`：
  - 识别器、按行缓存都和 §1、§2 说的一样；
  - 读真的 sotty-vt 快照，200×50，release，thin LTO，codegen-units 1。
- 量的几种情况：
  - 静态整屏：满屏网址（每行 5 个，250 个）；满屏英文、没有网址；满屏中文、没有网址；每条逻辑行 1.5 行长的折行网址（24 个）。分别量整屏重算（`full`）和只重算中间一行。
  - vt-bench 的 6 种负载，各喂前 16 MiB：
    - 每 64 KiB 取一次快照，再更新缓存（64 KiB 是 PTY 线程每次持锁的上限，sotty-vt.md）；
    - d_tui 每帧都包着 DEC 2026，所以改成每个 ESU 取一次。
  - 另加一种 g_urls：滚动的访问日志，每行 1–3 个网址，也喂 16 MiB。
- 每种情况量 3 轮，轮与轮之间隔 2 分钟以上。每轮拿 `SOTTY_LOCK_ALL`，等到 1 分钟负载低于 4 才开跑。

### 4.2 结果

【实测，2026-10-27，3 轮开跑时的 1/5/15 分钟负载：3.83/6.82/9.99、3.71/7.20/9.41、3.77/6.32/8.57，5 分钟负载都在 6 以上】

静态 200×50，只算识别（不含取快照）：整屏取 200 次里最快的，一行取 2000 次里最快的。

| 屏上 | 整屏重算 | 只重算一行 |
|---|---|---|
| 满屏网址（250 个） | 48.0、50.8、47.5 µs | 0.92、1.00、0.92 µs |
| 满屏英文 | 17.5、19.9、17.7 µs | 0.38、0.46、0.54 µs |
| 满屏中文 | 14.7、15.8、16.2 µs | 0.33、0.38、0.38 µs |
| 折行网址（24 个，每个 2 行） | 29.8、32.8、33.1 µs | 1.17、1.29、1.33 µs（一条逻辑行，2 行） |

vt-bench 负载：每次取快照以后更新缓存的耗时，3 轮的 p50 / p99。"取快照"一列是同一次运行里 `TerminalCore::snapshot` 平均每次的耗时，供对照。

| 负载 | 每次扫的行 | 识别 p50 | 识别 p99 | 取快照（平均） |
|---|---|---|---|---|
| a_ascii | 50 | 14.8、15.4、15.1 µs | 22.7、76.4、19.3 µs | 16–23 µs |
| b_sgr | 50 | 14.8、14.8、15.2 µs | 18.9、21.5、18.6 µs | 10 µs |
| c_cjk | 50 | 19.2、19.1、19.2 µs | 24.0、23.0、49.0 µs | 23 µs |
| d_tui（每个 ESU 一次） | 22.1 | 7.0、6.9、7.0 µs | 15.0、15.0、24.0 µs | 5.6–6.5 µs |
| e_scroll | 50 | 14.8、14.8、14.3 µs | 19.7、18.5、20.9 µs | 4.4 µs |
| f_sgr16 | 50 | 14.5、14.5、14.3 µs | 17.8、21.8、18.0 µs | 13 µs |
| g_urls（每行 1–3 个网址） | 50 | 21.8、21.9、21.7 µs | 29.2、28.9、28.8 µs | 14 µs |

- 每行 290–450 ns。持续输出时，每次差不多要扫整屏，所以耗时和整屏重算差不多。
- 第 3 轮 d_tui 有一次 1.05 ms，只出现一次。【推断】是被别的进程抢了核。
- 【推断】换算成每秒：
  - 持续输出时每帧约 15–22 µs，60 Hz 约 0.9–1.3 ms/s，120 Hz 约 1.8–2.6 ms/s，和取快照差不多。
  - 最坏是满屏网址、每帧都整份重算（回看历史时就是这样），约 50 µs，120 Hz 约 6 ms/s。这时候渲染端也在整屏重建：【实测，sotty-render.md】400×120 整屏构建加上传约 0.35 ms。200×50 的格子数约是它的五分之一，所以【推断】200×50 约 70 µs，识别比它少。
  - 打字、spinner 这类只改一两行的帧，每帧约 1 µs。
- 没量的：
  - 多个 pane 同时刷：每个 pane 各算各的，开销按画出来的 pane 数线性加，后台 tab 不画不算；
  - 400×120：【推断】按每行的耗时线性放大，约 2.4 倍；
  - 真窗口里的帧时间：第 1 阶段做完以后用 frame-bench 量。
- 能不能更省：回看历史时按行内容比较，没变的行不重算。先不做，第 1 阶段量完再看。
- 路径（§1.4）没算进上面的数字。路径从 `/` 和 `~/` 开始找，普通文字里 `/` 比 `://` 多得多，所以会更慢一些【推断】。第 1 阶段用同一套负载重量。

### 4.3 渲染端的代价

- 【推断】建行时每格多一次区间判断。span 按列排好，一行顺着走一遍就行。比起每格查字形缓存，这点开销可以忽略。
- 悬停换链接只重建新旧两段所在的行，和 OSC 8 一样。【实测，sotty-render.md 安静窗口复测】200×50 单行变化，构建加上传 2.9 µs。
- 第 1 阶段做完以后，用 sotty-render 的 `bench/run.sh` 量三种："满屏网址整屏重建"、"满屏普通文字"、"满屏网址时持续滚动"。最后一种用来验证 span 跟着行环转以后，滚动时不会整屏重建。两边比较，超过 5% 再看。

### 4.4 第 1 阶段做完以后重量

【实测，2026-10-27，提交 0c43d33d，release。3 轮，每轮先拿 `SOTTY_LOCK_ALL`，拿到以后等 1 分钟负载低于 4 才开跑。开跑时的 1 分钟负载是 2.76、2.63、3.10；第 3 轮跑完时升到 5.70，这一轮的几个大 p99 标【待验证】】

工具：`crates/sotty-vt/examples/rows_below_bench.rs`、`crates/sotty-appcore/examples/link_bench.rs`、`crates/sotty-render/examples/render-bench.rs`（`--content urls`、`--links`）。三轮依次是 r1、r2、r3。

持锁多出来的时间（`rows_below_viewport`，200×50，视口下面是压着的页；200 列时要拷 11 行）：

| 情况 | p50（r1、r2、r3） | p99 | 对照：取快照 p50 |
|---|---|---|---|
| 停住，11 行 | 2.71、3.92、3.92 µs | 18.3、27.9、27.6 µs | 15–23 µs |
| 按住滚动，11 行 | 2.67、2.54、2.54 µs | 18.9、19.6、20.5 µs | 14.4–14.8 µs |
| 停住，64 行（对照） | 15.2、19.2、19.1 µs | 32.7、40.8、44.0 µs | |

- 每次刷新快照（`Pane::refresh_snapshot`）最多调一次。刷新快照的有：每次画（每个画出来的 pane 每帧一次），以及不画、只刷新快照的四处：查找跳到匹配、拖滚动条时每次移动、拖 tab 时生成缩略图、全选。在底部、alt 屏、最后一行接不下去时不调；视口没动、要拷的行都在历史里时沿用上次的，不调。
- 按住滚动时视口每帧都在动，所以每帧都拷：`link_bench` 的 history scroll 里，3000 步都拷了。

识别（`LinkCache`，真代码，200×50）：

| 屏上 | 整份重算，最快（r1、r2、r3） | 只重算一行 |
|---|---|---|
| 满屏网址（250 个） | 80.8、73.8、72.2 µs | 1.13、1.00、1.04 µs |
| 满屏路径（200 个） | 74.3、70.0、70.4 µs | 1.17、1.13、1.17 µs |
| 满屏英文 | 23.0、21.4、21.0 µs | 0.50、0.42、0.46 µs |
| 满屏中文 | 16.7、14.9、14.8 µs | 0.38、0.29、0.33 µs |
| 折行网址（24 个） | 40.3、36.7、40.3 µs | 1.58、1.54、1.63 µs |

| 负载（每 64 KiB 取一次快照） | 识别 p50（r1、r2、r3） | p99 |
|---|---|---|
| a_ascii | 24.2、24.7、23.6 µs | 26.6、31.1、33.8 µs |
| b_sgr | 19.5、19.5、19.5 µs | 45.5、29.6、28.0 µs |
| c_cjk | 33.0、32.3、31.8 µs | 41.1、39.5、42.0 µs |
| d_tui（每个 ESU 一次） | 14.2、13.8、13.8 µs | 26.7、26.4、26.6 µs |
| e_scroll | 24.9、25.0、24.9 µs | 26.7、31.1、73.5 µs【r3 待验证】 |
| f_sgr16 | 24.7、24.8、24.9 µs | 27.0、32.4、64.9 µs【r3 待验证】 |
| g_urls（访问日志） | 33.9、33.1、35.2 µs | 38.6、39.1、142.9 µs【r3 待验证】 |
| h_paths（Claude Code 那样的路径列表） | 34.3、34.9、35.7 µs | 37.6、40.7、135.2 µs【r3 待验证】 |
| 回看历史时按住滚动（每步都整份重算） | 35.6、34.8、34.5 µs | 39.9、42.0、41.2 µs |

- 比原型（§4.2）慢：满屏网址整份重算从约 48 µs 变成约 73–81 µs，持续输出的 p50 从约 15 µs 变成约 24 µs。【推断】多出来的是路径（每个 `/` 都要看一次能不能开头）、文字散列和沿用 id 时的比较。没有拆开量。
- 【推断】换算：持续输出 120 Hz 时约 3–4 ms/s；回看历史按住滚动时每帧约 35 µs 识别，加 2.5 µs 持锁拷行。
- 能不能更省（按行内容比较、跳过没变的行），等真窗口的帧时间量完再看。

渲染端（`render-bench steady`，200×50，离屏，每种 4 秒，有链接、没链接挨着跑，先后顺序每轮换一次）。build+upload 是每帧建实例加上传的 CPU 时间：

| 情况 | 没链接 p50（r1、r2、r3） | 有链接 p50 | 每帧上传 |
|---|---|---|---|
| 满屏网址，每帧整屏重建 | 92.3、89.2、89.7 µs | 93.6、92.1、91.7 µs | 都是 390.7 KB |
| 满屏英文，每帧整屏重建（链接是空的） | 94.1、88.3、87.4 µs | 93.0、87.4、87.1 µs | 都是 390.7 KB |
| 满屏网址，持续滚动 | 6.1、5.8、5.9 µs | 6.4、6.5、13.8 µs【r3 待验证】 | 都是 15.9 KB |

- 整屏重建多 1.4–3.2%。满屏英文、链接为空时看不出差别。
- 持续滚动时，每帧上传有没有链接一样（15.9 KB，只重建露出来的一行），span 跟着行环转，没有整屏重建。r1、r2 多 0.3–0.7 µs（5–12%）。【推断】是每帧把整份 span 拷进来、逐行比较的开销：app 里只有链接变了才给新的一份，滚动时每帧都变。按 §4.3 定的"超过 5% 再看"看过，不省（10-27 sotty-b1）：绝对值不到 1 µs/帧，按 120 帧/秒算，不到一个核的 0.01%。下面两种情况再看：
  - span 个数多很多：大网格、满屏链接；
  - 滚动路径的帧时间要压到个位数 µs。

悬停着链接时每帧多的一次查找（`Session::recheck_hover`，10-27 1c）：

- 做的事：锁内核、`hit_test` 看有没有 OSC 8，没有再在缓存里按位置找认出来的链接、取出文字。没有悬停的链接时不查。
- 【实测】`link_bench` 的 hover recheck（320eebfe，release，静态满屏网址，200×50），3 轮，开跑时负载 2.17、2.22、2.99：每轮都是 p50 250 ns、p99 292 ns，max 2.2–4.7 µs。按 120 帧/秒算约 30 µs/秒，不到一个核的 0.003%。
- 没量的：量的是锁没人抢的时候。【推断】PTY 线程正在解析输出时要等它放锁，最多多等一次持锁的时间（PTY 线程每次最多解析 64 KiB）；取快照本来每帧也要等这一次，重查是紧跟在画完以后再拿一次。
- 真窗口的帧时间：`experiments/frame-bench/run.sh links`，cat 项目源码和满屏网址、图片路径的文字各三遍，交错着跑，都用 app 默认的画法。要开窗口，放进手动批，等用户授权。

## 5. 无障碍

- 【事实】VoiceOver 现在读终端区，用的是 `TerminalAccessibility.swift` 的 AXTextArea，带文字、插入点、行和格子的外框。OSC 8 链接也不当成链接报。
- 可选的做法：

| 选项 | 做法 | 代价 |
|---|---|---|
| a. 不报（推荐第 1 阶段） | 和现在的 OSC 8 一样，VoiceOver 只当文字读 | 0 |
| b. 文字属性里标链接 | `accessibilityAttributedString(for:)` 给这些范围加 `.link`，VoiceOver 读到时说 "link"，链接转子能列出来。OSC 8 和认出来的一起做 | Rust 要在 `a11y_view` 里多给一份链接的范围（ABI 要加），Swift 改一处；要用户开 VoiceOver 手动验 |
| c. 每个链接做成 AXLink 子元素 | 和 tab 条的做法一样，自己建元素，VoiceOver 能跳过去按 | 元素要跟着滚动、改行一起更新，工作量最大 |

- 定了（2026-10-27，§8 Q5）：第 1 阶段选 a。b 另开一支以后做，和 OSC 8 一起。

## 6. 归属和接口

不动 ABI。

| 块 | 文件 | 归谁 | 内容 |
|---|---|---|---|
| 识别器和缓存 | appcore 新文件 `url_detect.rs` | sotty-ac 写，sotty-d9 看 | `scan(&str) -> spans`、`UrlCache::update(&RenderSnapshot)`、`span_at(ViewPoint)`；纯函数，不碰别的 |
| 接到 Pane 上 | `pane.rs`（`draw_with_find`、缓存字段）、`session/pointer.rs`（`link_under` 后面接上认出来的）、`session/render.rs`（状态栏）、`session/menus.rs`（右键的 Open Link、Copy Link） | sotty-d9 定，sotty-ac 写 | 悬停的链接从 `Hyperlink` 改成"OSC 8 或认出来的"两种。pointer.rs 正在被 sotty-9c 的 H6（`Hit::Corner`）改，要先和 9c 对一下 |
| 渲染层 | sotty-render `grid/mod.rs`、主题 `theme/` | sotty-b1 定，sotty-ac 写 | `UrlSpan { row, start_col, end_col, id }`、`PaneView::set_url_spans(generation, &spans)`、`set_hovered_url`，`TerminalColors::link`，主题 `[terminal]` 的 `link_foreground`（§3） |
| 整条逻辑行 | sotty-core `TerminalCore` 加一个方法，sotty-vt 实现 | sotty-ac 写，sotty-d9 看（sotty-vt 现在归 d9，2026-10-27） | `rows_below_viewport(&self, max, out: &mut Vec<Row>)`，默认实现什么都不给。见下面 |
| 打开路径 | `session/menus.rs`（`open_link` 旁边加 `open_hovered`、`open_path`），`dialog.rs` 的 `Pending::OpenPath`，`context_menu.rs` 的 Open File、Copy Path | sotty-d9 定，sotty-ac 写 | `~/` 展开，`\ ` 还原；`lstat`：只开普通文件；是符号链接就先问，框里写最终指向的文件（§8 P4）；交给 `open` 前再查一次扩展名。`Pending::OpenPath` 存 `lstat` 之前的路径，连点两次是同一个问题；Debug 只给字节数 |

- `rows_below_viewport`（2026-10-27 和 sotty-d9、sotty-10 定，替换原来的 `line_at`）：
  - 把 `out` 换成视口下面接着的最多 `max` 行，格式和快照的行一样（`WRAPPED`、grapheme、OSC 8 的 extra），复用 `out` 里已有 `Row` 的容量。视口在底部时 `out` 是空的。持锁调，不改状态。
  - 每行拷一整行，开销和 `max × cols` 成正比。`max` 由调用方定，sotty-vt 不另设上限。appcore 取 2 KiB / cols + 1（网址长度上限暂定 2 KiB）。
  - 为什么只拷行、不拼文字：软换行、硬换行（P6 要看下一行开头是不是空格）的规则都留在 appcore，用和视口里同一套代码拼；`line_at` 拿不到硬换行接着的那一行。
  - sotty-vt 的实现：`scan_rows` 加上现有的 `write_row`，和 `snapshot_from` 一样，压着的页解进临时页读。
  - 什么时候调（2026-10-27 sotty-10 指出：链接一直染色，只在悬停时补的话，被视口切开的路径平时不染色）：取快照的同一次持锁里，紧接着 `snapshot` 调，并且同时满足：视口不在底部；这次快照的 damage 碰到了最后一行（或者 `full`）；最后一行接着下面（`WRAPPED`，或者可能是硬换行，`hard_join` 的前半）。
    - 在实时的底部，视口下面没有行，不调。
    - 回看历史时，新的输出不改视口里的行，没有 damage，也不调。每次滚动视口（sotty-vt 报 `full`）最多调一次。交审时写明每帧调几次。
    - 拿到的行交给 `LinkCache::update` 一起认。视口下面那几行上的段只留在缓存里给打开、复制用，不交给渲染端。
  - 和快照在同一次持锁里，拿到的行一定接得上快照，不会因为中间来了输出、碰上修剪而错开（sotty-d9 提的风险）。测试照样写：滚到历史里，最后一行是折开的网址和路径，喂输出、触发修剪以后再取快照，认出来的和整份重算的一致。
  - 交审时补（sotty-10）：
    - `max` 写成常量，写明依据（网址长度上限、P6 硬换行最多接几行）。
    - 视口下面的行可能在压过的页里，这时主线程持锁解压。附上翻到压过的历史里、每次滚动多出来的持锁时间（p50、p99、max）。和 sotty-b1 对：这样解开的页会不会常驻，会不会再压回去。【读源码，sotty-d9】`scan_rows` 解进临时页读，不改页的状态，【待验证】。
    - 接进 `refresh_snapshot`（sotty-d9 同意，pane.rs 持锁调 `core.snapshot` 的地方）：
      - 持锁时只做便宜的判断（最后一行的 `WRAPPED`、最后一格空不空），识别放到解锁以后；
      - 补来的行和快照编号（`snapshot_stamp`）绑在一起。这次没调时清空，只有视口位置没变、damage 没碰最后一行时才沿用上次的，不然视口回到底部以后旧的行还会被拿去拼。视图扩展要用的话随 `shared_snapshot` 一起共用，写进字段说明；
      - 视口在底部、alt 屏都不调。
      - 布局（sotty-d9 定）：`refresh_snapshot` 里 `core.snapshot`、取 `modes` 之后，`core.compression_activity()`（sotty-b1）之前加一行 `self.below.refresh(&*core, &snap)`。`below` 是 Pane 的字段，三个条件在 `refresh` 里判断，不满足就清空。sotty-b1 的改动先合，这边 rebase 时插进去，两边都不改 `refresh_snapshot` 的签名和返回值。
      - sotty-vt 的实现不能让 `compression_activity` 变（用临时页读，不改页的状态），要有断言测试：调用前后相等。不然每帧发一条 Activity，空闲压缩永远等不到空闲。
    - 量持锁时间的两种情况（sotty-d9）：200×50、视口下面是压着的页；按住滚动连续翻。
- 接线（第 1 阶段做完的样子）：
  - `Pane::refresh_snapshot` 持锁时拷视口下面的行（`BelowViewport::refresh`），顺便记下 OSC 7 的主机是不是本机（不是就不认路径）；
  - `Pane::draw_with_find` 在 `frame.pane` 之前调 `LinkCache::update`：快照的 damage 由渲染端在 `frame.pane` 里吸收、清掉，每画一次只能吸收一次。变了就把 generation 加一，交给 `set_url_spans`；
  - `Pane::link_at` 先问内核有没有 OSC 8 链接，没有再按最近一次画出来的快照找认出来的，和屏上看到的一致；
  - 悬停的链接是 `HoveredLink { Osc8, Detected }`，按 `key()` 判断换没换。换成 OSC 8 的设 `set_hovered_link`、清 `set_hovered_url`，换成认出来的反过来；
  - 右键菜单：认出来的路径出 Open File、Copy Path，别的出 Open Link、Copy Link。两项接在 `ITEMS` 末尾，已有的编号不动（Swift 只按 JSON 里的 id 回传，没有写死的编号）。Copy Path 复制屏上的原文（`~/`、`\ ` 不展开）；
  - 认出来的 `file://` 网址：本机的（host 为空或 `localhost`，解码后没有 NUL）、扩展名在清单里的，走打开路径那条路；别的照旧交给 `link_action`（在 Finder 里显示）。OSC 8 给的 `file://` 不变。见 §8 P5（10-27 已定）。
- 每条线先由归属的人把接口定下来（这份方案里写的签名就是草稿），再开工。
- 顺序：
  1. 识别器和缓存，纯 appcore 的新文件，能自己测；
  2. 渲染层；
  3. `rows_below_viewport`；
  4. 把它们接到 Pane、指针、菜单上。
- 1、2、3 互不依赖，可以并行，但按 AGENTS.md 同时最多 2–3 条。

## 7. 测试和变异

识别器（单元测试）：

- §1.2 的每一条都写成用例：句末标点、全角标点、括号配对和不配对、`xhttps://`、只有 scheme、中文路径、带 query 和 fragment、IDN 主机。
- 跨行：
  - 折行的网址拆成几段，几段的 id 相同；
  - 宽字符、grapheme 正好落在行尾。
- OSC 8 的格子是停止字符：OSC 8 链接旁边紧挨着的网址文字，不会把 OSC 8 的那几格也认进去。

缓存（单元测试，喂真 sotty-vt 快照）：

- 增量和整份算的结果一样：同一串输出，一种每次按 damage 更新，一种每次都整份重算，两份缓存必须相同。用 vt-bench 的数据和 g_urls 都跑一遍。
- 滚动后行号对；resize、reflow 以后整份重算；回看历史时每帧整份算。
- 只有光标闪烁时（damage 为空）不扫任何行，用扫过的行数断言。

渲染（离屏测试）：

- 默认前景色的格子变成链接色，程序设了颜色的格子不变；
- 悬停那个 id 的几段都有下划线；换悬停只重建新旧两段所在的行，用 `PaneStats::rows_rebuilt` 断言。

接线（appcore 测试）：

- OSC 8 和认出来的网址叠在一起时，OSC 8 优先；
- ⌘点击走 `open_link`，要先问的照样先问；
- 右键菜单出 Open Link、Copy Link，复制的是补上视口下面几行以后的完整网址；
- 状态栏显示完整网址。

变异，每条至少一个：

- 去掉"末尾标点修掉"；
- 括号配对改成一律修掉；
- 软换行不拼起来；
- `scroll_up` 不转缓存；
- damage 为空时也重算；
- 改色不看"默认前景色"；
- OSC 8 不优先；
- ⌘点击用缓存里那段文字，不问 `rows_below_viewport`。

路径（单元测试）：

- `/private/tmp/claude-501/…/dusk.png`、`~/Desktop/a.PNG`、`截图：/tmp/a.png。`、`` `/tmp/a.png` ``、`(/tmp/a.png)` 都能认出来，末尾的标点不算；
- `/tmp/a.txt`（扩展名不在清单里）、`a/b.png`（不是开头）、`/Users/me/My Pictures/a.png`（没加引号）都不认；
- 引号里带空格的、`\ ` 转义的空格都认，打开前还原成真空格；
- 硬换行：`- PNG: /private/tmp/claude-501/x/e18` 下一行 `  sk.png`，认成一个 `…/e18sk.png`；下一行开头没有空格、接起来不以扩展名结尾、上一行的路径已经以扩展名结尾，这三种都不接；网址不这样接；
- 改了硬换行那一组里的任何一行，整组重算；
- 远端会话（OSC 7 的主机不是本机）一个都不认；
- 识别路径时不碰文件系统：测试用一个不存在的目录，结果照样认出来。

变异（路径）：

- 不检查扩展名；
- 不检查开头前面的字符；
- 远端会话照样认；
- 打开前不展开 `~/`。

窗口里的手动验证（交给用户）：

- Claude Code 里输出的网址变成链接色，悬停出下划线，⌘点击用浏览器打开；
- 句末带 `。`、`，` 的网址，打开的地址对；
- 一个长网址折行以后整个都能点；
- 把它滚到一半出视口，⌘点击打开的仍然是完整地址；
- Claude Code 输出的图片路径（例如 `/private/tmp/claude-501/…/dusk.png`）变成链接色，⌘点击用默认的看图 app 打开；折成两行的也行。顺便看清楚 Claude Code 这里是软换行还是硬换行（§1.4 折行、§8 P6）；
- 一个 `.html` 路径，⌘点击用默认浏览器打开；
- 【待验证】打开 `~/Documents`、`~/Desktop`、`~/Downloads` 下的图片时，有没有弹权限框，弹的是谁（Sotty、`open`，还是看图的 app）；
- 屏上只是显示 `~/Documents/…` 的路径、不点它时，不弹任何权限框；
- ssh 到另一台机器（装了 shell integration）以后，输出里的路径不变色。
- 在认出来的路径上右键，最前面是 "Open File"、"Copy Path"；在网址上是 "Open Link"、"Copy Link"。Copy Path 粘出来是屏上的原文；
- 做一个指向别的文件的符号链接 `a.png`，⌘点击先弹 "Open this symbolic link?"，正文写的是它最终指向的文件（`a.png` → `b.png` → `x.command` 时写 `x.command`）；取消不开，确认才开；叫 `x.png` 的目录 ⌘点击什么也不开；
- 回看历史，把一个折成两行的图片路径滚到只剩第一行在视口最下面：它照样是链接色，⌘点击打开的是完整路径；
- 输出一个 `file:///…/a.png` 网址，⌘点击用看图 app 打开；同样的地址用 OSC 8 标出来（`printf '\e]8;;file:///…/a.png\e\\x\e]8;;\e\\'`），⌘点击是在 Finder 里显示（§8 P5）。

## 8. 已定和还要定的

已定（2026-10-27，用户和 orchestrator）：

- Q1：认 http、https、file://；另外认图片和 HTML 文件的路径（§1.4）。
- Q2：网址里的中文算进去，碰到中文标点就停。
- Q3：视口边上的网址拼出完整的。sotty-vt 现在归 sotty-d9，新方法由 sotty-ac 写，d9 看。方法从 `line_at` 改成了 `rows_below_viewport`（§6）。
- Q4：先不放开关。
- Q5：第 1 阶段 VoiceOver 不把它们当链接报；标成 `.link` 另开一支，以后再做。
- Q6：链接色跟着主题的蓝色，浅色、深色各取一个对比度够的。具体色值和 sotty-b1 定，交审时附上对比度的数字。

路径这一节（2026-10-27 sotty-10 定）：

- P1：第 1 阶段认 `png` `jpg` `jpeg` `gif` `webp` `heic` `heif` `svg` `bmp` `tif` `tiff` `avif` `ico` `pdf` `html` `htm`。
  - 2026-10-27 加（用户选了这一项，sotty-10 转）。规则：只加默认 app 打开以后只显示、播放的类型。
    - 视频 `mp4` `mov` `m4v`、音频 `mp3` `m4a` `wav`：播放器只播放。
    - 文本 `md` `txt`：用户定的，默认 app 可能是编辑器，选的时候已经知道。
    - `log` `csv` `json`：工具和 agent 的输出里常见，默认 app 是文本编辑器、表格或浏览器，只显示。【推断】`csv` 用 Excel 打开时，单元格里的公式会算，有人拿这一点做"CSV 注入"；macOS 上的 Excel 没有 DDE，最多是一个要再点一下的链接，风险可以接受。
  - `svg` 留着：它在浏览器里打开时能跑脚本，但脚本在浏览器的沙盒里跑，和 `.html` 是同一类。`.html` 第 1 阶段就认了。
  - 不加：打开就会运行代码、安装东西、导入数据，或者跳到任意网址的类型。测试 `types_that_run_or_install_are_not_listed` 列着这些类型，以后加扩展名时，这条测试会挡住它们。
    - 运行代码：`.app` `.command` `.tool` `.sh` `.py`（可能交给 Python Launcher 运行）、`.jar` `.scpt` `.workflow` `.shortcut` `.terminal`；
    - 安装：`.pkg` `.dmg` `.mobileconfig`；
    - 导入：`.ics` `.vcf`；
    - 跳转：`.webloc` `.inetloc` `.fileloc` `.url`；
    - 带宏的 Office 文档：`.docm` `.xlsm`。
  - 源代码（`.rs` `.ts` 之类）也先不加：默认 app 因机器而异，有的会交给解释器；和第 2 阶段的 `path:行号` 一起定。
- P2：相对路径第 1 阶段不认。
- P3：路径里有空格、又没加引号的，第 1 阶段不认。
- P4：第 1 阶段 ⌘点击时 `lstat`，是符号链接就先问再开。这时是用户自己点了打开，弹权限框可以接受。按扩展名找默认 app、用 `open -b` 打开的做法，以后和 H3 的 ABI 一起再排。
- P5：`file://` 指向清单里的扩展名时，和路径一样用默认 app 打开；别的 `file://` 照旧在 Finder 里显示。第 1 阶段只对认出来的 `file://` 这样做，OSC 8 给的不变。这样同一个地址，认出来的用 app 打开，OSC 8 给的在 Finder 里显示，用户看得出不一样。这一点是产品行为（sotty-d9 提），10-27 sotty-10 按建议定了。
- P6：硬换行接路径，第 1 阶段做，规则见 §1.4。

交审以后定的（2026-10-27）：

- Q7 已定（10-27 用户）：§3 列的七个主题，链接色对背景不到 4.5，选 b，各写一个 `link_foreground`，用 §3 表里的值。另一个选项 a 是照用主题作者的蓝。
- Q8 已定（用户，§0）：一直显示链接色，悬停时才加下划线。对正文对比度低的主题也不另加（10-27 sotty-10）。
- 符号链接确认框（10-27 sotty-10 定）：标题 "Open this symbolic link?"，正文是路径、"Points to: " 加最终指向的文件，再加 "The app that opens it is chosen by the file it points to, not by its name."。
- Copy Path 复制屏上的原文，`~/`、`\ ` 不展开（10-27 sotty-10 定）：多半是粘回 shell，原文能直接用。

下面是当时列的选项，留作记录。

路径这一节还要定的：

- P1 扩展名清单：
  - 建议第 1 阶段认：图片 `png` `jpg` `jpeg` `gif` `webp` `heic` `heif` `svg` `bmp` `tif` `tiff` `avif` `ico`；文档 `pdf`；网页 `html` `htm`。
  - 可以以后再加：视频 `mp4` `mov`，`md` `txt`（默认 app 可能是编辑器）。
- P2 相对路径：
  - 建议第 1 阶段不认，原因见 §1.4。
  - 以后要认的话，只认 `./`、`../` 开头的，以及中间带 `/` 的（`docs/a.png`），按 pane 的 `reported_cwd` 拼。没有 `reported_cwd` 的 pane、远端会话都不认。不认光名字（`a.png`）。
  - 风险：中间 `cd` 过，就会打开错的文件。要解决的话，得按每条命令记下当时的目录（OSC 133 的命令区加上当时的 OSC 7），另开一支。
- P3 带空格又没加引号的绝对路径（macOS 截图默认的 `Screen Shot … at 9.00.00.png`）：
  - 认的话，规则是：从 `/` 或 `~/` 开头，在同一条逻辑行里允许跨过单个空格，取最短的、以清单里的扩展名结尾的那一段。
  - 风险：`/tmp/a and b.png` 会被整个认成一个路径。
  - 建议第 1 阶段不认，只认带引号的、`\ ` 转义的。
- P4 符号链接：打开前不 stat，就挡不住"`a.png` 实际指向一个脚本"（§1.4）。
  - a. 照现在的做法，直接 `open`，接受这个风险【推断】；
  - b. ⌘点击时用 `lstat` 看一眼，是符号链接就先问再开。这一步是用户点了才发生，可能会因此弹权限框；
  - c. 按扩展名找默认 app，用 `open -b <bundle id>` 指定它打开，文件实际是什么类型都不会交给终端执行。找 bundle id 要用 LaunchServices，由 Swift 来做比较方便，要加一个效果，会动 ABI。
  - 建议 c；要是不想动 ABI，第 1 阶段先用 b。
- P5 `file://` 网址指向图片、HTML 时：照 OSC 8 的老规矩在 Finder 里显示，还是和路径一样用默认 app 打开？建议和路径一样，打开；别的 `file://` 还是在 Finder 里显示。
- P6 硬换行：如果手动核对发现 Claude Code 是自己插的换行（§1.4 折行），可以加一条规则：
  - 某一行最后一格有字、没有 `WRAPPED`，下一行第 0 列也有字，并且这一行末尾的路径还没以扩展名结尾，就把下一行开头的那段接上，接上以后以扩展名结尾才算。
  - 只对路径生效，网址不用：网址没有扩展名可以核对，接错了看不出来。
  - 先核对，再决定做不做。

## 9. 第 2 阶段：相对路径（2026-10-27）

用户选了相对路径（sotty-10 转）。9.1–9.6 是方案；用户的回答在 9.7，2a 已经写好的部分在 9.8，2b 的方案在 9.9。

### 9.1 效果

agent 和工具输出里的 `./out.png`、`../notes.md`、`docs/shot.png` 能点开，打开的是这条命令运行时所在目录下的那个文件。之后 cd 走了，点旧的输出也照样打开对的文件。

### 9.2 每条命令的目录怎么记

- 【事实】Sotty 只给 zsh 注入集成（`shell_integration.rs`），bash、fish 没有。
- 【事实】zsh 集成的顺序（`shell-integration/zsh/.zshrc`）：
  - precmd 先发 `133;D`，再发 OSC 7（`__sotty_update_cwd`）；
  - 提示符里带着 `133;A`、`133;B`；
  - preexec 发 `133;C`。
  - 所以收到 `133;C` 时，内核手里最新的 OSC 7，就是这条命令开始时的目录。
- 【事实】现在内核只记最新的目录（`TerminalCore::cwd`）。提示符所在的行有 `RowFlags::PROMPT` 标记，会随快照带到视口的行上。
- 做法：
  - sotty-vt 收到 `133;C` 时，把当时的 OSC 7 记到这条命令上。
  - sotty-core 的 `TerminalCore` 加 `command_cwd(view_row) -> Option<Arc<str>>`，返回从这一行往上最近的那条命令开始时的目录。
  - 存法交给 sotty-d9 定。可以在提示符行上挂一个编号，指进每页的字符串表，和超链接一样；也可以另建一张表，跟着修剪、重排一起更新。
  - 测试要覆盖压缩、reflow、修剪和 ⌘K。
  - sotty-core 是接口 crate，改之前要先和 sotty-10 对齐。
- 没有集成时（bash、fish、注入没成功），退一档用 pane 现在的目录：
  - 前台是别的程序时，用那个程序的 cwd（`Pane::foreground_cwd`，新 tab 已经在用它）；
  - 前台是 shell 时，用 OSC 7 报的目录，没有就用 shell 进程的目录。
  - 风险：cd 过以后，点旧的输出可能打开另一个同名的文件。缓解办法：悬停时状态栏显示拼出来的绝对路径，点之前看得到是哪个文件。没有集成时认不认，见 Q1。
- 远端会话（OSC 7 报的主机不是本机）照旧不认。

### 9.3 agent 的输出

- 从 shell 起的 agent（`claude`、`codex`），整段输出都属于这一条命令，目录就是启动 agent 时的目录，按 9.2 能拿到。
- 【推断】Claude Code 的 Bash 工具 cd 以后，下一条命令之前会把目录重置回项目目录：本会话的工具输出里一直有 "Shell cwd was reset to …"。所以它打印的相对路径，多半是相对于项目目录的，也就是启动时的目录。
- agent 真的换了目录、按新目录打印相对路径时：
  - 先按命令目录找；
  - 找不到，再按 agent 进程现在的 cwd 找一次（`foreground_cwd`）；
  - 还找不到，就按"找不到"处理（9.5）。
  - 两处都有同名文件时，用命令目录的。

### 9.4 带行号的 `path:12`、`path:12:3`

- 认：`path:12`、`path:12:3`，也认 grep -n 的 `path:12:正文`。行号不算进路径，悬停时下划线连行号一起盖住。
- 【事实】`open` 没有传行号的参数，交给默认 app 打开时行号会丢掉。
- 要跳到那一行，得知道用哪个编辑器。以后加一个设置项 "Open Files With"，可选 VS Code、Zed、Cursor、Sublime Text、Xcode 等，用它们各自的网址 scheme 或命令行打开，比如 `vscode://file/<路径>:12:3`。
- 【事实】现在的扩展名清单里没有源代码，所以 agent 输出里最常见的 `src/main.rs:12` 第 2 阶段也认不出来。源代码只能交给用户选的编辑器打开，不能交给默认 app：`.py` 的默认 app 可能是 Python Launcher，会直接运行。
- 建议分两步：
  - 2a：认行号，打开时丢掉行号；
  - 2b：编辑器设置、源代码扩展名、跳到那一行，三件一起做。agent 场景的大头在 2b。

### 9.5 认哪些，误认和找不到

- 认：以 `./`、`../` 开头的，中间带 `/` 的（`dir/x.ext`），扩展名都要在清单里。开头前面的字符照 §1.4 的规则；网址照旧先认，网址里的路径不会被单独认成路径。
- 光名字（`README.md`、`package.json`）见 Q2。
  - 认的话，正文里会有大量的蓝字。
  - 【事实】`.md` 也是摩尔多瓦的国家顶级域名，`example.md` 会被认成文件名。
- 误认：第 1 阶段特意不认 `a/b.png`（中间的 `/` 不算开头），第 2 阶段要放开这条，于是 `and/or.txt`、`10/27.log` 这类会被认出来，点了才发现不是文件。
- 找不到文件时（现在只记日志）：建议状态栏显示一句 "Sotty couldn't find shot.png."，两秒后消失，见 Q3。状态栏归 sotty-b1 画。
- 权限框：识别时照旧不碰文件系统，只在点击时查文件存不存在，和现在的 `lstat` 一样。符号链接先问、只开普通文件、交给 `open` 前再查一次扩展名，这些规则都照旧。

### 9.6 工作量【推断】

| | 内容 | 谁 | 估计 |
|---|---|---|---|
| 1 | sotty-vt、sotty-core：记下每条命令的目录，加 `command_cwd` | sotty-d9 写，接口先对齐 | 中到大：存储要跟着修剪、压缩、reflow、⌘K 走 |
| 2 | appcore 识别：相对路径的开头规则、`:行:列` 后缀，测试和变异 | sotty-ac | 小到中 |
| 3 | appcore 打开：命令目录、程序目录、pane 目录依次找，查文件存不存在，照旧走现在的打开规则 | sotty-ac | 小 |
| 4 | 状态栏：悬停时显示拼出来的绝对路径，找不到时显示一句提示 | sotty-b1 画，sotty-ac 接 | 小 |
| 5 | 手动核对：有集成的 zsh 里 cd 前后各点一次，没集成的 bash，Claude Code 输出的相对路径，带行号的 | 用户 | 一批，5–6 步 |
| 6 | 2b，另算：编辑器设置、源代码扩展名、跳到那一行 | Swift 设置界面、appcore | 中 |

顺序：1 和 2 可以并行（2 先用"pane 现在的目录"接上），3 等 1，4 跟在 3 后面。

### 9.7 用户的回答（10-27，sotty-10 转）

- Q1：没有集成时也认，按 pane 现在的目录找，悬停时左下角显示拼出来的绝对路径。用户另外排了 bash、fish 的集成自动注入，以后没有集成的是少数。
- Q2：光名字（`README.md`）不认。
- Q3：找不到时左下角提示，两秒后消失："Sotty couldn't find shot.png."
- Q4：要做源代码。第一次 ⌘点击源代码路径时弹框，让用户从本机装了的编辑器里选一个，能跳到行的排前面；勾 "Always use this app" 就记住。以后在设置里改，右键菜单也有 "Open With…"。见 9.9。

### 9.8 2a：已经写好的（`dev/sotty-url-relative`）

每条命令的目录（9.2 的 `command_cwd`）归 sotty-d9，还没做。2a 先全部按"pane 现在的目录"找。

- **认**（`url_detect::scan_paths`）：
  - 在 `/`、`~/` 以外，字母数字、`_`、`.` 也能开头，开头前面的字符照 §1.4。
  - 取到的整段（去掉行号以后）要满足：
    - 中间有 `/`；
    - 第一段不全是数字（`3/4.png`、`10/27.log`）；
    - 不带 `~ : = ( [ { ' "`（`x~/d.png`、`host:dir/a.png`；`out=/tmp/a.png` 里认后面的绝对路径）。
  - 前一个词是没认出来的绝对路径、中间只隔一个空格时，不认：`/Users/me/Library/Application Support/x/a.json` 不带引号，`Support/x/a.json` 不能当相对路径。代价是 `cp /tmp/build docs/a.png` 里的 `docs/a.png` 也不认，测试里写着。
  - 已知会误认：`and/or.txt`，不带 scheme 的 `example.com/a.png`。点了才知道不是文件，会出"找不到"的提示。
- **行号**：`path:12`、`path:12:3`，绝对路径和相对路径都认，grep -n 的正文不算。链接（下划线、Copy Path）包括行号，打开时去掉（`url_detect::without_line`）。
- **目录**（`Pane::path_base`），依次取：
  1. 前台是别的程序时，它此刻的目录；
  2. OSC 7 报的，只认本机的；
  3. shell 进程此刻的目录；
  4. 启动时的目录。
  - 和新 tab 用的 `working_dir` 不同，这里不查目录在不在：悬停时就要算，不碰文件系统（§1.4 权限框）。
  - 远端会话：ssh 到另一台机器、远端没装 shell integration 时，收不到远端的 OSC 7。ssh 是前台程序，第 1 步取到的是本机 ssh 进程的目录；取不到时，后面几步给的也都是本机的目录。远端输出里的相对路径会接到这个本机目录上，可能打开本机一个同名的文件。绝对路径的同类限制见 §1.4 的"远端会话"。
- **什么时候算**：识别时不知道目录，`DetectedLink::base` 是空的。
  - 悬停换到一个相对路径上时，由 `Pane::with_base` 填上目录。
  - 右键菜单弹出时也填；和正悬停的是同一个链接，就沿用它的目录。
  - 状态栏显示的、⌘点击和 Open File 打开的，是同一个文件。
  - 悬停停在同一个链接上时目录不重算：这时程序报了新目录，点下去打开的还是悬停开始那一刻的目录，和状态栏上的一致；指针移开再回来才按新目录（测试 `relative_paths_open_from_the_pane_directory`）。
- **状态栏**：相对路径显示接出来的绝对路径（`HoveredLink::status_text`）；别的照旧显示原文。
- **找不到**：`lstat` 报 NotFound 时，状态栏显示 "Sotty couldn't find <文件名>."，显示 2 秒（`STATUS_NOTICE_SHOWN`），期间盖过悬停的文字。
  - 绝对路径找不到时也提示。
  - 别的错误（没权限之类）照旧只记日志。
  - 到点由 `window_timers` 清掉并重画，`timers()` 里有这个时刻。
- **Copy Path**：照旧复制屏上的原文，相对路径不展开，行号也在。
- **识别的开销**（`link_bench`，vt-bench data 各 16 MiB，200×50；3 轮，开跑时负载 3.20、2.86、2.30，轮内 base 和 head 交替）：
  - 每个词都可能是相对路径的开头。只这样做的第一版，纯文本慢了 4–5 倍：200×50 整份重算 22 → 109 µs，a_ascii 每份快照 p50 24 → 90 µs。
  - 后来改成两步：
    - 按字节找下一个能当开头的字节（开头都是 ASCII）；
    - 一个词在停止字符前没有 `/` 就整个跳过。碰到 `\ `、硬换行时，交给原来的完整检查。
  - 现在（7603e25c 对 360b37bd），每份快照 p50：
    - a_ascii、b_sgr、f_sgr16、g_urls 多 4–6 µs，d_tui 多 4–7 µs；
    - c_cjk、e_scroll、h_paths 少 1–3 µs；
    - p99：有 7 个数单次跳到 55–100 µs（base 3 个、head 4 个），不算这几个，head 比 base 少 4.5 µs 到多 9.3 µs。
  - 整份重算：
    - 纯文本 20–22 → 27–30 µs；
    - 中文一样；
    - 折行的 36–40 → 50–53 µs。这一屏是软换行的长网址，多出来的时间花在已经认出来的网址里面：每个字母数字都当路径开头试一遍，再被"在网址里"排除掉。
  - 悬停重查 p50 209–250 ns，没变。
  - 跟进（`dev/sotty-url-relative-2`）：找路径时碰到网址里的位置，直接跳到网址末尾。网址按开头排好、不重叠，用一个只往前走的下标找当前的网址。d5016490 对 109ffe96，3 轮，开跑时负载 2.65、2.24、3.16：
    - 折行的整份重算 50–52 → 34–35 µs，g_urls p50 38.3–38.9 → 30.4–31.0 µs，都低于加相对路径以前（36–40 µs、32.9–33.6 µs，不是同一次测的）。
    - 满屏网址的整份重算波动大：base 90–148 µs，head 69–112 µs，第 2 轮 head 反而高，分不出差别。
    - 别的各项 p50 相差都在 1.5 µs 以内；纯文本还是多那 6–7 µs，不再省。

### 9.9 2b 方案：源代码交给编辑器（还没写代码）

#### 9.9.1 怎么知道装了哪些编辑器

- 不扫磁盘：按下面表里的 bundle id 逐个问 LaunchServices。
  - 用 `NSWorkspace.urlForApplication(withBundleIdentifier:)`（10.6+），任何线程都能调；
  - 同一个 bundle id 装了几份时，`urlsForApplications(withBundleIdentifier:)`（12.0+）按合适程度排好序。
  - 来源：https://developer.apple.com/documentation/appkit/nsworkspace/urlforapplication(withbundleidentifier:)
- 表里没有的编辑器：用 `urlsForApplications(toOpen: UTType)`（12.0+）查能打开这种文件的 app，放在列表后面，只能打开、不跳行。
- 交给编辑器时：先按 bundle id 找到 app，再用 `NSWorkspace.open(_:withApplicationAt:configuration:)`（10.15+）把文件或 scheme 网址交给它。
  - 不用 `open <网址>`，因为同一个 scheme 可能有好几个 app 注册：`vscode://` 各个 VS Code 分支都可能接，`txmt://` BBEdit 也接。
  - 【推断】这个组合没有实测。
- 【实测】（研究 agent 在本机跑的只查询脚本）`urlForApplication(toOpen:)` 也能查自定义 scheme：`zed://file/…` 返回 Zed，`xcode://` 返回 Xcode。

#### 9.9.2 各家怎么跳到行

【文档】是厂商的文档，【第三方】是 Homebrew cask 的元数据（`https://formulae.brew.sh/api/cask/<名字>.json`），【未验证】是论坛、issue 或推断。

| 编辑器 | bundle id | 跳到行列 | 来源 |
|---|---|---|---|
| VS Code | `com.microsoft.VSCode`【第三方】 | `vscode://file/<绝对路径>:行:列`；Insiders 用 `vscode-insiders://` | 【文档】https://code.visualstudio.com/docs/configure/command-line |
| Zed | `dev.zed.Zed`（本机实测） | 文档只写了 CLI `zed file:行:列`；网址 `zed://file/<绝对路径>:行:列` 文档没写【未验证】 | 【文档】https://zed.dev/docs/reference/cli |
| Nova | `com.panic.Nova`【第三方】 | `nova://open?path=<绝对路径>&line=行:列`，列号要 Nova 13 起 | 【文档】https://help.nova.app/projects/url-schema/ |
| BBEdit | `com.barebones.bbedit`【第三方】 | `x-bbedit://open?url=file://…&line=行&column=列` | 【文档】https://www.barebones.com/support/bbedit/notes-12.1.4.html |
| TextMate | `com.macromates.TextMate`【第三方】 | `txmt://open?url=file://…&line=行&column=列` | 【文档】https://macromates.com/manual/en/using_textmate_from_terminal |
| MacVim | `org.vim.MacVim`【第三方】 | `mvim://open?url=file://…&line=行`，特殊字符要编码两次 | 【文档】https://github.com/macvim-dev/macvim/blob/master/runtime/doc/gui_mac.txt |
| Xcode | `com.apple.dt.Xcode`（本机实测） | 只有 CLI：`xed -l 行 file`，没有列 | 【实测】`man xed` |
| Sublime Text | `com.sublimetext.4`【第三方】 | 只有 CLI：`subl file:行:列`，在 bundle 的 `Contents/SharedSupport/bin` | 【文档】https://www.sublimetext.com/docs/command_line.html |
| JetBrains 各家 | `com.jetbrains.intellij`、`.pycharm`、`.WebStorm`、`.goland`、`.rustrover`、`.CLion` 等【第三方】 | CLI：`<ide> --line 行 --column 列 file`。`jetbrains://` 要装 Toolbox，装了几个 IDE 时随机选一个，没有正式文档 | 【文档】https://www.jetbrains.com/help/idea/opening-files-from-command-line.html ；https://youtrack.jetbrains.com/issue/TBX-3965 |
| CotEditor | `com.coteditor.CotEditor`【第三方】 | 只有 CLI：`cot -l 行 -c 列 file` | 【文档】https://coteditor.com/cot |
| Cursor | `com.todesktop.230313mzl4w4u92`【第三方】 | 官方 deeplink 没有打开文件的；`cursor://file/…` 只见于论坛【未验证】 | https://cursor.com/docs/reference/deeplinks |
| Windsurf（已改名 Devin Desktop） | `com.exafunction.windsurf`【第三方】 | 没找到 scheme 的文档；CLI `devin-desktop`，【未验证】支持 `-g` | https://docs.devin.ai/desktop/getting-started |
| Emacs | `org.gnu.Emacs`【第三方】 | 只有 `emacsclient -n +行:列 file`，要 Emacs server 在跑 | 【文档】https://www.gnu.org/software/emacs/manual/html_node/emacs/emacsclient-Options.html |
| TextEdit | `com.apple.TextEdit`（本机实测） | 不能跳行：没有 URL scheme，也没有 CLI | 本机 Info.plist |

- 【未验证】MacVim 的 `mvim://` 在 2017 年有过 column 参数的 shell 注入（https://research.nccgroup.com/2017/02/24/technical-advisory-shell-injection-in-macvim-mvim-uri-handler/ ），现在修没修没查到。先不带列号，或者 MacVim 走 CLI。

#### 9.9.3 建议

- **第一批**：走网址就能跳到行的 VS Code、Nova、BBEdit、TextMate，加上 Xcode（`xed`）、Sublime（`subl`）、Zed（`zed`，网址的格式文档没写，先走 CLI；CLI 在 bundle 里的位置【待验证】），装了 Toolbox 以外的 JetBrains 用 bundle 里的启动程序。
  - 走 CLI 的直接调 bundle 里的程序，不靠 PATH。这些路径来自 cask，厂商没承诺，找不到就退成只打开文件。
  - 参数一律按数组传，不经过 shell。
- Cursor、Windsurf：先当"只打开文件"（`open -b`）。等确认它们支持 `-g` 再加跳行。
- 不能跳行的 app（TextEdit、表里没有的）：照样能选，只打开文件，弹框里排在后面。
- 路径和行号放进网址前要编码。这一步写在 appcore 里，测试覆盖空格、`#`、`?`、`%`、非 ASCII。
- **弹框**归 Swift，要和 sotty-e2 对一下。
  - 列出编辑器、记住选择、设置项、右键 "Open With…"，都要在 sotty.h 里加接口：编辑器列表、用户的选择、打开请求。
  - 先定 sotty.h，再分头写。
  - 文案草稿：标题 "Open Source Files With"，勾选框 "Always use this app"。
- **源代码扩展名**另列一张清单（`rs`、`py`、`js`、`ts`、`go`、`swift`、`c`、`h`、`cpp`、`m`、`java`、`kt`、`rb`、`sh`、`toml`、`yaml` 之类）。
  - 这张清单上的只交给编辑器，绝不交给默认 app：`.py`、`.sh` 的默认 app 可能会直接运行。
  - 没选编辑器、选的编辑器卸载了，就弹框，不退回默认 app。
  - `OPEN_EXTENSIONS` 和"会运行的类型"那条测试（`types_that_run_or_install_are_not_listed`）照旧。
