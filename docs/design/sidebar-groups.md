# 侧栏分组

状态：定稿（2026-10-26），按用户 10-26 的回复和 kelp-10 定的数据结构写成，kelp-10 已核。代码等 B1c 合进 main 以后开工（menus.rs、context_menu.rs 两边都要改）。kelp-9c。

标注：【事实】是查过代码的；【推断】是还没验证的判断；【kelp-10 定】【用户定】注明是谁定的，用户的决定都由 kelp-10 转达。

## 1. 范围

- 侧栏和上方的 tab 条都分组。tab 在上方时每组前面放一个组标签，见第 15 节。【用户 10-26 定，方案 A】
- 这次做三种分组方式：**不分组**、**按状态**、**按文件夹**。【用户定】
- 以后要加的方式，先在数据结构里留出位置（第 2 节末尾）：手动建组、按主机（ssh）、按 agent 种类。

## 2. 数据结构【kelp-10 定】

- **一份规范顺序** `order: Vec<TabId>`，也就是不分组时的顺序。分组不另存顺序，只是这份顺序的一种看法。
- **当前分组方式** `group_by: None | Status | Folder`，全 app 一个，记进 state.toml。
- **推导函数** `derive(group_by, tab) -> (GroupKey, Basis)`。Basis 是推导时依据的那条事实：
  - Status：key 取 NeedsAttention、Working 或 Other，basis 是 tab 的状态（第 3 节）。
  - Folder：key 是项目根，basis 也是这个项目根；没有本地 cwd 的 tab，key 是 Other（第 4 节）。
- **用户的覆盖** `overrides: HashMap<(GroupBy, TabId), (GroupKey, Basis)>`：
  - 跨组拖、松手时记一条（目标组，当时推导出的 basis）。
  - 现在推导出的 basis 还等于记下的那个时，tab 归覆盖里的组；basis 一变，覆盖作废删掉，tab 回到推导出的组。意思是"先放在这里，等情况变了再说"。
  - 每种方式的覆盖各存各的，切换方式时不丢。tab 关掉时删掉它的覆盖。
  - 只放内存，不写盘。要不要存以后再定【用户 10-26 定，kelp-10 转达】；要存的话，跟着 tab id 存进恢复数据，不写进 state.toml。
- **看到的顺序**：按组的顺序，把每组成员按 order 里的相对顺序接起来。组内顺序永远等于 order 里的相对顺序。
- **折叠** `collapsed: HashSet<(GroupBy, GroupKey)>`，按窗口存，只放内存。Folder 的 key 是路径，不写进 state.toml。

以后再加的方式也套这个结构【推断，动手时再细看】：

- 按主机：key 是 OSC 7 报的主机名，本机的 tab 归 "This Mac" 一类的组。
- 按 agent 种类：key 是 7501 报的 app（例如 claude、grok-build），没有 agent 的归 Other。
- 手动建组：推导结果对所有 tab 都一样（都是"未分组"），basis 是一个永远不变的常量，所以覆盖不会作废。用户拖进哪个组，tab 就一直在哪个组。还要另加"建组、改名、删组"的入口，这一条到时候单独出方案。

## 3. 按状态

| 组 | 标题 | 放什么 |
|---|---|---|
| 1 | Needs Attention | Blocked（不管原因）、没看过的 Done、Error |
| 2 | Working | Working |
| 3 | Other | 看过的 Done（DoneSeen）、没有状态的 tab（普通 shell、空闲的 agent）、进程已退出的 tab |

- 三组，顺序固定。【用户定】
- 一个 tab 里有多个 pane 时，状态沿用 tab 图标的汇总规则，取最要紧的那个。【事实】native_tabs.rs 的 tab_shown 调 TabStatus::summary，要紧的程度从高到低是 Blocked、Done、Error、Working、DoneSeen。
- basis 是汇总出来的那个状态，Blocked 带着原因一起比。所以从"等权限"变成"等输入"也算变了，覆盖作废。理由：这是一个新的问题在等你回答。
- Needs Attention 的组标题前面画一只**举起的手**。【用户定】画法照示意页 groups.html 第 2 节那只手，在 shader 里按 SDF 画，和别的图标同一套：12 pt，单色线条，颜色和标题的文字一样。tab 上的状态图标不变，颜色取主题的 status_blocked。
- 出错图标不改，见第 10 节。

## 4. 按文件夹（菜单上叫 By Project）

