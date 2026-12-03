# zsh shell integration 设计草案

> 状态：sotty-f1 已批准，按复查意见（a–g）修订，实现在 `crates/sotty-appcore/shell-integration/zsh/`（第 0 阶段从 sotty-app 搬过来，见 `docs/design/macos-shell.md` §5）。作者 sotty-22。
> 标注：【事实】有源码、实测或一手资料支撑；【实测】本机实验结果（macOS 27.0.1，zsh 5.9）；【推断】没有直接证据；【待验证】需要原型或用户手动确认。

## 0. 结论速览

- Sotty 启动 zsh 时把 `ZDOTDIR` 指到自带的一个目录，那里的 `.zshenv`、`.zprofile`、`.zshrc`、`.zlogin` 先照常加载用户自己的同名文件，再装上 Sotty 的 hook，最后把 `ZDOTDIR` 还原。用户不用改任何配置。
- v1 只做三件事：OSC 7（当前目录）、OSC 133 A/B/C/D（提示符和命令的边界、退出码）、标题（OSC 2）。不包装 sudo、ssh。
- 包装层逐文件移植 VS Code 的 zsh 脚本（MIT）；Ghostty 的 zsh 集成是 GPLv3，不用（§2）。
- 配置 `[shell] integration = true`，默认开。只影响新开的 tab。
- 用户能看到的变化见 §8，要先给用户确认。
- 2026-10-27 加了 bash 和 fish（§10）。接口从 `env()` 换成 `injection()`，除了环境变量，还能给默认 shell 加参数、选 argv[0]。

## 1. 为什么做

- 【事实】macOS 自带的 zsh 只在 `TERM_PROGRAM=Apple_Terminal` 时发 OSC 7（`/etc/zshrc` 第 74 行按 `/etc/zshrc_$TERM_PROGRAM` 加载）。Sotty 里默认的 zsh 什么都不发。
- 【事实】sotty-vt 已经解析 OSC 133 A/B/C/D/I 和 OSC 7（`terminal/osc.rs`；I 是 sotty-vt 新加的，2f4236d8，在 dev/sotty-vt-prompt-followups 上，还没合进 main；L/N/P 在做），app 已经在用：`PromptStart` 结束前台 agent 的状态，`CommandStart` 马上探测一次进程（`app.rs` 的 `CoreEvents` 处理）；sotty-vt 在提示符行上按 ^L 时把屏幕推进 scrollback（`ops.rs` 的 `erase_display`）；跳到上一个、下一个提示符（`ViewportScroll::PrevPrompt` / `NextPrompt`）。这些现在都因为没人发 OSC 133 而用不上。
- 新 tab 的目录现在靠第二级（shell 进程的 cwd，`proc_pidinfo`），拿到的是物理路径（`/private/tmp`，不是用户 `cd` 进去的 `/tmp` 或符号链接）。有 OSC 7 以后用 shell 的 `$PWD`。
- Clear（⌘K）在提示符上时要整屏清掉再让 shell 重画（sotty-f1 已定，照 Ghostty），前提是内核知道光标在提示符上，也就是要有 OSC 133。
- 【推断】用户报的"放大后提示符停在中间"：sotty-vt 现在改尺寸时不看提示符标记（`git grep PROMPT` 只有 osc、screen、selection、snapshot 用到）。有了 OSC 133，内核才有条件在 reflow 时特殊处理提示符行，但这要 sotty-52 另外做，shell integration 本身不解决它。

## 2. 来源和许可

- 【事实】sotty-f1 最初建议移植 Ghostty 的 `src/shell-integration/zsh`。Ghostty 仓库整体是 MIT，但这个目录下的 `.zshenv` 和 `ghostty-integration` 两个文件，文件头都写明 "Based on (started as) a copy of Kitty's zsh integration. Kitty is distributed under GPLv3, so this file is also distributed under GPLv3"（ghostty main b58ef1d）。按 AGENTS.md，GPL 的代码只能借鉴设计，不能移植，所以不用。
- **如实说明**：2026-10-20 我（sotty-22）在发现这一点之前，把 Ghostty 的 `.zshenv`（61 行）完整打印出来读过一遍。它做的是：还原用户的 `ZDOTDIR`，source 用户的 `.zshenv`，交互式时加载集成脚本。`ghostty-integration` 只看了开头的许可声明。下载的文件随即删掉，之后没有再打开 Ghostty 或 kitty 的 zsh 文件。
- 为什么不影响：包装层逐文件移植 VS Code 的脚本（下一条），每一段都能和 VS Code 的原文对照，不依赖读过的 Ghostty 文件。用 `ZDOTDIR` 包一层这个做法本身来自 zsh 手册的启动文件顺序，VS Code、Ghostty 都这样做，不是哪一家的代码。sotty-f1 同意由我继续写；复查时，复查员会拿实现和 VS Code 原文逐段对照。
- **包装层的来源**：VS Code `src/vs/workbench/contrib/terminal/common/scripts/` 下的 `shellIntegration-env.zsh`、`shellIntegration-profile.zsh`、`shellIntegration-rc.zsh`、`shellIntegration-login.zsh`（microsoft/vscode main 74481a3，MIT，Copyright (c) Microsoft Corporation）。同目录的 `cgmanifest.json` 登记的第三方组件只有 posh-git（PowerShell 用，MIT），zsh 脚本里没有。
  - 按 AGENTS.md：文件头写上游路径和 commit、保留版权声明，许可全文放在同一目录，改动处标 `Sotty:`，登记进 `scripts/third-party-licenses.sh` 的 vendored 列表。
  - 许可全文：`LICENSE-vscode.txt` 是 VS Code 仓库根目录 `LICENSE.txt`（同一 commit）的原样拷贝。VS Code 脚本文件头写的 "See License.txt in the project root"，在 Sotty 的副本里改成指向 `LICENSE-vscode.txt`。
  - 去掉的部分（标 `Sotty:` 说明）：VS Code 自己的 OSC 633 属性、环境变量上报和 nonce、Python 自动激活、`VSCODE_ENV_*` 环境变量集合、`VSCODE_PATH_PREFIX`、agent 用的 history 和 bang 修正。
- **hook 部分**（OSC 133、OSC 7、标题）：sotty-f1 定了也移植 VS Code `shellIntegration-rc.zsh` 里的 precmd、preexec 加 PS1 前后缀的骨架（MIT），633 换成 133。OSC 7 和标题是 Sotty 新增，标 `Sotty:`。规范是 FinalTerm 的 semantic prompts 和 Per Bothner 的 semantic-prompts 提案（OSC 133），以及 OSC 7 的 `file://host/path`。
- Ghostty 的 `src/termio/shell_integration.zig` 是 MIT（没有 GPL 文件头），只参考它判断 shell 的方式（看 argv[0] 的 basename）和设环境变量的方式（原来的 `ZDOTDIR` 存到另一个变量里），不移植代码。

## 3. 注入方式

**什么时候注入**：配置 `shell.integration` 为 true，并且要启动的 shell 的 basename 是 `zsh`。
- 没指定 shell 时，sotty-term 按 `$SHELL`、再按 passwd 里的登录 shell 选（`sotty-term/src/pty/unix.rs`），在 macOS 上经 `/usr/bin/login -flp` 启动，`-p` 保留环境变量，所以 `ZDOTDIR` 能传进去。
- app 要知道最终会用哪个 shell，才能判断要不要注入：需要 sotty-term 把这段选择逻辑公开成一个函数（§6）。
- bash、fish 等 v1 不注入，照常启动。

**环境变量**（只加在这个 tab 的子进程上，见 §6）：

| 变量 | 值 | 谁清掉 |
|---|---|---|
| `ZDOTDIR` | Sotty 的 `shell-integration/zsh` 目录 | 启动文件读完后还原成用户原来的样子 |
| `SOTTY_INJECTION` | `1` | 启动文件读完后 unset |
| `SOTTY_USER_ZDOTDIR` | Sotty 进程自己环境里的 `ZDOTDIR`，只在有的时候传 | 同上 |
| `SOTTY_ZDOTDIR_UNSET` | `1`，Sotty 进程环境里没有 `ZDOTDIR` 时传 | 同上 |

（对应 VS Code 的 `USER_ZDOTDIR`、`VSCODE_INJECTION`，名字换成 `SOTTY_` 前缀。VS Code 没有 `SOTTY_ZDOTDIR_UNSET` 这一项：它把"没设"当成 `$HOME`，结束时也不 unset。）

**不泄漏给子进程**：Sotty 的 `.zshenv` 一开头就把这四个变量都改成不导出（`typeset +x`），值还在，只是不进子进程的环境。所以用户启动文件里起的 `zsh -c`、`exec zsh`、自动启动的 tmux server 都看不到它们，也看不到指向 Sotty 目录的 `ZDOTDIR`。source 用户的 `.zshenv`、`.zprofile`、`.zshrc` 期间，`ZDOTDIR` 换成用户的值，并按用户原来的情况导出或不导出（原来没设就 unset）。【实测】在 `.zshrc` 里 `env > file` 和 `zsh -c 'env > file'`，两份输出里都没有 `SOTTY_` 和 `ZDOTDIR`。

