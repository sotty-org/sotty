# 终端通知、进度转圈、7501 标题和响铃：方案

状态：定稿（2026-10-26），sotty-10 已核。用户 10-26 对 Q1–Q7 的回复由 sotty-10 转达，原话："不弹，先不加开关，进度先只转圈，可以加响铃提醒，用个喇叭图标，剩下的按建议"。基于 main 6ce45d33（ABI 25）。sotty-9c。

## 0. 结论

这批做 5 件事：
1. OSC 7501 根记录里的 title 当 tab 标题；
2. OSC 9;4 → tab 上转圈；
3. OSC 9、777、99 → 系统通知；
4. OSC 99 的解析和查询回复；
5. 后台 pane 响铃（BEL）→ tab 上标一个喇叭（§11，用户 10-26 新加，11-13 撤掉）。

- grok 不用特判。它在 Sotty 里走 OSC 7501，已有的 agent 状态图标和 agent 通知会接住它。
- 通知用新的效果 `SOTTY_EFFECT_TERM_NOTIFY`，不改 `AGENT_NOTIFY`。原因：`AGENT_NOTIFY` 的数据直接放在 `sotty_effect_s` 的 union 里，union 32 字节已经占满；加正文就得撑大 union，所有效果的布局都会跟着变。Swift 复用 `AgentNotifications`：权限、点击切 tab、清通知都是现成的。
- 响铃不加效果，只在 TABS_CHANGED 的 JSON 里多一个 status 取值（§11.5）。
- 估计：代码约 820 行，测试约 760 行，分 4 个分支（§8）。

## 1. 现状（2026-10-26 在 main b9b2d71c 上读代码确认，6ce45d33 没改到这些文件）

- 【事实】sotty-vt：
  - OSC 9、777 已经解析成 `TermEvent::Notify`，9;4 解析成 `TermEvent::Progress`（`terminal/osc.rs`）。
  - 收到过 7501 以后忽略 9;4，RIS 以后恢复（`status_seen`）。
  - `9;4;1;<pr>` 的 pr 解不出（比如 `-1`）或者没带时，给的是 `Set(0)`（`osc.rs` 的 `osc_9`）。
  - OSC 9 除了 9;4 都当通知，所以 `9;9;<cwd>` 这类子命令会弹出一条正文是 "9;/path" 的通知。
  - OSC 99 没有解析；`NotifySource::Osc99` 定义了，但没有地方产生它。
  - 写这份文档时每个 BEL（0x07）都 push 一个 `TermEvent::Bell`，不合并。10-27 起同一次 advance 里连着的 BEL 只 push 一个（`State::bell`，见 §11.4）。
- 【事实】appcore 的 `handle_core_events` 不处理 Notify、Progress、Bell，都落到 `other => debug!("{id:?}: {other:?}")`（`session/events.rs:49`）。b9b2d71c 以后 `TermEvent` 的 Debug 只打字节数（Notify 打 title、body 的字节数，Bell 打 "Bell"），不再漏正文；但每个 BEL 都会记一行 debug 日志，要显式处理。
- 【事实】sotty-agents：`OscOutcome` 只有 state、agent、detail；detail 只取 msg，不再拿 title 顶替（10-26 已合）。title 还没有地方用。
- 【事实】agent 通知的规则在 `attention.rs`：
  - Sotty 在后台、pane 不在眼前、新变成 Blocked 或 Done 时才发；
  - 通知过一次以后，要等用户看过这个 pane 才会再发；
  - Swift 用 `agent-<tab>` 当 identifier，同一个 tab 的新通知替换旧的；
  - Sotty 在前台时一律不显示（`willPresent` 返回 `[]`）；
  - 通知里不放终端内容。
- 【事实】"看过"：`mark_active_seen`（`session/tabs.rs`）在窗口是 key window 时，把活动 tab 里画出来的 pane 标成看过。切 tab、窗口拿到焦点、布局变了露出 pane 时都会调。
- 【事实，读 grok 1.0.70 二进制里的文字，没运行】grok 的 `[ui.notifications]` 文档写着：
  - 不认识的终端，通知用 BEL，进度条一栏是 "No"；
  - `program_status = "auto"` 时，对不认识的终端在启动时发 `7501;?`，有回答才报，报文是 `app=grok-build`、带 `title`；
  - 退出时发 `9;4;0;0` 和 `7501;state=clear`。
  - 【推断】所以默认配置下，grok 在 Sotty 里不发 9;4，也不发 OSC 9；状态图标和通知都靠 7501。要用户手动验证（§9 第 1 步）。

## 2. 7501 的 title 当 tab 标题

