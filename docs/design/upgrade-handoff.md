# 升级时 shell 不断：设计

> sotty-e2 · 2026-10-27 · 状态：**2026-10-27 用户定暂停**，做到哪里、留下什么见 §12；角落按钮改成普通重启（§12.1）。D1–D6、D8–D11 已定（§0），D7 等手动核对。初稿 base main e9c86254，这一版 base main e07cf68b。
> 依据：原型 `docs/research/handoff-proto.md`（下文写"原型 §n"）。sotty-vt 状态的导出、导入和 sotty-term、appcore 的接口归 sotty-d9，他的方案全文在他的 scratchpad（`vt-export-plan.md`），本文第 4.3 节写的是我们对过的结果。
>
> 标注：【实测】原型或别的测量跑过；【读源码】看过代码（文件:行号，main e9c86254）；【推断】没验证；【待验证】要量或者要人在场；【d9 定】sotty-d9 能定的；【待定】要用户或 sotty-10 定。

## 0. 已定的和要定的

2026-10-27 用户定（sotty-10 转达），D5、D6 由 sotty-10 按建议定：

| # | 问题 | 定了什么 |
|---|---|---|
| D1 | 谁来触发交接（§2） | A 菜单 "Restart Sotty"，另外在 chrome 上加一个按钮（§2.5）。B `sotty restart` 照做，给 `--install --restart` 用，不在 app 的界面上出现。C（发现包换了就提示）没单独定，§2.5 的"只在需要时显示"会用到它 |
| D2 | `scripts/macos-dev.sh --install` 发现 Sotty 在跑（§2.4） | 照装；加 `--restart` 时自动交接，不加只提示 |
| D3 | 交接做不了时问不问用户（§5.3） | 弹框问 |
| D4 | 有 kitty 图片的 pane 怎么办（§4.3） | 上线的第一版就要把图片完整交过去。H1 的原型可以先丢图片（已经实现），上线前必须补上 |
| D5 | 旧进程在交接途中崩溃，新进程已经收齐了状态（§5.2） | 新进程接手 |
| D6 | 新包要不要验签名（§3.2） | 验：同一个 bundle id，签名有效，证书和旧的同一个团队 |
| D7 | 权限归属（TCC）的结果出来以后怎么走（§7） | 等用户做手动核对 |

角落按钮（§2.5），2026-10-27 用户定（sotty-10 转达）：

| # | 问题 | 定了什么 |
|---|---|---|
| D8 | 角落按钮什么时候显示 | 只在有新版本时显示。用户原话："装了新版，或者之后做了更新检查之后有新版本的时候才出现"。所以"有新版本"是一个状态，监视包和以后的更新检查都能设它（§2.5.1） |
| D9 | 图标 | a，顺时针的圆箭头（看过 sotty-9c 的对比页以后定，§2.5.2） |
| D10 | 侧栏折叠时 | 不显示，只留菜单 |
| D11 | 侧栏在右边时 | 右下角，跟着侧栏走 |

## 1. 范围

- 做：Sotty 自己换成新版本（或者同一个版本重启）时，所有 pane 里的 shell 和它下面的程序不断、不挂断，屏幕、scrollback、标题、编号接着用。旧进程把 PTY master 经 Unix socket 交给新进程（原型 §1 的做法，提交方式 B）。
- 不做：
  - 自动下载更新（没有更新机制，`docs/design/sotty-shell.md` §11）；
  - 崩溃、⌘Q、重启机器以后的恢复，那是 S2（`session-restore.md`，只恢复布局和目录）；
  - 从没有交接能力的旧版本升级（§5.4）。

## 2. 谁来触发

三条入口最后都走同一条路：旧进程起新进程，按 §3 交接。

### 2.1 选项

**A. 菜单 "Restart Sotty"**（Sotty 菜单里，放在 "Quit Sotty" 上面）

- 用户自己点，时机由用户定（通常是 shell 空闲的时候）。
- 代价：
  - Swift 加一个菜单项，Rust 的命令表加一条命令（`macos-shell.md` §10 的表）；
  - 磁盘上的包没换时也能点，这时就是同版本重启。开发时有用，用户点了也无害；
  - 用户得知道有新版本可以重启，菜单本身不提示。

**B. `sotty restart` 命令**

- 给脚本用：`scripts/macos-dev.sh --install --restart`（§2.4）、以后的更新器。
- 代价：
  - sotty-cli 和 sotty-ipc 各加一个方法；
  - 【读源码】在 Sotty 外面运行时没有 pane 的 token（`crates/sotty-cli/src/main.rs:80-91`），所以这条命令和现在的 `session list` 一样不要 token：同一个用户的任何进程都能让 Sotty 重启。socket 是 0600、目录 0700（`crates/sotty-ipc/src/server.rs:57`、`:341-352`），别的用户连不上。交接失败时旧进程照跑（§5），所以被人乱触发的后果只是多一次停顿；
  - 命令要等交接结束再返回，并报结果（成功、退回、新版本不认），脚本才知道下一步。

**C. 发现磁盘上的包换了，就提示用户**

- Sotty 监视自己所在的 bundle 路径，发现换成了别的版本，在窗口里提示 "A new version of Sotty is installed." 和一个 "Restart" 按钮。
- 代价：
  - 要监视：kqueue 的 `EVFILT_VNODE` 盯父目录（不唤醒空闲的 run loop，符合 `direction.md` §1），或者每次 app 激活时比一次 `Info.plist` 的版本。前一种实时，后一种简单但晚；
  - 安装是挪进去的（`scripts/macos-dev.sh:195-206`），中途会看到"没有包"或者"临时目录"，要等稳定以后再读版本；
  - 要一处不打扰的提示 UI（不是 alert），和 Rust 自绘的 chrome 怎么放还没设计；
  - 以后有了自动更新，更新器装完会直接走 B，C 的用处就小了。

### 2.2 定了的

做 A 和 B，再加 §2.5 的角落按钮（D1）。三条共用一套交接：A 是一个菜单项，B 是一个 IPC 方法，角落按钮和菜单项走同一条命令。B 不在 app 的界面上出现（菜单、按钮、设置里都没有），只给脚本和以后的更新器用。C 不单做提示 UI：它的监视是角落按钮的信号来源之一（D8，§2.5.1）。

### 2.3 什么时候不该交接

- 有 pane 正在交接（不重入）。
- 有模态的东西开着：提示框、sheet、改名输入框、拖 tab 的会话。【推断】这些状态没法交，等它们结束再开始；A 的菜单项和角落按钮此时置灰，B 回 "busy"。
- 输入法正在组字：组字取消（和切 tab 一样，`Pane::composing`）。

### 2.4 `scripts/macos-dev.sh --install`

【读源码】现在：编好以后先拷进目标目录里的临时目录，旧包挪进临时目录，新包挪到 `/Applications/Sotty.app`，最后删掉临时目录（`scripts/macos-dev.sh:189-215`）；发现 Sotty 在跑就拒绝（`refuse_if_running`，:51-75，装之前和挪之前各查一次）。

不能直接把拒绝去掉：旧包会被删掉，而旧进程还在用它。【推断】已经映射进内存的可执行文件和 framework 没事（inode 还在），但之后按路径懒加载的资源（图标、Assets.car、本地化字符串）会找不到，或者因为路径没变，读到的是新包里的。

定了的（D2）：

1. Sotty 在跑时照装，但旧包不删：留在 `$install_dir/.Sotty.app.XXXXXX/old.app`，打印这个路径。
2. 不加 `--restart`：打印 "Sotty is running; choose Restart Sotty in the Sotty menu to switch to the new version"，结束。
3. 加 `--restart`：用新包里的 `sotty-cli restart` 让正在跑的 Sotty 交接，等它返回。成功了、而且旧进程（按 pid）退出了，再删 old.app；失败照第 2 条提示，old.app 留着。
4. 下次 `--install` 开始时，删掉目标目录里的 `.Sotty.app.*`，但跳过 old.app 还是某个在跑的进程的可执行文件的那些（复用 `refuse_if_running` 判断"在跑"的那段，取不到时当作在跑）。

这一项归 sotty-e2（脚本），依赖 B。

### 2.5 角落按钮（app 级控件的角落）

用户定了要在 chrome 上加一个按钮：侧栏在左边时放左下角，在右边时放右下角，tab 条在顶部时放右上角，侧栏折叠时不显示。以后的账号入口也放在这里，所以这一块按"放 app 级控件的角落"来设计，不是只放一个按钮。布局、命中、画法和 sotty-9c 对过（tab 条和侧栏归他），标【9c 定】的是他定的。下面的现状都是【读源码】main 94af0d63：

- tab 在上方：加号跟在最后一个 tab 后面，tab 多了贴着 tab 栏右边（`crates/sotty-appcore/src/tabbar.rs` 的 `row_layout`）。右上角现在没有东西。
- 侧栏（左或右）：头部是红绿灯、开关、加号，下面一行是节标题 "Tabs" 和分组按钮，再往下是 tab 列表，一直到窗口底边（`tabbar::Layout`）。侧栏底部现在没有东西。
- 侧栏折叠：网格上方留一条（A2 的 title strip），开关和加号挪到这一条里（`chrome.rs` 开头的注释）：左侧布局在这一条的左端，紧跟红绿灯；右侧布局在右端（`Anchor::End`），因为侧栏从右边滑出来。
- 没有"隐藏 tab 条"的配置项：tab 条或侧栏总有一个在。
- 按钮都是 Rust 画的图标（`sotty_render::ui::Icon`），命中是 `tabbar::Hit`，tooltip 由 `tabbar::tooltip_at` 给，无障碍元素经 A2b 的 chrome 查询交给 Swift（`docs/design/macos-accessibility.md` §7.2）。

#### 2.5.1 什么时候显示（D8，已定）

只在有新版本时显示，平时角落是空的。同版本重启（开发时用）走菜单。

"有新版本"是 Rust 里的一个状态，不绑在某一个来源上。现在只有一个来源，以后再加一个：

| 来源 | 什么时候设 | 点按钮做什么 |
|---|---|---|
| 磁盘上的包换了（现在做） | Swift 监视自己所在的包，发现换成了别的构建（§2.5.5），经 `sotty_app_set_installed_version` 告诉 Rust | 重启，走 §3 的交接（`RESTART` 命令） |
| 更新检查（以后做） | 检查到服务器上有新版本，还没下载、没装 | 以后定：大概是下载、装好，再走上面那一行。现在不设计，只留状态里的位置 |

