# Kelp 要不要带自己的 terminfo

kelp-99，2026-10-22。kelp-f6 提的问题。只做了调查，没改代码。

## 结论

【推荐】默认的 TERM 继续用 `xterm-256color`，现在不带自己的 terminfo。以后真有程序因为读不到 Kelp 支持的能力而少了功能，再做一个 `xterm-kelp` 条目，作为可选项（加一个 `term` 配置），不当默认值。

理由：

- 换成自己的 TERM，ssh 到没有这个条目的机器就会出错。要补救，就得包一层 ssh（装 terminfo，或者把 TERM 降回去）、处理 sudo 清环境变量，还要维护这些包装。Ghostty 和 kitty 都在做这件事（§4），工作量不小。
- `xterm-256color` 缺的那些能力，主流程序大多不只靠 terminfo 判断：`COLORTERM`、发查询序列（DA、XTVERSION、`CSI ? u`、DECRQM），或者干脆按 xterm 的写法直接发（§3）。【推断】改用自己的条目，大部分人看不出差别。
- kelp-vt 已经实现了 XTGETTCAP（§2.3，2026-10-22 补）：程序可以在运行时跨 ssh 问到 Kelp 支持的扩展能力（`Tc`/`RGB`、`Smulx`、`Setulc`、`Sync` 等），不需要远端装条目。

## 1. 现在报的是什么

【事实】
- `crates/kelp-appcore/src/pane.rs` 的 `child_env` 设了四个变量：`TERM=xterm-256color`、`COLORTERM=truecolor`、`TERM_PROGRAM=Kelp`、`TERM_PROGRAM_VERSION`。pane.rs 的测试断言了 `TERM` 的值。
- kelp-term 的 pty 去掉了上游 alacritty_terminal 里设 `TERM=alacritty` 的 `setup_env`。
- 本机 macOS 27.0.1 自带的 ncurses 是 6.0.20150808。`infocmp` 读的是 `/usr/share/terminfo/78/xterm-256color`。
- 本机 `/etc/ssh/ssh_config.d/100-macos.conf` 只有 `SendEnv LANG LC_*`。所以 ssh 默认不转发 `COLORTERM`、`TERM_PROGRAM`，只有 `TERM` 会跟过去（ssh 协议本身就会传 TERM）。

## 2. xterm-256color 里没有、但 kelp-vt 支持的能力

### 2.1 对照表

能力名用 ncurses 和 tmux 的扩展名。"macOS 的 xterm-256color" 一列来自 `infocmp -x xterm-256color` 的输出【实测】。"kelp-vt" 一列来自读代码（`crates/kelp-vt/src/terminal/dispatch.rs`、`modes.rs`、`osc.rs`）【事实】。"xterm-ghostty" 一列来自 Ghostty 的 `src/terminfo/ghostty.zig`（MIT，提交 765ea37a）【事实】。

| 能力 | 用途 | macOS 的 xterm-256color | kelp-vt | xterm-ghostty |
|---|---|---|---|---|
| `Tc` / `RGB`、`setrgbf`/`setrgbb` | 24 位色 | 无 | 支持（`38;2;r;g;b` 和冒号写法都认） | 有 `Tc` 和冒号写法的 `setrgbf/b` |
| `Smulx` | 下划线样式 `4:n`（双线、波浪、点、虚线） | 无 | 支持 `4:0`–`4:5` | 有 |
| `Setulc` | 下划线颜色 `58:2::r:g:b` | 无 | 支持（58、59） | 有 |
| `Smol` / `Rmol` | 上划线 53/55 | 无 | 支持 | 有 |
| `smxx` / `rmxx` | 删除线 9/29 | 无 | 支持 | 有 |
| `Sync` | 同步输出 2026 | 无 | 支持（模式表里有） | 有 |
| `BE` `BD` `PS` `PE` | 括号粘贴 2004 | 无 | 支持 | 有 |
| `fe` `fd` `kxIN` `kxOUT` | 焦点事件 1004 | 无 | 支持 | 有 |
| `XM` `xm` | SGR 鼠标 1006 | 无（只有 `kmous=\E[M`，X10 格式） | 支持 1000/1002/1003/1005/1006/1015/1016 | 有 |
| `XR` `xr` | XTVERSION `CSI > q` | 无 | 支持，回 `DCS > \| 名字 版本 ST` | 有 |
| `RV` `rv` | DA2 | 无 | 支持，回 `CSI > 1;10;0 c` | 有 |
| `rep` | 重复字符 `CSI b` | 无 | 支持 | 有 |
| `oc` | 恢复调色板 OSC 104 | 无 | 支持 | 有 |
| `hs` `tsl` `fsl` `dsl` | 标题（OSC 2） | 无 | 支持 OSC 0/1/2 | 有 |
| `Ms` | OSC 52 剪贴板 | **有** | 支持 | 有 |
| `Ss` `Se` | DECSCUSR 光标形状 | **有**（`Se=\E[2 q`） | 支持 0–6 | 有（`Se=\E[0 q`） |
| `Cs` `Cr` | 光标颜色 OSC 12/112 | **有** | 支持 | 无 |
| `E3` | 清回滚 `CSI 3 J` | **有** | 支持 | 有 |
| `Enmg` `Dsmg` `Clmg` `Cmg` | 左右边距 DECSLRM（69） | 无 | **不支持**：模式 69 只记录，`CSI s` 一律当作保存光标 | 有 |
| `fullkbd` / kitty 键盘 | kitty 键盘协议 | 无 | 支持 `CSI > u`、`< u`、`= u`、`? u` | 有 `fullkbd` |