协议（Program Status Protocol 的公开规范）：
- 根记录的 title "normally the window title"；
- 每条报告整条替换记录，没带的键在记录里就没有了；
- 想带 title 的程序每条都要带。

规则：
- pane 加一个 `status_title: Option<String>`。tab 标题的优先级：
  1. 用户起的名字；
  2. **7501 根记录的 title**（新加）；
  3. 程序用 OSC 0/2 设的标题；
  4. 后备标题；
  5. 默认标题。
- 什么时候更新：
  - 根记录 Set 时：带 title 就设成它，没带就清掉（协议规定整条替换）。
  - 根记录被删（`Cleared`、`Removed { id: "" }`）、OSC 133;A、子进程退出时：清掉。done 和 error 记录在提示符回来以后还会留着（规范要求），但程序已经结束了，再显示它的标题就过时了。
- 子记录（grok 的 session、subagent）的 title 不用，以后做任务树时再说。
- 清理：sotty-vt 已经拒收带控制字符的 title、去掉了 bidi 字符，最长 192 字节。appcore 再过一遍 `tabbar::display_title`，和 OSC 0/2 的标题走同一套。
- sotty-agents：`OscOutcome` 加一个 `title` 字段。detail 照旧只取 msg。
- Claude：【事实】2026-10-20 录到的 Claude 7501 报文里没有 title（`docs/research/recordings-2026-10-20.md`），Claude 的 tab 标题照旧来自 OSC 0/2，这次不受影响。【推断】以后 Claude 带了 title，按规范就是会话标题，显示它不比现在差。
- grok：【推断】它的 OSC 0/2 标题里带转圈字符、"Action Required" 和 "grok"，7501 的 title 是会话名。有 7501 时显示会话名，不用按 grok 的格式解析标题。

## 3. OSC 9;4 → tab 上转圈（Q3、Q5：只转圈，不显示百分比，暂停不单独用图标）

- pane 加一个 `progress: Option<ProgressState>`：收到 Progress 时更新，`Clear` 时清掉。
- 只有这个 pane 没有 agent 状态（`agent.status(now)` 是 None）时才用 9;4。有 agent 状态时，不管来自 hook、7501 还是进程探测，都以 agent 为准。

  | 9;4 | tab 上 |
  |---|---|
  | `1;<0-100>`、`3` | Working（转圈），不显示百分比 |
  | `1` 没有百分比或百分比不合法（grok 的 `1;-1`） | 同上 |
  | `2` | Error |
  | `4`（暂停） | Working（用户定：不单独用图标） |
  | `0` | 没有状态 |

- 什么时候清掉：`0`；OSC 133;A；子进程退出；RIS。
  - 不设"多久没有新报告就收起"：协议没说要定时重发，只发一次 `3` 的程序会被误收。
  - 代价：程序崩了、又没回到提示符时，转圈会一直挂着，回到提示符或者 pane 退出时清掉。
- 9;4 来的状态不进 `attention`：
  - Working 和 Error 本来就不发通知；
  - 角标只数 Blocked 和 Done，9;4 不会让 Dock 角标加一，也不会跳一下。
- 和 7501 同时有时：维持 sotty-vt 现在的做法，收到过任何 7501 报告以后忽略 9;4，直到 RIS（规范写的是 SHOULD）。appcore 再加一层：有 agent 状态时不看 progress。
- sotty-vt 要改的：`1` 带的百分比解不出或者没带时，发 `Indeterminate`，不发 `Set(0)`。只影响 sotty-vt 自己的测试，`ProgressState` 的类型不变。

## 4. 通知：弹不弹

### 4.1 来源和内容

- OSC 9：没有标题，正文就是载荷。
- OSC 777：`777;notify;<title>;<body>`。
- OSC 99：子集见 §5。
- 发给 Swift 的字段：
  - `title`：程序给了标题就用它（OSC 99 只给了 body 时 body 就是标题，§5）；没给就用 tab 标题。tab 标题不会是空的，最后落到 pane 的默认标题；
  - `subtitle`：程序给了标题时放 tab 标题，好让人知道是哪个 tab；没给时是空的；
  - `body`：正文。标题、正文都是空的就不发。
- 【推断】和 agent 通知不同，这类通知要放程序给的文字，不放就没有用。锁屏上露不露内容由系统的"显示预览"设置管，这里不碰。

### 4.2 弹不弹（Q1：Sotty 在前台时不弹；Q2：不加单独的开关）