- 两个来源都有时按"已经装好"那个显示：点了马上能用。
- "换了"按构建身份比，不按版本号（sotty-10 定）：【实测，sotty-10】`/Applications/Sotty.app` 的 `CFBundleShortVersionString` 和 `CFBundleVersion` 都是 0.1.0，开发期间每次 `--install` 都一样，按版本号比的话按钮永远不出现。构建身份用主可执行文件的 CDHash（Security 框架的 `kSecCodeInfoUnique`）。版本号只用来显示。
- 状态在 Rust 里（d9），角落显示不显示、tooltip 写什么都由它算；Swift 和以后的更新检查只负责报。

被选掉的两种（留个记录）：一直显示（大部分时间用不到，占位置）；一直显示、有新版本时加标记（两边的代价都有）。

- 角落里没有控件时宽度为 0，不占位置，也不固定留着【9c 定】：按钮出现时 tab 变窄一次，和新开一个 tab 一样；一直留着的话大部分时间空着浪费。等账号入口来了，角落就一直有东西。
- 按钮的文案（title-style 和 sentence-style 按 AGENTS.md）：
  - tooltip：版本号也不同时 "Sotty 1.2 is installed. Restart to use it."（版本号是新包的 `CFBundleShortVersionString`）；版本号一样、构建不同时 "A new build of Sotty is installed. Restart to use it."。以后更新检查那一行的文案到时再定；
  - 无障碍的 label 是 "Restart Sotty"，help 和 tooltip 一样。

#### 2.5.2 图标（D9，已定）

不用 sparkles。候选都是线条图标，和现有的加号、侧栏开关一个粗细，画在 sotty-render 里（`Icon` 加一项，和喇叭、文件夹一样用 SDF 画，颜色由调用方给【9c 定】）。sotty-9c 开工时先出一张示意页，经 sotty-10 给用户看，和喇叭图标那次一样：

| 选项 | 样子 | 说明 |
|---|---|---|
| a. 圆箭头 | 一个顺时针、带箭头的圆弧 | 最常见的"重新开始"；但浏览器里它是"刷新页面"，用户可能以为是刷新终端 |
| b. 圆圈里一个向上的箭头 | 细线圆圈，中间一个朝上的箭头 | 表示"升级"；按钮只在有新版本时出现（D8），出现就是"有新版本"。不用方框加箭头：那是 macOS 的"共享" |
| c. 文字按钮 | 圆角的小胶囊，写 "Restart"（title-style，没有图标） | 最清楚，不用猜；但比图标宽（约 60 pt），窄窗口里先挤 tab |

用户看过 sotty-9c 的对比页（`sotty-board/restart-icon.html`，仓库外）以后选了 **a**（2026-10-27，sotty-10 转达）：

- 形状：顺时针的圆弧，缺口在右上，箭头在顶端、朝右；
- 颜色和侧栏开关一样：平时 `text_dim`，悬停时 `text`，再加 `tab_hover_bg` 的底色。

#### 2.5.3 各种布局下放在哪（D10、D11，已定）

| 布局 | 位置 | 说明 |
|---|---|---|
| tab 在上方 | tab 栏右端 | 【9c 定】加号和 tab 露出来的区域在角落左边结束，tab 多了贴着角落的左边，不是窗口的右边 |
| 侧栏在左、展开 | 侧栏底部新加一行（footer），固定 28 pt | 【9c 定】不跟头部一样高：头部跟着标题栏的高度变。tab 列表露出来的区域在 footer 上面结束。footer 只在角落有东西时出现 |
| 侧栏在右、展开 | 同上：侧栏底部的 footer，在窗口的右下角（D11） | 角落跟着侧栏走：用户换侧栏的位置，账号入口也跟着侧栏 |
| 侧栏折叠（左或右） | 不显示，只留菜单（D10） | 侧栏没了，footer 也没了；网格上方那一条里不放。代价：折叠侧栏的用户看不到"有新版本"，要自己去菜单里点 Restart Sotty |
| 侧栏正在滑进滑出 | 【9c 定】footer 是侧栏的一部分，跟着一起滑；不单做角落自己的平移动画 | |
| 侧栏挤到最窄（96 pt） | footer 里账号名先截断、再藏，重启图标最后藏 | |
| 全屏 | 同上面各行 | 全屏时 tab 条和侧栏还在（Rust 自绘）。全屏而且菜单栏一直显示时整个布局往下挪（`Chrome::shift_down`），角落也要跟着挪【9c 定】 |

#### 2.5.4 以后加上账号入口

- 横排（tab 在上方）：从右往左是 [账号][重启]。账号一直在，放在最外侧，位置固定；重启是临时的，放在它里侧，出现和消失都不会挪动账号。
- footer（侧栏展开）：账号靠左（图标加名字，侧栏有宽度放得下名字）；重启靠右。
- 窗口太窄时：tab 本来就不藏，只缩到最窄（`MIN_TAB_WIDTH`）再整排平移；然后加号先藏（还有 ⌘T），角落最后才藏【9c 定】。角落里先藏重启（还有菜单），账号最后。【推断，9c】上方布局的最小宽度就是网格的最小宽度，一般窄不到这一步。
- 其他 app 级的东西（例如以后的通知中心）照同样的规矩往里排；超过两个以后再看要不要收进一个菜单。

#### 2.5.5 实现和归属

- **布局**（chrome.rs，【9c 定】）：`Chrome` 加一块 `corner` 矩形，`chrome::layout` 按位置、折叠、全屏算，输入里加"角落里有几个控件"（0 时宽度为 0；侧栏折叠时也是 0）。另外要改的：
  - `Chrome::shift_down` 跟着平移 corner；
  - `chrome::min_size`：左右布局的最小高度现在是 `max(网格最小高度, 头部)`，加了 footer 以后要放得下头部、节标题那一行和 footer【推断，9c】；
  - 拖动窗口的区域：tab 栏、侧栏头部、title strip 现在整条都在拖动区里，由 `tabbar::hit` 把按钮排除；角落照样排除，不然在按钮上按下会拖窗口。
- **命中和 tooltip**（tabbar.rs，【9c 定】）：tab 栏横排时露出来的区域现在是 `bar.x + bar.w - PLUS_WIDTH - start`，再减掉角落的宽度；侧栏的露出区（`area`）再减掉 footer。`Hit` 加 `Corner(CornerItem)`，`CornerItem` 先只有 `Restart`，以后加 `Account`。`tooltip_at` 加上角落。点了发 `RESTART` 命令（和菜单项同一条，§8）。
- **和拖 tab、分组不打架**（【事实，9c】）：tab 拖到侧栏边上的自动滚动（`tabdrag::edge_speed`）按露出区的两头算，指针在整条侧栏里都算数，在 footer 上就和在头部上一样按最快速度往下滚，不用单独处理。分组标题和落点都排在露出区里。要补的只有一处：拖着 tab 在 footer 上松手落到哪，【推断】照在头部上松手的逻辑，夹到最近的一格，实现时核对。
- **画**（tabbar.rs 和 sotty-render）：`Icon` 加 `Restart`（D9 的圆箭头），悬停、按下的样子和侧栏开关一样。动 sotty-render 的 `ui/mod.rs`、`draw.rs`、`shader.wgsl` 之前先告诉 sotty-b1。
- **重画**：chrome 是单独的一层。"装了新版本"的状态变了，要请求 chrome 那一层重画【推断，9c】。
- **无障碍**（【9c 定】）：A2b 的 chrome 查询（macos-accessibility.md §7.2）把角落的按钮排在最后（上方布局时它在最右，footer 时在最下，和画的顺序一致），种类是 button，label "Restart Sotty"。新种类的编号由 sotty-d9 在 sotty.h 里定。Swift 只要认这个新种类。
- **"装了新版本"的信号**：Swift 监视 `Bundle.main.bundleURL` 所在的目录（`DispatchSource` 的文件系统对象源，底下是 kqueue，空闲时不唤醒），变了以后等它稳定（安装时会先挪走旧包、再挪进新包，§2.4），取新包主可执行文件的 CDHash，和启动时取的自己的比。自己的 CDHash 在启动时尽早取一次存起来：`SecCodeCopySelf` 读的是可执行文件现在那个路径上的签名，不是内存里正在跑的代码，旧包被挪走还能取到，被删掉以后就取不到了（【实测】返回 100002），所以不能等到要比较时再取。取不到时不监视。不同就经 sotty.h 告诉 Rust（`sotty_app_set_installed_version`，§8），带上新包的版本号和"只是构建不同"还是"版本也不同"。取不到 CDHash（没签名、包不完整）当作没换；新包没写版本号时按"只是构建不同"报。只有包（按 realpath 解析以后）在 `/Applications` 或 `~/Applications` 下才监视：开发时从构建目录直接跑的不需要按钮，监视 `~/Documents` 之类的目录还可能弹出访问权限的询问（§7）。Rust 记进"有新版本"的状态（§2.5.1），决定角落里显示不显示。
- **归属**（sotty-9c 同意）：chrome.rs、tabbar.rs、sotty-render 的图标归 sotty-9c，【推断，9c】连测试约 300–500 行；`RESTART` 命令和"装了新版本"的状态归 sotty-d9（appcore 的 session）；Swift 的菜单项、监视包、无障碍的新种类归 sotty-e2。
- **自动验证**：都是纯函数和进程内的测试。chrome 的布局对每种位置、滑动中途、全屏（含 `shift_down`）、挤到最窄、窄窗口都断言角落的矩形，折叠时宽度为 0，tab 区不和它重叠，拖动区不含它，最小尺寸放得下 footer；拖 tab 在 footer 上松手的落点；命中和 tooltip 对角落的每个控件各测一次；A2b 的查询里角落的元素排在最后；Swift 的监视用临时目录（`/private/tmp` 下）里挪包、换 `Info.plist` 来测，不碰 /Applications。

#### 2.5.6 检查更新（2026-12-04 用户定）

用户定：以后 Mac 上的 Sotty 都是发 release、在 Sotty 里点角落的按钮更新；release 放在 `sotty-org`（公开，源码仓库还是私有）；不做测试版通道；先做检查更新，再用它发版。