- 菜单上叫 **By Project**（用户 10-26 定，kelp-10 转达）：组是按往上找到的 .git 定的，同一个仓库里的子目录都归一组，用户看到的是"项目"，不是某一个文件夹。
  - 只改显示的文字。存下的值照旧：state.toml 里写 `group_by = "folder"`，命令名 `group_tabs_by_folder`，代码里是 GroupBy::Folder。老用户升级以后分组方式不丢，降级回去也认得。

- **用哪个目录**：用焦点 pane 报的 cwd，也就是 Pane::cwd，取自 OSC 7，只认本机的。【事实】pane.rs:711；主机不是本机时（ssh 里）返回 None。
  - 不用 working_dir。它要按前台进程查目录，查一次要几次系统调用，而且没有事件告诉你目录什么时候变了。【事实】pane.rs 的 working_dir 依次试前台程序的目录、OSC 7、shell 进程的目录。
  - 还没收到 OSC 7 时，用启动 shell 时给的目录（Pane::launch_cwd）。新 tab、分屏、会话恢复开出来的 pane 都是这样。第一次收到 OSC 7 后就不再用它，哪台主机报的都算：报的是别的主机的目录（ssh 里），归 Other。【kelp-10 10-26 定】
  - 已知限制：shell 一直不发 OSC 7（没装 shell integration 的 bash、fish），tab 会一直挂在启动目录的组下，cd 走了也不换组。以前在这种情况下是一直留在 Other。【kelp-10 10-26 定：接受】
  - 没有启动目录也没有 OSC 7 的 tab，归 Other。
- **项目根**：从 cwd 往上找 .git，目录或文件都算（worktree 和 submodule 的 .git 是文件）。找到了就用那一层，一直找不到就用 cwd 本身。【kelp-10 定】
  - 只在 cwd 的字符串变了时重新算，结果缓存，不放进每帧的路径。
  - 往上找要对每一层 stat 一次。【推断】网络盘（NFS、SMB、autofs）上的 stat 可能卡住几秒，所以放到后台线程算，算完再发回主线程；还没算完时，tab 留在原来的组里。
  - 新 tab 的目录在来源 tab 的项目根下面时（⌘T、Duplicate Tab、右键 New Tab），先沿用来源 tab 的项目根，从第一帧起就和来源 tab 在同一组。不在下面时（拖进来的是别处的目录）不继承，找到以前在 Other：先出现在来源的组里、再跳走，看起来更怪。【kelp-10 10-26 定】
  - 这些先不做，以后再定【用户 10-26 定，kelp-10 转达】：worktree 并进主仓库的组；认 .hg、.svn；路径的符号链接、大小写规范化。
  - 如果家目录本身就是一个 git 仓库（有人用它管理 dotfiles），家目录下所有找不到自己 .git 的目录都会归到 "~"。这符合规则，不另外处理。
- **组标题**：项目根的目录名。重名时加上一级目录，写成 "kelp — hjdm-labs"；加一级还是重名，就再往上加，直到能分开。家目录写 "~"。没有本地目录的组叫 "Other"。
- **组的顺序**：按每组第一个成员在 order 里的位置。【kelp-10 定】Other 总排在最后，这一条是我加的，理由是它不是一个真正的文件夹。
- **多个 pane**：用焦点 pane 的 cwd。焦点换到另一个项目的 pane 时，tab 会换组。【kelp-10 定】这是有意的：tab 跟着用户正在看的那个 pane 走。
- 进程退出的 tab 保留最后一次的 cwd，留在原来的组。

## 5. 状态或目录变了：马上挪，滑过去【用户定】

- 推导出的组一变就挪，指针在侧栏上也挪。tab 在上方时例外，见第 15 节。沿用 tab 拖动让位的滑动：【事实】tab_slide.rs 里是 150 ms，ease-out，从上一帧画的位置滑到新位置。组标题出现和消失用同样的时长淡入淡出。
- 打开 Reduce Motion 时直接到位。【事实】已有 kelp_app_set_reduce_motion。
- 侧栏的滚动位置不动，不为了跟着某个 tab 自动滚动。
  - 活动 tab 换了组、滑出露出来的地方，也不滚过去。【kelp-10 定，10-26】
  - 收起、展开组也一样：收起时活动 tab 那一行照样显示，位置往上挪也不滚。【kelp-10 定，10-26】
  - 换了活动 tab、tab 个数变了、窗口布局变了、开始改名时，照旧把活动 tab（或要改名的 tab）露出来。