按下面的顺序检查，碰到一条就丢掉：
1. **用户正看着这个 pane**：有焦点的窗口、活动 tab、画出来的 pane。和 `sync_attention` 的 `visible` 是同一个判断，放大时被藏起来的 pane 算没在看。
2. **Sotty 在前台**：一律不弹，发通知的 pane 在别的 tab 也不弹（用户定）。Swift 的 `willPresent` 不用改。
3. **和 agent 通知去重**：
   - 这个 tab 有用户还没看到的 `AGENT_NOTIFY`（发过 Blocked 或 Done 的通知，之后用户还没看过发通知的 pane），丢掉，同一批里刚发的也算。两种通知共用一条横幅，终端通知会把还没看的 agent 通知替换掉（用户 10-27 定）。用户看过以后，这个 tab 的终端通知照常发；
   - 这个 pane 在最近 **10 秒**内发过 `AGENT_NOTIFY`，也丢掉；
   - 反过来，agent 通知永远不因为终端通知被丢掉：它有状态语义，还会带出跳一下。
   - 【推断】按 grok 的文档，它可以同时报 7501 的 done 和 OSC 9 的 "turn_complete"，这两条一般在同一批里，或者前后一两秒。
4. **限频**，见 4.3。

- 点通知只切到发通知的 tab，不切到 tab 里发通知的那个 pane：和 agent 通知一样按 tab 走，分屏时焦点 pane 不变。
- 不加开关：系统设置里可以整个关掉 Sotty 的通知；有人要单独关再加（用户定）。
- 不学 agent 的"通知过一次，要等用户看过才再发"：
  - 终端通知没有状态，一个程序可能接连报几件不同的事，防刷屏靠限频；
  - 同一个 tab 只占一条横幅：identifier 和 agent 通知共用 `agent-<tab>`，新的替换旧的（还没看的 agent 通知不会被终端通知替换，见上面第 3 条）；
  - 代价是 OSC 99 里不同 `i` 的两条通知，同在一个 tab 时也会互相替换（§5）。

### 4.3 限频（Q7：先按估的数用，没有实测）

- 同一个 pane：两条之间至少隔 **5 秒**；
- 同一个 pane、标题和正文都一样的：**60 秒**内只发一次；
- 全 app 令牌桶：最多连发 **5 条**，之后每 **12 秒**补 1 条，长时间平均每分钟不超过 5 条。
- 时间按 `Instant` 算。【事实】Rust 的 `Instant` 在 macOS 上取的时钟在系统睡眠时不走（std 文档）。【推断】睡眠前开始的间隔、60 秒窗口、令牌桶都会顺延睡眠那段时间；影响只是醒来后少发几条，不改。
- 超了直接丢掉，不排队：排队要加定时器，而一个 tab 只显示最新的一条，排队的意义不大。debug 日志只记丢了几条，不记内容。
- agent 通知不受这几条限制：它已经有"看过才再发"的规则。

### 4.4 文字清理（两层）

1. sotty-vt：`clean_text` 去掉 C0、C1、DEL 和 bidi 控制字符，截到 4096 字节。OSC 99 的 base64 解码以后也走它。
   - 顺手改一处：通知文字里的 `\t`、`\n`、`\r` 换成空格，不直接删掉，不然两行字会粘在一起。标题的处理不变。
   - 【读源码】OSC 9、777 的原文里到不了这几个字符：解析器在 OSC 字符串里直接丢掉 C0，`9;a\nb` 到 sotty-vt 时已经是 `ab`。换空格只对 OSC 99 base64 解出来的文字起作用。
2. appcore：
   - 标题用 `sanitize::clean(…, 120)`：去掉看不见的字符（零宽、Cf 类），限制叠加的组合字符，超长截断加 "…"；
   - 正文用和 `detail_for_display` 同样的办法：连续的空白压成一个空格，再按 `clean` 截到 **512** 个字符；
   - 清理完是空的，就当没有。
- 日志：
  - `WindowEffect::TermNotify` 的 Debug 只打出各字段的字节数（同 `SettingsFailed`）；
  - `handle_core_events` 显式处理 Notify、Progress 和 Bell，不再落到兜底的 `debug!`：内容已经不会漏了（b9b2d71c），但狂响铃时每个 BEL 一行日志。

### 4.5 OSC 9 的子命令

- `9;<n>;…`，n 是 1 到 12 的整数（9;4 照旧当进度）：这一段编号是 OSC 9 的子命令（设目录、跳转之类），不当通知，忽略。
- 【推断】代价：正文正好以 "1;" 到 "12;" 开头的 OSC 9 通知会被吞掉，比如 `9;10;tests passed`。很少见。

## 5. OSC 99 支持哪些（协议只看它的公开文档 desktop-notifications）