- **来源**：`https://github.com/sotty-org/sotty/releases/latest`（HEAD），它跳到 `.../releases/tag/v<版本号>`，从跳转后的地址读版本号，DMG 在 `.../releases/download/v<版本号>/Sotty-<版本号>.dmg`（`asc notarize sotty` 打的、公证过的那个）。不用 REST API（`api.github.com`）：不登录时每个出口 IP 每小时 60 次，2026-12-04 发 0.2.0 时这台 Mac 走代理的出口（`5.34.216.58`）已经用完、回 403；网页地址同一时刻照常跳转。HTTP 不是 200 时报错，不把错误页当成功。版本号按数字逐段比，比自己新才下载。
- **谁检查**：只有 Developer ID 签名、装在 `/Applications` 或 `~/Applications` 下的发布版（`Updater.forRunningApp`）。开发时的构建满足不了发布版的签名要求，不查。启动后 1 分钟查一次，之后每 6 小时一次。
- **核对**（D6）：DMG 只读挂载（`-nobrowse`，Finder 里看不见），取出 `Sotty.app`。新包必须满足正在跑的自己的签名要求（同一个 bundle id、同一个团队的 Developer ID），严格校验里面每一层代码，并且公证过；`Info.plist` 的版本号要和 release 的一样。都过了才放进 `~/Library/Caches/com.hjdmlabs.sotty/Updates/<版本号>/`，报给 Rust：`SOTTY_INSTALLED_DOWNLOADED`（ABI 32），tooltip "Sotty 0.2.0 is ready. Restart to update."。磁盘上的包换了（§2.5.1 那一行）和下载好了同时有时报磁盘上的。
- **什么时候换**：`/Applications` 里的包在退出时才换（`applicationWillTerminate`，Rust 释放以后）：点角落的按钮重启时，换完再打开的就是新包；平时 ⌘Q 也换，下次打开是新的。正在跑的进程不会读到换了的包（§2.4 说的懒加载资源的问题）。旧包挪进缓存目录（`previous.app`），下次检查时清掉；挪不进去或者新包放不上时挪回去，照旧打开。磁盘上的已经一样新（中间手动装过）就不换。
- **验证**【实测，2026-12-04】：用真代码（`Updater.swift`、`InstalledBuild.swift`）编的小程序，本地 feed 指向 v0.1.0 的正式 DMG、假装自己是 0.0.9，换的是临时目录里的假包：下载、挂载、核对、换上都成了，换上的包 `codesign --verify --deep --strict` 通过，旧包在 `previous.app`，没留挂载。Apple Development 签名的包（-67050）、改了一个文件的正式包（-67054）都被拒，版本号一样时不下载，三次磁盘上的包都没动。
- **复查以后补的**：包或者它所在的目录不能写时不检查（按钮出来了却装不上）；换包前磁盘上的必须还是自己（按 CDHash，中间手动装了别的构建、读不出 CDHash 的没签名构建都不动），下载好的包再核对一次；下载更新的版本时先撤掉按钮；挂载前先卸掉上次没卸的。【实测】磁盘上是 Apple Development 构建或者没签名的构建时不换，缓存里的包被改了一个文件以后换之前被拒（-67054）。退出时这次复核约 0.1 s（`codesign --verify --deep --strict` 加签名要求，3 次）。
- **对真的 release**【实测，2026-12-04】：同一个小程序对公开的 v0.2.0、假装自己是 0.1.0：13 s 下载、核对、换上，换上的包是 Developer ID 签名的 0.2.0、严格校验通过；仓库不存在时报 404；自己已经是 0.2.0 时不下载。
- **还没验证**：真 app 里的定时检查、角落按钮的显示和文案、退出时换包再打开。要等第一个带检查更新的版本装上以后，再发一个新版本来走一遍。

## 3. 流程

### 3.1 总览

和原型的区别：原型是旧进程先停读、再起新进程，停顿里含起 app 的约 33 ms（原型 §3.1，最大 69 ms），冷启动还会更长。这里改成先起新进程、等它连上并报出它认的版本，**旧进程再停读**。起 app 的时间不算进停顿，版本不认也在停读之前就知道了。

```
旧进程                                    新进程
  验新包签名（§3.2）
  建交接 socket，起新进程 ─────────────→  启动（不开窗口、不恢复窗口）
  照常读写                                 连 socket
                    ←────────────── HI：认的协议版本、sotty-vt 格式版本
  选版本；不认 → 杀掉新进程，结束（§5.1）
  所有 pane 停读停写，导出状态
  HELLO：会话描述 + 所有 fd ───────────→  校验、导入、建 pane（不读）
  状态的大块字节走另一根管道 ─────────→   按 Swift 给的窗口描述建窗口（先不显示）
                    ←────────────── READY（或 NAK：导入失败）
  COMMIT ──────────────────────────────→  开始读写，显示窗口，激活
                                           每个窗口画出第一帧，再稳定 1 s
                    ←────────────── STARTED
  隐藏窗口，直接退出（§3.6）
```

### 3.2 起新进程

- 由 Swift 起：`NSWorkspace.openApplication(at:configuration:)`，`createsNewApplicationInstance = true`，`activates = false`（窗口建好以后新进程自己激活）。不用 `open` 命令，不多起一个子进程。
- 起哪个包：`Bundle.main.bundleURL`，也就是旧进程启动时的那个路径。装过新版本以后这个路径上已经是新包（§2.4）。
- 参数：`--sotty-handoff <socket 路径> <nonce> <旧进程 pid>`。nonce 是 16 字节随机数（hex），新进程在 HI 里原样带回。
- 新进程看到这个参数就：
  - 不开默认窗口，不接 AppKit 的窗口恢复（`restoreWindow` 来了也丢掉），窗口全按交接的内容建；
  - 不 `bind_instance`（IPC 的 socket 从旧进程接过来，§4.1），不 sweep 别的实例的目录，直到交接成功或者放弃；
  - 交接放弃（§5）时直接退出，不开窗口。
- 起之前验新包（D6）：同一个 bundle id；`SecStaticCodeCheckValidity` 通过；旧进程是证书签的，新包要满足"同一个团队的证书"（取旧进程签名里的 team id 拼 requirement）；旧进程是 ad-hoc 签的（开发构建），新包也只要求 ad-hoc 有效。理由：交过去的是所有 shell、屏幕内容和 IPC 的 token，不能交给路径上随便换进来的程序。验签在停读之前做，不算进停顿。深度验签（嵌套代码、严格模式、不许指向包外的符号链接）对真包要 57–68 ms【实测，复查员，5 次，缓存热】；sotty-e2 量的 /Applications 里 18 MB 的包 29–55 ms、82 MB 的 Debug 包 125–205 ms【实测，各 6 次】。
- 验签和 `openApplication` 之间路径上的包还可能被换掉。新进程连上来以后（§3.3），旧进程再验一次它正在跑的代码，不过就放弃交接（【d9 定】，sotty.h 第 3 段，ABI 29）：
  - Rust 依次核对：`LOCAL_PEERPID` 等于 launched 报的 pid；`LOCAL_PEERTOKEN` 的 `audit_token_to_pid` 也等于它；然后调 host 回调 `verify_peer(app_ud, audit_token, len)`。哪一步对不上都放弃，文案用签名那一条。在收到 HI 之后、发 COLLECT 之前调；Rust 在后台线程上同步调，5 s 不返回按放弃处理。回调是 NULL 时也放弃。
  - Swift 的 `verify_peer`：a. `SecCodeCopyGuestWithAttributes`（`kSecGuestAttributeAudit`）取代码，`SecCodeCheckValidity(guest, kSecCSStrictValidate, 同一条 requirement)`；b. guest 的 `kSecCodeInfoUnique` 要等于起之前深度验过的那个包的 CDHash（起的时候记下，读的时候加锁），保证连上来的就是验过的那个包。
  - 对运行中的进程（guest）只能做到 a 这个程度：`SecCodeCheckValidity` 只接受不传 flags 或 `kSecCSStrictValidate`，`kSecCSCheckNestedCode`、`kSecCSRestrictSymlinks`、`kSecCSCheckAllArchitectures` 都返回 -67070（flags 无效）；requirement 不对返回 -67050。耗时第一次 2.6–3.8 ms，之后不到 0.1 ms【实测，sotty-e2，对 /Applications 里的 Sotty 和 Finder，只读签名】。嵌套代码和符号链接靠起之前的深度验签，b 保证两次验的是同一个包。
- 新进程也可以反过来查旧进程：用 socket 的 `LOCAL_PEERPID` 核对是参数里的 pid，再按它的 audit token 查签名。【推断】主要防有人用假的交接参数起 Sotty、往窗口里塞假内容，危害小，第一版只核对 pid。

### 3.3 socket 路径

- 放在 IPC 的运行目录：`~/Library/Application Support/Sotty/run/handoff-<旧 pid>.sock`（【读源码】`crates/sotty-ipc/src/path.rs:13-20`）。目录已经是 0700，socket 建成 0600。这个目录不在需要授权的那几个目录里。
- 长度：`sockaddr_un.sun_path` 在 macOS 上 104 字节含结尾的 NUL（`path.rs:8`）。`/Users/` 加用户名加 `/Library/Application Support/Sotty/run/handoff-99999.sock`，用户名 40 个字节以内都放得下。超了用 `sotty_ipc::path::checked` 报错（不截断），退到 `$TMPDIR`（`/var/folders/…/T/`，约 49 字节）；还放不下就不交接，按 §5.3 问用户。
- 只接一个连接，接到以后马上 unlink 这个路径。旧进程退出、交接放弃时也删。
- 对方是谁：旧进程用 `LOCAL_PEERPID` 核对连上来的是自己起的那个 pid（`openApplication` 回调里的 `NSRunningApplication.processIdentifier`），nonce 对得上，才往下走。

### 3.4 消息

外层是 sotty-appcore 的交接协议，自己的版本号；sotty-vt 的 blob 有它自己的版本（§4.3），两层各管各的【d9 定】。