- 【事实】做法（tab_slide.rs）：组的列表或者某个 tab 所在的组变了，就从上一帧画的位置滑。还在的组标题跟着滑，新出现的组标题在终点从透明淡入，消失的组标题停在上一帧画的地方淡出。收起、展开组不滑，直接到位。藏在收起的组里的 tab 换了组时直接画在终点，不从零大小的矩形滑出来。滑完以后不再要帧。
- **不加例外**：刚点开的 tab 也是状态一变就马上挪。【用户定】
  - 场景：在 Needs Attention 里点开一个没看过的 Done，点开就算看过了，它变成 DoneSeen、归到 Other，于是马上从指针下面滑走。示意页第 4 节有加和不加例外两种做法的对照。

## 6. 拖动【kelp-10 定】

- **落点**：落在组 G 的第 p 个位置时，在 order 里把 tab 插到 G 的第 p−1 个成员后面；p 是 0 就插到 G 的第 1 个成员前面。G 的成员不算被拖的那个 tab。组内拖、跨组拖、不分组时拖，改的都是同一份 order。
- **跨组**：落点所在的组不是推导出的组时，记一条覆盖（第 2 节）。拖回推导出的那个组时，删掉覆盖，不记"覆盖成原来的组"。
- **拖到收起的组标题上**：这个组的标题高亮，松手就放进这个组，排在组的最后。这一条是我加的。
- **拖动中的空位**：只在落点所在的组里让出一格，别的组不动。指针位置按"没有空位时"的布局换算成落点，所以空位出现以后不会来回跳。
- **系统拖动**（从别的窗口拖 tab 或 pane 进来，或者把拖出去的 tab 拖回来）：落点规则一样，覆盖一样记。覆盖按 tab 记在 Session 里，不分窗口（kelp-10 定）。拖的东西不在侧栏的行里，指针越过一行的中线就算越过这一行。从这个窗口拖出去的 tab 原位收起，不占一行；窗口里只有它一个时画淡、留在原位。指针在两端时侧栏照样自动滚动。

## 7. 折叠

- 点组标题就收起或展开。收起的组标题显示组里最急的那个状态图标和 tab 个数（"最急"的排法和 TabStatus::summary 一样）。【kelp-10 定】展开的组标题只显示个数。
- **当前 tab 在收起的组里时，这一行照样显示**，组里别的 tab 藏起来。【已定（kelp-10，10-26）】理由是用户总能在侧栏上看到自己在哪，终端里显示的内容和侧栏对得上。
- **按状态分组时不自动展开 Needs Attention**。【已定（kelp-10，10-26）】理由：
  - 收起的标题已经显示最急的状态图标和个数。有 tab 卡住时，标题上会出现 Blocked 的状态图标（颜色取主题的 status_blocked），个数也会加一，看得见。
  - Needs Attention 是变化最多的组。用户收起它，就是想先不管；有新 tab 进来就自动展开，等于收不起来。
  - 无障碍方面，标题的 label 带着个数和最急的状态，TabAnnouncer 照样会播报（第 11 节），能找到。
  - 用户点系统通知、用 ⌘ 数字之类的方式选中收起的组里的 tab 时，它成了当前 tab，按上面那条规则会显示出来，不用展开整组。
- 组里的 tab 缩进，组标题按文件夹分组时有文件夹图标。【kelp-10 定，10-26，用户在真窗口里提的】
  - 缩进 16 pt，是折叠箭头一格加间距。tab 的标题对齐到箭头后面的第一样东西：文件夹图标、手或组名。不分组、tab 在上方时不缩进。
  - 只挪标题。行的底色、点击区、右边那一格（状态图标和 ×）、拖动时的空位都占整行，不动。改名框跟着标题。滑动时缩进不丢，系统拖动经过时跟着指针画的 tab 也缩进。
  - 文件夹图标（Icon::Folder，12 pt，text_dim）画在箭头后面，只在按文件夹分组时画，Other 组不画，组名往后挪到 +42。按状态分组不加图标，Needs Attention 照旧是手。
  - 侧栏窄时缩进和图标都不缩小：tab 标题、组名在剩下的宽度里用省略号截断，右边那一格和个数优先。侧栏最窄 160 pt 时，tab 标题剩 102 pt。
- 收起的组不能用键盘展开。【推断】以后无障碍要给标题加一个"按下切换"的动作（kelp-ac 的意见），键盘用户也走那条路。