做：
- `i`（编号）：只收 `[A-Za-z0-9_+.-]`，最长 64 字节。不合法的整条丢掉，因为它会原样回显在查询回复里。
- `d`（分段）：
  - `d=0` 表示后面还有，同一个 `i` 的 title、body 各自拼起来，到 `d=1`（缺省值）才发出；
  - 没有 `i` 的分段按"空 id"处理，同时只挂一条。
- `e=1`（base64）：
  - 每一段单独解码。分段可能是"先切后编码"，每段都带 padding；也可能是"先编码后切"，中间那些段不带 padding；
  - 所以长度不是 4 的倍数的尾巴留给下一段，最后一段缺 padding 就补上；
  - 解不开或者解出来不是 UTF-8 的，丢掉这一条通知。
- `p=title`、`p=body`（缺省是 title）。只有 body、没有 title 时，按规范把 body 当标题，这一步放在 appcore 做。
- `p=?`（查询）：回复 `OSC 99;i=<id>:p=?;a=focus:o=unfocused:p=?,title,body:s=system,silent ST`。
  - 终止符和查询用的一样，紧跟在后面的 DA1 照常回答（和 7501 的查询同样处理）。
  - 回复里的键都是实话：`a=focus` 点通知会切到那个 tab；`o=unfocused` 只在用户没看着的时候弹；`s=system,silent` 是规范要求至少报的两个。
  - 不报 `c`、`u`、`w`：不支持关闭回报、紧急程度、自动关闭时间。
- `s=silent`（Q6：做）：这条通知不出声；其他值一律用系统声音。约 10 行。sotty.h 的 `sotty_term_notify_s` 因此多一个 `silent` 字段（§6）。

不做，只解析不报错：
- `a`：只认 `focus`。`report` 不回报点击，因为规范说没要求回报时不能回。
- `o`：都按 §4.2 的规则走，`always` 也不会在 Sotty 前台时弹。
- `u`、`w`、`t`、`f`、`n`、`g`、`c`：忽略。

不做，整条忽略（规范：不认识的载荷类型要忽略）：
- `p=close`、`p=alive`、`p=icon`、`p=buttons`，以及不认识的 `p` 值。

其他：
- 不认识的键：跳过这个键，不影响整条（规范要求）。
- 上限：
  - title、body 各最多 4096 字节（同 `MAX_NOTIFY`），超了整条丢掉；之后同一个 `i` 的分段照样收下来、照样丢，到 `d=1` 为止；
  - 同时挂着的未完成分段最多 8 个 `i`，超了丢最早的；
  - RIS 清空。
- 限制：同一个 tab 里不同 `i` 的通知会互相替换（§4.2）。按协议不同 `i` 各是各的；以后做 `close` 和按钮时，identifier 再改成按 `(tab, i)`。

sotty-vt 发出的还是现成的 `TermEvent::Notify`，`source: Osc99`。`TermEvent::Notify` 要多带一个 `silent: bool`（sotty-core 改一个字段，OSC 9、777 恒为 false）。

## 6. 要改 sotty.h 的地方

1. 加一个效果 `SOTTY_EFFECT_TERM_NOTIFY`（号码 sotty-d9 定），不动现有的：

```c
/* 窗口：终端里的程序要发一条系统通知（OSC 9、777、99）。data.term_notify 是指针，指的结构和
 * 字符串只在这次回调期间有效。弹不弹已经由 Rust 判断过（Sotty 在后台、pane 不在眼前、没和 agent
 * 通知重复、没超限频），Swift 收到就发，不再判断；也不跟 REQUEST_ATTENTION。
 * identifier 和 AGENT_NOTIFY 共用 "agent-<tab>"：同一个 tab 只占一条，新的替换旧的。
 * 点通知和 AGENT_NOTIFY 一样：把 app 带到前面，调 sotty_tab_select(win, tab)。 */
SOTTY_EFFECT_TERM_NOTIFY = <下一个空号>,

/* sotty_term_notify_s */
typedef struct {
    uint64_t tab;           /* 同 TABS_CHANGED 的 id */
    sotty_string_s title;    /* 已清理，不会是空的 */
    sotty_string_s subtitle; /* 程序给了标题时是 tab 标题，否则为空 */
    sotty_string_s body;     /* 已清理，可能为空 */
    bool silent;            /* true：不出声（OSC 99 的 s=silent） */
} sotty_term_notify_s;       /* 都是程序给的文字或 tab 标题，不要写进日志 */
```

   - union 里只加一个指针成员 `const sotty_term_notify_s *term_notify`，`sotty_effect_s` 的大小不变（同 `tab_drag`）。
   - `SOTTY_ABI_VERSION` 加 1。
   - Swift：`AgentNotifications.post` 改成收一个通用的 notice（title、subtitle、body、tab、silent）；agent 的两种 kind 照旧生成固定的正文；权限、identifier、点击、清通知都不动。silent 时 `UNMutableNotificationContent.sound` 设成 nil。