**登录 shell 的读取顺序**（Sotty 在 macOS 上总是启动登录 shell）。【事实】zsh 手册的 STARTUP/SHUTDOWN FILES 一节；macOS 上没有 `/etc/zshenv`、`/etc/zlogin`：

1. `$ZDOTDIR/.zshenv`（Sotty 的）：临时把 `ZDOTDIR` 换成用户的（原来没设就 unset），source 用户的 `.zshenv`。用户的 `.zshenv` 自己设了 `ZDOTDIR`（常见写法是 `ZDOTDIR=~/.config/zsh`）时，记下新值和它导没导出，作为用户的 `ZDOTDIR`，再换回 Sotty 的。
   - 之后如果 `RCS` 被关掉了（用户的 `.zshenv` 里 `setopt NO_RCS`），或者这不是交互式 shell（`zsh -c`、脚本），zsh 不会再读 Sotty 的其余文件，所以当场还原 `ZDOTDIR`，unset 所有 `SOTTY_*` 变量和辅助函数，不装 hook。
2. `/etc/zprofile`（`path_helper`）。
3. `$ZDOTDIR/.zprofile`（Sotty 的）：login 并且没有 `NO_RCS` 时，先把 `ZDOTDIR` 换成用户的，再 source 用户的 `.zprofile`，然后换回 Sotty 的。
4. `/etc/zshrc`。【事实】它第 16 行设 `HISTFILE=${ZDOTDIR:-$HOME}/.zsh_history`。这时 `ZDOTDIR` 还是 Sotty 的目录，所以下一步要改回来；第 25 行从 `${ZDOTDIR:-$HOME}/.zkbd` 读 zkbd 的键盘定义，这一条修不了（见 §9）。
5. `$ZDOTDIR/.zshrc`（Sotty 的）：
   1. `HISTFILE` 正好是 `<Sotty 的目录>/.zsh_history` 时（也就是 `/etc/zshrc` 设的），改成 `<用户的 ZDOTDIR>/.zsh_history`；不是就不动。Homebrew 的 zsh、`NO_GLOBAL_RCS` 不读 `/etc/zshrc`，`HISTFILE` 没设或者是用户自己设的，都不覆盖；
   2. 设 `__p9k_force_term_shell_integration=1`，让 powerlevel10k 自己发 133（§5）；
   3. 用户有 `.zshrc` 时，**先把 `ZDOTDIR` 换成用户的**，再 source 它。用户 `.zshrc` 里看到的 `$ZDOTDIR` 就是自己的，compinit 的 `.zcompdump` 写在用户目录里，不会写进 `Sotty.app/Contents/Resources`；
   4. 装 hook（§4）。hook 装在用户的 `.zshrc` 之后，precmd 里排在最后执行，p10k、starship 这类框架重建完 `PS1` 之后，Sotty 才加标记（p10k 从第二个提示符起把自己挪到最后，标记由它自己发，见 §5）；
   5. 如果第 3 步换过 `ZDOTDIR`，或者这不是登录 shell，就在这里收尾：还原 `ZDOTDIR`，unset `SOTTY_*` 变量和辅助函数。
6. `.zlogin`：zsh 在这一步按当时的 `$ZDOTDIR` 找文件。
   - 用户有 `.zshrc`：第 5 步已经把 `ZDOTDIR` 还原成用户的，zsh **直接读用户的 `.zlogin`**，Sotty 的 `.zlogin` 不会被读到。【实测】日志顺序是 zshenv、zprofile、zshrc、zlogin，各一次。
   - 用户没有 `.zshrc`：`ZDOTDIR` 还是 Sotty 的目录，zsh 读 Sotty 的 `.zlogin`，它先收尾，再 source 用户的 `.zlogin`。

非登录的交互式 shell（`SpawnOptions.shell` 显式指定、不带 `-l` 时）：没有第 2、3、6 步，收尾在 `.zshrc` 末尾（VS Code 也是这样处理的）。

**还原 ZDOTDIR 的规则**：原来没设、用户的 `.zshenv` 也没设，结束时 unset；原来在 Sotty 的环境里（包括值正好是 `$HOME`），结束时设回原值并导出；用户的 `.zshenv` 设的，按它设的值和导出与否还原。【实测】三种情况在 PTY 里跑过，`${(t)ZDOTDIR}` 分别是空、`scalar-export`、`scalar`。

每个文件都防重复 source（VS Code 的 `*_INITIALIZED` 变量，Sotty 不导出它们，收尾时 unset）。用户在 Sotty 里再开一个 `zsh` 时，`ZDOTDIR` 已经还原，新的 shell 不经过 Sotty 的目录。

**路径里的空格**：所有展开 `$ZDOTDIR`、`$SOTTY_USER_ZDOTDIR` 的地方都加了引号（VS Code 原文里 `. $USER_ZDOTDIR/.zshrc` 这类没加，改了的地方标 `Sotty:`）。zsh 默认不对未加引号的展开分词，但用户的 `.zshenv` 可能 `setopt SH_WORD_SPLIT`。【实测】集成目录放在带空格的路径下、用户 `.zshenv` 开了 `SH_WORD_SPLIT`，四个文件照样都读到。

## 4. hook 做什么

都只在交互式 shell 里装，用 `add-zsh-hook`，不覆盖用户的 `precmd`、`preexec`。

- **precmd**（每次显示提示符之前，排在用户的 hook 之后）：
  1. 先取 `$?`；
  - 只在第一次：`$SOTTY_BIN_DIR` 有值、是目录、还不在 `$path` 里时（两边都用 `:a` 规范化后比较：去掉重复的 `/`、`.`、`..`，不解析符号链接，所以 `/var/…` 不会变成 `/private/var/…`），加到 `$path` 最前面。PATH 里原有的空项（等于当前目录）保留。目录名里有 `:` 时不加：放进 PATH 会变成两项。
  - 这一步是一个单独的 hook，排在 `precmd_functions` 最前面，跑一次就把自己删掉。direnv 这类工具在自己的 precmd 里记下 PATH，离开目录时再放回去；Sotty 的目录要在它们记之前加好，否则会被还原掉（direnv 也把自己的 hook 放在最前面，Sotty 的脚本在用户的 `.zshrc` 之后才注册，所以排在它前面）。名叫 `precmd` 的函数总是先于 `precmd_functions` 运行，管不到。【限制】Sotty 的 hook 是在用户的 `.zshrc` 之后、`.zlogin` 之前注册的。用户在 `.zlogin` 里也往 `precmd_functions` 最前面插 hook（比如把 direnv 的 hook 写在 `.zlogin` 而不是 `.zshrc` 里），那个 hook 会排在 Sotty 的前面，先记下还没加 Sotty 目录的 PATH，离开目录时就把 Sotty 的目录还原掉。这时 `sotty` 要用 `$SOTTY_BIN_DIR/sotty`。【实测】zsh 5.9 每个 hook 开始时 `$?` 都是上一条命令的状态，前面的 hook 返回什么不影响后面的。这个目录由 app 建（sotty-aa），里面的 `sotty` 软链接指向 app 里的 `sotty-cli`；app 自己不改子进程的 PATH（sotty-f6 定的）。放到第一次 precmd 再加（Otty 也是这样：【事实】sotty-f6 读过 Otty 的 `Contents/Resources/shell-integration/zsh/.zshenv`，Otty 的许可不清楚，所以只借鉴这个设计，没有拷贝它的代码；我（sotty-e2）没有看过。c04ea136 的提交说明写成"没有看过代码"，不准确，以这里为准），是因为到那时 `/etc/zprofile` 的 path_helper、用户的 `.zshrc` 和 `.zlogin` 都已经设完 PATH，不会被它们盖掉。之后的提示符不再加，所以用户自己拿掉以后不会回来；从这个 shell 启动的 shell 继承 PATH，没有 hook，不会再加一次。【限制】关掉 shell integration、用 bash 或 fish 时，`sotty` 不在 PATH 里，只能用 `$SOTTY_BIN_DIR/sotty`；嵌套的 shell（在 tab 里再敲 `zsh`）和 `exec zsh` 不加载集成，它们读用户的 `.zshrc`，`.zshrc` 里重设 PATH 时就找不到 `sotty` 了；app 退出后目录被删，还活着的 shell 里这个路径会失效（和 `SOTTY_SOCKET` 一样）。
  2. 上一轮执行过命令（preexec 置过标记）时发 `OSC 133;D;<退出码>`。直接按回车、Ctrl+C 清空输入时不发 D：sotty-vt 不要求成对，发了反而会多一次 `CommandFinished`；
  3. 发 OSC 7：`file://$HOST$PWD`，路径按 RFC 3986 百分号编码（空格、`%`、非 ASCII、控制字符）。zsh 另外在 chpwd 里也发一次：`cd dir && cmd` 中间没有提示符，只靠 precmd 时 cmd 跑完才报新目录，侧栏分组和 agent 恢复敲的 `cd <目录> && claude --resume` 都会挂在旧目录下（2026-11-16 实测：改前 `/tmp` 在命令输出之后才报，改后在之前）。bash 没有对应的 hook，仍只在 precmd 报。sotty-vt 解码后拒绝带控制字符和 bidi 字符的路径；
  4. 标题：OSC 2 设成 `%~`（家目录缩写成 `~`）的展开结果，去掉控制字符；
  5. 给 `PS1` 加前缀 `%{\e]133;A\a%}` 和后缀 `%{\e]133;B\a%}`。框架每次 precmd 都会重建 `PS1`，所以每次都检查，已经有了就不重复加；`%{…%}` 告诉 zle 这些字节不占宽度。A 放在 `PS1` 里而不是 precmd 里直接打印：zle 重画提示符（改尺寸、`reset-prompt`）时 A 会跟着再发一次，新画出来的提示符行也会被标记。