### 2.2 一处不一致：退格键

【事实】macOS 的 xterm-256color 里是 `kbs=^H`，可 kelp-vt 按退格发的是 0x7f（`keys.rs`，不带 Ctrl 时）。Ghostty 的条目写的是 `kbs=^?`，和它实际发的一致。

【推断】这个不一致所有在 macOS 上用 xterm-256color 的终端都有，平时看不出来：shell 和大多数程序按 termios 的 `erase`（`stty` 默认是 `^?`）处理退格，不读 `kbs`。只有按 terminfo 解析按键的程序可能把 0x7f 认错。【未验证】没找到具体出问题的程序。Linux 发行版的 xterm-256color 是不是 `^?`，这次没查。

### 2.3 XTGETTCAP

2026-10-22 补（kelp-7e，原来这一节写的是"kelp-vt 没有 DCS"）。

【事实】kelp-vt 实现了 XTGETTCAP（`DCS + q 名字 ST`）和 DECRQSS（`DCS $ q`）。能力表在 `crates/kelp-vt/src/terminal/tcap.rs`，值是手写的，没有拷贝 terminfo 数据库。
- 每个认识的名字单独回一条 `DCS 1 + r 名字 = 值 ST`，名字和值都是十六进制；布尔能力不带 `= 值`。不认识的名字不回，和 libghostty 一样。
- 回答的名字：
  - xterm-256color 里也有的，值和它一样：`TN`（`xterm-256color`，和 TERM 一致）、`Co` / `colors`（256）、`Ms`、`indn`、`hpa`。
  - xterm-256color 里没有的，按 kelp-vt 的实际行为写：`RGB`、`Tc`（布尔）、`setrgbf` / `setrgbb`（`38:2::r:g:b` 写法）、`Smulx`、`Setulc`、`Sync`。
- 故意不回答的：
  - `Ss` / `Se`：xterm-256color 里 `Se` 是 `CSI 2 SP q`，而 kelp-vt 的 `CSI 0 SP q` 是回到默认形状，两边对不上。
  - `kbs`：见 §2.2。terminfo 写的是 `^H`，kelp-vt 实际发 `^?`，回哪个都会和另一边矛盾。
  - `Enmg` 一组：DECSLRM 没实现。

【未复核】哪些程序会发 XTGETTCAP、查什么。这一段是子 agent 读各项目源码得出的，我没有逐个核对：
- Neovim 只在 `COLORTERM` 为空时，一次查 `Tc;RGB;setrgbf;setrgbb`；DA1 里没有 52 时查 `Ms`。没收到回答会等 1 s 超时。
- notcurses 查 `TN;RGB;hpa`，fish 查 `indn`。
- Vim 只在 DA2 的版本号 ≥141 时才发。kelp-vt 回的是 10，所以 Vim 不会发，它要查的按键名（`kbs` 等）也就不会被问到。
- 没找到查 `Smulx`、`Setulc`、`Sync` 的程序。回答这几个是为了跨 ssh 时有用（§5）。
- tmux、Kakoune、Helix、crossterm 不发 XTGETTCAP。

## 3. 程序不读 terminfo 也能知道的东西

【事实】Kelp 现在已经提供的检测途径：
- `COLORTERM=truecolor`：判断 24 位色的事实标准，本机 ssh 默认不转发（§1）。
- DA1/DA2、XTVERSION：回复见 §2.1。
- kitty 键盘协议用 `CSI ? u` 查询。
- DECRQM（`CSI ? n $ p`）查询任意模式，2026 同步输出就是这样查的。
- `TERM_PROGRAM=Kelp`。

【推断】有些现代程序直接查询或者硬编码 xterm 的写法，不靠 terminfo。比如：括号粘贴、焦点事件、SGR 鼠标，很多 TUI 库无条件按 xterm 发；同步输出用 DECRQM 查。所以 §2.1 里那些"无"，大部分不会让功能真的丢掉。真正靠 terminfo 的主要是下划线样式和颜色（`Smulx`、`Setulc`），以及 tmux 的 `Tc`/`RGB`。【未验证】哪些程序只认 terminfo，这次没有逐个测。

## 4. ssh 到没有这个条目的机器

【实测】本机用一个不存在的 TERM：`TERM=xterm-kelp tput clear` 报 `unknown terminal "xterm-kelp"`，退出码 3；`clear` 报 `'xterm-kelp': unknown terminal type.`。远端缺条目时，情况相同。

