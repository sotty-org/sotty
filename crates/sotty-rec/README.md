# sotty-rec

PTY 录制器。在宿主终端（比如 Ghostty）里跑一个程序，把它和终端之间的字节流按时间录成 `.sottyrec` 文件。录下来的文件有三个用途：

1. 给 sotty-vt 做差分回放的语料；
2. 做回放基准；
3. 抓 Claude Code / Codex 实际发出的 OSC 7501 报文和探测序列（对应 `docs/research/agent-cli-integration.md` §7 的第 1、2 项）。

目前只支持 macOS 和 Linux。在 Windows 上，读写录制文件的库照常编译，`record` 子命令会直接报错。

## 构建

```sh
cargo build -p sotty-rec --release
# 二进制在 target/release/sotty-rec，可以拷到 PATH 里
```

## 用法

```text
sotty-rec record [-o FILE] [--record-input] [--term-program NAME]
                [--term-program-version VER] [--keep-host-env] -- <cmd> [args...]
sotty-rec play FILE [--speed X] [--raw]
sotty-rec info FILE
```

### record

- 宿主 stdin 是 tty 时切到 raw 模式。正常退出、panic、收到 SIGINT/SIGTERM/SIGHUP 时都会恢复。stdin 不是 tty 时（管道、测试）不切 raw 模式。
- 按宿主窗口尺寸开 PTY；拿不到尺寸时用 80x24。宿主收到 SIGWINCH 时同步调整 PTY 尺寸，并记一条 `r` 事件。
- stdin 转发给 PTY，PTY 输出转发到 stdout。
- **OSC 7501 探测**：输出流里出现 `ESC ] 7501 ; ? ST`（ST 为 BEL 或 `ESC \`）时，这条查询不转发给宿主；sotty-rec 自己往 PTY 写回应答
  `ESC]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth`，结尾用和查询相同的终止符。
  录制文件里的 `o` 事件照样保留原始查询字节，另外记一条 `q` 事件。查询被切在两次 read 之间也能识别。
- 其他查询（DA1、DECRQM、OSC 10/11 颜色查询、kitty keyboard 查询等）照常交给宿主应答，宿主的应答经 stdin 转发回去。开了 `--record-input` 时，这些应答也会被录下来。
- 子进程退出后，sotty-rec 再收 200ms 的剩余输出（有新数据就顺延，最多 3s），然后以子进程的退出码退出；子进程被信号杀死时退出码是 128+信号。

选项：

| 选项 | 说明 |
|---|---|
| `-o, --output FILE` | 输出文件，默认是当前目录下的 `sotty-rec-<UTC 时间戳>.sottyrec` |
| `--record-input` | 同时录输入。**默认关闭，因为输入里可能有密码**。打开时会在 stderr 打印一行警告 |
| `--term-program NAME` | 子进程的 `TERM_PROGRAM`，默认 `Sotty` |
| `--term-program-version VER` | 子进程的 `TERM_PROGRAM_VERSION`，默认是 sotty-rec 的版本号 |
| `--keep-host-env` | 保留宿主的 `TERM` 和终端身份变量（见下文） |

**终端身份**：两个 agent CLI 都按环境变量判断终端（§6.3）。为了录到"在 Sotty 里会发生什么"，sotty-rec 默认：

- 设置 `TERM=xterm-256color`、`COLORTERM=truecolor`、`TERM_PROGRAM=Sotty`、`TERM_PROGRAM_VERSION=<版本>`；
- 删掉宿主终端的身份变量：`GHOSTTY_*`、`ITERM_*`、`KITTY_*`、`WEZTERM_*`、`ALACRITTY_*`、`KONSOLE_*`、`WARP_*`、`ZELLIJ*`、`LC_TERMINAL(_VERSION)`、`TERM_SESSION_ID`、`VTE_VERSION`、`WT_SESSION`、`WT_PROFILE_ID`、`TMUX`、`TMUX_PANE`、`STY`，以及由宿主 `TERM_PROGRAM` 派生的前缀（比如 `ghostty` 对应 `GHOSTTY_`；VS Code 除外，它的 `VSCODE_*` 里有 git askpass 等功能性变量）。

被删掉的变量名（只记名字，不记值）写在 header 的 `stripped_env` 里。想对比"伪装成宿主终端"时的行为，就加 `--keep-host-env --term-program ghostty --term-program-version 1.2.3`。

文件权限是 0600。录制文件即使不含输入，输出里也可能有代码、路径、token 等敏感内容，提交进仓库前要先检查。

### play

```sh
sotty-rec play claude-1.sottyrec             # 按原始时间间隔回放输出
sotty-rec play claude-1.sottyrec --speed 4   # 4 倍速
sotty-rec play claude-1.sottyrec --raw       # 不等待，一次性输出所有字节（可以重定向到文件或 sotty-vt 基准）
```

`play` 只回放 `o` 事件，不会改宿主窗口尺寸。回放前先把窗口调到 `info` 显示的初始尺寸，否则画面会错位。回放内容可能把宿主留在 alt screen 或某些模式里，看完可以执行 `reset`。

### info

```sh
sotty-rec info claude-1.sottyrec
```

依次打印：

- 基本信息：命令、开始时间、初始尺寸、子进程和宿主的终端身份、时长、输出/输入字节数、resize 次数和时间点、7501 应答次数、退出码；
- **OSC 7501 报文**：每条报文的时间，以及解析出的 `key=value`（`msg`、`title` 会额外显示 base64 解码后的文本），最后汇总每个 key 出现过的取值；
- **程序发出的探测序列**：OSC 7501 查询、DA1/DA2/DA3、DECRQM、XTVERSION、kitty keyboard 查询、DSR、OSC 10/11/12/4 颜色查询、XTGETTCAP 等，带时间和原文；
- 开了 `--record-input` 时，输入里的序列（宿主应答、按键）；
- DECSET/DECRST 和 kitty keyboard push/pop 的统计；
- 按编号分组的所有 OSC 序列，每组列出前 3 条原文。

## 在 Ghostty 里录 Claude Code

```sh
cargo build -p sotty-rec --release
cd /path/to/some/project                  # Claude 要在里面干活的目录
/path/to/sotty/target/release/sotty-rec record -o claude-1.sottyrec -- claude
```

然后正常使用 Claude Code。为了覆盖 7501 的各种状态，建议：

1. 等它启动完成（`idle`）；
2. 提一个需要跑工具的任务（`working`）；
3. 让它执行一个需要授权的命令，停在权限确认上（`blocked`，期望 `kind=permission`）；
4. 让它问一个问题（期望 `kind=question`）；
5. 用 `/exit` 退出 Claude，sotty-rec 随之结束。raw 模式下 Ctrl-C 会发给 Claude，不会打断 sotty-rec。

退出后查看：

```sh
sotty-rec info claude-1.sottyrec
```

重点看 "OSC 7501 reports" 和 "Probes sent by the program" 两节：前者回答 §7 的问题 1（实际带哪些字段，有没有 `app=claude`、`id`、`msg`），后者回答问题 2（探测序列是什么，7501 查询后面是否紧跟 DA1）。

如果 Claude 卡住，从另一个终端给 sotty-rec 发 `kill -TERM <pid>`：第一次会转发给子进程的进程组，第二次直接 SIGKILL 子进程并收尾。

Codex 同理：`sotty-rec record -o codex-1.sottyrec -- codex`。

注意：

- `CLAUDE_CODE_DISABLE_TERMINAL_TITLE=1` 会同时关掉 OSC 7501（§2.2），录之前确认没设这个变量。
- 在 tmux 里运行时，sotty-rec 默认会删掉 `TMUX` 变量，让 Claude 直接对 sotty-rec 探测，不去探测 tmux。

## 录制格式

NDJSON，扩展名 `.sottyrec`。第一行是 header：

```json
{"sottyrec":1,"start":"2026-10-20T08:00:00.123456Z","cmd":["claude"],"cols":120,"rows":40,
 "term":"xterm-256color","term_program":"Sotty","term_program_version":"0.1.0",
 "host":{"name":"ghostty","term":"xterm-ghostty","term_program":"ghostty","term_program_version":"1.2.3"},
 "recorder":"sotty-rec 0.1.0","record_input":false,"stripped_env":["GHOSTTY_RESOURCES_DIR"]}