1. **HI**（新 → 旧）：magic、nonce、新进程 pid、它能读的交接协议版本集合、能读的 sotty-vt 格式版本集合（`sotty_vt::handoff` 的 `OLDEST..=VERSION`【d9 定】）。
2. 旧进程挑一个两边都认的版本。没有就关连接、按 pid 杀掉新进程（这时它手里还没有 fd），交接结束，按 §5.3 处理。**到这里为止旧进程一直照常读写。**
3. 旧进程停所有 pane：每个 PTY 线程处理完手里已经读到的字节（全部 advance 进内核），把没写出去的输入（粘贴到一半的 `write_list`，【读源码】`crates/sotty-term/src/io.rs:809`）和 `Pty` 交回主线程，然后退出线程；`Pty` 不 drop（§3.6）。停下以后旧窗口不再接受输入（§3.7）。
4. **HELLO**（旧 → 新）：会话描述（§4.2）和这些 fd，一条 SCM_RIGHTS 消息带完（原型 50 个 fd 0.034–0.038 ms，§4）：
   - 每个 pane 的 PTY master；
   - IPC 的监听 socket 和它的实例锁（§4.1）；
   - 命令行工具目录、粘贴图片目录的锁（§4.1）；
   - 一根管道的读端。sotty-vt 的状态（可能很大）从这根管道走：原型里 50 × 50 MiB 走管道 207–237 ms，走 socket 1.32–1.35 s（原型 §4）。
5. 新进程读完、校验、导入、建 pane（`Pty::adopt`，不读），把窗口描述交给 Swift 建窗口（先不显示）。都成功回 **READY**；任何一步失败回 **NAK**（带原因码），关掉收到的 fd 退出。
6. **COMMIT**（旧 → 新）。新进程开始读写，Swift 显示窗口、激活 app。
7. 可见的窗口都画出第一帧以后再稳定 1 s【待定，原型用的 1 s】，新进程回 **STARTED**。最小化、被完全遮住、在别的 Space 上的窗口 display link 可能停着，第一帧可能一直不来（【推断，sotty-d9】没量过），不等它们；另外总共最多等 5 s，到时间照样回。旧进程等 STARTED 的超时是 10 s，比它长。
8. 旧进程隐藏窗口，按 §3.6 退出。

超时（旧进程这边）：等 HI 15 s（这期间旧进程照常工作，宽一点没有代价）；收到 HI 以后请 Swift 交窗口几何，等 2 s，Swift 卡住不交就放弃（还没停读，杀掉新进程，按 §5.3）；停读以后等 READY 5 s【待验证：要等 sotty-vt 导入的测量，§4.3】；COMMIT 以后等 STARTED 10 s。新进程这边：发出 READY 以后 10 s 等不到 COMMIT 就当作放弃（§5.2）。

### 3.5 窗口、tab、pane 的布局

- 布局复用 S2：会话描述里嵌一份原样的 S2 JSON（`crates/sotty-appcore/src/restore.rs`，`"sotty_session": 1`），每个窗口一份，管 tab 顺序、活动 tab、分屏和比例、焦点、放大、用户改的标题、项目根、收起的组。新进程用 S2 的解析（显式栈还原 pane 树）和 `session/restore.rs` 里建 tab 的那段，区别只在叶子：S2 是在存下的目录里开新 shell，交接是按 pane_id 找到对应的 master 和状态，`Pane::adopt`。S2 里"编号被占了就换新的""目录不在了退回 home"这两条在交接里用不上：新进程是空的，pane 也不重开。
- 窗口的几何由 Swift 交：每个窗口一份 Swift 自己编的描述（`macos/SottyShell/HandoffGeometry.swift`），Rust 当不透明的字节放进会话描述，原样交回新进程的 Swift。S2 里这些由 AppKit 存，交接不经过 AppKit（§3.2 新进程不接 AppKit 的恢复）。
  - 现在编进去的：frame（屏幕坐标）；全屏或 zoom 之前的 frame（新进程先摆到这里再进全屏、zoom，退出时回到原来的大小）；全屏；zoom；最小化；哪个是 key 窗口。
  - 还没编进去的：在哪块屏幕、窗口的前后顺序。以后在版本 1 里加成可选字段，旧的读法忽略不认识的键。
  - 新进程摆窗口时，窗口顶上的拖动区（标题栏或 tab 条那么高）要在某块屏幕的可见区域（不含菜单栏、Dock）里露出至少 40 pt 宽、1 pt 高，用户才拖得回来；达不到（外接屏拔了，或者只剩菜单栏、Dock 后面的一条）就挪到主屏可见区域的正中，放不下就缩小。宽或高超过 100000 pt 的描述当作认不出来。
- 【待验证】窗口在别的 Space 上：公开的 API 没法把窗口放到指定的 Space，新窗口可能都出现在当前 Space。要手动核对，核对结果写进 §9。
- 两个实例的 bundle id 一样。【待验证】AppKit 存窗口恢复数据时两个实例会不会互相覆盖；旧进程不走正常退出（§3.6），它的恢复数据会不会留下来，下次冷启动时多恢复出一份。新进程交接成功以后马上给每个窗口 `invalidateRestorableState()`，让存下的是新进程的。

### 3.6 旧进程怎么退出

- 【读源码】现在的退出路径会挂断 shell，交接以后一条都不能走：
  - `Pty` 的 drop 先对子进程的进程组发 SIGHUP、关 master，再一直补发（`crates/sotty-term/src/pty/unix.rs:511-601`）；
  - `Session::shutdown` 放掉所有 pane 并等 PTY 线程（`crates/sotty-appcore/src/session/lifecycle.rs:224`）；
  - IPC 的 `ServerHandle` drop 删掉 socket 文件和锁文件，改 `sotty.sock`（`crates/sotty-ipc/src/server.rs:164-200`）；
  - 命令行工具目录、粘贴图片目录退出时删掉；
  - Swift 的 `applicationWillTerminate` 走 `Runtime.shutdown` → `sotty_app_free`（`macos/SottyShell/AppDelegate.swift:113-121`）。
- 所以收到 STARTED 以后：
  1. Swift 把所有窗口 `orderOut`（不 close：close 在 AppKit 看来是用户关的）；
  2. 调 Rust 的交接退出入口（§8），它写完日志就 `_exit(0)`：不跑析构，不走 `NSApp.terminate`。fd 由内核随进程关掉，新进程手里有自己的一份，shell 不会挂断（原型 B 的 80 轮，0 次 SIGHUP）。
- 交接放弃（§5）时旧进程不退出，所有 pane 接着读写，窗口照常。

### 3.7 停顿和用户能看到的

- 停读到 READY = 停 PTY 线程 + 导出 + HELLO + 传状态 + 导入 + 建 pane 和窗口。起 app 不在里面（§3.1）。
  - 原型（不含序列化，单个 pane）中位数 3–4 ms，50 个 pane 4.3 ms【实测】；50 × 50 MiB 的状态走管道再加约 0.2 s【实测】；
  - sotty-vt 的导出、导入【待验证】：sotty-d9 推断压着的页基本是 memcpy，常驻页逐格编码可能几十 ms，要量；
  - 建窗口和第一帧【待验证】。
- 这段时间 shell 的输出堵在 PTY 约 1 KiB 的缓冲上（原型 §2），不丢；用户在旧窗口里敲的键丢掉，回退以后也不补发。【推断】停顿在 100 ms 以内时基本察觉不到；要是量出来更长，旧进程可以在停读时把窗口变暗一点，告诉用户在切换。
- COMMIT 以后新窗口盖在旧窗口上（同样的 frame），STARTED 以后旧窗口才隐藏。中间约 1 s 里 Dock 上有两个 Sotty 图标。
- 新进程读的是新版本的配置。字体、主题变了的话窗口会按新配置重画，网格变了就照常 resize，给 shell 发 SIGWINCH。

## 4. 交过去的状态

### 4.1 进程级的东西（必须交）

这几样现在都按旧进程的 pid 命名或者判断存活，旧进程一退出，新进程或者别的 Sotty 实例就会把它们当成残留删掉，而旧 shell 的环境变量还指着它们：

| 资源 | 旧 shell 里的引用 | 现在怎么判断主人还在 | 交接时 |
|---|---|---|---|
| IPC socket `sotty-<pid>.sock` | `SOTTY_SOCKET`（`session/tabs.rs:248-252`） | 锁文件上的 flock（`sotty-ipc/src/server.rs:374-400`） | 交监听 socket 和锁文件的 fd。flock 跟着打开的文件走，fd 交过去锁就还在。新进程不再另建 socket，新开的 tab 也用这个路径 |
| `$TMPDIR/sotty-<pid>/bin/sotty` | `SOTTY_BIN_DIR`（`bin_dir.rs`） | `kill(pid, 0)`（`bin_dir.rs:208-218`） | 要改：存活判断改成锁文件（和 IPC 一样），交锁的 fd |
| 粘贴图片目录 `paste/<pid>/` | 已经粘贴进命令行的路径 | 同上，`paste.rs:405-407` 用 `bin_dir::alive` | 同上 |
| pane 的 token 表 | `SOTTY_TOKEN` | Session 的 `tokens` | 放进会话描述 |

- 改成锁以后还解决一个老问题：pid 被别的进程复用时，按 pid 判断会把残留当成活的。
- 【推断】pid 复用的另一面：以后有个新的 Sotty 实例碰巧拿到旧进程的 pid，它要建的 `sotty-<pid>.sock` 的锁被交接后的进程拿着，`bind_in` 会失败。要在锁被占时换一个名字（例如加后缀），归 sotty-d9 的 appcore 那一支。

### 4.2 会话描述（appcore，【d9 定】）

不扩 S2 的 JSON，另起一份只走 socket、不写文件的结构，自己有版本号。理由：S2 的数据交给 AppKit 写盘，交接要带 SOTTY_TOKEN，token 不能落盘，也不能进日志。

| 必须交 | 可以丢 |
|---|---|
| 每个窗口：原样的 S2 JSON（布局）、Swift 的窗口描述（§3.5） | 渲染缓存（`PaneView`、快照、damage）：新进程整屏重画 |
| 每个 pane：pane_id、token、子进程 pid、是不是经 login 起的（`login_wrapped`）、sotty-vt blob 的长度 | 鼠标悬停的超链接、组字状态 |
| 标题：自定义的、程序设的、7501 的 title；后备标题可以重算 | 后备标题的限频时间、进程探测的限频时间 |
| agent 状态、看过的 done、bell、progress、agent 结束的时间 | 查找栏的状态（S1）、选区 |
| reported_cwd、launch_cwd、exited | 拖动、动画、侧栏动画 |
| 没写出去的输入（`write_list` 剩下的字节） | 正在开的菜单、提示框（§2.3 已经排除） |
| 进程级：token 表、§4.1 的几把锁 | |

`Instant` 都换成"多久以前"或者"还剩多久"再交。

### 4.3 sotty-vt 的状态（【d9 定】）

