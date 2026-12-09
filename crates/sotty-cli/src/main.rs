//! `sotty`：给 agent 的 hook 和脚本用的小命令（设计草案 §6.2）。
//!
//! hook 路径上（`sotty agent …`）出任何错都静默、退出码 0：Sotty 没在运行、环境变量缺失、
//! socket 连不上，都不能影响 agent 本身。设 `SOTTY_DEBUG=1` 时把原因打到 stderr，方便排查。
//! 面向人的命令（`sotty session list`）照常报错。

mod panes;

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use serde_json::Value;
use sotty_ipc::{
    AgentEvent, AgentReport, Auth, MAX_PAYLOAD_BYTES, METHOD_AGENT_EVENT, METHOD_AGENT_REPORT,
    METHOD_SESSION_LIST, PROTOCOL_VERSION,
};

/// hook 的 stdin 最多读这么多；读完再裁剪到 [`MAX_PAYLOAD_BYTES`] 以内。
const MAX_STDIN_BYTES: usize = 8 << 20;
/// 读 stdin 的期限。hook 的输入一般一次就写完，读不完说明写的一方卡住了，不能等它。
const STDIN_DEADLINE: Duration = Duration::from_millis(200);

const USAGE: &str = "\
Usage:
  sotty agent event --agent <name> --event <hook event>   Forward a hook's stdin JSON to Sotty
  sotty agent report --state <state> [--kind <kind>] [--session-id <id>] [--msg <text>]
  sotty session list [--agents] [--json]                   List Sotty's panes
  sotty send <pane> <text>|-                               Send a message to the agent in a pane
  sotty screen <pane>                                      Print the text on a pane's screen
  sotty chat <pane> [--last N] [--json]                    Print the end of a pane agent's conversation
  sotty wait <pane> --until done|blocked|idle [--timeout SECONDS]
                                                           Wait for a pane's agent (exit 2: stopped on
                                                           another state, 124: timed out)
  sotty interrupt <pane>                                   Press Escape in a pane's agent
  sotty run [--cwd DIR] -- <command>...                    Run a command in a new tab next to this one
  sotty import otty [<path>] [--write]                     Convert Otty's settings to Sotty's
  sotty import ghostty [<path>] [--write]                  Convert Ghostty's settings to Sotty's
  sotty import itermcolors <path> [--write]                Convert an iTerm2 color preset to a Sotty theme
  sotty remote start --bind <ip:port> --host <phone-reachable-host> --output <pairing.json>
  sotty remote stop
  sotty --version
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["agent", "event", rest @ ..] => quiet(agent_event(rest)),
        ["agent", "report", rest @ ..] => quiet(agent_report(rest)),
        ["session", "list", rest @ ..] => match session_list(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("sotty: {err}");
                ExitCode::FAILURE
            }
        },
        [command @ ("send" | "screen" | "chat" | "wait" | "interrupt" | "run"), rest @ ..] => {
            panes::main(command, rest)
        }
        ["remote", rest @ ..] => match remote_share(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("sotty: {err}");
                ExitCode::FAILURE
            }
        },
        ["import", rest @ ..] => sotty_import::cli::main(rest),
        ["--version" | "-V"] => {
            println!("sotty {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        ["--help" | "-h" | "help"] => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        _ => {
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// hook 路径：不管成败都返回 0。
fn quiet(result: Result<(), String>) -> ExitCode {
    if let Err(err) = result
        && std::env::var_os("SOTTY_DEBUG").is_some_and(|v| v == "1")
    {
        eprintln!("sotty: {err}");
    }
    ExitCode::SUCCESS
}

/// 在 `rest` 里找 `--name value`。
fn flag<'a>(rest: &[&'a str], name: &str) -> Option<&'a str> {
    rest.windows(2).find(|w| w[0] == name).map(|w| w[1])
}

/// pane 的身份和 socket 都来自 Sotty 注入的环境变量；不在 Sotty 里运行时就没有。
fn pane() -> Result<(PathBuf, Auth), String> {
    let var = |name: &str| {
        std::env::var(name).map_err(|_| format!("{name} is not set (not running inside Sotty?)"))
    };
    Ok((
        PathBuf::from(var("SOTTY_SOCKET")?),
        Auth {
            pane_id: var("SOTTY_PANE_ID")?,
            token: var("SOTTY_TOKEN")?,
        },
    ))
}