- **preexec**（回车执行命令之前）：
  1. 把 `PS1` 恢复成加标记之前的样子（VS Code 的做法：命令执行期间如果有程序读 `PS1`，不会看到标记）；
  2. 发 `OSC 133;C`，置"执行过命令"的标记；
  3. 标题设成命令行的第一行，去掉控制字符，最长 100 个字符。
- `PS2`（续行提示符）v1 不加标记。

## 5. 和用户已有配置的兼容

- **oh-my-zsh**：它的 termsupport 默认在 precmd、preexec 里设标题（`DISABLE_AUTO_TITLE` 关）。Sotty 的 hook 排在后面，会把它覆盖掉。规则（sotty-f1 定）：检测到 `${+functions[omz_termsupport_precmd]}` 时 Sotty 不设标题，用 oh-my-zsh 的；`DISABLE_AUTO_TITLE=true` 说明用户想自己管标题，Sotty 也不设。OSC 7 和 133 照常发。
  - 【事实，ohmyzsh/ohmyzsh@0eeaa529 `lib/termsupport.zsh`:57-61、113-118】函数名就是 `omz_termsupport_precmd`、`omz_termsupport_preexec`，用 `add-zsh-hook` 挂上（在 Emacs 里、`INSIDE_EMACS` 不是 vterm 时不挂，但函数照样定义，Sotty 照样不设标题）。`DISABLE_AUTO_TITLE` 是函数每次运行时才看的。
  - 【事实，同上:8-45】TERM 是 `xterm*` 时标题发 OSC 2 和 OSC 1 两条，BEL 结尾。
  - 【事实，同上:131-172】OSC 7：在 Emacs 或 SSH 里（`SSH_CLIENT`、`SSH_TTY`）不发；否则先看 TERM，`xterm*` 等就定义 `omz_termsupport_cwd` 并挂进 precmd，只有 TERM 不在它的列表里才看 `TERM_PROGRAM`。Sotty 给 pane 设 `TERM=xterm-256color`（`pane.rs`），所以**在 Sotty 里 oh-my-zsh 每个提示符也发一次 OSC 7**，用 ESC \ 结尾，路径由 `omz_urlencode -P` 编码。（这里原来写"只对认识的 `TERM_PROGRAM` 发，不冲突"，是错的。）
  - 两边都发时：两条报的是同一个 `$PWD`，Sotty 的 hook 注册得晚，排在后面。【事实】sotty-vt 每收到一条 OSC 7 都覆盖一次 cwd、推一个 `TermEvent::Cwd`（`sotty-vt` 的 `osc.rs`），app 不处理这个事件，只记一条 debug 日志（`app.rs` 的 `handle_core_events`）；cwd 是用到时才读（`Pane::cwd`）。所以连发两次不会多更新一次标题，也没有单独的重绘。关掉 Sotty 集成时，oh-my-zsh 的 OSC 7 正好顶上。
- **powerlevel10k**：
  - instant prompt 要求 `.zshrc` 加载期间不往终端输出。Sotty 的脚本在加载阶段一个字节也不输出，只注册 hook。
  - p10k 的集成开着时它自己发 OSC 133。这时 Sotty 不再发 133（不加前后缀，也不发 C、D），OSC 7 和标题照常。
  - **Sotty 让 p10k 自己发**（sotty-f6 2026-10-21 定，§9）：Sotty 的 `.zshrc` 在 source 用户的 `.zshrc` **之前**设 `__p9k_force_term_shell_integration=1`（整数，不导出；已经有了就不动）。用户 unset `SOTTY_SHELL_INTEGRATION`（表示 shell 自己发标记）时，Sotty 把它也 unset 掉。
    - 【事实，romkatv/powerlevel10k@d05a1b00 `internal/p10k.zsh`】这是 p10k 自己的强制开关：初始化时它为 1 就打开集成，不管 `POWERLEVEL9K_TERM_SHELL_INTEGRATION` 写的是什么（:7441-7443）。p10k 在 kitty、Warp（:9123-9131）和 VS Code（:9532-9533）里就是这样给自己打开的。它在热重载的参数签名里（:8548），改了会重新初始化。
    - 【事实，同上】p10k 只在除 MODE、CONFIG_FILE、GITSTATUS_DIR 以外没有任何 `POWERLEVEL9K_*` 时弹配置向导（:7006）。重新 source `~/.p10k.zsh` 只 `unset -m 'POWERLEVEL9K_*'`。所以这个开关既不挡向导，也不会被清掉。
    - 早先的做法是替用户设 `POWERLEVEL9K_TERM_SHELL_INTEGRATION=true`，复查发现两个问题：新装 p10k 的用户因此不弹向导；p10k 在 `.zshrc` 末尾就初始化、又关了热重载（向导的默认）时，两边都不发。
  - `__sotty_marks_wanted`：p10k 在场（`precmd_functions` 里有 `_p9k_precmd`），并且 `_POWERLEVEL9K_TERM_SHELL_INTEGRATION` 不为 0 时，Sotty 不发。这个变量是 p10k 初始化时算出的实际状态（:7441-7443），已经包含了 kitty、iTerm2（`ITERM_SHELL_INTEGRATION_INSTALLED=Yes`）这些强制打开的情况，不会两边都发。p10k 初始化之前、没开集成、或者被卸掉以后，Sotty 自己发。
  - **依赖两个 p10k 内部变量名**：`__p9k_force_term_shell_integration` 和 `_POWERLEVEL9K_TERM_SHELL_INTEGRATION`（d05a1b00，P9K_VERSION 1.20.18）。p10k 改了前者，退回到从第二个提示符起丢 A、B；改了后者，Sotty 一直自己发，和 p10k 两边都发。写进了已知限制（sotty-shell.md §12.1）。
  - **p10k 总是在第一个 precmd 才初始化**，那时开关已经设好。【事实，同上；ac9 复查时读出，我核对过】`_p9k_must_init`、`_p9k_init` 只在 `_p9k_precmd_impl` 里调用（:7002、:7046、:7052），source 时 `_p9k_setup` 只挂 hook（:9135-9147）。所以不管 p10k 写在 `/etc/zshrc`、`.zshenv` 还是 `.zshrc` 里，都读得到开关。
    - 测试 `p10k_initialized_before_sotty_falls_back_to_sottys_marks` 假设 p10k 加载时就初始化，真实 p10k 没有这条路径，留作防御：那时热重载开着就由 p10k 接手，关着就由 Sotty 自己发（只有第一个提示符带 A、B）。
  - **开关不导出**：在 tab 里再敲 `zsh`、`exec zsh`，以及 tmux 里的 p10k，都拿不到它，没有 Sotty 的集成（§9），p10k 也不会被打开；只有用户自己写了 `POWERLEVEL9K_TERM_SHELL_INTEGRATION=true` 才会。例外是 `setopt allexport`，见 sotty-shell.md §12.1。
  - 开关已经有了（比如用户的 `.zshenv` 里设过，或者是只读的）就不动：不报错，用户的值照用。
  - **显式写了 `POWERLEVEL9K_TERM_SHELL_INTEGRATION=false` 也会被打开**，和 p10k 在 kitty、Warp、VS Code 里一样。要关掉用 Sotty 的 `[shell] integration = false`。
  - 【事实，同上:8407-8409、8628-8629、8895-8917】开着时 p10k 在提示符两边加 133;A、133;B，transient prompt 两边也加；C 发成 `133;C;`（带一个分号），D 带退出码。p10k 不发 OSC 7（全文没有 `]7;`），标题也不由它设。
  - 【事实，同上:7104、7111-7112、6017-6025】**p10k 每个提示符都会把 `_p9k_precmd` 挪到 `precmd_functions` 的最后**，并在里面先清空 PROMPT 再整个重建。Sotty 的 `__sotty_precmd` 因此从第二个提示符起排在它前面：Sotty 先给 PS1 加上 A、B，p10k 接着就把 PROMPT 重写了。【实测，模拟】在 §7 的测试框架里用一个模仿这两点的 fixture（precmd 里把自己挪到最后、整个重写 PS1）跑 4 个提示符，只有第 1 个带 A、B。这就是上面让 p10k 自己发的原因；改法的比较见 §9。上面兜底路径里 p10k 一直不发时仍是这样：从第二个提示符起没有 A、B，只剩 Sotty 发的 C、D，依赖提示符标记的功能（^L 推进 scrollback、跳到上一个提示符）退化成没有集成的行为。
  - 【事实，同上:8898-8905 `_p9k_iterm2_precmd`】p10k 发 133 时，只按回车也发一对 C、D（Sotty 自己不发）：precmd 时没经过 preexec，就先补一个 `133;C;` 再发 D。
    - 【事实，读代码】Sotty 现在对 `CommandFinished` 什么也不做（`session.rs` 只记 debug 日志）。
    - 对 `CommandStart`，Sotty 先清掉 `last_probe` 再 `maybe_probe`，所以**不受每秒一次的探测限频**：每个空回车多一次前台进程探测。重算后备标题仍然限频。
    - 没有完成通知，也没有命令历史，所以空命令现在没有可见的影响。以后做完成通知、命令历史时，要把没有命令的 C、D 排除掉。
  - 【待验证】p10k 的 transient prompt 会在回车时重画上一个提示符，要确认 A、B 标记不会因此错位。见本节末尾的手动步骤。