## 8. 切换入口和菜单【kelp-10 定】

- View 菜单和侧栏的右键菜单（在 tab 上、在组标题上、在空白处都有）各放一个 **Group Tabs** 子菜单，里面三项：**None**、**By Status**、**By Project**，当前用的那项打勾。
- 侧栏的右键菜单里，这个子菜单放在 "Move Tabs to …" 那一段的前面，单独一段。
- tab 在上方时也能用：View 菜单和 tab 条的右键菜单（在 tab 上、在空白处）都有这个子菜单。
- 选择记进 state.toml，全 app 一个设置，所有窗口一起变。不写进配置，也不放进 Settings。

### 侧栏顶上的分组按钮【用户定，kelp-10 10-26 转达】

- 放在侧栏头部下面的节标题那一行（C7a，kelp-10 10-26 定）：
  - 这一行高 28 pt（按钮 24 pt，上下各留 2 pt），左边写 "Tabs"，和组标题同一种字（11 pt 半粗、text_dim），从组标题折叠箭头的位置开始，放不下时用省略号截断，不压到按钮。
  - 分组按钮在这一行的右端，右边留 6 pt，和头部右端的加号对齐。
  - 不分组时这一行也在。不跟着 tab 滚：tab 从它下面开始排，滚上去的行被它挡住，点不到。
  - 按钮以外的地方点了什么也不发生，也不是拖动窗口的区域。拖动排序、系统拖放拖到这一行上，按"放在露出来的第一行之前"处理：没滚动时就是列表的第一个；滚动以后，被滚上去的行照常按越过算，落点在它们后面。
- 头部那一条只剩开关和加号。以前侧栏窄时分组按钮会先被藏起来，用户找不到；现在侧栏最窄 160 pt 时也在。
- 侧栏收起、正在滑动时没有；tab 在上方时没有这一行，也没有这个按钮。
- 图标是"分层的列表"：四根圆头细条，两条顶格、两条缩进，交替排，像分组后的侧栏。12 pt 的框里 y 为 1、4、7、10，粗 1.5；顶格的从 x 0.5 起宽 11，缩进的从 x 3 起宽 8.5。
- 样子和开关、加号一样：悬停出 tab_hover_bg 底色，图标从 text_dim 变 text。按下就弹菜单，菜单开着时指针还在按钮上，底色一直亮着。三个按钮"按下"的样子以后一起做。
- 菜单弹在按钮左下角，三项平铺：None、By Status、By Project，勾现在的那项。选了和右键菜单里的 Group Tabs 走同一条路。ABI 不变。
- tooltip "Group Tabs"。

### kelp.h 要改的地方（kelp-d9 10-26 看过，待 kelp-10 核）

【事实】菜单栏和右键菜单都由 Rust 生成 JSON（kelp_app_menu_spec、POPUP_MENU），菜单项现在只有 kind、id、title、shortcut、enabled，没有子菜单，也没有勾选。

1. 菜单栏 JSON 和 POPUP_MENU JSON 都加一种项：`{"kind": "submenu", "title": "Group Tabs", "items": [<item>…]}`。
   - 子菜单只有一层：items 里不再嵌 submenu，也不放 text_edit。
   - 菜单栏里的 submenu 不带 enabled，按第 4 条的规则算。
   - POPUP_MENU 里的 submenu 带 enabled，由 Rust 算：子项里至少一项能用。
2. POPUP_MENU 的每个 command 项都带 `"checked"`，不能勾的写 false。这个字段一直有，不是可选的。
3. `kelp_app_validate_command` 和 `kelp_window_validate_command` 都加出参 `bool *checked`，放在 title 后面。
   - 总是写入：不能勾的项、不认识的 id 都写 false。
   - Swift 每次都设 `item.state = checked ? .on : .off`。
   - 选这种做法而不是另加一个函数，理由（kelp-d9）：validateMenuItem 每次打开菜单都会逐项调用，窗口那个函数还要锁活动 pane 的内核；分成两个函数，锁的次数就翻倍。第 1 条加了新的 kind，本来就要升 ABI。