/// 调用这个 hook 的 agent（Claude Code、Codex）的 pid。
///
/// hook 命令是一条简单命令时，shell 直接 exec，父进程就是 agent；不是简单命令时
/// （`sotty agent event … || true`），中间隔着 agent 每次新起的 sh。所以从父进程往上跳过
/// shell 和会 fork 的包装命令（`time`、`timeout`、`caffeinate`），最多跳 [`MAX_SHELL_HOPS`] 层。
/// `env`、`nohup`、`nice` 是 exec 进去的，不会出现在父进程链上。只用父进程的话，这类 hook 的 pid 每次都不同，
/// 全会被当成嵌套的 `claude -p` 丢掉。
fn agent_pid() -> Option<u32> {
    let parent = u32::try_from(unsafe { libc::getppid() }).ok()?;
    agent_ancestor(parent, proc_parent_and_name).filter(|&pid| pid > 1)
}

const MAX_SHELL_HOPS: usize = 4;

/// 从 `start` 往上找第一个不是 shell 或包装命令的进程。`info` 给出一个进程的父进程和名字；查不到时
/// 停在当前这一层。
fn agent_ancestor(start: u32, info: impl Fn(u32) -> Option<(u32, String)>) -> Option<u32> {
    let mut pid = start;
    for _ in 0..MAX_SHELL_HOPS {
        match info(pid) {
            Some((parent, name)) if is_intermediary(&name) && parent > 1 => pid = parent,
            _ => break,
        }
    }
    Some(pid)
}

/// shell 和会 fork 子进程、自己留在中间的包装命令。登录 shell 的名字带 `-` 前缀（`-zsh`）。
fn is_intermediary(name: &str) -> bool {
    matches!(
        name.trim_start_matches('-'),
        "sh" | "bash"
            | "zsh"
            | "dash"
            | "ksh"
            | "fish"
            | "time"
            | "timeout"
            | "gtimeout"
            | "caffeinate"
    )
}