- **starship**：默认不发 OSC 133，按普通 `PS1` 处理。
  - 【事实，starship/starship@ae8fecf3 `src/init/starship.zsh`】zsh 的初始化脚本只设一次 `PROMPT`、`RPROMPT`（命令替换，每次显示时调 `starship prompt`），precmd 和 preexec 里只记退出码、耗时、后台任务数，不改 PROMPT，不发 133，也不发 OSC 7 和标题。所以 Sotty 在第一个提示符包上的 A、B 一直留着。
  - 【事实，同一 commit 的 `src/print.rs`】输出提示符的代码里没有 OSC 序列。【推断】GitHub 代码搜索 `133`、`osc` 在这个仓库里没有相关结果，starship 整个都不发 133；代码搜索只覆盖默认分支，不能算穷举。
- **用户自己在 `.zshrc` 里 `exec zsh`、或者在 Sotty 里手动 `exec zsh`**：新的 zsh 读的是用户的 `ZDOTDIR`，没有集成，这个 tab 之后就没有 OSC 133 和 OSC 7（【推断】VS Code 的注入方式相同，应该也有这个限制）。注入用的变量没有导出，新的 zsh 也拿不到（§3）。
- **用户的 `.zshenv` 里 `setopt NO_RCS`**：zsh 读完 `.zshenv` 就停。Sotty 的 `.zshenv` 在 source 完用户的文件后检查 `[[ -o rcs ]]`，关了就当场还原 `ZDOTDIR`、unset 注入用的变量，没有 hook。【实测】日志里只有 `.zshenv`，最后 `ZDOTDIR` 是 unset 的，没有 `SOTTY_*` 变量。
- **`zsh -f`**：zsh 根本不读 `$ZDOTDIR/.zshenv`，Sotty 的脚本一行都不执行，注入用的变量会原样留在环境里。Sotty 自己不会这样启动 shell（启动链里的 `zsh -fc "exec -a -zsh …"` 只是 exec 到真正的登录 shell）；用户在 Sotty 的 tab 里手动敲 `zsh -f` 时，环境已经干净了（§3）。
- **非交互的 zsh**（Sotty 以后如果用 zsh 跑一条命令）：Sotty 的 `.zshenv` 发现不是交互式就当场还原，不留任何变量。【实测】`zsh -c` 带上注入的环境变量，最后 `ZDOTDIR` unset，`env` 里没有 `SOTTY_` 和 `ZDOTDIR`。
- **tmux、ssh 里的 shell**：没有集成（tmux server 拿不到注入的变量）。远端 shell 自己发的 OSC 7 由 `osc7_is_local` 判断，不是本机就不用。外层 shell 留下的旧状态见 §9。

上面的结论来自只读源码（下载单个文件到临时目录，没有安装、没有运行），只有实际运行才看得出来的留给手动验证。用装了对应框架的 zsh 在 Sotty 里开一个 tab：

1. **p10k，默认配置**：`echo $__p9k_force_term_shell_integration` 是 1，`echo $_POWERLEVEL9K_TERM_SHELL_INTEGRATION` 是 1，`typeset -m 'POWERLEVEL9K_TERM*'` 什么也不打印（Sotty 不设 `POWERLEVEL9K_*`）。连按几次回车，再跑几条命令，在提示符下按 ^L 后往上翻：之前的输出都在，说明每个提示符都被认成提示符（"跳到上一个提示符"有了以后也试一次）。只按回车时界面上看不出多了一条命令。启动时没有 instant prompt 的警告，提示符出现的速度和在 Terminal.app 里差不多。`p10k reload`、`source ~/.p10k.zsh` 之后再看一次。在 `.p10k.zsh` 末尾写 `POWERLEVEL9K_TERM_SHELL_INTEGRATION=false` 新开 tab：`_POWERLEVEL9K_TERM_SHELL_INTEGRATION` 仍是 1，^L 照常推进 scrollback（显式 false 被强制开关盖过，已知限制）。
   - 新装 p10k 的情况：先把 `~/.p10k.zsh` 改名备份，新开 tab，应该弹出 p10k 的配置向导；走完以后提示符照常带标记。最后把备份改回来。
2. **p10k，`POWERLEVEL9K_TERM_SHELL_INTEGRATION=true` 加 `POWERLEVEL9K_TRANSIENT_PROMPT=always`**：跑几条命令，看回车后重画的短提示符前后，^L、往上翻、跳提示符是否正常，提示符有没有错位、重复。
3. **oh-my-zsh**：tab 标题是 oh-my-zsh 设的（默认是 `%n@%m:%~` 那一类）；`cd` 到一个通过符号链接进入的目录后按 ⌘T，新 tab 在链接路径下。
4. **starship**：连按几次回车、跑几条命令，^L 后往上翻能看到之前的输出（说明每个提示符都有 A、B）。

源码（许可：oh-my-zsh MIT，powerlevel10k MIT，starship ISC；只读，没有拷贝代码）：

- https://github.com/ohmyzsh/ohmyzsh/blob/0eeaa529bb1442c2934930a5820f596e678458d4/lib/termsupport.zsh
- https://github.com/romkatv/powerlevel10k/blob/d05a1b00f9a61f9578bf9dc19b8451942dde8734/internal/p10k.zsh
- https://github.com/starship/starship/blob/ae8fecf316ede2258e90fb2a6001ca2a7076961c/src/init/starship.zsh
- https://github.com/starship/starship/blob/ae8fecf316ede2258e90fb2a6001ca2a7076961c/src/print.rs

## 6. 配置、脚本位置和接口

- **配置**：`[shell] integration = true`（默认）。设成 false 就完全不注入，和现在一样。改了只影响之后新开的 tab，已经在跑的 shell 不变（没法改）。`config.rs` 的 `KNOWN` 加 `("shell", &["integration"])`，`config::template()` 加一行注释掉的说明。
- **脚本放在哪**：仓库里放在 `crates/sotty-appcore/shell-integration/zsh/`（四个启动文件和 `LICENSE-vscode.txt`）。运行时的位置由 appcore 的 `Paths` 给出（`docs/design/macos-shell.md` §3.9）：
  - Swift 外壳把 bundle 的 Resources 目录交进来（`Paths::from_host`），用它下面的 `shell-integration/zsh`，不合格不回退；
  - winit 前端按可执行文件的位置推断（`Paths::infer`）：
    1. 可执行文件在 `*.app/Contents/MacOS/` 里时，用 `../Resources/shell-integration/zsh`。`scripts/package-macos.sh` 负责把目录拷进 `Contents/Resources/`；
    2. 否则用编译时的 `env!("CARGO_MANIFEST_DIR")/shell-integration/zsh`（`cargo run`，包括 `--release`，以及测试）；打包构建（`package-macos.sh` 设 `SOTTY_PACKAGED=1`）没有这条回退，二进制里不带本机路径；
  - 都找不到就不注入，写一条 warn 日志，不弹提示。
  - 【备选】把脚本用 `include_str!` 编进二进制，启动时写到 `~/Library/Caches/Sotty/shell-integration/<内容哈希>/`。好处是开发版二进制挪了位置也能用，坏处是每台机器多一份缓存文件。我倾向上面的做法，和 Ghostty 的 resources 目录一样。
- **和 spawn 的接口**（sotty-aa 的 `pane.rs`、`open_tab_in`）：
  - 新模块 `shell_integration.rs`（我写），一个纯函数：`fn env(enabled: bool, shell: &Path, dir: Option<&Path>, inherited_zdotdir: Option<&OsStr>) -> Vec<(String, String)>`，返回要加的环境变量，不注入时为空。没设 `ZDOTDIR` 时换成 `$HOME` 这一步放在 `.zshenv` 里做，所以不用传 HOME。空的 `ZDOTDIR` 当作没设；路径不是 UTF-8 时不注入。
  - `open_tab_in` 把它的结果并进 `SpawnOptions.env`（已有的字段，会覆盖 `child_env` 的默认值），和 `SOTTY_SOCKET` 放在一起。这一处由 sotty-aa 改，或者他同意后我改。
  - 需要 sotty-term 公开"没指定 shell 时用哪个"：`pub fn default_shell() -> PathBuf`（`$SHELL`，否则 passwd 的登录 shell），和 `pty/unix.rs` 里现在的逻辑共用一份。