2. TABS_CHANGED 的 JSON：status 多一个取值 `"bell"`，tooltip 是 "Bell rang"（§11.5）。只改注释，JSON 的布局不变。旧的 Swift 把不认识的 status 当 null，照样能把 tooltip 接进 VoiceOver 的 label。ABI 号加不加由 sotty-d9 定（sotty-10 10-26）。

## 7. appcore 里怎么接

- `handle_core_events`：
  - `Notify`：清理完放进 `Session.pending_term_notices`，记下是哪个 pane；
  - `Progress`：写进 `pane.progress`，再调 `pane_agent_changed` 重画 tab 状态；
  - `Bell`：见 §11；
  - `ProgramStatus`：多做一步，按 §2 更新 `status_title`；
  - `PromptStart` 和子进程退出：多清 `progress`、`status_title`。
- `sync_attention`（每批事件以后已经在调）：
  - 先照旧做 agent 的部分，记下这一批发了 `AGENT_NOTIFY` 的 tab，并更新每个 pane 最近一次 agent 通知的时间；
  - 再把 `pending_term_notices` 交给新的纯逻辑模块 `term_notice.rs`（和 `attention.rs` 同样的写法：不碰窗口和时钟，时间由调用方传进来）；
  - 它按 §4.2、§4.3 返回要发的通知，Session 把每一条变成 `WindowEffect::TermNotify`。
- `Pane::tab_status`：agent 状态是 None 时，按 §3 的表看 `progress`。响铃不进 `Pane::tab_status`（§11.3）。

## 8. 分工、顺序和估计

sotty-10 10-26 定：A 改派给 sotty-d9（原来是 sotty-7e），B 是 sotty-d9，C、D 是 sotty-9c。

| 分支 | 谁 | 内容 | 代码 / 测试（行，估计） | 依赖 |
|---|---|---|---|---|
| A vt | sotty-d9 | OSC 99 子集（分段、base64、查询回复、`s=silent`）；9;1–12 不当通知；`9;4;1` 没有或不合法的百分比给 Indeterminate；通知里的空白换成空格；RIS 时发 `Progress(Clear)`、清掉没收完的分段；sotty-core 的 `Notify` 加 `silent` | 260 / 230 | 无 |
| B 标题和转圈 | sotty-d9 | `OscOutcome.title`；pane 的 `status_title`、`progress`；`tab_status` 合并；提示符和退出时清掉；Notify、Progress、Bell 不再落到 debug 那一行（Bell 先显式忽略，D 再接） | 120 / 160 | 无（ABI 不变） |
| C 通知 | sotty-9c | 先和 sotty-d9 定 sotty.h 的 `TERM_NOTIFY`；`term_notice.rs`；Session 接线；host 的效果和 Debug；ffi 映射；Swift 的 `AgentNotifications` 改成通用的、`TerminalWindowController` 加一个 case；文档 | 340 / 280 | B 合进来以后开（都改 `events.rs` 和 `sync_attention` 附近）；OSC 99 的通知等 A 合进来以后自然就有了 |
| D 响铃 | sotty-9c（`Icon::Speaker` 也是，开工前告诉 sotty-b1） | §11 全部：pane 的 `bell`、标和清、tab 上合并显示、TABS_CHANGED 的 `"bell"`；sotty-render 的 `Icon::Speaker`；sotty.h 的注释 | 100 / 90 | B 合进来以后开（同样改 `events.rs`、tab 状态合并）；图标可以先做 |

- 顺序（sotty-10 定）：sotty-d9 先做 B，再做 A；B 合进来以后 sotty-9c 开 C，再开 D。
- 合计代码约 820 行，测试约 760 行。sotty.h 的号码由 sotty-d9 管，C 开工前先和它对一次；sotty.h 的草案由 sotty-d9 出，sotty-10 核。

## 9. 测试计划

自动测试（不弹真实通知：Swift 用 `AgentNotifications` 现成的测试缝，`inApp` 为 false 时什么也不做）：
- A（sotty-vt）：
  - 99 单条 title；title 加 body 分 3 段（`d=0`）；
  - `e=1` 两种分段方式（每段都带 padding；中间的段不带 padding）；
  - 没有 `i` 的分段；不合法的 `i` 整条丢掉；
  - 不认识的 `p` 忽略，不认识的键跳过；
  - 超长整条丢掉，之后的分段也丢；挂着的分段超过 8 个时淘汰最早的；RIS 清空；
  - `p=?` 回复：两种终止符各一次，回显 `i`，后面跟的 DA1 照常回答；
  - `s=silent` 带出 `silent: true`，别的值和没带都是 false；
  - `9;9;/tmp` 不产生 Notify；`9;4;1;-1` 和 `9;4;1` 都给 Indeterminate；OSC 99 base64 正文里的 `\n` 变成空格（OSC 9 的原文到不了 `\n`，见 §4.4）；RIS 时发出 `Progress(Clear)`。