#[cfg(target_os = "macos")]
fn proc_parent_and_name(pid: u32) -> Option<(u32, String)> {
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    let got = unsafe {
        libc::proc_pidinfo(
            libc::c_int::try_from(pid).ok()?,
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    if got != size {
        return None;
    }
    let comm: Vec<u8> = info
        .pbi_comm
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    Some((info.pbi_ppid, String::from_utf8_lossy(&comm).into_owned()))
}

/// `/proc/<pid>/stat`：`pid (comm) state ppid …`，comm 里可能有空格和括号，按最后一个 `)` 切。
#[cfg(not(target_os = "macos"))]
fn proc_parent_and_name(pid: u32) -> Option<(u32, String)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (head, tail) = stat.rsplit_once(')')?;
    let name = head.split_once('(')?.1.to_owned();
    let ppid = tail.split_whitespace().nth(1)?.parse().ok()?;
    Some((ppid, name))
}

fn agent_event(rest: &[&str]) -> Result<(), String> {
    let agent = flag(rest, "--agent").ok_or("--agent is required")?;
    let event = flag(rest, "--event").ok_or("--event is required")?;
    // 先读 stdin 再查环境：即使不在 Sotty 里，也要把 hook 写给我们的输入读掉，免得对方写管道时出错。
    let input = read_stdin(MAX_STDIN_BYTES, STDIN_DEADLINE);
    let (socket, auth) = pane()?;
    let mut payload = match serde_json::from_slice::<Value>(&input) {
        Ok(value) => value,
        // 读不完整（超过上限、超时）或者不是 JSON：只报事件名，标记裁剪过。
        Err(_) if input.is_empty() => Value::Null,
        Err(_) => serde_json::json!({ "sotty_truncated": true }),
    };
    sotty_ipc::trim_payload(&mut payload, MAX_PAYLOAD_BYTES);
    let message = AgentEvent {
        v: PROTOCOL_VERSION,
        auth,
        agent: agent.to_owned(),
        event: event.to_owned(),
        agent_pid: agent_pid(),
        payload,
    };
    sotty_ipc::notify(&socket, METHOD_AGENT_EVENT, &message)
        .map_err(|e| format!("{}: {e}", socket.display()))
}

fn agent_report(rest: &[&str]) -> Result<(), String> {
    let state = flag(rest, "--state").ok_or("--state is required")?;
    let (socket, auth) = pane()?;
    let message = AgentReport {
        v: PROTOCOL_VERSION,
        auth,
        state: state.to_owned(),
        kind: flag(rest, "--kind").map(str::to_owned),
        session_id: flag(rest, "--session-id").map(str::to_owned),
        agent_pid: agent_pid(),
        msg: flag(rest, "--msg").map(str::to_owned),
    };
    sotty_ipc::notify(&socket, METHOD_AGENT_REPORT, &message)
        .map_err(|e| format!("{}: {e}", socket.display()))
}

fn session_list(rest: &[&str]) -> Result<(), String> {
    // 在 Sotty 里运行时用本实例的 socket；在外面就找最近启动的实例。
    let socket = match std::env::var_os("SOTTY_SOCKET") {
        Some(path) => PathBuf::from(path),
        None => {
            let dir = sotty_ipc::runtime_dir().map_err(|e| e.to_string())?;
            sotty_ipc::latest_link(&dir).map_err(|e| e.to_string())?
        }
    };
    // 在 Sotty 的 tab 里运行时带上本 pane 的身份，Sotty 才会给出标题。
    let params = match (std::env::var("SOTTY_PANE_ID"), std::env::var("SOTTY_TOKEN")) {
        (Ok(pane_id), Ok(token)) => serde_json::json!({ "pane_id": pane_id, "token": token }),
        _ => serde_json::json!({}),
    };
    let list = sotty_ipc::request(
        &socket,
        METHOD_SESSION_LIST,
        &params,
        Duration::from_secs(2),
    )
    .map_err(|e| format!("could not reach Sotty at {}: {e}", socket.display()))?;
    let mut out = io::stdout().lock();
    if rest.contains(&"--json") {
        let list: Vec<&Value> = list
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| !rest.contains(&"--agents") || p["agent"]["kind"].is_string())
            .collect();
        serde_json::to_writer_pretty(&mut out, &list).map_err(|e| e.to_string())?;
        writeln!(out).map_err(|e| e.to_string())?;
        return Ok(());
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let agents_only = rest.contains(&"--agents");
    let panes = list.as_array().into_iter().flatten();
    for pane in panes.filter(|p| !agents_only || p["agent"]["kind"].is_string()) {
        writeln!(out, "{}", session_row(pane, home.as_deref())).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// `sotty remote start` 写完配对文件以后的提醒。
const PAIRING_FILE_REMINDER: &str = "The pairing stays valid until you reset it in Sotty, \
so delete this file after importing it on your iPhone.";

fn remote_share(rest: &[&str]) -> Result<(), String> {
    let (socket, auth) = pane()?;
    let (command, output) = match rest {
        ["stop"] => (serde_json::json!({"action":"stop"}), None),
        ["start", args @ ..] => {
            if args.len() != 6 {
                return Err("expected --bind, --host and --output".into());
            }
            let bind = flag(args, "--bind").ok_or("missing --bind")?;
            let host = flag(args, "--host").ok_or("missing --host")?;
            let output = flag(args, "--output").ok_or("missing --output")?;
            (
                serde_json::json!({"action":"start","bind":bind,"host":host}),
                Some(PathBuf::from(output)),
            )
        }
        _ => return Err("expected remote start or remote stop".into()),
    };
    // 创建而非覆盖，且在开启监听之前确认配对文件能安全写入。
    let mut file = if let Some(path) = &output {
        use std::os::unix::fs::OpenOptionsExt;
        Some(
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
                .map_err(|e| format!("could not create pairing file: {e}"))?,
        )
    } else {
        None
    };
    let result = sotty_ipc::request(
        &socket,
        sotty_ipc::METHOD_REMOTE_SHARE,
        &serde_json::json!({"auth":auth,"command":command}),
        Duration::from_secs(3),
    )
    .map_err(|_| {
        if let Some(path) = &output {
            let _ = std::fs::remove_file(path);
        }
        "Sotty did not respond; run sotty remote stop before retrying.".to_owned()
    })?;
    if let Some(error) = result.get("error").and_then(Value::as_str) {
        if let Some(path) = &output {
            let _ = std::fs::remove_file(path);
        }
        return Err(error.into());
    }
    if let Some(file) = &mut file {
        if serde_json::to_writer_pretty(&mut *file, &result).is_err() || file.sync_all().is_err() {
            // 文件失败不把一个不知道凭据的监听器留在运行。
            let _ = sotty_ipc::request(
                &socket,
                sotty_ipc::METHOD_REMOTE_SHARE,
                &serde_json::json!({"auth":auth,"command":{"action":"stop"}}),
                Duration::from_secs(3),
            );
            return Err(
                "could not save pairing; run sotty remote stop to confirm sharing is stopped"
                    .into(),
            );
        }
        println!(
            "sharing enabled; pairing saved to {}",
            output.unwrap().display()
        );
        // 配对一直有效到 Reset Pairing：文件留着就是一份长期凭据。
        println!("{PAIRING_FILE_REMINDER}");
    } else {
        println!("sharing stopped");
    }
    Ok(())
}

/// `sotty session list` 的一行：`* 1  <pane id>  pid 123  ~/src  title`。工作目录在主目录下
/// 时缩写成 `~`，没有（Sotty 外面运行、拿不到）时是 `-`。前台有 agent 时，目录后面加一段
/// `agy working (osc)`：谁、tab 图标依据的状态、状态的来源；收不到状态时是 `agy no status`。
fn session_row(pane: &Value, home: Option<&Path>) -> String {
    let marker = if pane["active"] == true { "*" } else { " " };
    let exited = if pane["exited"] == true {
        " (exited)"
    } else {
        ""
    };
    let cwd = pane["cwd"]
        .as_str()
        .map_or_else(|| "-".to_owned(), |cwd| tilde(Path::new(cwd), home));
    let agent = &pane["agent"];
    let agent = if agent.is_object() {
        let field = |key: &str| agent[key].as_str().map(printable);
        let state = match (field("state"), field("source")) {
            (Some(state), Some(source)) => format!("{state} ({source})"),
            (Some(state), None) => state,
            (None, _) => "no status".to_owned(),
        };
        let kind = field("kind").unwrap_or_else(|| "agent".to_owned());
        format!("{kind} {state}  ")
    } else {
        String::new()
    };
    format!(
        "{marker} {}  {}  pid {}  {}  {agent}{}{exited}",
        pane["tab_index"].as_u64().map_or(0, |i| i + 1),
        printable(pane["pane_id"].as_str().unwrap_or("?")),
        pane["pid"],
        printable(&cwd),
        printable(
            pane["title"]
                .as_str()
                .filter(|t| !t.is_empty())
                .unwrap_or("Shell")
        ),
    )
}

/// 主目录下的路径缩写成 `~/…`（按路径分段比，`/Users/u2` 不算 `/Users/u` 底下）。
fn tilde(path: &Path, home: Option<&Path>) -> String {
    match home.and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".to_owned(),
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

/// 打到终端的文字（目录名、标题、pane id）都换掉两类字符，换成 `?`：控制字符（包括 ESC），
/// 原样打出去会被当成控制序列；bidi 控制字符，能把 `txt.exe` 显示成别的样子。字符集和
/// sotty-vt 过滤标题的一致（`terminal/status.rs` 的 `is_bidi_control`）。这里换成 `?` 而不是
/// 删掉：删掉以后显示的路径和真实路径对不上。
fn printable(text: &str) -> String {
    text.chars()
        .map(|c| {
            if c.is_control() || is_bidi_control(c) {
                '?'
            } else {
                c
            }
        })
        .collect()
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// 读 stdin，最多 `limit` 字节，总共最多等 `deadline`。超时或超限就返回已经读到的部分
/// （调用方会发现它不是完整的 JSON）。
fn read_stdin(limit: usize, deadline: Duration) -> Vec<u8> {
    let started = Instant::now();
    let stdin = io::stdin();
    let fd = stdin.as_raw_fd();
    let mut input = stdin.lock();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    while buf.len() < limit {
        let left = deadline.saturating_sub(started.elapsed());
        if left.is_zero() {
            break;
        }
        let mut pfd = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let ms = left.as_millis().clamp(1, i32::MAX as u128) as i32;
        let ready = unsafe { libc::poll(&mut pfd, 1, ms) };
        if ready < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
            continue;
        }
        if ready <= 0 {
            break;
        }
        match input.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n.min(limit - buf.len())]),
        }
    }
    buf
}

#[cfg(test)]
mod tests {
    #[test]
    fn session_rows_show_the_working_directory() {
        let home = Some(std::path::Path::new("/Users/u"));
        let pane = |cwd: serde_json::Value| {
            serde_json::json!({
                "pane_id": "p1", "tab_index": 0, "active": true, "title": "vim",
                "cwd": cwd, "pid": 42, "exited": false,
            })
        };
        assert_eq!(
            super::session_row(&pane("/Users/u/src/sotty".into()), home),
            "* 1  p1  pid 42  ~/src/sotty  vim"
        );
        assert_eq!(
            super::session_row(&pane("/Users/u".into()), home),
            "* 1  p1  pid 42  ~  vim"
        );
        // 只是前缀相同的别的目录不缩写。
        assert_eq!(
            super::session_row(&pane("/Users/u2/x".into()), home),
            "* 1  p1  pid 42  /Users/u2/x  vim"
        );
        assert_eq!(
            super::session_row(&pane("/tmp".into()), None),
            "* 1  p1  pid 42  /tmp  vim"
        );
        // 没有工作目录（不带 token 时 Sotty 不给）：-。
        let mut anonymous = pane(serde_json::Value::Null);
        anonymous.as_object_mut().unwrap().remove("cwd");
        anonymous["title"] = "".into();
        assert_eq!(
            super::session_row(&anonymous, home),
            "* 1  p1  pid 42  -  Shell"
        );
        // 目录名里的控制字符不能原样打到终端。
        assert_eq!(
            super::session_row(&pane("/tmp/a\u{1b}]2;x\u{7}".into()), home),
            "* 1  p1  pid 42  /tmp/a?]2;x?  vim"
        );
        // bidi 控制字符也换掉，每一个都换；标题和 pane id 同样处理。
        let bidi = "\u{061c}\u{200e}\u{200f}\u{202a}\u{202b}\u{202c}\u{202d}\u{202e}\u{2066}\u{2067}\u{2068}\u{2069}";
        let mut tricky = pane(format!("/tmp/{bidi}").into());
        tricky["title"] = "t\u{202e}\u{1b}x".into();
        tricky["pane_id"] = "p\u{2066}1".into();
        assert_eq!(
            super::session_row(&tricky, home),
            "* 1  p?1  pid 42  /tmp/????????????  t??x"
        );
        // 旁边的字符不算（U+200D 零宽连接符是 emoji 要用的，U+2065 未分配）。
        assert_eq!(
            super::session_row(&pane("/tmp/\u{200d}\u{2065}\u{2070}".into()), home),
            "* 1  p1  pid 42  /tmp/\u{200d}\u{2065}\u{2070}  vim"
        );
        // 前台的 agent：状态和来源；认出了 agent 却没收到状态时要看得出来。
        let mut working = pane("/tmp".into());
        working["agent"] = serde_json::json!({"kind": "agy", "state": "working", "source": "osc"});
        assert_eq!(
            super::session_row(&working, home),
            "* 1  p1  pid 42  /tmp  agy working (osc)  vim"
        );
        working["agent"] = serde_json::json!({"kind": "agy"});
        assert_eq!(
            super::session_row(&working, home),
            "* 1  p1  pid 42  /tmp  agy no status  vim"
        );
    }

    use super::*;

    #[test]
    fn skips_shells_between_the_hook_and_the_agent() {
        // 10 = claude，20 = 它为 hook 起的 sh，30 = 套了一层的 bash。
        let table = |pid: u32| match pid {
            10 => Some((1, "2.1.304".to_owned())),
            20 => Some((10, "sh".to_owned())),
            30 => Some((20, "-bash".to_owned())),
            _ => None,
        };
        assert_eq!(
            agent_ancestor(10, table),
            Some(10),
            "simple command: exec'd"
        );
        assert_eq!(agent_ancestor(20, table), Some(10));
        assert_eq!(agent_ancestor(30, table), Some(10));
        // 复查发现：hook 命令套了 timeout、time、caffeinate，它们 fork 后留在中间。
        let wrapped = |pid: u32| match pid {
            10 => Some((1, "2.1.304".to_owned())),
            20 => Some((10, "sh".to_owned())),
            30 => Some((20, "timeout".to_owned())),
            40 => Some((30, "time".to_owned())),
            50 => Some((40, "caffeinate".to_owned())),
            _ => None,
        };
        assert_eq!(agent_ancestor(50, wrapped), Some(10));
        // 查不到父进程信息时停在当前这一层。
        assert_eq!(agent_ancestor(99, table), Some(99));
        // 一路都是 shell 时最多跳 MAX_SHELL_HOPS 层。
        let shells = |pid: u32| Some((pid + 1, "zsh".to_owned()));
        assert_eq!(
            agent_ancestor(100, shells),
            Some(100 + MAX_SHELL_HOPS as u32)
        );
    }

    #[test]
    fn reads_this_process_name_and_parent() {
        let (parent, name) = proc_parent_and_name(std::process::id()).unwrap();
        assert_eq!(parent, u32::try_from(unsafe { libc::getppid() }).unwrap());
        assert!(!name.is_empty() && !is_intermediary(&name), "{name}");
    }
}