- **打包**：`package-macos.sh` 拷贝 `shell-integration/`；`third-party-licenses.sh` 的 vendored 列表登记 "VS Code shell integration scripts（MIT）"。

## 7. 测试

不开窗口，不读用户真实的 rc：每个测试建一个临时目录当 `HOME`，在里面写 fixture 的 `.zshenv`、`.zprofile`、`.zshrc`、`.zlogin`，每个文件往一个日志文件追加自己的名字。`/etc/zprofile`、`/etc/zshrc` 是系统文件，照常执行。没有 `/bin/zsh` 时跳过（和 `pane.rs` 里现有的 ZDOTDIR 测试一样）。

1. **纯函数**：`env()` 对 zsh、bash、`/bin/zsh`、`/opt/homebrew/bin/zsh`、关掉开关、目录不存在、继承了 `ZDOTDIR`、没有 `HOME` 时的返回值。
2. **启动顺序**：经 PTY 跑 `zsh -l -i`，带上注入的环境变量，发 `print -r -- $ZDOTDIR $HISTFILE ${SOTTY_USER_ZDOTDIR-unset}; exit`。断言：
   - 用户的四个文件各被 source 一次，顺序是 zshenv、zprofile、zshrc、zlogin；
   - 最后 `ZDOTDIR` 是 unset 的（原来没设），`HISTFILE` 是 `$HOME/.zsh_history`，没有 `SOTTY_*` 变量（`SOTTY_SHELL_INTEGRATION` 除外），`env` 里没有 `SOTTY_` 和 `ZDOTDIR`；
   - 变体：继承了 `ZDOTDIR`（路径带空格），最后设回原值并导出；
   - 变体：用户的 `.zshenv` 里设 `ZDOTDIR=$HOME/cfg`（不导出），其余三个文件放在 `cfg/` 下，照样都被读到，最后 `ZDOTDIR` 是 `$HOME/cfg`、不导出；
   - 变体：用户的 `.zshrc` 里看到的 `$ZDOTDIR` 是用户的目录；
   - 变体：用户没有 `.zshrc`，用户的 `.zlogin` 照样被读到；
   - 变体：用户的 `.zshenv` 里 `setopt NO_RCS`，只读 `.zshenv`，最后已还原；
   - 变体：用户的 `.zshrc` 里跑 `zsh -c 'env'`，子进程的环境里没有 `SOTTY_` 和 `ZDOTDIR`；
   - 变体：带注入变量的非交互 `zsh -c`，结束前已还原；
   - 变体：非登录的 `zsh -i`。
3. **序列**：同样启动，发 `cd /tmp; true; false; exit`，把 PTY 输出的字节全部收下来，按顺序抽出 OSC 序列，断言：
   - 每个提示符前后各有 133;A 和 133;B，每条命令前有 133;C，之后有 `133;D;0`、`133;D;1`；
   - `cd` 之后的 OSC 7 是 `file://<主机名>/tmp`；
   - 标题先是 `~`，执行时是命令行；
   - 只按回车时没有 D。
   - 也可以把输出喂给 sotty-vt，断言 `TermEvent` 的顺序和 `Pane::cwd()`。
4. **框架**：fixture 的 `.zshrc` 里加一个 precmd，每次重写 `PS1`（模拟 p10k），断言 B 仍然在提示符末尾、A 在开头、不重复；p10k 初始化后开着自己的集成（`_POWERLEVEL9K_TERM_SHELL_INTEGRATION`）时 Sotty 不发 133。
5. **PATH**：`SOTTY_BIN_DIR` 指向临时目录，用户的 `.zshrc` 把 PATH 整个重设、`.zlogin` 再往前加一项。断言第一个提示符时它在最前面，第二个提示符不重复，`zsh -c` 子进程里也只有一份，用户拿掉后不回来；非登录 shell 一样；用户已经放进 PATH 时不挪；没设、空值、不存在、是文件时 PATH 不动（`the_sotty_bin_dir_*`）。
6. **加载阶段不输出**：`.zshrc` 加载完之前 PTY 上没有任何 Sotty 发的字节（p10k instant prompt 的要求）。
7. **手动验证**（写进 sotty-shell.md §7）：真实 Sotty 里默认 zsh、oh-my-zsh、p10k 各开一个 tab，看标题、⌘T 的目录、^L 后往上翻还能看到之前的输出；`echo $ZDOTDIR` 是空的；`history` 里有之前的记录。

## 8. 会改变用户看到的什么（给用户确认）

默认开启，用户在 Sotty 里用 zsh 时：

1. **tab 和窗口标题**：现在没有程序设标题时，tab 显示 "Shell"、窗口显示 "Sotty"。开启后，在提示符下显示当前目录（比如 `~/src/sotty`），跑命令时显示命令行（比如 `vim notes.md`），命令结束回到目录。程序自己设的标题（vim、Claude Code）照样优先，因为它们是在命令执行期间设的。用 oh-my-zsh 的用户看到的还是 oh-my-zsh 设的标题。
2. **新 tab 的目录**：⌘T、Duplicate Tab 打开的目录是 shell 里的 `$PWD`，通过符号链接进入的目录保留链接路径，比如 `/tmp` 而不是 `/private/tmp`。
3. **Ctrl+L**：在提示符下清屏时，之前的输出推进 scrollback，往上翻还能看到；现在是直接丢掉。【事实】这是 sotty-vt 已有的行为，只是要有提示符标记才会触发。
4. **⌘K（Clear，待做）**：在提示符下整屏清掉，由 shell 重画提示符；没有集成时只清掉提示符以上的内容。
5. **agent 状态**：Claude Code、Codex 退出回到提示符时，tab 上的状态马上结束（`PromptStart`）；开始跑一条命令时马上探测是不是 agent（`CommandStart` 清掉节流）。【事实】现在只在有输出时探测，每个 pane 每秒最多一次（`maybe_probe`），所以会慢一点，但不会错。
6. **跳到上一个、下一个提示符**：内核已经支持，app 还没有命令。集成以后才有意义，命令本身另外排期。
7. **用户看不到的部分**：启动后 `ZDOTDIR` 和不开集成时一样（没设的仍然没设，导出与否也一样）；历史文件位置不变；`env` 里不会多出 Sotty 的变量（`SOTTY_PANE_ID`、`SOTTY_SOCKET` 这些现在就有，不算新增）。shell 里多一个不导出的 `SOTTY_SHELL_INTEGRATION=1`，用户 unset 它就能关掉 hook（VS Code 也有同样的变量）。
8. **启动时间**：多 source 四个小文件。【实测】本机（macOS 27.0，zsh 5.9，load average 8–12），空的临时 HOME，`env -i` 下跑 `/bin/zsh -l -i -c exit`，预热 3 次后各跑 30 次，两轮的中位数：关闭时 10.6、10.8 ms，开启时 11.6、11.4 ms，多约 1 ms。用户自己的 rc 越重，这 1 ms 占的比例越小。
9. **关掉**：`[shell] integration = false`。

## 9. 已知限制和待定

- zkbd 的键盘定义（`/etc/zshrc` 第 25 行）在注入时会到 Sotty 的目录里找，找不到。【推断】用 zkbd 的人很少；修的话要在 `/etc/zshrc` 之前就还原 `ZDOTDIR`，那样 Sotty 就拿不到 `.zshrc` 这个挂 hook 的时机。v1 接受这个限制，写进文档。
- `exec zsh` 之后这个 tab 没有集成（§5）。嵌套的 shell 和 `exec zsh` 都读用户自己的 `.zshrc`，如果它重设 PATH，`sotty` 命令就不在 PATH 里了（§4）。
- **嵌套的 shell 不发序列**：`sudo -s`、在 tab 里再敲 `zsh`、tmux 里的 shell 都没有集成。这期间外层 shell 不会再发 OSC 7 和 133，于是：
  - Duplicate、⌘T 用的还是外层 shell 进嵌套 shell 之前发的目录；
  - 133 停在 C（外层 shell 认为命令还在跑），直到嵌套 shell 退出、外层回到提示符才发 D。在这期间，依赖"光标在提示符上"的功能（^L 推进 scrollback、⌘K 的 ClearedAtPrompt）都不会触发，按没有集成处理。