- B（appcore）：
  - 7501 title 盖过 OSC 0/2 的标题，记录清掉、133;A、子进程退出时恢复；Rename 起的名字始终在最前面；
  - 根记录 Set 时没带 title，标题就清掉；子记录的 title 不用；
  - 9;4 各状态到 tab 状态的映射（暂停是 Working）；有 agent 状态时不看 9;4；
  - 9;4 不改角标，不发 `AGENT_NOTIFY`；
  - Notify、Progress、Bell 不再进 debug 日志。
- C：
  - `term_notice` 纯逻辑：正看着时不发；Sotty 在前台时不发（pane 在别的 tab 也不发）；有还没看到的 agent 通知的 tab 不发（同一批刚发的也算）；10 秒内有过 agent 通知不发，过了 10 秒发；同 pane 5 秒；相同内容 60 秒；令牌桶连发 5 条以后要等 12 秒；空的不发；标题和副标题的来源；silent 原样带过去。
  - Session 级：后台 pane 收到 OSC 9，产生 `TermNotify`；Debug 里没有正文。
  - ffi：`constants_match_the_header`；效果映射（`Seen` 收到 term_notify 的三个字符串和 silent）。
  - Swift：`TERM_NOTIFY` 交给 `AgentNotifications`，用假的 `add` 看到 title、subtitle、body、identifier、silent 时没有声音；点击切 tab。
- D：见 §11.7。
- 变异，各分支自己做，至少这些：
  - 去掉"正看着不发"；去掉"Sotty 在前台不发"；把 10 秒去重的方向弄反；令牌桶不扣数；
  - Debug 打出正文；Swift 把 subtitle 和 body 对调；silent 不传；
  - `status_title` 的优先级放到 Rename 前面；
  - `e=1` 不处理不带 padding 的中间段；查询回复不带 `i`。

手动验证（攒成一批交给用户；不用改系统设置，不用动用户自己的配置文件）：
1. **现在就能做，不用等代码**：在 Sotty 里新开一个 tab，运行 grok 1.0.70，看 tab 上有没有 agent 状态图标。
   - 有：7501 已经通了；
   - 没有：把 grok 版本和 Sotty 的 commit 告诉 orchestrator，再查是不是我们的查询回复 grok 认不出。【待验证】
2. 做完以后：
   - grok 的 tab 标题显示会话名，没有转圈字符和 "grok"；退出 grok 以后，标题回到目录名或程序名。
   - 在一个 tab 里运行 `sleep 5; printf '\e]9;Build finished\a'`，马上切到别的 app：
     - 弹出 "Build finished"，副标题为空，标题是 tab 标题；点通知回到那个 tab；
     - 不切走、只切到 Sotty 的另一个 tab 时不弹。
   - `printf '\e]777;notify;Tests;All passed\a'`（同样先切走）：标题是 "Tests"，副标题是 tab 标题。
   - `printf '\e]99;i=a:d=0;Hello\e\\'; printf '\e]99;i=a:p=body;World\e\\'`（先切走）：标题是 "Hello"，正文是 "World"。加 `:s=silent` 再发一次：没有声音。
   - `sleep 3; for i in $(seq 50); do printf '\e]9;n%d\a' $i; done`，切走：通知中心里这个 tab 只有一条；一分钟内看到的替换不超过 5 次。
   - `printf '\e]9;4;3\a'`：tab 上转圈；`printf '\e]9;4;0\a'`：转圈消失；转圈时按回车回到提示符，转圈也消失。
   - 响铃：见 §11.7。

## 10. 用户定的（10-26，sotty-10 转达）

| | 问题 | 定的 |
|---|---|---|
| Q1 | Sotty 在前台、发通知的 pane 不在眼前时要不要弹 | 不弹（§4.2） |
| Q2 | 要不要单独的开关 | 先不加（§4.2） |
| Q3 | 9;4 显示百分比吗 | 只转圈（§3） |
| Q4 | 后台 pane 响铃要不要提醒 | 要：tab 上标一个喇叭，不弹系统通知（§11） |
| Q5 | 9;4 的暂停要不要单独的图标 | 不要，按 Working（§3） |
| Q6 | OSC 99 的 `s=silent` | 做（§5） |
| Q7 | 限频和去重的数 | 先按估的用（§4.3、§4.2） |

