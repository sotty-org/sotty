# zsh shell integration 设计草案

> 状态：草案，待 kelp-f1 审。作者 kelp-22。
> 标注：【事实】有源码、实测或一手资料支撑；【实测】本机实验结果（macOS 27.0.1，zsh 5.9）；【推断】没有直接证据；【待验证】需要原型或用户手动确认。

## 0. 结论速览

- Kelp 启动 zsh 时把 `ZDOTDIR` 指到自带的一个目录，那里的 `.zshenv`、`.zprofile`、`.zshrc`、`.zlogin` 先照常加载用户自己的同名文件，再装上 Kelp 的 hook，最后把 `ZDOTDIR` 还原。用户不用改任何配置。
- v1 只做三件事：OSC 7（当前目录）、OSC 133 A/B/C/D（提示符和命令的边界、退出码）、标题（OSC 2）。不包装 sudo、ssh。
- 包装层逐文件移植 VS Code 的 zsh 脚本（MIT）；Ghostty 的 zsh 集成是 GPLv3，不用（§2）。
- 配置 `[shell] integration = true`，默认开。只影响新开的 tab。
- 用户能看到的变化见 §8，要先给用户确认。

## 1. 为什么做

- 【事实】macOS 自带的 zsh 只在 `TERM_PROGRAM=Apple_Terminal` 时发 OSC 7（`/etc/zshrc` 第 74 行按 `/etc/zshrc_$TERM_PROGRAM` 加载）。Kelp 里默认的 zsh 什么都不发。
- 【事实】kelp-vt 已经解析 OSC 133 A/B/C/D 和 OSC 7（`terminal/osc.rs`），app 已经在用：`PromptStart` 结束前台 agent 的状态，`CommandStart` 马上探测一次进程（`app.rs` 的 `CoreEvents` 处理）；kelp-vt 在提示符行上按 ^L 时把屏幕推进 scrollback（`ops.rs` 的 `erase_display`）；跳到上一个、下一个提示符（`ViewportScroll::PrevPrompt` / `NextPrompt`）。这些现在都因为没人发 OSC 133 而用不上。
- 新 tab 的目录现在靠第二级（shell 进程的 cwd，`proc_pidinfo`），拿到的是物理路径（`/private/tmp`，不是用户 `cd` 进去的 `/tmp` 或符号链接）。有 OSC 7 以后用 shell 的 `$PWD`。
- Clear（⌘K）在提示符上时要整屏清掉再让 shell 重画（kelp-f1 已定，照 Ghostty），前提是内核知道光标在提示符上，也就是要有 OSC 133。
- 【推断】用户报的"放大后提示符停在中间"：kelp-vt 现在改尺寸时不看提示符标记（`git grep PROMPT` 只有 osc、screen、selection、snapshot 用到）。有了 OSC 133，内核才有条件在 reflow 时特殊处理提示符行，但这要 kelp-52 另外做，shell integration 本身不解决它。

## 2. 来源和许可

- 【事实】kelp-f1 最初建议移植 Ghostty 的 `src/shell-integration/zsh`。Ghostty 仓库整体是 MIT，但这个目录下的 `.zshenv` 和 `ghostty-integration` 两个文件，文件头都写明 "Based on (started as) a copy of Kitty's zsh integration. Kitty is distributed under GPLv3, so this file is also distributed under GPLv3"（ghostty main b58ef1d）。按 AGENTS.md，GPL 的代码只能借鉴设计，不能移植，所以不用。
- **如实说明**：2026-10-20 我（kelp-22）在发现这一点之前，把 Ghostty 的 `.zshenv`（61 行）完整打印出来读过一遍。它做的是：还原用户的 `ZDOTDIR`，source 用户的 `.zshenv`，交互式时加载集成脚本。`ghostty-integration` 只看了开头的许可声明。下载的文件随即删掉，之后没有再打开 Ghostty 或 kitty 的 zsh 文件。
- 为什么不影响：包装层逐文件移植 VS Code 的脚本（下一条），每一段都能和 VS Code 的原文对照，不依赖读过的 Ghostty 文件。用 `ZDOTDIR` 包一层这个做法本身来自 zsh 手册的启动文件顺序，VS Code、Ghostty 都这样做，不是哪一家的代码。kelp-f1 同意由我继续写；复查时，复查员会拿实现和 VS Code 原文逐段对照。
- **包装层的来源**：VS Code `src/vs/workbench/contrib/terminal/common/scripts/` 下的 `shellIntegration-env.zsh`、`shellIntegration-profile.zsh`、`shellIntegration-rc.zsh`、`shellIntegration-login.zsh`（microsoft/vscode main 74481a3，MIT，Copyright (c) Microsoft Corporation）。同目录的 `cgmanifest.json` 登记的第三方组件只有 posh-git（PowerShell 用，MIT），zsh 脚本里没有。
  - 按 AGENTS.md：文件头写上游路径和 commit、保留版权声明，许可全文放在同一目录，改动处标 `Kelp:`，登记进 `scripts/third-party-licenses.sh` 的 vendored 列表。
  - 去掉的部分（标 `Kelp:` 说明）：VS Code 自己的 OSC 633 属性、环境变量上报和 nonce、Python 自动激活、`VSCODE_ENV_*` 环境变量集合、`VSCODE_PATH_PREFIX`、agent 用的 history 和 bang 修正。