- **命令运行期间的目录**（sotty-f6 定，单独提交实现）：sotty-core 现在不告诉 app 是否处在 133 C 和 D 之间，v1 先不靠这个状态：
  - 前台进程组就是 shell 本身（在提示符下）时，照旧先用 OSC 7；
  - 前台是别的进程（命令在跑，包括 `sudo -s`、嵌套 zsh、tmux 客户端）时，先用**前台进程组**的 cwd（PTY 的 `tcgetpgrp`，再 `proc_pidinfo`），读不到（root 的进程、进程刚退出）时退回 OSC 7。不用 shell 进程的 cwd：嵌套 shell 期间外层 shell 没动，它的 cwd 和旧的 OSC 7 是同一个目录。
  - 【推断】代价：`vim` 这类程序运行时拿到的是它的 cwd，一般就是 shell 的目录，差别不大，只是丢了符号链接路径。tmux 客户端的 cwd 是启动它的目录，不是 tmux 里当前 pane 的目录，这种情况仍然不对。
  - 后续项：sotty-core 暴露当前的语义区（prompt、input、output），接口由 sotty-f6 定。有了它，C 之后收到的 OSC 7（命令里面的程序自己发的）可以照常用。
- v1 只做 zsh。bash 和 fish 后来加上了，见 §10。
- **用户的 `.zprofile` 里 `setopt NO_RCS`**：zsh 读完 `.zprofile` 就停，Sotty 的 `.zshrc`、`.zlogin` 都不会读到，没有地方收尾，最后 `$ZDOTDIR` 停在 Sotty 的目录（不导出，不会泄漏给子进程），`SOTTY_*` 变量也留在 shell 里（同样不导出）。这是和普通 zsh 的已知差异，v1 不修（复查员 ac9b7c83 记录）。
- **NO_UNSET**：用户的启动文件开了 `setopt nounset` 时，Sotty 脚本里所有可能读到未设变量的地方都写成 `${VAR-}`，后面的文件照常读（VS Code 原文在这里会报 "parameter not set"，后面的用户文件全都不读，HISTFILE 留在集成目录里）。测试 `nounset_in_the_users_files_does_not_stop_startup` 覆盖 `.zshenv`、`.zprofile` 两种，以及没有 `.zshrc`、读 Sotty 的 `.zlogin` 的情况；每个 PTY 测试结束时还检查集成目录里没有多出文件。
- 【已做】`$PWD` 很长时，每个提示符多 0.46 ms（复查员实测），几乎都花在 `__sotty_update_cwd` 的逐字节百分号编码循环上。现在先用一个 glob 判断，只有安全字符时原样输出，否则用一次模式替换（ceea631b）。
- 【已做，sotty-f6 2026-10-21 定】p10k 每个提示符把自己的 precmd 挪到最后、重建 PROMPT，Sotty 加在 PS1 上的 A、B 从第二个提示符起就没了（§5）。现在 Sotty 在用户的 `.zshrc` 之前设 p10k 的强制开关，由 p10k 自己发。最初定的是下面实验里的 (c)（替用户设 `POWERLEVEL9K_TERM_SHELL_INTEGRATION=true`），复查发现它挡住了新用户的配置向导，热重载关着时还会两边都不发，改成了这个开关（§5）。
  - **测试**：p10k 风格的 fixture `P10K_STYLE`，照 d05a1b00 模仿：
    - 函数名 `_p9k_precmd`，每次把自己挪到最后、整个重写 PS1；
    - 初始化在 precmd 里做，参数签名（`POWERLEVEL9K_*` 和强制开关）变了就重新初始化，`POWERLEVEL9K_DISABLE_HOT_RELOAD=true` 时只初始化一次；
    - 第一次初始化时没有 `POWERLEVEL9K_*` 就记下"要弹向导"；
    - 开着时发 A、B、`133;C;`、D，空回车也补一对 C、D；
    - `P10K_CONFIG` 模拟 `~/.p10k.zsh`：`unset -m` 再设 `POWERLEVEL9K_LEFT_PROMPT_ELEMENTS`。
  - 用例：
    - `a_p10k_style_framework_is_asked_to_send_the_marks`：每个提示符都带 A、B，C、D 全是框架的，框架只初始化 1 次，不弹向导；
    - `a_new_p10k_user_still_gets_the_wizard`：没有配置时照常走向导条件，Sotty 不设任何 `POWERLEVEL9K_*`；
    - `re_sourcing_the_p10k_config_keeps_the_marks`：重新 source 配置以后标记不丢、不重新初始化；
    - `an_explicit_false_is_overridden_like_kitty_does`：显式 false 也由框架发；
    - `p10k_initialized_at_the_end_of_zshrc_sends_the_marks`：关了热重载、在 `.zshrc` 末尾就初始化；
    - `p10k_initialized_before_sotty_falls_back_to_sottys_marks`（防御，真实 p10k 没有这条路径）：在用户的 `.zshenv` 里就初始化完，关着热重载时 Sotty 自己发，开着时框架重新初始化后接手；
    - `a_switch_set_before_sotty_is_left_alone`：`.zshenv` 里先设了只读的 0，启动不报错，值还是 0，标记由 Sotty 自己发；
    - `p10k_integration_and_title_opt_outs_are_respected`：p10k 卸掉后只剩内部变量时 Sotty 照发，开关是不导出的整数；
    - `unsetting_the_flag_in_zshrc_turns_the_hooks_off`：开关也一起 unset。
  - 【实测】变异检查：去掉设开关、`__sotty_marks_wanted` 里的两个判断之一、关掉集成时的 unset、收尾时 unset 辅助变量，任何一处都有测试失败。
  - **开销**【实测】`__sotty_marks_wanted` 每次调用的耗时。条件：zsh 5.9，机器负载约 10，`zsh -f` 里循环 20 万次，跑 8 轮取最小值。
    - 空函数是 3.1–3.2 µs（循环和函数调用本身的开销）；新的判断是 4.0 µs（没装 p10k）、4.3 µs（p10k 在场）；
    - 跑过命令的提示符调用它 3 次（D、加前后缀、C），比空函数多约 3 µs；
    - 旧做法（判断加每个 precmd 的 `__sotty_p10k_integration`）同样算法下约 9–15 µs。复查员实测旧做法每个提示符多 4 µs（没装 p10k）、4–10 µs（p10k），原来写的约 1.2 µs 偏小。
  - 下面是定方案之前的实验记录。
  - **实验**【实测，模拟】：照 Sotty 的注入方式经 PTY 起 `zsh -l -i`，等每个提示符画完再发下一行，每种做法各一份改过的 `.zshrc`。fixture 同上，另有 p10k 风格加 `.p10k.zsh` 里显式写 false、普通 `PS1`、排在 Sotty 前面重写 PS1 的框架、用户自己的 `zle-line-init`。实验脚本在 sotty-e2 的 scratchpad（`p10kexp/`），没有进仓库。
    | 做法 | p10k 风格，8 个提示符 | 显式 false | 中途重新 source `~/.p10k.zsh` | 非 p10k 用户 | 每个提示符多花 |
    |---|---|---|---|---|---|
    | 现状 | 只有第 1 个 | 只有第 1 个 | — | 全部都带 | — |
    | (a) `zle-line-init` 里补上标记再 `zle reset-prompt`（`add-zle-hook-widget`） | 全部 | 全部 | 全部 | 全部，不触发 reset；用户的 `zle-line-init` 照常调用（7 次） | 每个提示符**多画一遍**（41 个提示符画了 81 次）；fixture 上 PTY 往返中位数多约 0.1 ms，真实 p10k 的提示符展开更重，没量 |
    | (b) 每次 precmd 把 `__sotty_precmd` 挪到最后 | 全部 | 全部 | 全部 | 全部，不挪（0 次） | 约 1.2 µs（当时的估计，偏小）；和 p10k **每个提示符都互相挪一次**（8 个提示符挪了 7 次） |
    | (c) 用户的 `.zshrc` 之前设 `POWERLEVEL9K_TERM_SHELL_INTEGRATION=true` | 只有第 1 个：被 `unset -m` 清掉 | 只有第 1 个 | — | 全部，但变量留在了非 p10k 用户的 shell 里 | — |
    | (c) 用户的 `.zshrc` 之后、第一个提示符之前，p10k 在场（`precmd_functions` 里有 `_p9k_precmd`）且变量没设时设成 true，只设一次 | 全部，由 p10k 自己发 | 只有第 1 个（尊重 false） | 从重新 source 之后又只剩第 1 个 | 全部，不设变量 | 0 |
    | **(c) 同上，并且每个 precmd 再查一次**（Sotty 的 precmd 排在 p10k 前面，先把变量设回去） | 全部，由 p10k 自己发；p10k 只初始化 1 次 | 只有第 1 个（尊重 false） | 全部，p10k 不重新初始化 | 全部，不设变量 | 写的是约 1.2 µs，复查实测 4–10 µs |
  - 当时对 (c) 的逐项分析（第一个提示符的初始化次数、`p10k reload`、区分"没设"和"显式 false"）和推荐理由都针对替用户设变量的做法，已经被强制开关取代，删掉了；见 git 历史 1f3e29ea。
  - 待用户手动验证（收进 §5 的手动步骤）：真实 p10k 默认配置下每个提示符都有 A、B；transient prompt 打开时有没有错位；空回车被当成空命令时界面上有没有可见的差别。