- 接口：`sotty_vt::Terminal::export_state<W: Write>(&self, &mut W) -> io::Result<ExportReport>`，边导出边写，不用把整个终端攒在一块内存里；`import_state<R: Read>(&mut R, TermConfig) -> Result<Terminal, ImportError>`，读到结束标签就停，状态可以嵌在交接消息中间。接进 sotty-core 的 `TerminalCore` 另做【待定，sotty-10 核】。
- 前提：PTY 已经停读，读到的字节全部 advance 完。导出不改终端，交接放弃时旧进程照常用。
- 格式：magic `SOTTYVT\0`、u32 格式版本，然后是一串段（标签、LEB128 长度、正文），最后是结束标签。正文用 LEB128（和压缩页同一套编码），不用 serde。同一个状态导出的字节固定。appcore 当不透明的字节。
- 版本：读的一侧认 `OLDEST..=VERSION`，**至少还认上一个版本**。改了格式（包括压缩页的编码）就把 `VERSION` 加一，旧的读法留着。`crates/sotty-vt/tests/data/handoff-v<N>.bin` 是每个还认的版本的固定样本，格式一改测试就挂，每个样本都要读得进来。
- 交：
  - 两个屏幕（页、光标、样式、字符集、保存的光标、kitty 键盘栈）、alt 屏、模式和 saved_modes、滚动区和左右边距、tab stop、标题和 title_stack、cwd、只和默认值不同的调色板项、光标形状、超链接表、7501 状态记录、解析器的状态（切在序列中间也接得上）、视口位置（正在翻历史的，交接以后还停在原处）、待发的 replies、同步更新已经开了多久、压着的页记的账（accounted 字节数）。常驻页的账只看内容，导入时 `settle` 以后重算，不交。
  - 压着的页原样拷字节；常驻的页先用压缩页的编码再写，导入时解成常驻页。
  - kitty 图片和摆放（含虚拟摆放），一张图一段原始数据。导入时一条条插回去，重建索引，每张图换新的 `ImageId`（渲染端按它缓存纹理，新进程从头解码）。Unicode placeholder 的格子本来就在页里。
- 丢掉（不让导出失败，在 `ExportReport` 里记）：
  - 收到一半的 APC：剩下的字节到了以后整条忽略；收到一半的 DCS（XTGETTCAP、DECRQSS）：不应答；
  - 没收完的 OSC 99 分段；
  - 还没传完的分块图片传输：后续的块到了找不到这次传输，按协议报错。
  - 【读源码】图片要是丢了（退路），Unicode placeholder 的格子显示成空白（只有背景色），周围的文字不受影响；之后程序要是用同一个图片号发了新图和虚拟摆放，这些格子会显示成新图。
- 不交：跟配置走的（identity、默认调色板、scrollback 上限、OSC 长度上限、sync_timeout、剪贴板策略、默认光标形状、图片的上限）用新进程的；selection、搜索、events、没应答的 OSC 52 读请求（等于用户拒绝）。
  - 新的 scrollback 上限变小：导入以后照常从最老的页修剪；变大：照收。解析到一半的 OSC 超过新的上限：按溢出整条丢掉。
  - 图片：宽高超过新上限的连同摆放丢掉；字节数、张数超过新上限的照常按最久没用到的淘汰。
- 坏数据：版本不认、长度不对、取值越界一律返回 Err，不 panic，不做部分导入。屏幕尺寸照常夹在 2048×1024 以内，和导出的不一样就 Err；常驻页最多约 2^23 格；段的长度按实际读到的分配，坏的长度不会先分配几十 GiB。
- 耗时【实测，10-27，负载 6–11，release，详见交审说明】：200×50、50 MiB 的 pane 导出 0.1–7.7 ms，导入 5–16 ms；50 个全压着的 pane 8 线程导入 52–107 ms。

## 5. 失败

### 5.1 停读之前（旧进程一个字节都没少读）

| 情况 | 处理 |
|---|---|
| 新包验签不过、路径上没有包 | 不起新进程，按 §5.3 |
| 起不来（`openApplication` 报错）、15 s 等不到 HI | 按 pid 杀掉（起来了的话），按 §5.3 |
| HI 里没有两边都认的版本 | 同上。这就是"新版本不认格式"最常见的样子，停读之前就知道 |

### 5.2 停读之后

| 情况 | 处理 | 丢失 |
|---|---|---|
| 新进程回 NAK、READY 前崩溃、5 s 不回话 | 旧进程按 pid 杀掉它（它手里有 fd 的副本，不能留着它读），所有 pane 接着读写，没写完的输入接着写。窗口一直没隐藏 | 0（原型 §5，各 5/5） |
| COMMIT 以后、STARTED 以前新进程崩溃或者 10 s 不回话 | 同上 | 新进程已经读走的那段：shell 空闲时为 0；全速输出时原型约 150 MB/s【实测，读端不解析】。旧屏幕上缺这一段，【推断】旧进程在恢复的 pane 上打一行提示更好，要不要做待定 |
| STARTED 以后新进程崩溃 | 旧进程已经退出，和平时崩溃一样，pane 丢了。下次启动按 S2 恢复布局 | 整个会话 |
| 旧进程在停读以后、HELLO 发完以前崩溃 | 见表下面"旧进程没了时不放弃"：带着 fd 的那条消息收到了，就照样接手；那条消息都没收到，新进程退出，shell 挂断 | 收到了 fd：没收齐状态的 pane 丢屏幕内容，shell 不断；没收到 fd：整个会话（和旧进程平时崩溃一样） |
| 旧进程在 HELLO 发完以后、COMMIT 以前崩溃（D5，已定接手） | 新进程从 socket 读到 EOF，再用 kqueue 确认旧 pid 已经退出：东西都在手里，没有人跟它抢着读，**照 COMMIT 继续**。不接手的话 shell 全部挂断 | 0 |
| 新进程发出 READY 以后 10 s 等不到 COMMIT，旧进程还活着 | 新进程关掉收到的 fd，退出；旧进程（多半卡住了）不管 | — |

- **旧进程没了时不放弃**（sotty-d9 提醒，sotty-10 2026-10-27 定）：旧进程已经退出时，新进程手里就是最后一份 master fd，一关掉，内核就会挂断 shell。所以这时新进程不走"放弃"（sotty.h 草案的 HANDOFF_ABANDONED），能接的都接：
  - 状态收齐了的 pane：照常接手；
  - 收到了 fd、状态没收齐的 pane：用空白的终端接手，shell 和程序不断，只丢屏幕内容和 scrollback。Sotty 在这个 pane 里用自己的提示样式（不经过 shell）写一行，例如 "Sotty restarted; earlier output in this tab was lost."，文案到时再定。不选"丢掉这个 pane"：这个功能就是为了 shell 不断；
  - 窗口一个都没接上（几何坏了）：开一个默认的窗口，把所有 pane 放进去。
  - 旧进程还活着的时候不受影响：照旧回 NAK 或者放弃，旧进程回退。
- 回退以后 replies 可能写两次：新进程在 COMMIT 以后已经写出去的，旧进程恢复时又写一次（旧进程的状态没变）。【推断】只有几种查询的应答，重复一次程序一般会忽略，不处理。
- 新进程被杀以前开的窗口：COMMIT 之前窗口没显示；COMMIT 之后崩溃的进程窗口跟着没了。

### 5.3 什么时候问用户

- 交接成功：不问，也不提示。旧版本的 "Quit Sotty?"（有进程在跑时问，`crates/sotty-appcore/src/closing.rs:123`）不弹：shell 不会断。
- 停读之前就知道交接做不了（§5.1）：弹框问（D3 已定）。提示框：
  - 标题 "Sotty can't keep your sessions while restarting."；
  - 说明写原因，例如 "The installed version can't read this version's sessions." 或 "The installed copy of Sotty isn't signed by the same developer."；
  - 按钮 "Restart Anyway"（走普通退出，再起新版本；有进程在跑时照常再问一次 "Quit Sotty?"）和 "Cancel"。
  - B 的命令行入口不弹框，返回失败和原因；脚本按 §2.4 提示。
- 停读以后回退（§5.2）：不弹框，在窗口里给一条不打断的提示 "Sotty couldn't restart. Your sessions are still open."【待定：放在哪里要和 chrome 一起设计；第一版可以先用 alert】。

### 5.4 旧版本没有交接能力

- 交接要旧进程配合：停读、交 fd。不带这套代码的旧版本做不到，外面也没有办法把它的 PTY 拿出来。所以**第一个带交接的版本本身只能普通升级**，从它往后的升级才不断。
- 这时 A 的菜单项不存在；B 的命令连上旧实例会报"不认识的方法"，`sotty restart` 打印 "the running Sotty can't restart without closing sessions"，脚本退回 §2.4 第 2 条。
- 反过来，新版本以后也要一直能读之前版本的交接格式（HI 里报一个集合）。sotty-vt 的格式：HI 里报 `sotty_vt::handoff` 的 `OLDEST..=VERSION`；sotty-10 定了读的一侧至少还认上一个版本，固定的导出样本有测试，格式一变就挂（【d9】已经在 H1 的分支上做了，`tests/data/handoff-v1.bin`，还没合进 main）。appcore 的交接协议照同样的规矩。

## 6. 新进程怎么知道 shell 退出了

- 新进程不是 shell（macOS 上是外面那层 login）的父进程，不能 `waitpid`。旧进程退出以后 login 归 launchd，由 launchd 收尸，不会留僵尸（原型里经 open 起的进程父进程是 1，15/15）。
- 只靠 kqueue：`EVFILT_PROC` + `NOTE_EXIT | NOTE_EXITSTATUS` 盯子进程 pid，kqueue 的 fd 注册进 PTY 线程的 Poller（kqueue 放进 kqueue 能正常醒，【实测】）。
  - 【实测，macOS 27.0.1，H2 的试验，5/5】对不是自己子进程的进程也给退出状态：孙进程（中间进程先退出，归 launchd）以 7 退出，登记了 `NOTE_EXITSTATUS` 时 `data` 是 0x700；只登记 `NOTE_EXIT` 时 `data` 是 0。所以必须带 `NOTE_EXITSTATUS`。只测了同一个用户的进程；login 是 root 的也能注册（原型），它的退出码总是 0。
  - 不另走"读 master 出错"那一路：【实测】从端都关了以后读 master 得到 0（EOF），不是 EIO；PTY 线程读到 0 本来就停下等退出事件。