- **hook 部分**（OSC 133、OSC 7、标题）：kelp-f1 定的是按公开规范自己写。规范是 FinalTerm 的 semantic prompts 和 Per Bothner 的 semantic-prompts 提案（OSC 133），以及 OSC 7 的 `file://host/path`。
  - 【建议，待 kelp-f1 定】VS Code 的 `shellIntegration-rc.zsh` 里本来就有一套 precmd、preexec 加 PS1 前后缀的骨架（MIT），把 633 换成 133 就能用，也能逐段对照。我倾向直接移植这部分，OSC 7 和标题标成 `Kelp:` 新增。两种做法都不涉及 GPL。
- Ghostty 的 `src/termio/shell_integration.zig` 是 MIT（没有 GPL 文件头），只参考它判断 shell 的方式（看 argv[0] 的 basename）和设环境变量的方式（原来的 `ZDOTDIR` 存到另一个变量里），不移植代码。

## 3. 注入方式

**什么时候注入**：配置 `shell.integration` 为 true，并且要启动的 shell 的 basename 是 `zsh`。
- 没指定 shell 时，kelp-term 按 `$SHELL`、再按 passwd 里的登录 shell 选（`kelp-term/src/pty/unix.rs`），在 macOS 上经 `/usr/bin/login -flp` 启动，`-p` 保留环境变量，所以 `ZDOTDIR` 能传进去。
- app 要知道最终会用哪个 shell，才能判断要不要注入：需要 kelp-term 把这段选择逻辑公开成一个函数（§6）。
- bash、fish 等 v1 不注入，照常启动。

**环境变量**（只加在这个 tab 的子进程上，见 §6）：

| 变量 | 值 | 谁清掉 |
|---|---|---|
| `ZDOTDIR` | Kelp 的 `shell-integration/zsh` 目录 | 启动文件读完后还原成用户原来的值，或者 unset |
| `KELP_USER_ZDOTDIR` | Kelp 进程自己环境里的 `ZDOTDIR`，没有就是 `$HOME` | 启动文件读完后 unset |
| `KELP_INJECTION` | `1` | 同上 |

（对应 VS Code 的 `USER_ZDOTDIR`、`VSCODE_INJECTION`，名字换成 `KELP_` 前缀。和 VS Code 不同的是，这两个变量用完就 unset，不留在用户的环境里，也不会被子进程继承。）

**登录 shell 的读取顺序**（Kelp 在 macOS 上总是启动登录 shell）。【事实】zsh 手册的 STARTUP/SHUTDOWN FILES 一节；macOS 上没有 `/etc/zshenv`、`/etc/zlogin`：

1. `$ZDOTDIR/.zshenv`（Kelp 的）：临时把 `ZDOTDIR` 换成用户的，source 用户的 `.zshenv`。用户的 `.zshenv` 自己改了 `ZDOTDIR`（常见写法是 `ZDOTDIR=~/.config/zsh`）时，记下新值作为用户的 `ZDOTDIR`，再换回 Kelp 的。
2. `/etc/zprofile`（`path_helper`）。
3. `$ZDOTDIR/.zprofile`（Kelp 的）：login 并且没有 `NO_RCS` 时 source 用户的 `.zprofile`。
4. `/etc/zshrc`。【事实】它第 16 行设 `HISTFILE=${ZDOTDIR:-$HOME}/.zsh_history`。这时 `ZDOTDIR` 还是 Kelp 的目录，所以下一步要改回来；第 25 行从 `${ZDOTDIR:-$HOME}/.zkbd` 读 zkbd 的键盘定义，这一条修不了（见 §9）。
5. `$ZDOTDIR/.zshrc`（Kelp 的）：先把 `HISTFILE` 设回 `$KELP_USER_ZDOTDIR/.zsh_history`，再 source 用户的 `.zshrc`，最后装 hook（§4）。hook 装在用户的 `.zshrc` 之后，precmd 里排在最后执行，p10k、starship 这类框架重建完 `PS1` 之后，Kelp 才加标记。
6. `$ZDOTDIR/.zlogin`（Kelp 的）：source 用户的 `.zlogin`，然后把 `ZDOTDIR` 还原，unset `KELP_USER_ZDOTDIR` 和 `KELP_INJECTION`。