## 11. 响铃（BEL）：tab 上标一个喇叭（Q4，用户 10-26 定；11-13 撤掉）

**2026-11-13 起不标了**：用户看了侧栏的状态图标以后定，"那没有这个状态我们就不需要 icon 了"。响铃事件到了什么也不做（不标、不重画、不记日志），tab 照常显示它的状态；TABS_CHANGED 不再发 `"bell"`，手机协议里的 `bell` 留着，只为能解码旧版 Mac 发来的。下面是当时的方案，留作记录。

### 11.1 什么时候标

- pane 收到 BEL（`TermEvent::Bell`），而用户**没在看**这个 pane 时，标上：`pane.bell = true`。
- "在看"和 §4.2 第 1 条、`mark_active_seen` 是同一个判断：窗口是 key window、是活动 tab、pane 画出来了（放大时被藏起来的 pane 算没在看）。
  - Sotty 在后台时没有 key window，所以哪个 pane 响铃都标。窗口露在别的 app 后面时，用户能看到喇叭；切回 Sotty，正看着的那个 pane 马上清掉。
  - 正看着的 pane 响铃：什么也不做，不标，不重画（用户定）。有没有声音、闪不闪屏，这次不做。
- 不弹系统通知，不跳 Dock，不进角标（用户定：只在 tab 上标）。

### 11.2 什么时候清

- 用户看到这个 pane：挂在 `mark_active_seen` 上，和 done 变成"看过"同一个时机（切到这个 tab、窗口拿到焦点、布局变了露出这个 pane）。
- pane 关掉时跟着没了。
- 程序退出、回到提示符、RIS 都**不清**：用户还没看到。

### 11.3 和别的状态同时有时显示哪个

tab 上只画一个状态图标，按下面的顺序取第一个（sotty-10 10-26 定）：
1. Blocked（等用户）
2. Done（没看过）
3. Error
4. **响铃**
5. Working（转圈）
6. Done（看过的淡勾）
7. 没有图标

理由：
- 前三个本身就在说"来看看"，意思比响铃更具体，Blocked 和 Done 还会发系统通知；
- 响铃排在转圈前面：转圈是常态，响铃是新发生的事。看过以后喇叭消失，转圈回来。
- 一个 tab 有多个 pane 时，响铃按"有没有一个 pane 响过、没看过"算，状态按现有的 `TabStatus::summary` 算，再按上面的顺序比。

响铃**不进** `Pane::tab_status`，只在画 tab 和发 TABS_CHANGED 时合并进来。所以：
- 按状态分组时，响铃不会让 tab 换组（不进 Needs Attention）：shell 里补全失败之类的响铃很常见，不该让 tab 跳来跳去；
- 组标签上"最急的状态"不算响铃；
- 角标、agent 通知、`attention` 都不受影响。

### 11.4 限频

- 只在"没标 → 标上"的那一下重画一次。之后同一个 pane 再响，`pane.bell` 已经是 true，不重画，也不发 TABS_CHANGED（它本来就是变了才发）。
- 正看着的 pane 响铃：不改状态，不重画。
- 一批事件里只处理第一个 BEL，后面的直接跳过：一批是同一个 pane 的事件，批里没有哪个会改焦点、活动 tab 或放大，结果对整批都一样。所以程序狂响铃（比如 `yes $'\a'`）时，每批只查一次在不在看（要找 pane 在哪个 tab，tab 越多越慢）。【事实】D 分支量的时候 sotty-vt 每个 BEL 都 push 一个事件，不合并；现在同一次 advance 里连着的 BEL 只 push 一个（见本节最后一条），这条跳过仍然留着：一批可能包含好几次 advance。D 分支里量过一次（2026-10-27，release，5 轮，按 64 KiB 一块喂、每块取一次事件）：
  - 【事实】sotty-vt 解析 1 MiB 的 'a' 用 1.6–3.7 ms，解析 1 MiB 的 BEL 用 8.7–11.3 ms，产生约 105 万个事件。
  - 【事实】主线程处理这些事件（当时每个 BEL 都要处理）：pane 已经标着时 7.0–10.2 ms；pane 正被看着时 15.6–16.3 ms（每个 BEL 都要查一次"在不在看"）。
  - 【事实】复查时发现正看着的 pane 随 tab 数变慢（复查员实测 100 个 tab 70.6–74.0 ms），改成一批只处理第一个以后，正看着的 pane、1 MiB BEL（10-27，release，同一个临时测试连着量，先改后、再改前，各 3 轮）：2 个 tab 改前 17.0–22.2 ms、改后 2.3 ms（第 1 轮预热 8.5 ms）；100 个 tab 改前 110.4–117.1 ms、改后 2.25–2.27 ms。
  - 【事实】`TermEvent` 占 104 字节，一块 64 KiB 的 BEL 是约 6.8 MB 的事件数组。
  - 【推断】响铃这一路的主线程开销和 sotty-vt 产生事件的开销同量级，要省主要省在 sotty-vt：连着的 BEL 只发一个事件，时间和内存都省掉。这一改归 sotty-vt，D 不做。
  - 【事实】sotty-vt 已改（10-27）：同一次 advance 里，上一个事件已经是 Bell 时不再推；中间隔着别的事件（标题、通知、提示符）时照推，先后不变；不跨 advance 合并。复查员实测（负载 7.2）1 MiB BEL 从 5.5–6.0 ms 降到 1.2–1.5 ms；打印字符的热路径没有变化。alacritty 后端还是每个 BEL 一个事件，接收方对连着的 Bell 做的事一样，结果不受影响。