4. 子菜单的父项能用的条件：子项里至少一项能用。kelp.h 只写这条规则，AppKit 里怎么做到由 kelp-e2 定。
   - 【实测，kelp-e2，10-26，对没有显示出来的 NSMenu 调 update()】父项只设 submenu 时，AppKit 把它的 action 设成 submenuAction:，不问 validateMenuItem，子项全不能用时父项照样亮着；在 menu 的 delegate 的 menuNeedsUpdate 里手动设 isEnabled，也被自动启用盖掉。先给父项设一个自己的 action 和 target，再设 submenu，action 不会被换掉，update() 时 validateMenuItem 会问到它。
   - 做法（MenuBar.swift）：菜单栏里带子菜单的项挂 MenuTarget.performSubmenu（什么也不做），validateMenuItem 里对每个子项问一次 validate，至少一项能用时父项能用。右键菜单不自动启用，父项照 JSON 的 enabled。
   - 【待验证，手动】挂了自己 action 的父项在真菜单里照常展开子菜单，点父项本身什么也不发生。
5. 分组方式全 app 一份（第 2 节），所以这三个命令归 app 的命令（is_app）。Settings 窗口在最前面时也能用，kelp_app_validate_command 也报 checked。tab 在侧栏和上方时三项都能用。
6. ABI 号由 kelp-d9 管：B1c 用 21，这一支写 22；要是这一支先合进 main，由 kelp-d9 改号。commands.rs 是 kelp-d9 的文件，改完把 diff 发给它看。B1c 改了 menus.rs、context_menu.rs、tests/menus.rs，这一支等 B1c 合进 main 以后再 merge main。

TABS_CHANGED 不用改：它照旧按 order 发，不带组。

## 9. 和"位置"有关的操作都按看到的顺序【用户定】

- ⌘1–8 选看到的第 1–8 个 tab，⌘9 选看到的最后一个。Show Next Tab / Show Previous Tab 按看到的顺序走，到头绕回。
- 关掉当前 tab 后，选中看到的下一个，没有下一个就选上一个。Close Tabs Below 关掉看到的、在它下面的那些 tab。
- 只剩当前 tab 看得到时（其余的组都收起了）关掉它，看到的行里没有下一个也没有上一个，就按 tab 列表的规则选（右边一个，没有就左边一个），可能选中收起的组里藏着的 tab。
- "看到的"指侧栏上画出来的行：收起的组里藏起来的 tab 不算，⌘ 数字和 Show Next Tab 都跳过它们。【已定（kelp-10，10-26）】理由是用户数的是屏幕上的行。代价是藏起来的 tab 只能先展开组，或者点系统通知才能选到。

## 10. 出错图标【用户定：不改】

- 还是实心三角加感叹号，颜色取 status_error。【事实】status_error 默认是主题的 ANSI 红（theme/file.rs:479）。
- 比较过的候选：空心三角，实心八角形加感叹号，圆圈里一个 ×。圆圈里一个 × 先去掉了（kelp-10 10-26），因为指针移到 tab 上时那一格会换成关闭的 ×，两个 × 容易看混。示意页第 3 节还留着这几个候选，和转圈、蓝点、灰点、勾排成一行比较。
- 和 Needs Attention 的手不撞形。

## 11. 无障碍（kelp-ac 的意见，接口以 A2b 草案为准）

- 不嵌套：整个侧栏是一个容器。组标题是不能选的静态文字，和 tab 是兄弟元素，按画出来的顺序排。
- 节标题那一行的 "Tabs" 不单独做 AX 元素，用作 tab 列表这个容器的 label（kelp-ac 定）。
- 组标题的 label 是"组名, 个数 tabs"，例如 "kelp, 4 tabs"；只有一个 tab 时写 "1 tab"（kelp-10 10-26 定）。
- 【待验证】原生控件能不能把组标题标成 heading，让 VoiceOver 的转子按标题跳。
- 换组时不另外播报。换组本来就是状态变了，TabAnnouncer 已经会播报。
- 每个 tab id 对应的 AX 元素保持是同一个对象；顺序变了发 layoutChanged。这些在 A2b 里做。
- Rust 要能回答"侧栏现在按什么顺序画了哪些行，每行的矩形是多少"，包括组标题的文字和矩形。查询函数在 A2b 里定。
- 折叠：
  - 标题加上 expanded/collapsed 状态和一个按下切换的动作；
  - 收起的组里的 tab 从子元素里拿掉，当前 tab 那一行除外（第 7 节）；
  - 收起的标题 label 后面再加最急的状态，例如 "Needs Attention, 3 tabs, Waiting for you"（kelp-ac 10-26）；没有需要提醒的状态时不加这一段：
    - 不写 "collapsed"：展开、收起用 accessibilityExpanded 表示，VoiceOver 自己会读；label 里再写一遍会读两次，展开后还得改 label。
    - 状态那一段用 tab 的 label 里同一句话（TabStatus::tooltip 的第一行），同一个状态在组标题和 tab 上听到的一样，文案只在一处维护。