非登录的交互式 shell（`SpawnOptions.shell` 显式指定、不带 `-l` 时）：没有第 2、3、6 步，还原放在 `.zshrc` 末尾（VS Code 也是这样处理的）。

每个文件都防重复 source（VS Code 的 `*_INITIALIZED` 变量），用户在 Kelp 里再开一个 `zsh` 时，`ZDOTDIR` 已经还原，新的 shell 不经过 Kelp 的目录。

## 4. hook 做什么

都只在交互式 shell 里装，用 `add-zsh-hook`，不覆盖用户的 `precmd`、`preexec`。

- **precmd**（每次显示提示符之前，排在用户的 hook 之后）：
  1. 先取 `$?`；
  2. 上一轮执行过命令（preexec 置过标记）时发 `OSC 133;D;<退出码>`。直接按回车、Ctrl+C 清空输入时不发 D：kelp-vt 不要求成对，发了反而会多一次 `CommandFinished`；
  3. 发 OSC 7：`file://$HOST$PWD`，路径按 RFC 3986 百分号编码（空格、`%`、非 ASCII、控制字符）。kelp-vt 解码后拒绝带控制字符和 bidi 字符的路径；
  4. 标题：OSC 2 设成 `%~`（家目录缩写成 `~`）的展开结果，去掉控制字符；
  5. 给 `PS1` 加前缀 `%{\e]133;A\a%}` 和后缀 `%{\e]133;B\a%}`。框架每次 precmd 都会重建 `PS1`，所以每次都检查，已经有了就不重复加；`%{…%}` 告诉 zle 这些字节不占宽度。A 放在 `PS1` 里而不是 precmd 里直接打印：zle 重画提示符（改尺寸、`reset-prompt`）时 A 会跟着再发一次，新画出来的提示符行也会被标记。
- **preexec**（回车执行命令之前）：
  1. 把 `PS1` 恢复成加标记之前的样子（VS Code 的做法：命令执行期间如果有程序读 `PS1`，不会看到标记）；
  2. 发 `OSC 133;C`，置"执行过命令"的标记；
  3. 标题设成命令行的第一行，去掉控制字符，最长 100 个字符。
- `PS2`（续行提示符）v1 不加标记。

## 5. 和用户已有配置的兼容

- **oh-my-zsh**：它的 termsupport 默认在 precmd、preexec 里设标题（`DISABLE_AUTO_TITLE` 关）。Kelp 的 hook 排在后面，会把它覆盖掉。规则：检测到 `${+functions[omz_termsupport_precmd]}` 并且没设 `DISABLE_AUTO_TITLE=true` 时，Kelp 不设标题，用 oh-my-zsh 的。【待验证】函数名要在装了 oh-my-zsh 的环境里确认。oh-my-zsh 的 OSC 7 只对它认识的 `TERM_PROGRAM` 发，Kelp 不在里面，不冲突。
- **powerlevel10k**：
  - instant prompt 要求 `.zshrc` 加载期间不往终端输出。Kelp 的脚本在加载阶段一个字节也不输出，只注册 hook。
  - 开了 `POWERLEVEL9K_TERM_SHELL_INTEGRATION=true` 时 p10k 自己发 OSC 133。这时 Kelp 不再发 133（不加前后缀，也不发 C、D），OSC 7 和标题照常。
  - 【待验证】p10k 的 transient prompt 会在回车时重画上一个提示符，要确认 A、B 标记不会因此错位。