- 注册时子进程已经退出（交接期间刚好退出，僵尸也一样）：kevent 返回 ESRCH，换成一个已经触发的 `EVFILT_USER`，第一次 poll 就报退出，退出状态是 None。
- pid 复用：注册以后用 `tcgetsid(master)` 核对 `child_pid` 还是这个 PTY 的会话首进程（【实测，H2 复查】首进程退出以后返回 -1，ENOTTY）。对不上就当已经退出，同样换成已经触发的 `EVFILT_USER`，之后不对这个 pid 发信号。drop 时关 master 之前再核一次；关了以后没法核，补发只靠 kqueue：【推断】退出事件在进程退出时就送进 kqueue，早于收尸，pid 给别人之前已经看到退出。
- 经 SCM_RIGHTS 收到的 master 不带 FD_CLOEXEC，`adopt` 给它设上，不漏进新进程以后起的子进程。
- 退出码：经 login 起的 shell 本来就拿不到真实的退出码，Sotty 也只用"退没退出"（原型 §6，【读源码】`session/events.rs:140-144`），交接以后不变。用户自己指定了 shell（不经 login）的，kqueue 的 `data` 就是真实的 wait 状态，按 `ExitStatusExt::from_raw` 转。
- 接口（sotty-term，H2）：
  - `PtySender::pause::<Pty>() -> Receiver<Paused { pty, unwritten }>`：PTY 线程停下，把 `Pty` 和还没写进 PTY 的字节（输入和应答，§4.2 的"没写出去的输入"）交还，不挂断，不调 `child_exit`。之后不再读 PTY，没读的输出留在内核里。
  - 旧进程：`Pty::dup_master()` 发给新进程，自己那份留着。交接失败回退时用同一个 `Pty` 重新起 PTY 线程，先把 `unwritten` 写出去；子进程还是自己的，收尸照旧。新线程的状态是新的：内核的定时器（`tick`）和 scrollback 压缩的计时要等下一次输出才接上，H3 第 3 段接线时处理。`Paused` 不用了要 drop 时交给 `drop_in_background`：自己起的子进程 drop 时一直补发 SIGHUP 等它退出。
  - 新进程：`pty::adopt(master, child_pid) -> io::Result<Pty>`（不 spawn）。`ForegroundProbe`、`dup_master` 照常。关 tab 时 drop 照常挂断（先 SIGHUP 进程组再关 master，宽限期 1 s 里补发），但不等它退出：不是子进程，不用收尸。
  - 新进程放弃（`HANDOFF_ABANDONED`）：`Pty::into_handoff(self) -> Handoff { master, child_pid }` 再 drop，只关 fd，不发信号。旧进程不用它：自己起的子进程交出去以后没人收尸。

## 7. 权限归属（TCC）

【待验证：要人在场】原型 §3.2 的手动核对还没做，sotty-10 去请用户做。问题：shell 访问 Documents 这类目录时，系统记在 shell 的 responsible process（起它的那个 Sotty）头上；旧 Sotty 退出以后，旧 shell 里的程序再访问，系统算谁的。

结果会把方案分成两条路：

1. **授权跟着 bundle 走**（第二次读 `ok`，没弹框）：方案不变。
   - 注意：ad-hoc 签名每次构建的身份都变，授权本来每次重装都会丢（`scripts/macos-dev.sh:214` 已经提示）。用证书签（Personal Team 那张）时授权留得住，和交接无关。
2. **旧 shell 失去授权**（弹框、框里的名字不对，或者 `errno=1`）：旧 shell 里的程序以后访问 Documents 等会失败或者再要一次授权，而且框里可能写着别的名字（用户看不懂）。可以选：
   - a. 照样交接，交接前提示一次 "Programs in open tabs may ask for folder access again."。代价：体验差，框里的名字可能不是 Sotty；
   - b. 不交 shell：新进程按 S2 重新开 shell，只留屏幕内容和 scrollback 当作历史。代价：进程断了，这就不是"shell 不断"了；
   - c. 换架构：一个常驻的小进程持有所有 PTY，当 shell 的 responsible process，界面进程升级时它不退出。代价：大改（进程间传输出、输入、调整大小），这个小进程本身也要能升级，还是绕回交接；
   - 【推断】b 和 c 都改变这个功能的价值，结果是 2 的话要先回到用户这里定方向，不直接选。
- 不管哪条路，新进程自己起的 shell 都算新进程的，不受影响。

## 8. sotty.h 要加的（先只列名字和用途，不写定）

写文档时 main 的 ABI 是 27（`crates/sotty-ffi/include/sotty.h:78`），A2b 可能先占 28，号到时再排。

起草 H0 时这张表收了一下（2026-10-27，草案和 sotty-d9 对过，交 sotty-10 核，以草案为准）：失败不另加效果，弹框都由 Rust 经 SHOW_DIALOG 发；不要 `sotty_window_presented`，Rust 按自己画的第一帧判断；加了 `QUIT_RELAUNCH`（"Restart Anyway" 先普通退出再起新版本）和 `sotty_app_handoff_windows_ready`（新进程的窗口都建好了）。

旧进程这边：

| 名字 | 用途 |
|---|---|
| 命令 `RESTART`（命令表里一条） | 菜单 "Restart Sotty" 和 `sotty restart` 都走它；§2.3 的情况下不可用（菜单置灰） |
| `SOTTY_EFFECT_HANDOFF_LAUNCH` | Rust 建好交接 socket，请 Swift 验签、起新进程；带 socket 路径和 nonce |
| `sotty_app_handoff_launched(app, pid)` / `sotty_app_handoff_launch_failed(app, reason)` | Swift 报起新进程的结果 |
| `SOTTY_EFFECT_HANDOFF_COLLECT` | 收到 HI、版本对得上，Rust 请 Swift 交窗口描述 |
| `sotty_app_handoff_send(app, windows, len)` | Swift 交每个窗口的描述；Rust 停读、导出、发 HELLO |
| `SOTTY_EFFECT_HANDOFF_DONE` | 收到 STARTED。Swift 隐藏窗口，再调下面的退出 |
| `sotty_app_handoff_exit(app)` | 不返回：写完日志 `_exit(0)` |
| `SOTTY_EFFECT_HANDOFF_FAILED` | 带原因码和是不是已经停过读；Swift 按 §5.3 决定弹框还是提示 |
| `sotty_app_set_installed_version(app, version, change)` | Swift 发现磁盘上的包换成了别的构建（按 CDHash 比），告诉 Rust：`change` 是同一个构建、只是构建不同、版本也不同三种之一，`version` 只用来显示；Rust 记进"有新版本"的状态，决定角落按钮显示不显示、tooltip 写什么（§2.5.1）。以后的更新检查另加一个入口设同一个状态 |
| A2b chrome 查询里的新种类 | 角落的按钮（§2.5.5）；随 A2b 的 ABI 一起排，不单独加号 |

新进程这边：

| 名字 | 用途 |
|---|---|
| `sotty_app_new` 的 argv 里的 `--sotty-handoff` | Rust 认出这是交接起的，不 bind IPC、不 sweep |
| `sotty_app_handoff_accept(app, …)` | 连 socket、发 HI、收 HELLO、导入；成功时交给 Swift 每个窗口的描述（Swift 编的那份）和 Rust 的窗口编号 |
| `sotty_window_adopt(window, index)` | Swift 建好 `sotty_window_new` 以后，把交接里的第 index 个窗口接到这个窗口上（对应 S2 的 `sotty_window_restore`）；全部接完 Rust 回 READY |
| `SOTTY_EFFECT_HANDOFF_COMMITTED` | 收到 COMMIT，Swift 显示窗口、激活 |
| `sotty_window_presented(window)` | Swift 报这个窗口画出了第一帧；都画出来、再稳定 1 s，Rust 回 STARTED |
| `SOTTY_EFFECT_HANDOFF_ABANDONED` | 新进程放弃（§5.2 的最后两行），Swift 不开窗口，直接退出 |

【待定】Swift 的窗口描述是不是放 Rust 的会话描述里当不透明字节（本文的写法），还是 Swift 自己另走一根 fd。前者简单，一条消息管完。

## 9. 分支和归属

按"先定 sotty.h，再分头实现"：

| 支 | 内容 | 归属 | 依赖 |
|---|---|---|---|
| H0 | sotty.h 草案（§8），sotty-10 核 | sotty-e2 起草 Swift 那一半、提议 Rust 那一半，和 sotty-d9 对过再交 sotty-10（sotty.h 归 d9） | 无 |
| H1 | sotty-vt 的 export/import 原型和测量（`dev/sotty-vt-export`，方案已发 sotty-10）；图片先丢 | sotty-d9 | 无，可以先做 |
| H1b | sotty-vt：kitty 图片完整交接（D4） | sotty-d9 | H1 |
| H2 | sotty-term：`Pty::into_handoff`、`Pty::adopt`、对非子进程的退出检测 | sotty-d9 | 无 |
| H3 | sotty-ipc、appcore、ffi：交接协议、会话描述、§4.1 的锁和接管、`_exit` 退出、sotty-vt 接进 `TerminalCore`、`RESTART` 命令、"装了新版本"的状态、`sotty restart` 的 IPC 方法和 sotty-cli 命令 | sotty-d9 | H0、H1、H2 |
| H4 | Swift：菜单项 "Restart Sotty"、验签、`openApplication`、窗口描述的编解码、`sotty_window_adopt`、交接起的实例跳过 AppKit 恢复、退出顺序、§5.3 的提示 | sotty-e2 | H0；接真库的测试要 H3 |
| H5 | `scripts/macos-dev.sh --install` 和 `--restart`（§2.4） | sotty-e2 | H3 的 `sotty restart` |
| H6 | 角落按钮的 chrome：`Chrome::corner`、`Hit::Corner`、tooltip、图标、A2b 查询里的新种类（§2.5.5） | sotty-9c | D9（示意页先行）；点了要发的 `RESTART` 命令在 H3 |
| H7 | Swift：监视包有没有换，经 `sotty_app_set_installed_version` 告诉 Rust；无障碍认角落按钮这个新种类 | sotty-e2 | H0、H6 |

- 上线的顺序：H1b 和 H6、H7 都合进去以后，用户才能用到这个功能（D4 要图片，D1 要按钮）。没合齐之前菜单项和角落按钮都不出现，`sotty restart` 只给开发用。
- H1、H2 可以和 H0 并行（只碰各自 crate 内部，不改 sotty.h）。
- 每人同时 1 支在做、1 支在复查，照旧。
- 上线前的手动核对攒成一批交给用户（§10.3）。