```

（实际文件里每个对象占一行，这里为了阅读折了行。）

之后每行一条事件，`t` 是距录制开始的微秒数（单调时钟），`d` 是标准 base64：

| `k` | 含义 | 其他字段 |
|---|---|---|
| `o` | PTY 输出（原始字节，含被拦下的 7501 查询） | `d` |
| `i` | 写进 PTY 的输入（仅 `--record-input`） | `d` |
| `r` | resize | `cols`、`rows` |
| `x` | 子进程退出 | `code`（被信号杀死时为 null）、可选 `signal` |
| `q` | 已应答 OSC 7501 查询 | `st`（`"bel"` 或 `"st"`）、`d`（写回的应答字节） |

serde 输出时 `k` 在最前面，例如 `{"k":"o","t":8013,"d":"aGk="}`。JSON 字段顺序没有语义。读取时忽略未知字段，未知的 `k` 报错。

## 作为库使用

差分测试 crate 可以直接依赖 sotty-rec：

```toml
[dev-dependencies]
sotty-rec = { path = "../sotty-rec" }
```

```rust
use sotty_rec::{Event, Reader};

let mut reader = Reader::open("claude-1.sottyrec")?;
let (cols, rows) = (reader.header().cols, reader.header().rows);
for event in &mut reader {
    match event? {
        Event::Output { data, .. } => vt.feed(&data),
        Event::Resize { cols, rows, .. } => vt.resize(cols, rows),
        _ => {}
    }
}
```

另外提供：`Recording::load`（整个读进内存）、`Recording::output_bytes`（拼接所有输出，适合做基准）、`Writer`（生成测试用录制文件）、`probe::QueryFilter`（7501 查询的流式识别）、`scan::Scanner`（把字节流切成 OSC/CSI/DCS 序列）和 `scan::parse_osc7501`。

## 设计说明

**PTY 用 libc `openpty`，没用 portable-pty。** 理由：

- 录制器要在一个线程里同时等 stdin、PTY master 和信号 self-pipe，还要对 master 做非阻塞写（防止子进程不读输入时互相卡死）。这需要直接拿到 raw fd。portable-pty 的 master 只给出阻塞的 `Box<dyn Read>` / `Box<dyn Write>`，要用多线程加 channel 才能做到同样的事，代码更多，也更难保证"应答排在宿主后续应答之前"这类顺序。
- 子进程启动用 `std::process::Command` 加 `pre_exec`（`setsid` 和 `TIOCSCTTY`），退出码、信号都由 std 处理，只有几行 unsafe。
- `libc` 已经在 workspace 的依赖树里（锁定为 0.2.191），所以不引入新 crate。portable-pty 最大的价值是 Windows ConPTY，而这里暂时不需要。

其他选择：

- 主循环用 `select(2)`，不用 `poll(2)`：macOS 的 `poll(2)` man page 写明不支持设备文件，tty/pty 用 select 更稳。fd 数量很少，不受 `FD_SETSIZE` 限制。
- 每条事件写完都 flush。这样 sotty-rec 被 SIGKILL 时文件仍然可读，测试也能据此观察进度。
- 7501 应答先排进写队列，再处理同一块输出里的其他内容，保证应答一定排在宿主对后续 DA1 的应答之前（规范要求查询后紧跟的 DA1 照常应答）。
- 只识别 7-bit 形式的 OSC/ST；8-bit C1（0x9D/0x9C）在 UTF-8 环境里不会出现，不处理。
- 依赖：`libc`（仅 unix）、`serde`、`serde_json`、`base64`。命令行参数手写解析，没有引入 clap。

## 已知限制

- 没有在 Linux 上实际跑过（只在 macOS 上构建和测试过）。代码只用了 POSIX 接口和 libc 里 Linux 也有的符号，但没验证。
- `play` 不处理 resize 事件。
- macOS 上从 raw 模式恢复时，如果终端里还有没读完的输入，内核会自己置上 `PENDIN` 标志。这不是 sotty-rec 改的，不影响使用。
- sotty-rec 收到 SIGKILL 时无法恢复终端，可以用 `reset` 或 `stty sane` 手动恢复。