- **starship**：默认不发 OSC 133，按普通 `PS1` 处理。【待验证】实测一次。
- **用户自己在 `.zshrc` 里 `exec zsh`、或者在 Kelp 里手动 `exec zsh`**：新的 zsh 读的是用户的 `ZDOTDIR`，没有集成，这个 tab 之后就没有 OSC 133 和 OSC 7（【推断】VS Code 的注入方式相同，应该也有这个限制）。新 tab 的目录退回第二级，不会出错。
- **`zsh -f`、`NO_RCS`**：用户的文件和 Kelp 的 hook 都不加载，和不注入一样。
- **tmux、ssh 里的 shell**：都不受影响。远端 shell 自己发的 OSC 7 由 `osc7_is_local` 判断，不是本机就不用。

## 6. 配置、脚本位置和接口

- **配置**：`[shell] integration = true`（默认）。设成 false 就完全不注入，和现在一样。改了只影响之后新开的 tab，已经在跑的 shell 不变（没法改）。`config.rs` 的 `KNOWN` 加 `("shell", &["integration"])`，`config::template()` 加一行注释掉的说明。
- **脚本放在哪**：仓库里放在 `crates/kelp-app/shell-integration/zsh/`（四个启动文件、`kelp-integration.zsh`、`LICENSE-vscode.txt`）。运行时按顺序找：
  1. 可执行文件在 `*.app/Contents/MacOS/` 里时，用 `../Resources/shell-integration/zsh`。`scripts/package-macos.sh` 负责把目录拷进 `Contents/Resources/`；
  2. 否则用编译时的 `env!("CARGO_MANIFEST_DIR")/shell-integration/zsh`（`cargo run`、测试）；
  3. 都找不到就不注入，写一条 warn 日志，不弹提示。
  - 【备选】把脚本用 `include_str!` 编进二进制，启动时写到 `~/Library/Caches/Kelp/shell-integration/<内容哈希>/`。好处是开发版二进制挪了位置也能用，坏处是每台机器多一份缓存文件。我倾向上面的做法，和 Ghostty 的 resources 目录一样。
- **和 spawn 的接口**（kelp-aa 的 `pane.rs`、`open_tab_in`）：
  - 新模块 `shell_integration.rs`（我写），一个纯函数：`fn env(enabled: bool, shell: &Path, dir: Option<&Path>, inherited_zdotdir: Option<&OsStr>, home: Option<&Path>) -> Vec<(String, String)>`，返回要加的环境变量，不注入时为空。
  - `open_tab_in` 把它的结果并进 `SpawnOptions.env`（已有的字段，会覆盖 `child_env` 的默认值），和 `KELP_SOCKET` 放在一起。这一处由 kelp-aa 改，或者他同意后我改。
  - 需要 kelp-term 公开"没指定 shell 时用哪个"：`pub fn default_shell() -> PathBuf`（`$SHELL`，否则 passwd 的登录 shell），和 `pty/unix.rs` 里现在的逻辑共用一份。
- **打包**：`package-macos.sh` 拷贝 `shell-integration/`；`third-party-licenses.sh` 的 vendored 列表登记 "VS Code shell integration scripts（MIT）"。

## 7. 测试

不开窗口，不读用户真实的 rc：每个测试建一个临时目录当 `HOME`，在里面写 fixture 的 `.zshenv`、`.zprofile`、`.zshrc`、`.zlogin`，每个文件往一个日志文件追加自己的名字。`/etc/zprofile`、`/etc/zshrc` 是系统文件，照常执行。没有 `/bin/zsh` 时跳过（和 `pane.rs` 里现有的 ZDOTDIR 测试一样）。

1. **纯函数**：`env()` 对 zsh、bash、`/bin/zsh`、`/opt/homebrew/bin/zsh`、关掉开关、目录不存在、继承了 `ZDOTDIR`、没有 `HOME` 时的返回值。
2. **启动顺序**：经 PTY 跑 `zsh -l -i`，带上注入的环境变量，发 `print -r -- $ZDOTDIR $HISTFILE ${KELP_USER_ZDOTDIR-unset}; exit`。断言：
   - 用户的四个文件各被 source 一次，顺序是 zshenv、zprofile、zshrc、zlogin；
   - 最后 `ZDOTDIR` 是空的（原来没设），`HISTFILE` 是 `$HOME/.zsh_history`，`KELP_USER_ZDOTDIR` 已经 unset；
   - 变体：用户的 `.zshenv` 里设 `ZDOTDIR=$HOME/cfg`，其余三个文件放在 `cfg/` 下，照样都被读到，最后 `ZDOTDIR` 是 `$HOME/cfg`；
   - 变体：非登录的 `zsh -i`。