- 【已解决】p10k 在 `ITERM_SHELL_INTEGRATION_INSTALLED=Yes`、kitty、Warp 时会强制自己发 133。Sotty 现在看的是 p10k 初始化后的实际状态 `_POWERLEVEL9K_TERM_SHELL_INTEGRATION`，这些情况都包含在内，不会两边都发（§5）。
- 已定（sotty-f1）：hook 部分移植 VS Code 的骨架（§2）；oh-my-zsh 在场或者 `DISABLE_AUTO_TITLE=true` 时 Sotty 不设标题（§5）。
- 【待用户确认】§8 第 1 条：开启后默认显示目录和命令行作标题。

## 10. bash 和 fish（2026-10-27）

> 方案 sotty-10 批准，sotty-term 和 appcore 的接口 sotty-d9 定。实现 sotty-e2。【实测】项在 macOS 27.0.1 上，经 PTY、临时 HOME，用 `/bin/bash` 3.2.57、Homebrew 的 bash 5.3.20 和 fish 4.9.3。

### 10.1 注入方式

- **接口**：`shell_integration::injection(enabled, shell, dirs, inherited_zdotdir) -> Injection { env, args, argv0 }`。shell 按文件名认 `zsh`、`bash`、`fish`。sotty-term 的 `pty::Options` 加了 `default_shell_args` 和 `default_shell_argv0`（`Argv0::Login` 是默认值，`Argv0::Name` 不加 `-`），只在起默认 shell 时用。macOS 上交给 `/bin/zsh -fc` 的 `exec -a <argv0> <shell> <args…>` 每一项按需加单引号；不带参数、Login 时和以前逐字节相同。
- **bash**：【实测】bash 作为登录 shell（argv[0] 是 `-bash`）时不认 `--init-file`，加 `--posix` 也不行，3.2 和 5.3 都一样。环境里设 POSIXLY_CORRECT 加 ENV，在 5.3 上能用，3.2 不行，而且会让用户的文件在 posix 模式下跑。所以改用 argv[0] `bash`（非登录）加 `--init-file <dir>/bash/sotty.bash`，macOS 上再设 `SOTTY_BASH_LOGIN=1`，由脚本照登录 shell 的顺序读：`/etc/profile`，再读 `~/.bash_profile`、`~/.bash_login`、`~/.profile` 里第一个可读的。没有 `SOTTY_BASH_LOGIN` 时（别的平台默认 shell 不是登录 shell）只读 `~/.bashrc`。
- **fish**：【读文档】fish 4.0.0 起自己用 OSC 133 标记提示符和命令输出，OSC 7 对所有终端都发；4.3.0 起也发 B。用户可以用 `fish_features no-mark-prompt` 关掉标记。【实测】4.9.3 每个提示符发 OSC 7、OSC 0 标题、`133;A;click_events=1`、`133;B`，命令前发 `133;C;cmdline_url=…`，命令后发 `133;D;<退出码>`，空回车不发 C 和 D。sotty-vt 只看第一个字母，后面的选项不影响。所以 Sotty 不移植 fish 脚本，只用 `-C 'source <dir>/fish/sotty.fish'`（【实测】在 conf.d 和 config.fish 之后跑，argv[0] 是 `-fish` 时仍是登录 shell）把 `SOTTY_BIN_DIR` 加进 PATH（`set -gx`；`fish_add_path` 会写 universal 变量）。
- **fish 3 不支持**：只加 PATH，没有提示符标记，以后有人要再做。
- **fish 的标题和 zsh、bash 不一样**：用 fish 自己的 `fish_title`（用户可以改）。【实测】默认是命令加缩写的目录（`false /U/h/D/m/h/sotty`），提示符下是缩写的目录；zsh、bash 那边是命令本身或 `~` 开头的完整目录。
- 脚本目录：`shell-integration/{zsh,bash,fish}`，`ScriptDirs` 按各自的入口文件（`.zshrc`、`sotty.bash`、`sotty.fish`）分别判断，缺了哪个只是那种 shell 不注入。Xcode 工程的拷贝阶段、`package-macos.sh` 的检查、`third-party-licenses.sh`（bash 也登记 VS Code）都跟着改了。
- 来源：`bash/sotty.bash` 移植 VS Code 的 `shellIntegration-bash.sh`（同一个 commit 74481a3，MIT），文件头、`LICENSE-vscode.txt`、`Sotty:` 标注照 §2。`fish/sotty.fish` 是 Sotty 自己写的。

### 10.2 bash 的 hook

- 发的和 zsh 一样：提示符前后加 `133;A`、`133;B`（写进 PS1，`\[ \]` 包住）；命令前 `133;C` 和标题；跑过命令的下一个提示符发 `133;D;<退出码>`，空回车不发；每个提示符发 OSC 7（逐字节百分号编码）和标题（目录，`$HOME` 缩成 `~`）。第一个提示符时把 `SOTTY_BIN_DIR` 加到 PATH 最前面（已经在、带冒号、不是目录时不加）。
- 用 PROMPT_COMMAND 加 DEBUG trap 实现：
  - 用户的 PROMPT_COMMAND 先跑，`$?` 是命令留下的。PROMPT_COMMAND 是数组时，和 bash 自己的规则一样：5.1 起每一项都跑，更早的版本只跑第 0 项。之后在提示符下又往 PROMPT_COMMAND 里加了东西（`PROMPT_COMMAND+=…`、后来加载的工具），Sotty 在那个提示符上把它收进来，从下一个提示符起由 Sotty 接着跑；里面带着的 `__sotty_prompt_cmd` 调用什么都不做。
  - 用户原有的 DEBUG trap 串起来，每条命令都照常跑。用户的文件读完就把它取下来，sotty.bash 最后才接上，所以它不为 sotty.bash 自己的命令跑。
  - 装了 bash-preexec 时改挂它的 `precmd_functions`、`preexec_functions`，不碰 PROMPT_COMMAND 和 DEBUG trap。
- `SOTTY_INJECTION`、`SOTTY_BASH_LOGIN` 在用户的文件运行之前就 unset，留在 shell 里的只有不导出的 `SOTTY_SHELL_INTEGRATION`。用户在启动文件里 unset 它就不装 hook，但登录 shell 的模拟照旧。
- 用户的文件开了 `set -u` 也不会让启动停在半路：可能没设的变量都写成 `${VAR-}`。`builtin local x=$y` 会按空格拆词（3.2 和 5.3 都是），所以都加了引号。

### 10.3 已知差异（bash 不是真的登录 shell）