- tab 在上方时（第 15 节）规则同上，kelp-ac 10-26 核过：
  - 组标签和 tab 是兄弟元素，按画面从左到右排；容器的 label 照样是 "Tabs"。
  - 组标签的 role、label、expanded、按下切换都和侧栏的组标题一样。画面上组名截断时，AX label 照样给完整的组名。
  - 矩形按 Layout.headers 给。滚出可见区的组标签和 tab 按同一个规则报；A2b 里"滚进可见区"的动作组标签也要有。
  - 冻结换组时，Rust 报的顺序就是冻结的那份，和画面一致；重排时发 layoutChanged。
  - 查询结果要带方向（水平或垂直）：【事实】ABI 19 删了 TAB_LAYOUT_CHANGED，Swift 现在不知道 tab 在哪；Swift 要拿方向给容器设 accessibilityOrientation。字段名和格式在 A2b 草案里定。
  - 【待验证】VoiceOver 光标停在 tab 条上时冻不冻结，留到 A2b 实测，现在只按指针算；AppKit 能不能知道 VoiceOver 光标在哪还不清楚。
- 分组按钮（第 8 节）：role 是弹出按钮（AXPopUpButton），label "Group Tabs"，value 是现在的分组方式（例如 "By Status"），按下在按钮的位置弹分组菜单。已加进 A2b 的列表（kelp-ac 10-26）。
  - 【推断，kelp-ac】VoiceOver 会读成 "Group Tabs, By Status, pop-up button"：听得出按下会弹菜单，也不用打开菜单就知道现在怎么分组。普通 button 只读 "Group Tabs, button"。
  - A2b 的查询除了矩形还要给这个按钮现在的值；AX 的按下动作走 Session::open_group_menu。这两处写在 A2b 草案里。

## 12. 已定的事

- 用户 10-26：三组按状态；三种分组方式；状态变了马上挪，刚点开的 tab 也不例外；组可以折叠；可以跨组拖；⌘ 数字等按看到的顺序；Needs Attention 用举起的手；出错图标不改。
- kelp-10 10-26：数据结构（第 2 节）；第 7 节的"当前 tab 那一行照样显示"和"不自动展开"；第 9 节的"跳过藏起来的 tab"；第 8 节菜单和 kelp.h 的方向（kelp.h 那段注释写好后再逐字核一次；父项怎么设灰由 kelp-e2 在 xctest 里用 NSMenu.update() 验证，结论回写到第 8 节）。

## 13. 改动范围【推断，动手时再细分】

- appcore：
  - group_by、overrides、collapsed，推导函数，看到的顺序，落点规则；
  - 项目根的查找和缓存（放后台线程）；
  - 命令表加 3 个命令，加上子菜单和勾选；
  - ⌘ 数字等命令改成按看到的顺序；
  - state.toml 加一个字段。
- tabbar 布局：侧栏的行不再等高，要能放组标题；tab_rects 和命中测试跟着改。
- render：画组标题、手的图标（SDF）和收起的样子；tab_slide 的排法（Arrangement）加上分组，换组时滑过去。
- kelp.h 和 Swift：第 8 节的子菜单和勾选（kelp-d9、kelp-e2）。
- 文案（都归 Rust）：Group Tabs、None、By Status、By Project、Needs Attention、Working、Other、Tabs。

示意页：kelp-board/groups.html（不进仓库）。

## 14. 每次 paint 的开销【事实，kelp-9c 10-26 量；结论 kelp-10 定】

结论：不缓存分组结果。分组每次 paint 多花 28–47 µs，比整次 paint 在轮与轮之间的波动（约 ±100 µs）还小；而缓存要在状态、cwd、项目根、tab 列表、分组方式、覆盖记录任何一样变了时作废，漏一处就显示错组。tab 多到几百个时，按下面的表重新量。