## 10. 自动验证

规矩：不弹真实窗口（Swift 的测试设 activationPolicy prohibited，不 orderFront、不 makeKey、不 activate）；不往系统注入键鼠事件；**不用 `open` 或 LaunchServices 起 .app**；测试里的路径（cwd、socket、结果、日志）全放 `/private/tmp` 下，先 realpath，在 ~/Documents、~/Desktop、~/Downloads 里就拒绝；socket 目录要短（长 `$TMPDIR` 会超 104 字节）。

### 10.1 每一支

- **H1**（sotty-d9 方案 §8）：导出 → 导入 → 再导出字节相同；导入以后 difftest 的 Dump 和快照相同；两边再喂同一段输出，Dump、replies、events 相同；每个字节位置切一次（长语料随机 64 个切点）；变异（漏交字段、漏交压着的页的 accounted、导入时不重算常驻页的账、不交解析器状态、不查版本）。
- **H2**：测试里用 `pty::new` 起写端（原型的 64 字节一行、带行号的写端，trap SIGHUP 写标记文件），读一段，`into_handoff`，经 socketpair + SCM_RIGHTS 交给测试进程 posix_spawn 起的辅助进程，辅助进程 `adopt` 接着读到 END：字节和行号守恒、SIGHUP 0 次、写端退出时辅助进程经 kqueue 或 EIO 知道。另测：注册时子进程已经退出；`into_handoff` 以后 drop `Handoff` 之外的东西不发 SIGHUP。
- **H3**：一个测试辅助程序（cargo 的 test bin，posix_spawn 起，不经 LaunchServices）当新进程，测试进程里的 Session 当旧进程：
  - 守恒：同 H2，pane 数 1 和 50，交接点随机；
  - 不挂断：SIGHUP 0 次，残留进程 0 个；
  - 回退：辅助进程按环境变量注入故障——收到 HELLO 后 abort、不回话、回 NAK、COMMIT 后读前 abort、读一段后 STARTED 前 abort、HI 里报不认的版本、HELLO 发完旧进程"崩溃"（测试里关掉旧的一端并让旧 pid 退出）——每种都核对 §5.2 表里的结果和丢失量；
  - 进程级资源：交接以后用旧 pane 的 `SOTTY_SOCKET` 和 `SOTTY_TOKEN` 发 IPC 请求照样成功；另起一个"第三个实例"跑 sweep，交接后的 bin 目录和粘贴目录不被删；锁被占时换名字；
  - token 不进日志：捕获日志，搜不到 token。
- **H4**：XCTest，进程内：
  - 起新进程、验签都走测试替身（替身在隐藏窗口和测试里默认什么都不做，不会碰到真的系统 UI），不真的调 `openApplication`；`_exit` 也走替身；
  - 窗口描述编了再解，frame、全屏、最小化、顺序不变；
  - `sotty_window_adopt` 接真库（H3 合了以后）：两个窗口的会话，旧的一份 Session 交给新的一份（同一个测试进程里两个 app 实例，或者 H3 提供的进程内替身），窗口数、tab 数、frame 对得上，窗口不显示；
  - 收到 DONE 的顺序：先 orderOut 再退出，不走 `NSApp.terminate`；
  - 收到 FAILED：窗口留着，按原因弹框或者提示（弹框走替身，不真的弹）。
- **H5**：脚本用 `SOTTY_INSTALL_DIR` 指到 `/private/tmp` 下：在跑的判断（用一个改了名的假可执行文件当"在跑的 Sotty"）、old.app 留着、下次清掉不在跑的、`--restart` 时 `sotty-cli` 用替身。

### 10.2 合进 main 以前

复查员在合并树上跑一次全套（照旧）。H3 的守恒和回退各跑 20 轮（原型的轮数），报中位数和最大的停顿。

### 10.3 留给用户的手动核对（攒一批）

真实的 .app 经 LaunchServices 起、真窗口、真的权限框只能人来：Restart Sotty 前后 shell 和 vim、正在跑的 agent 不断；窗口位置、全屏、多块屏幕、别的 Space；Dock 和菜单栏的样子；§7 的权限归属（就是原型 §3.2）；`--install --restart`；角落按钮在每种布局（上方、左右侧栏、折叠、全屏、窄窗口）里的位置和样子，装了新版本以后出现、侧栏折叠时不出现，点了能重启，VoiceOver 读得到。

## 11. 待验证汇总

- sotty-vt 导出、导入要多久（H1 量）；建窗口和第一帧要多久；停读到 READY 的总停顿。
- 深度验签要多久（§3.2）。
- 窗口在别的 Space 上（§3.5）。
- 两个同 bundle id 的实例的窗口恢复数据（§3.5）。
- 权限归属（§7）。

## 12. 暂停时的状态

2026-10-27 用户定：原地更新（升级时 shell 不断）优先级不高，先停。W2、W3、W4 和 Rust 这边没做完的段都不做了。已经合进 main 的代码留着，接口（sotty.h ABI 28）不动。

### 12.1 角落按钮

用户同时定了：角落的重启按钮改成**普通重启**。按了以后走现有的退出确认，有任务在跑时弹框说会话会断；确认以后退出，再打开磁盘上的新包，窗口和 tab 照 S2 恢复。尽量用 sotty.h 里现有的 QUIT_RELAUNCH，不升 ABI。方案和分工 sotty-d9、sotty-e2 对过以后另开一支，不在这一节里写。

### 12.2 Swift 外壳（sotty-e2）

**已经在 main 上的**（都有单元测试，没接到交接流程上的标了"没接"）：

- 监视安装的包（`InstalledBuild.swift`）：启动时取自己的 CDHash；包在 `/Applications` 或 `~/Applications` 下才监视；换了包等 1 s 稳定再比，结果经 `sotty_app_set_installed_version` 交给 Rust。已接上，装了新构建角落按钮就会出现。
- 菜单：菜单 JSON 有 `restart` 键时在 Quit 上面加 "Restart Sotty"。Rust 现在不给这个键，所以看不到。
- 角落按钮的无障碍（kind 5 RESTART，help 设成 accessibilityHelp）。
- 窗口几何的编解码和摆放（`HandoffGeometry.swift`）：v=1 JSON；`placedFrame` 保证标题栏拖动区至少 40×1 pt 在某块屏幕上。没接。
- 验签和启动新进程（`HandoffLaunch.swift`）：起之前深度验签；`HandoffLauncher` 用 `openApplication` 起新实例，带 `--sotty-handoff` 参数。没接。

**留下没做的**（恢复时按 W2 → W3 → W4 的顺序做）：

- W2 旧进程这一侧：
  - 效果 LAUNCH、COLLECT、DONE 接到 `HandoffLauncher`、`sotty_app_handoff_send`、`sotty_app_handoff_exit`；QUIT_RELAUNCH 在 willTerminate 最后起新进程，最多等 5 s。
  - 要退出的（ABANDONED、QUIT_RELAUNCH）一律放到下一轮 run loop，不在效果回调里直接 terminate：派发途中 `sotty_app_free` 会 abort。
  - 窗口几何：
    - 进全屏时记下当时是不是 zoom（`zoomedBeforeFullScreen`）。编码时全屏用它，不在全屏用 `isZoomed`：正常窗口进全屏后 `isZoomed` 可能也是 true。
    - `normalFrame` 在不在全屏、没 zoom 时，于 `windowDidResize`、`windowDidMove`、`windowDidEndLiveResize` 里持续更新，live resize 期间跳过。这样系统平铺的"填满"、AppKit 恢复出来的 zoom 这些不经过 `windowShouldZoom` 的路也有正常 frame。
    - zoom 动画防护：`windowShouldZoom` 里记下目标 frame、设 `zooming` 标志，frame 到了目标（误差 0.5 pt）或 1 s 后清掉，清掉前不更新 `normalFrame`。1 s 的调度用可替换的 timer。
    - 启动时 AppKit 恢复出来就已经是 zoom 的窗口：`restoreFrame` 交 nil。
    - `placedFrame` 的 `dragHeight` 传 tab 条或标题栏的实际高度，precondition 大于 0。
  - 补测试：退出（`Runtime.shutdown`）以后换包，`setInstalledVersion` 不被调。现在这个漏了，只靠回调里的判空兜着。
- W3 新进程这一侧：认 `--sotty-handoff` 参数放进 argv_json；交接启动时不接 AppKit 的窗口恢复、不开默认窗口，改调 accept；HANDOFF_WINDOWS 逐个建窗口、adopt、摆位置，最后 windows_ready；COMMITTED 时按原来的前后顺序显示，恢复 key、全屏、zoom、最小化，再 activate、start。
- W4 连上来以后再验签（`verify_peer`，ABI 29，【d9 定】，见 §3.2）：Swift 用 audit token 取 guest，`SecCodeCheckValidity(guest, kSecCSStrictValidate, 同一条 requirement)`，再比 guest 的 CDHash 和起之前深度验过的包一致。另外补一个带嵌套代码的假包，测 `kSecCSCheckNestedCode`。

**手动核对**：角落按钮改成普通重启以后，用户手动核对页 T 节（T0–T4）里按了没反应那几步要跟着改。交接本身的真窗口核对（全屏时的 `isZoomed`、平铺"填满"后升级、端到端、别的 Space 上的窗口、D7 的权限）等恢复以后再做。

### 12.3 Rust（sotty-d9）

**已经在 main 上的**（main 85e0f964）：

- H0：sotty.h ABI 28 的交接接口，Rust 这边全是存根（c368ef4f）。`sotty_app_set_installed_version` 和 `SOTTY_A11Y_ITEM_RESTART` 是真的。`restart_requested` 只记 debug，命令表里没有 RESTART，菜单 JSON 不给 `restart` 键。
- H1：sotty-vt 状态的导出、导入（87a81671），kitty 图片和摆放一起交（1774774d），所以没有单独的 H1b。【读源码】导入目前只有 sotty-vt 自己的测试、`examples/handoff_bench.rs` 和 difftest 在调，产品里走不到。
- H2：sotty-term 的 `pause`、`into_handoff`、`adopt`（59354099）；h2-2（85e0f964）：adopt 先注册退出监视，再用 tcgetsid 核对 pid 还是会话首进程，master 设 FD_CLOEXEC。

**暂停的分支**（WIP 提交，没复查，不能直接合；worktree 已删，分支留着）：