- `shopt login_shell` 是 off，启动文件里按它分支的写法会走另一边（测试 `bash_login_shell_option_is_off` 钉住了这个行为）。
- 退出：真的登录 bash 先读 `~/.bash_logout`，再跑 EXIT trap【实测，exit 和 Ctrl-D 都是，3.2 和 5.3 一样】。Sotty 在用户的文件读完以后装一个 EXIT trap：先读 `~/.bash_logout`，再跑用户文件里设的 EXIT trap。用户之后再设 EXIT trap，会把它盖掉，`~/.bash_logout` 就不读了。没有每个提示符都检查一次：那样每个提示符要多一次命令替换，3.2 上要 fork。
- `$0` 是 `bash`，不是 `-bash`，按 `$0` 判断登录 shell 的写法会走另一边（`bash_dollar_zero_is_bash`）。
- 关 tab（SIGHUP）时：【实测】真的登录 bash 只跑 EXIT trap，不读 `~/.bash_logout`（3.2、5.3）。Sotty 的 EXIT trap 本身看不出 shell 为什么退出（【实测】`$?`、`$BASH_COMMAND`、5.3 的 `BASH_TRAPSIG` 在挂断和正常退出时一样），所以先往 `/dev/tty` 写一个属性复位 `\e[m`：挂断以后终端写不进去，写不进去就不读 `~/.bash_logout`。这次写放在子 shell 里，因为 3.2 上写失败的字节会留在缓冲里，跟着下一次输出一起写出去。
  - 已知差异：手动 `kill -HUP` 一个还连着终端的 shell 时，终端还能写，所以仍会读 `~/.bash_logout`【实测，3.2、5.3；真的登录 bash 不读】。
  - 已知差异：没有控制终端时（`setsid` 起的、stdin 是管道），`/dev/tty` 打不开，sotty.bash 不读 `~/.bash_logout`，真的登录 bash 会读【复查员实测】。【推断】产品里走不到：sotty.bash 只注入 Sotty 自己在 PTY 上起的 shell。
  - 这个判断依赖时序：sotty-term 关 tab 时先发 SIGHUP，紧接着关 master（`hang_up_spawned`、`Adopted::hang_up`），bash 跑 EXIT trap 时终端已经写不进去。【复查员实测】bash 3.2 上关 master 晚 2 ms 以上就会读 `~/.bash_logout`；5.3 上 master 一直没关、也没人读时也会读。以后在发 SIGHUP 和关 master 之间加了耗时的步骤，这个判断就会失效，要先跑 `bash_skips_bash_logout_when_its_tab_closes`。
  - 已知差异：负载重时 bash 3.2 关 tab 偶尔仍会读 `~/.bash_logout`。【实测】main d5016490 上整个 appcore lib 并行跑 12 次，`bash_skips_bash_logout_when_its_tab_closes` 挂 1 次，都是 /bin/bash，log 是 `logout`、`exittrap`；复查员跑 7 次挂 2 次，同样的结果。【推断】3.2 在 SIGHUP 和关 master 之间跑了 EXIT trap，那时终端还能写。5.3 没碰到过。这个窗口去不掉（下一条），所以测试在 3.2 上也接受这个结果。
  - 不能改成先关 master 再发 SIGHUP（2026-10-27 试过，没合）：先关的话不会再读 `~/.bash_logout`，但 bash 5.3 偶尔连用户的 EXIT trap 都不跑。【实测】`bash_skips_bash_logout_when_its_tab_closes` 单测 8 路并行、各跑 25 次：先发后关 0/200；先关后发 4/200；先关后发、关之前再停 300 ms 是 1/200。失败的都是 5.3，log 是空的。在 trap 里打点，失败的那次 trap 的第一条命令都没跑完。【推断】关 master 时，bash 同时碰到读 tty 返回 EOF 和内核发来的 SIGHUP，偶尔先按 EOF 正常退出、开始跑 EXIT trap，再处理 SIGHUP，在 trap 中途退出；先发 SIGHUP 时终端还活着，bash 一定走信号退出。在关之前多停一会儿放大不了这个竞争，所以也写不成能稳定抓到"顺序改反"的测试。按 `$?` 判断、自己接 SIGHUP 这两条（上下两条）同样不通。
  - 没有改用自己接 SIGHUP 的办法：【实测】bash 5.3 在 trap 里恢复默认处理、再给自己发 SIGHUP 时，连 EXIT trap 都不跑。其他两种接法也不通（2026-10-27 原型，照 sotty-term 的方式挂断，3.2 和 5.3 各试提示符下、有后台作业、前台命令在跑、作业被 Ctrl-Z 停住四种情况）：HUP trap 里直接 `exit`：3.2 四种都对，5.3 前台命令在跑以外的三种都不跑 EXIT trap，真的登录 bash 都跑【实测】。HUP trap 只记一个标志、给作业转发 SIGHUP、等 bash 读终端失败自己退出，退出时看到标志就不读 `~/.bash_logout`：【实测】`~/.bash_logout` 不读了、作业也都结束了，但 3.2 在前台命令结束以后，提示符前发的标记写不进挂断的终端，留在缓冲里，最后写进了用户 EXIT trap 重定向到的文件；trap 里把 stdin、stdout、stderr 都换成 `/dev/null` 也一样；【推断】手动 `kill -HUP` 一个还连着终端的 shell 时它不会退出，和 bash 的默认行为不同。另外接了以后 bash 要等前台命令结束才跑 trap：【实测】当时 sotty-term 关 master 只挂断会话首进程，前台的 `sleep 30`（默认处理 SIGHUP）收不到，6 秒后 bash 和它都还在；sotty-term 改成也给前台进程组发 SIGHUP 以后，这一条不再成立。
  - 【实测】bash 3.2 挂断时多半连 EXIT trap 都不跑，真的登录 shell 也一样：经 sotty-term 挂断 10 次，真的登录 shell 0 次跑了、Sotty 1 次。测试是 `bash_skips_bash_logout_when_its_tab_closes`，它走 sotty-term 的 `Pty` drop；3.2 上它测不稳，所以 `bash_tty_check_after_hangup_leaves_nothing_behind` 另外在挂断的终端上直接跑那个条件，3.2 上换成 `{ …; }` 时它会失败。sotty-term 关 tab 的挂断方式改了以后要再跑一遍。
- `logout` 在非登录 shell 里会报错，所以 Sotty 定义了一个 `logout` 函数，行为和 `exit` 一样；用户自己定义了 `logout` 函数或 alias 时不覆盖。
- 用户的 DEBUG trap 不再为 PROMPT_COMMAND 里的命令跑：那些命令现在在 Sotty 的函数里执行，DEBUG trap 不进函数。启动时它还会为 Sotty 的两条命令各跑一次：读完用户的文件以后，取下它的那两条（`bash_users_debug_trap_skips_sottys_startup`）。每个提示符它还会为 PROMPT_COMMAND 里的 `__sotty_prompt_cmd` 跑一次；用户自己没设 PROMPT_COMMAND 时，真的 bash 这时什么都不跑。放进函数里取不了：bash 在函数运行期间清掉 DEBUG trap，返回时再放回去。
- 在提示符下往 PROMPT_COMMAND 追加命令，追加的那一轮标记会错一次：bash 已经拿着一份旧的 PROMPT_COMMAND，在 Sotty 之后自己再跑一遍加上的命令，DEBUG trap 把它当成用户的命令，多发一个 `133;C`，下一条命令就不发了。从下一个提示符起正常（`bash_prompt_command_added_at_a_prompt`）。
- 在提示符下把 PROMPT_COMMAND 整个换掉（比如重新 source 一个直接给它赋值的 `.bashrc`）以后，`__sotty_prompt_cmd` 不再运行，提示符和命令的标记、OSC 7、标题都不发了，新开的 tab 才恢复。Sotty 没有别的地方能在每个提示符前跑代码。
- 在提示符下退出（Ctrl-D、关 tab）时，bash 4 及以后会多发一个 `133;C` 和标题。bash 跑 trap 时不更新 `$BASH_COMMAND`，DEBUG trap 在 EXIT trap 之前也会跑，看到的是旧值。【实测】3.2 里旧值是 Sotty 在提示符前跑的最后一条命令（`__sotty_` 开头），`__sotty_debug` 跳过它，不多发；5.3 里是用户上一条命令，还没跑过命令时是 sotty.bash 的最后一条，分不出来。只实测了 3.2 和 5.3，4.x 和 5.0–5.2 按 5.3 算（`bash_end_of_input_at_a_prompt`）。【推断】这时 tab 马上就关了，影响不大。
- 标题里的命令是 `$BASH_COMMAND`，也就是 alias 展开后的第一条简单命令（`ls | grep x` 显示 `ls`），不是整行。从 history 取整行，每条命令要多 fork 一次。
- `SOTTY_BIN_DIR` 和 PATH 里已有的项按原样比较，zsh 那边会先规范化（`//`、`/.`）再比。

### 10.4 测试

- appcore `shell_integration.rs` 的单元测试：zsh 的 `Injection` 和以前一样（只有环境变量，Login）；bash、fish 的参数和 argv[0]；关掉、不认识的 shell、没有目录、路径不是 UTF-8 时都等于不注入；Debug 里没有路径。
- sotty-term：默认情况的 exec 行逐字节不变；`zsh_quote` 的各种字符；经真的 `/bin/zsh -fc` 起放在带空格和单引号目录里的 shell，argv[0] 和参数原样到达。
- `shell_integration/bash_fish_tests.rs` 经 PTY 跑真的 shell，用 `env -i`、临时 HOME，和 Sotty 一样经 `/bin/zsh -fc 'exec -a …'` 起。关 tab 的用例 drop sotty-term 的 `Pty`，和 Sotty 关 tab 走同一条路。bash 设 `HISTFILE=/dev/null`，fish 设空的 `fish_history`，都不写历史。每个用例结束时检查脚本目录里没有多出文件。机器上有的 bash 都跑一遍（`/bin/bash`，以及 Homebrew 的），没有 fish 时跳过并打印 skipped。
  - bash 覆盖：登录 shell 读文件的顺序、非登录读 `~/.bashrc`、`login_shell` 是 off、`$0`、`~/.bash_logout` 和 EXIT trap 的顺序（包括 `logout`、之后再设 trap、关 tab）、在提示符下 Ctrl-D 的标记、不覆盖用户的 `logout`、变量不泄漏（用户的文件、它们的子进程、提示符下的命令）、`set -u`、各种标记、用户的 PROMPT_COMMAND 和 DEBUG trap（包括启动时它跑几次）、PROMPT_COMMAND 数组、提示符下追加 PROMPT_COMMAND（字符串和数组）、bash-preexec（最小替身）、unset 开关（包括放回 DEBUG trap）、`SOTTY_BIN_DIR` 的各种情况（包括像 direnv 那样在 PROMPT_COMMAND 里放回 PATH）、OSC 7 对 255 个字节值和非 UTF-8 的编码（UTF-8 和 C 两种 locale）、标题的清理和截断。
  - fish 覆盖：自己发标记、每个提示符只有一个 `133;A`、仍是登录 shell、`SOTTY_BIN_DIR` 的各种情况、不写 universal 变量、`fish_quote` 经真的 fish 读回原样。
- 【待验证】真窗口：把默认 shell 换成 bash 或 fish 以后在 Sotty 里看提示符跳转、⌘K、标题、新 tab 的目录。手动步骤交给 sotty-10。