各家的做法：

- **Ghostty**（读代码和官方文档 ghostty.org/docs/help/terminfo）：
  - 默认 `TERM=xterm-ghostty`。条目编译好放在 app 包里，用 `TERMINFO` 指过去。找不到 resources 目录时退回 `xterm-256color`（`src/termio/Exec.zig`）。
  - 条目同时叫 `xterm-ghostty` 和 `ghostty`。主名带 `xterm-` 前缀，注释里说是为了兼容 vim 和 tcell。
  - ssh 有两个 shell integration 开关，默认都是关的：
    - `ssh-env`：把 TERM 换成 `xterm-256color`，用 SendEnv 转发 `COLORTERM`、`TERM_PROGRAM`、`TERM_PROGRAM_VERSION`，前提是远端的 `AcceptEnv` 允许。
    - `ssh-terminfo`：第一次连某台机器时，通过共享的 ControlMaster 跑 `tic -x -` 把条目装上去，装成功的记进本地缓存（`ghostty +ssh-cache`）。装失败时退回 `xterm-256color`。
  - 两个开关都由 shell 里定义的 `ssh` 函数转给 `ghostty +ssh`。
  - 文档也给了手动的办法：`infocmp -x xterm-ghostty | ssh 主机 -- tic -x -`，或者在 ssh config 里写 `SetEnv TERM=xterm-256color`（需要 OpenSSH 8.7 以上）。
  - sudo 会清掉 `TERMINFO`，所以有一个 `sudo` 开关来包 sudo。
- **kitty**（只看了文档：FAQ 和 kitten ssh 的页面）：
  - 默认 `TERM=xterm-kitty`。FAQ 承认 ssh 时报 "terminal unknown"、方向键失灵，原因都是远端没有 kitty 的 terminfo。
  - 推荐用 `kitten ssh`：它在远端跑一段 sh 启动脚本，经 TTY 传一个压缩包，把 terminfo 和 shell integration 都带过去。
  - 手动办法：`infocmp -a xterm-kitty | ssh 主机 tic -x -o ~/.terminfo /dev/stdin`；远端没有 `tic` 时，直接拷文件到 `~/.terminfo/x/xterm-kitty`。
  - sudo 的处理办法：`env_keep += "TERM TERMINFO"`，或者装发行版的 `kitty-terminfo` 包。
- **WezTerm**（只看了文档：config/lua/config/term）：
  - 默认 `term = "xterm-256color"`。文档说这样"不需要额外的 terminfo 也有不错的支持"。
  - 想要下划线样式和颜色的用户，可以自己下载 `wezterm.terminfo`，用 `tic -x -o ~/.terminfo` 装上，再设 `term = "wezterm"`。
  - 文档没有提 ssh 的问题。

【推断】WezTerm 的做法和本文推荐的一样：默认保证兼容，自定义条目作为可选项。Ghostty 和 kitty 默认用自己的 TERM，所以都要在 ssh 和 sudo 上补很多东西。

## 5. 以后要做 xterm-kelp 时

【待做】只有决定做的时候才需要。

- 条目的写法可以参考 Ghostty 的 `ghostty.zig`。它是 MIT 许可，移植要按 AGENTS.md 的许可规则处理，并登记进 `scripts/third-party-licenses.sh`。
- 只写 kelp-vt 真正支持的能力：
  - 不写 `Enmg`、`Dsmg`、`Clmg`、`Cmg`（DECSLRM 没实现）；
  - `kbs=^?`；
  - `Se` 按 kelp-vt 的语义写：`CSI 0 SP q` 回到用户配置的形状。
- 名字照 Ghostty 的做法用 `xterm-kelp` 作主名、`kelp` 作别名。【未验证】tcell 要求主名等于 TERM 的问题现在还在不在。
- 编译好的条目放进 app 包的 Resources，用 `TERMINFO` 指过去。这样不写用户的 `~/.terminfo`。
- 要先有的东西：
  - 一个 `term` 配置项（默认 `xterm-256color`）；
  - 写 ssh 的说明：手动 `infocmp -x | ssh tic -x -`，或者 `SetEnv TERM=xterm-256color`；
  - 自动包装 ssh（像 Ghostty 的 `+ssh`）以后另议，涉及 shell integration 和 kelp-cli。
- XTGETTCAP 已经实现（§2.3）。程序跨 ssh 也能问到 Kelp 的能力，不受远端 terminfo 的影响。【推断】长远看，这比带条目更能解决 ssh 的问题。要做 `xterm-kelp` 时，`TN` 的值和能力表要跟着改。

## 6. 没做的

- 没有在 Linux 远端实测 ssh 的表现（本机没有可用的远端）。
- 没有逐个测 Neovim、tmux、helix 在 xterm-256color 下用 Kelp 时缺哪些功能。
- 没有查 Terminal.app 和 iTerm2 的默认 TERM。