- `dev/sotty-vt-export-harden` ee6ba079：导入时对坏输入加固。f8b78536 复查没过，两处必须改：
  1. `partial_utf8` 只查了长度，不是某个字符开头的字节（例如 "ab"、一个完整的字符）也收，之后会 panic；
  2. 50 MiB 上限下大量很大的空页逐页解开再修剪，复查员量到一共分配约 6000 MiB，release 2.73 s，debug 6.6 s。

  ee6ba079 里有修法，没复查：`partial_utf8` 必须是一个字符没写完的前缀；读的时候页先不解开，按下界记账、修剪，`finish()` 再解开留下来的页、重算账；另并进复查员的变异 fuzz（`tests/handoff_fuzz.rs`，要 feature invariants）。只跑过相关的几个测试，全套检查和变异核对都没跑。【读源码】上面说过导入在产品里走不到，所以 main 上这两处现在碰不到。
- `dev/sotty-handoff-3b` 8a635682：`TerminalCore::export_state`（默认 Unsupported）、`ExportReport` 挪进 sotty-core；appcore 的 `CoreImporter` 和 FakeCore 的导出、导入；ffi 装上 sotty-vt 的导入；sotty-term 重起的 PTY 线程先跑一次定时器（h2-2 复查第 6 条）；去掉 drop 时再核对会话首进程那一步，靠退出监视。还缺 ffi 的往返测试、文档、变异、全套检查。

**恢复时另要做的**：

- `Adopted::hang_up`（接过来的子进程关 tab 时走的那条）只给会话首进程的组发 SIGHUP，没有像 `hang_up_spawned` 那样给前台进程组发（main 70af30c5 起普通 tab 有）。macOS 关 master 只挂断会话首进程，首进程不转发时前台作业会留下。恢复时照 `hang_up_spawned` 补上，连同 `group_in_session` 的核对和测试。

**第 3 段（H3）的方案**（sotty-10 10-27 已同意，没开工的部分）：

分四支，顺序 3b → 3a → 3c → 3d，每支单独交审。

| 支 | 内容 | 碰的 crate | 改 sotty.h |
|---|---|---|---|
| 3a | §4.1 的进程级资源：bin 目录、粘贴目录改成按锁判断死活；IPC 能交出、接手监听 socket 和锁；编号被占时换名字 | sotty-ipc、appcore | 不改 |
| 3b | 终端核心经 trait 导出、导入（上面暂停的分支） | sotty-core、sotty-vt、sotty-term、appcore、ffi | 不改 |
| 3c | 交接协议和两边的状态机、会话描述、停读、回退、新进程建 pane；测试辅助程序和 §10.1 H3 的整套测试 | appcore（新模块 `handoff/`）、sotty-term（小改） | 不改 |
| 3d | 接到 ffi：去掉存根、argv 的 handoff 键、ABI 29 的 `verify_peer`、`_exit`、RESTART 命令、`sotty restart` | ffi、sotty.h、sotty-ipc、sotty-cli、appcore | ABI 29 |

3a：

- `ServerHandle` 留一份监听 socket 的 dup。`into_handoff` 停 accept 线程，不删 socket、锁文件，不动 sotty.sock；`adopt` 用交过来的 listener 起 accept 线程。
- 发 HELLO 之前旧进程停 accept，回退时恢复。这期间的连接排在 backlog 里，COMMIT 以后由新进程 accept，回退以后由旧进程 accept，两种都要测。`request` 的读超时拉到 10 s，不重试；超时的错误信息写清楚是 Sotty 没有回应（§5.4）。
- `sotty-<pid>.lock` 被别人锁着（交接以后的进程还拿着旧 pid 的锁）：换成 `sotty-<pid>-<n>.sock`，不报错。
- bin 目录、粘贴目录里放锁文件，flock 着，sweep 能锁上才算没人用。没有锁文件的旧式目录照旧按 `kill(pid, 0)` 判断。交接时交锁文件的 fd，新进程沿用原来的路径。
- 测试：锁被占时换名字；交出以后旧 handle 不删文件、新 handle 用同一个 token 能请求；第三个实例 sweep 不删交接后的目录；旧式目录按 pid 判断。变异：去掉换名字、锁判断、兼容分支。

3c：

- 消息：u32 小端长度、1 字节类型、正文。HI（magic、nonce、pid、协议版本集合、sotty-vt 格式版本集合）；HELLO（会话描述 JSON，fd 走 SCM_RIGHTS）；READY；NAK(原因码)；COMMIT；STARTED。协议版本从 1 开始，读的一侧至少还认上一个版本，备一份固定样本。
- 会话描述（§4.2）：只走 socket，不落盘，Debug 和日志里不打 token、nonce、unwritten。每个窗口是 S2 的 JSON 加 Swift 的几何（base64）；每个 pane 是 pane_id、token、child_pid、login_wrapped、三种标题、agent 状态、done_seen、bell、progress、agent_ended、reported_cwd、launch_cwd、unwritten。`Instant` 都换成"多少 ms 以前"，`PaneAgent` 里信号的 `at` 要给 sotty-agents 加导出、导入。fd 在 SCM_RIGHTS 里的顺序写进描述。
- 状态的传法：固定 8 根管道，pane i 走第 i % 8 根，两边都按 pane 编号从小到大处理；每根管道配一个 BufReader，同一根管道上的 pane 接着用同一个 BufReader 导入。不用分帧，导入读到结束标签就停。SCM_RIGHTS 按 254 个 fd 一批分开发，测试里用 260 个 pane。
- 旧进程：RESTART → 检查 §2.3 → 后台建 socket → HANDOFF_LAUNCH → launched(pid) → accept → 核对 LOCAL_PEERPID、LOCAL_PEERTOKEN 的 pid → 后台调 `verify_peer`（5 s）→ 读 HI，核对 nonce，挑版本 → HANDOFF_COLLECT（2 s）→ send：全部 pane `pause`，停 accept，发 HELLO，并行导出，等 READY（5 s）→ COMMIT → 等 STARTED（10 s）→ HANDOFF_DONE。任何一步失败就回退：杀新进程；每个 Paused 用原来的核心重起 PTY 线程（`Pane::resume`），先写 unwritten；恢复 accept；删 socket；SHOW_DIALOG（停读前后文案不同，§5.3）。
- 新进程：有 handoff 键时不 bind IPC、不建 bin 目录、不 sweep。后台连 socket → HI → HELLO 和 fd → 并行导入 → HANDOFF_WINDOWS；adopt 沿用 S2 的 `open_saved_tab`，建叶子换成 `Pane::adopt`；sotty-term 加 `spawn_held`，收到 Start 才开始读；windows_ready → READY → 收到 COMMIT 发 Start → HANDOFF_COMMITTED → 首帧后 1 s（最多 5 s）回 STARTED。放弃时只要旧进程还活着，每个 pane 走 `pause` → `into_handoff` → 关掉，不走 Pane 的 drop（会挂断）。旧进程已经没了（D5）：照 COMMIT 继续，状态没收齐的 pane 用空白核心接手，写一行提示。
- 测试辅助程序：appcore 加 `[[bin]]` `sotty-appcore-handoff-helper`（test=false、doc=false），一种模式当新进程（假 host 代替 Swift），一种模式当 pane 里的写端。只起这个辅助程序，路径都在 `/private/tmp` 下。
- 测试：守恒（pane 数 1 和 50，交接点随机，20 轮，报停顿中位数和最大值，SIGHUP 0 次，残留进程 0 个）；状态（输出、标题、agent 状态、token、cwd、时长换算）；一份用真的 sotty-vt；回退逐条注入（不认的版本、nonce 不对、peer pid 不对、`verify_peer` false/超时/NULL、Swift 2 s 不调 send、HELLO 后 abort、不回话、NAK、COMMIT 后读前 abort、读一段后 STARTED 前 abort），回退后 pane、定时器、IPC 照常；D5；新进程放弃时不挂断；交接后用旧的 SOTTY_SOCKET、SOTTY_TOKEN 请求成功；停读期间的输入丢掉、回退后不补发；日志里搜不到 token、nonce、unwritten、socket 路径；`sotty restart` 成功、busy、方法不认识。变异：不核对 nonce、peer pid，不调 `verify_peer`，回退不写 unwritten，放弃走 Pane 的 drop，不停 accept，sweep 不看锁，Instant 不换算，描述漏字段，协议版本不查。

3d：

- sotty.h 升 ABI 29，`sotty_host_s` 末尾加 `verify_peer`（NULL 按放弃处理，后台线程调，5 s 期限，Swift 用 kSecCSStrictValidate 加 requirement，再比 kSecCodeInfoUnique）。改动先给 sotty-10 看。
- 解析 argv 的 handoff 键，argv_json 不进日志；去掉存根；`sotty_app_handoff_exit` 先 flush 日志再 `_exit(0)`。
- RESTART 进命令表，菜单 JSON 给 `restart` 键（§2.3 时置灰）。
- `sotty restart`：IPC 方法 `app.restart`，要 token；收到 STARTED 以后、发 HANDOFF_DONE 之前回成功，回复里带旧 pid；失败回原因码和英文原因；新命令行连旧版本收到"不认识的方法"时打印 "the running Sotty can't restart without closing sessions"。sotty-cli 加 `restart` 子命令，退出码区分成功、做不了、失败。

**实测**（macOS，libc 0.2.191，独立的试验程序，没进仓库）：

- 一条 SCM_RIGHTS 最多带 254 个 fd，255 个起 sendmsg 报 EINVAL。
- `UnixListener` 的 backlog 是 128（`kern.ipc.somaxconn` 也是 128）。满了以后 connect 马上返回 ECONNREFUSED（errno 61，约 3 µs），不会等。
- backlog 里还没被 accept 的连接已经能写，accept 以后读得到（128/128）。所以停 accept 期间命令行发的请求不会丢，只会等；排满 128 个以后再连会被拒。
- 导入耗时（H1 的测量）：50 个全压着的 pane 串行 307–329 ms，8 线程 51–79 ms；单个 pane 导出 0.1–7.7 ms，50 个串行最坏约 0.4 s。【待查】8 线程比 4 线程多 10–20 ms 的原因没查。复查员的推断是 4 个 P 核加 6 个 E 核，按 7 个一组分活时墙钟取决于最慢的线程。

**恢复时先做的**：harden 复查（ee6ba079 起，先跑全套和变异）→ 3b 补完交审 → 3a → 3c → 3d。和 Swift 的 W2–W4 怎么接见 12.2。