3. **序列**：同样启动，发 `cd /tmp; true; false; exit`，把 PTY 输出的字节全部收下来，按顺序抽出 OSC 序列，断言：
   - 每个提示符前后各有 133;A 和 133;B，每条命令前有 133;C，之后有 `133;D;0`、`133;D;1`；
   - `cd` 之后的 OSC 7 是 `file://<主机名>/tmp`；
   - 标题先是 `~`，执行时是命令行；
   - 只按回车时没有 D。
   - 也可以把输出喂给 kelp-vt，断言 `TermEvent` 的顺序和 `Pane::cwd()`。
4. **框架**：fixture 的 `.zshrc` 里加一个 precmd，每次重写 `PS1`（模拟 p10k），断言 B 仍然在提示符末尾、A 在开头、不重复；设 `POWERLEVEL9K_TERM_SHELL_INTEGRATION=true` 时 Kelp 不发 133。
5. **加载阶段不输出**：`.zshrc` 加载完之前 PTY 上没有任何 Kelp 发的字节（p10k instant prompt 的要求）。
6. **手动验证**（写进 kelp-shell.md §7）：真实 Kelp 里默认 zsh、oh-my-zsh、p10k 各开一个 tab，看标题、⌘T 的目录、^L 后往上翻还能看到之前的输出；`echo $ZDOTDIR` 是空的；`history` 里有之前的记录。

## 8. 会改变用户看到的什么（给用户确认）

默认开启，用户在 Kelp 里用 zsh 时：

1. **tab 和窗口标题**：现在没有程序设标题时，tab 显示 "Shell"、窗口显示 "Kelp"。开启后，在提示符下显示当前目录（比如 `~/src/kelp`），跑命令时显示命令行（比如 `vim notes.md`），命令结束回到目录。程序自己设的标题（vim、Claude Code）照样优先，因为它们是在命令执行期间设的。用 oh-my-zsh 的用户看到的还是 oh-my-zsh 设的标题。
2. **新 tab 的目录**：⌘T、Duplicate tab 打开的目录是 shell 里的 `$PWD`，通过符号链接进入的目录保留链接路径，比如 `/tmp` 而不是 `/private/tmp`。
3. **Ctrl+L**：在提示符下清屏时，之前的输出推进 scrollback，往上翻还能看到；现在是直接丢掉。【事实】这是 kelp-vt 已有的行为，只是要有提示符标记才会触发。
4. **⌘K（Clear，待做）**：在提示符下整屏清掉，由 shell 重画提示符；没有集成时只清掉提示符以上的内容。
5. **agent 状态**：Claude Code、Codex 退出回到提示符时，tab 上的状态马上结束（`PromptStart`）；开始跑一条命令时马上探测是不是 agent（`CommandStart` 清掉节流）。【事实】现在只在有输出时探测，每个 pane 每秒最多一次（`maybe_probe`），所以会慢一点，但不会错。
6. **跳到上一个、下一个提示符**：内核已经支持，app 还没有命令。集成以后才有意义，命令本身另外排期。
7. **用户看不到的部分**：启动后 `echo $ZDOTDIR` 和不开集成时一样；历史文件位置不变；`env` 里不会多出 Kelp 的变量（`KELP_PANE_ID`、`KELP_SOCKET` 这些现在就有，不算新增）。
8. **启动时间**：多 source 四个小文件。【待验证】在本机量一次 `zsh -l -i -c exit` 开集成前后的耗时。
9. **关掉**：`[shell] integration = false`。

## 9. 已知限制和待定

- zkbd 的键盘定义（`/etc/zshrc` 第 25 行）在注入时会到 Kelp 的目录里找，找不到。【推断】用 zkbd 的人很少；修的话要在 `/etc/zshrc` 之前就还原 `ZDOTDIR`，那样 Kelp 就拿不到 `.zshrc` 这个挂 hook 的时机。v1 接受这个限制，写进文档。
- `exec zsh` 之后这个 tab 没有集成（§5）。
- v1 只做 zsh。bash（Apple 的 `/bin/bash` 3.2 不读 `ENV`，Ghostty 也跳过它）、fish 以后再说。
- 【待 kelp-f1 定】hook 部分自己写，还是移植 VS Code 的骨架（§2）。
- 【待 kelp-f1 定】oh-my-zsh 在场时 Kelp 不设标题（§5）。
- 【待用户确认】§8 第 1 条：开启后默认显示目录和命令行作标题。