- 日志：不记每次响铃。

### 11.5 要不要进 sotty.h

- 喇叭由 Rust 画在 tab 条和侧栏上，画图不用经过 Swift。
- 要改的只有 TABS_CHANGED 的 JSON 注释：status 多一个取值 `"bell"`（tab 上画的是喇叭时），tooltip 是 "Bell rang"（sentence-style 的短语，不加句号，同现有的 "Waiting for you"）。
  - 【事实】Swift 的 `TabStatus` 是 String 枚举，不认识的值解出来是 nil；`TabAnnouncer` 对 nil 不播报；VoiceOver 的 label 是标题接上 tooltip（`TabAccessibility.swift`）。
  - 【推断】所以旧的 Swift 不改也能工作：VoiceOver 读到 "zsh, Bell rang"，不会主动播报。
  - 不播报是有意的：响铃很常见，主动播会太吵。Swift 要不要加 `case bell`（只为了类型完整，不播报）留给 sotty-e2，不急。
- 不加效果，不加函数。ABI 号加不加见 §6 第 2 条。

### 11.6 图标

- sotty-render 加 `Icon::Speaker`：实心喇叭加一道声波线，口朝右，12 pt，不带别的装饰，不用 sparkles 一类的图标。和 `Hand`、`Folder` 同一种画法（形状由 SDF 拼，颜色由调用方传）。用户 10-27 从四种里选的（线条加一道、两道声波，细线两道，实心加一道）：1x 下只有实心的边缘清楚，分量也和 Blocked、Done 的圆点相当。
- 颜色用 `colors.text`。【事实】转圈和看过的勾用 `text_dim`，Done 的圆点用 `status_done`，Blocked 用 `status_blocked`（`tabbar.rs` 的 `draw_status`）。【推断】响铃要比转圈、淡勾醒目，又没有 Blocked 急，所以用不带颜色、但不淡的 `text`。
- 侧栏的 tab 行和上方的 tab 条都画，位置和别的状态图标一样（同一格）。
- 示意页（本地 HTML，不进仓库）10-27 给了 sotty-10，用户看过选了实心的那种。

### 11.7 测试

- appcore：
  - 后台 tab 的 pane 响铃：tab 上是喇叭，TABS_CHANGED 的 status 是 "bell"、tooltip 是 "Bell rang"；
  - 正看着的 pane 响铃：不标，不要帧；
  - Sotty 在后台（窗口不是 key）时，活动 tab 的 pane 响铃也标；窗口拿到焦点以后清掉；
  - 分屏：活动 tab 里画出来的另一个 pane 响铃不标；放大时被藏起来的 pane 响铃要标；
  - 切到那个 tab 以后清掉；程序退出、回到提示符不清；
  - 顺序：Blocked、Done、Error 盖过喇叭；喇叭盖过 Working 和看过的 Done；看过以后转圈回来；
  - 按状态分组时响铃不换组；角标和 `AGENT_NOTIFY` 不变；
  - 连续 1000 个 BEL 只要一帧、只发一次 TABS_CHANGED。
- 像素：离屏画一个带喇叭的 tab（侧栏和上方各一张）。
- 变异：去掉"正看着不标"；`mark_active_seen` 不清；喇叭排到 Blocked 前面；每个 BEL 都重画；响铃进了 `Pane::tab_status`（分组会变）。
- 手动验证：在一个 tab 里运行 `sleep 3; printf '\a'`，马上切到另一个 tab：3 秒后那个 tab 上出现喇叭；切回去喇叭消失。在当前 tab 里直接 `printf '\a'`：不出现喇叭。