测法：
- release 构建，离屏、单线程，左侧侧栏，窗口 1200×900 @2x。
- tab 三分之一 Working、三分之一 Blocked、三分之一空闲；按文件夹分组时有 10 个文件夹。
- 每种配置先预热 50 帧，再跑 steady 500 次（只 redraw，tab 栏的 key 不变）和 rebuild 300 次（强制重建 tab 栏）。
- 在推导组、组标题、sidebar_rows 和读 HOME 这四处进出各取一次时间，用的是线程 CPU 时间。墙钟时间每种配置都是 8.1–8.4 ms，看不出差别（离屏在等帧节拍），不用。
- 每种配置 3 轮，轮间放开共享锁。每轮取中位数，表里是 3 轮的中位数。跑时 loadavg 8.1–15.6，内存空闲 34–43%。

steady，每次 paint（µs）：

| 配置 | 推导组 | 组标题（含 HOME） | 其中 HOME | sidebar_rows（2 次） | 合计 |
|---|---|---|---|---|---|
| 50 个 tab，按状态 | 19.6 | 4.2 | 1.3 | 3.8 | ≈28 |
| 50 个 tab，按文件夹 | 32.2 | 10.5 | 1.3 | 4.3 | ≈47 |
| 20 个 tab，按状态 | 9.5 | 3.0 | 1.4 | 2.1 | ≈15 |
| 20 个 tab，按文件夹 | 19.1 | 8.8 | 1.3 | 2.2 | ≈30 |
| 不分组（20 或 50 个） | 0.1 | 0.03 | 0 | 0.1 | ≈0.3 |

- rebuild 时 sidebar_rows 每次 paint 调 4 次。50 个 tab 时合计：按状态约 27 µs，按文件夹约 40 µs。
- 整次 paint 的线程 CPU（3 轮中位数）：
  - 50 个 tab：不分组 441、按状态 389、按文件夹 473 µs；
  - 20 个 tab：不分组 387、按状态 386、按文件夹 402 µs。
- 【推断】50 个 tab、按文件夹、连续输出时每秒 120 帧，约 5.6 ms/s，不到一个核的 1%。空闲时不 paint，是 0。

## 15. tab 在上方时【用户 10-26 定方案 A，细节 kelp-10 定】

- 每组前面一个组标签，和 tab 一样高：
  - 左右各留 10 pt，里面依次是文件夹图标（按 Project 分组时，Other 没有）或举起的手（Needs Attention）、组名；
  - 收起时靠右再加个数和组里最急的状态图标；展开时没有个数；
  - 字和侧栏的组标题一样（11 pt，组名半粗，text_dim）；
  - 宽度按内容量，夹在 40–160 pt；放不下时组名用省略号截断，图标和个数照画。
  - 没有折叠箭头。展开、收起靠点组标签；无障碍用 accessibilityExpanded（第 11 节）。
- 第二组起组标签前面空 8 pt。
- tab 宽度：减掉组标签和组间距以后，剩下的平分给看得见的 tab，夹在 72–240 pt。放不下时整排横向滚动，组标签跟着滚。
- 收起和侧栏共用同一份状态（按组存在窗口上），换 tab 位置时不变。当前 tab 在收起的组里时照样显示在组标签后面（第 7 节）。
- 组标签的宽度在画帧前量好，存在窗口上；点击、悬停、滚动都按这一份算，和画出来的一致。
- 拖动排序、跨组拖、拖到收起的组标签上、系统拖放都和侧栏一样（第 6 节），落点沿 x 算。
- tab 条上不放分组按钮（横向空间紧），入口是 View 菜单和 tab 条的右键菜单。
- 按状态分组时，指针停在 tab 条上先不换组【kelp-10 定】：
  - 指针在 tab 条里、窗口在前台时冻结组的成员，状态图标和组标签上最急的状态照常更新；指针离开 tab 条、离开窗口，或者窗口失焦时，按新状态重排，滑过去。不设上限。
  - 拖动中冻结：栏里拖、系统拖动（所有窗口）都算，拖完解冻。拖到别的组松手，冻结中也马上进那个组。
  - 键盘切 tab 不延迟，按冻结的那份顺序走。新开的 tab 马上放进它的组，之后也冻结在那里。
  - 按 Project 分组不冻结。tab 在侧栏时不冻结。
  - 【事实】做法：冻结开始时按上一帧画出来的组记下每个 tab 的组（`View::held_groups`），之后推导组时先查这一份；不该冻结时清掉。指针移动、离开窗口、松开鼠标、系统拖动结束时，冻结着又不该再冻结的窗口要一帧，画帧前重排；失焦本来就重画。

