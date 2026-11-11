//! 恢复会话时把 agent 接回来：原来怎么启动，恢复时就怎么启动，只把"开哪个会话"换成
//! `--resume <id>`（Codex 是 `codex resume <id>`）。
//!
//! 启动参数按两个 CLI 的解析规则（Claude 是 commander，Codex 是 clap）过一遍：带值的选项连值
//! 一起留下；开新会话、接别的会话、一次性的参数去掉（提示词、`--continue`、`--worktree` 这类）；
//! 不是交互会话的（`-p`、子命令）不接。不认识的选项当作不带值的开关留下；它后面跟着位置参数时
//! 分不清那是它的值还是提示词，不接。

use std::path::{Path, PathBuf};

use crate::AgentKind;

/// 最多留这么多个参数、这么多字节，超了不接：恢复数据整个窗口有大小上限，一个 pane 的长参数
/// 不能把整个窗口挤掉。
pub const MAX_ARGS: usize = 64;
pub const MAX_ARGS_BYTES: usize = 4096;

/// 一个能接回来的 agent 会话。
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Resume {
    pub agent: Agent,
    /// 会话 id（小写的 UUID）。
    pub session: String,
    /// 原来的启动参数里要留下的部分，顺序不变（[`launch_args`]）。
    pub args: Vec<String>,
    /// 启动 agent 的目录，绝对路径。
    pub cwd: PathBuf,
}

// 参数、目录里可能有路径和提示词：只给个数。
impl std::fmt::Debug for Resume {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Resume")
            .field("agent", &self.agent)
            .field("session", &self.session)
            .field("args", &self.args.len())
            .field("cwd_bytes", &self.cwd.as_os_str().len())
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Agent {
    Claude,
    Codex,
}

impl Agent {
    pub fn from_kind(kind: &AgentKind) -> Option<Agent> {
        match kind {
            AgentKind::Claude => Some(Agent::Claude),
            AgentKind::Codex => Some(Agent::Codex),
            AgentKind::Other(_) => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
        }
    }

    pub fn from_name(name: &str) -> Option<Agent> {
        [Agent::Claude, Agent::Codex]
            .into_iter()
            .find(|a| a.name() == name)
    }
}

impl Resume {
    /// 能不能接回来：会话 id、目录、参数都要敲得进 shell，参数不超过上限。存之前、读回来以后
    /// 都查这一处。
    pub fn valid(&self) -> bool {
        is_session_id(&self.session)
            && self.cwd.is_absolute()
            && self.cwd.to_str().is_some_and(typable)
            && self.args.len() <= MAX_ARGS
            && self.args.iter().map(String::len).sum::<usize>() <= MAX_ARGS_BYTES
            && self.args.iter().all(|a| typable(a))
    }

    /// 在工作目录是 `shell_cwd` 的 shell 里敲的那一行；agent 原来的目录和它不同时先 cd 过去。
    /// 程序用名字，不用探测到的路径：Claude 装在带版本号的目录里，自动更新以后旧版本可能已经
    /// 删了。
    pub fn command(&self, shell_cwd: &Path) -> String {
        let mut line = String::new();
        if self.cwd != shell_cwd {
            line = format!("cd {} && ", quote(&self.cwd.to_string_lossy()));
        }
        line.push_str(match self.agent {
            Agent::Claude => "claude --resume",
            Agent::Codex => "codex resume",
        });
        for arg in std::iter::once(&self.session).chain(&self.args) {
            line.push(' ');
            line.push_str(&quote(arg));
        }
        line
    }
}

/// 会话 id 的写法：小写的 8-4-4-4-12 十六进制（两个 CLI 都是这样）。只认这种，敲进 shell 时
/// 不用引号。
pub fn is_session_id(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, &c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_digit() || (b'a'..=b'f').contains(&c),
        })
}

/// 参数能不能原样敲进 shell：控制字符会打断这一行，反斜杠在 fish 的单引号里另有意思。
pub fn typable(arg: &str) -> bool {
    !arg.chars().any(|c| c.is_control() || c == '\\')
}

fn quote(arg: &str) -> String {
    // zsh 把开头的 `=` 展开成命令路径（EQUALS）。
    let plain = !arg.is_empty()
        && !arg.starts_with('=')
        && arg
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@%+=:,./_-".contains(&b));
    if plain {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Arity {
    Flag,
    Value,
    /// `[value]`：下一个不以 `-` 开头的参数是它的值。
    Optional,
    /// `<values...>`：后面不以 `-` 开头的参数都是它的值。
    Many,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Keep,
    Drop,
    /// 去掉；agent 自己换到了别的目录（worktree），会话在那里，从它所在的目录接回。
    Moves,
    /// 不是交互会话，整个不接。
    Refuse,
}

use Action::*;
use Arity::*;

const CLAUDE: &[(&[&str], Arity, Action)] = &[
    (
        &["-p", "--print", "--bg", "--background", "--desktop"],
        Flag,
        Refuse,
    ),
    (&["-h", "--help", "-v", "--version"], Flag, Refuse),
    (&["--cloud"], Optional, Refuse),
    // 以下三个不在 help 的选项列表里，只在别的说明里提到，也带值。
    (&["--environment"], Value, Refuse),
    (
        &["-c", "--continue", "--fork-session", "--tmux"],
        Flag,
        Drop,
    ),
    (
        &["-r", "--resume", "--from-pr", "--teleport"],
        Optional,
        Drop,
    ),
    (&["-w", "--worktree"], Optional, Moves),
    (
        &[
            "--allow-dangerously-skip-permissions",
            "--ax-screen-reader",
            "--bare",
            "--brief",
            "--chrome",
            "--dangerously-skip-permissions",
            "--disable-slash-commands",
            "--exclude-dynamic-system-prompt-sections",
            "--forward-subagent-text",
            "--ide",
            "--include-hook-events",
            "--include-partial-messages",
            "--no-chrome",
            "--no-session-persistence",
            "--replay-user-messages",
            "--restricted",
            "--safe-mode",
            "--strict-mcp-config",
            "--verbose",
        ],
        Flag,
        Keep,
    ),
    // 会话名跟着会话走（中途 /rename 过的不能改回去）。
    (&["--session-id", "-n", "--name"], Value, Drop),
    (&["--file"], Many, Drop),
    (
        &["-d", "--debug", "--prompt-suggestions", "--remote-control"],
        Optional,
        Keep,
    ),
    (
        &[
            "--add-dir",
            "--allowedTools",
            "--allowed-tools",
            "--betas",
            "--disallowedTools",
            "--disallowed-tools",
            "--mcp-config",
            "--tools",
        ],
        Many,
        Keep,
    ),
    (
        &[
            "--system-prompt-file",
            "--append-system-prompt-file",
            "--permission-prompt-tool",
            "--agent",
            "--agents",
            "--append-system-prompt",
            "--autocompact",
            "--debug-file",
            "--effort",
            "--fallback-model",
            "--input-format",
            "--json-schema",
            "--max-budget-usd",
            "--model",
            "--output-format",
            "--permission-mode",
            "--permission-prompts",
            "--plugin-dir",
            "--plugin-url",
            "--remote-control-session-name-prefix",
            "--setting-sources",
            "--settings",
            "--system-prompt",
            "--system-prompt-snapshot",
        ],
        Value,
        Keep,
    ),
];

const CODEX: &[(&[&str], Arity, Action)] = &[
    (&["-h", "--help", "-V", "--version"], Flag, Refuse),
    (
        &["--last", "--all", "--include-non-interactive"],
        Flag,
        Drop,
    ),
    (&["--worktree"], Flag, Moves),
    (
        &[
            "--approve-for-me",
            "--dangerously-bypass-approvals-and-sandbox",
            "--dangerously-bypass-hook-trust",
            "--full-auto",
            "--no-alt-screen",
            "--no-daemon",
            "--oss",
            "--search",
            "--strict-config",
            "--yolo",
        ],
        Flag,
        Keep,
    ),
    (&["-i", "--image"], Many, Drop),
    (
        &[
            "-c",
            "--config",
            "--enable",
            "--disable",
            "--remote",
            "--remote-auth-token-env",
            "-m",
            "--model",
            "--local-provider",
            "-p",
            "--profile",
            "-s",
            "--sandbox",
            "-C",
            "--cd",
            "--add-dir",
            "-a",
            "--ask-for-approval",
        ],
        Value,
        Keep,
    ),
];

/// 启动参数过一遍以后的结果（[`launch_args`]）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Launch {
    /// 恢复时要留下的参数。
    pub args: Vec<String>,
    /// agent 自己换到了别的目录（`--worktree`）：从它所在的目录接回，不是启动它的目录。
    pub moves: bool,
}

/// 启动参数（不含程序本身）过一遍；不是交互会话、或者分不清时是 None。敲不敲得进 shell
/// 由 [`Resume::valid`] 查。
pub fn launch_args(agent: Agent, args: &[String]) -> Option<Launch> {
    let (table, subcommands) = match agent {
        Agent::Claude => (CLAUDE, CLAUDE_SUBCOMMANDS),
        Agent::Codex => (CODEX, CODEX_SUBCOMMANDS),
    };
    let find = |name: &str| {
        table
            .iter()
            .find(|(names, ..)| names.contains(&name))
            .map(|&(_, arity, action)| (arity, action))
    };
    // 下一个参数不以 `-` 开头：可以是前一个选项的值。
    let peek = |rest: &std::slice::Iter<String>| {
        rest.as_slice()
            .first()
            .is_some_and(|next| !next.starts_with('-'))
    };
    let mut launch = Launch::default();
    let mut positional = 0;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--" {
            break;
        }
        if !arg.starts_with('-') || arg == "-" {
            // 第一个位置参数可能是子命令。Codex 的 resume、fork 不在名单里：它们还是交互会话，
            // 自己的会话 id 是第二个位置参数，和提示词一样不留。
            if positional == 0 && subcommands.contains(&arg.as_str()) {
                return None;
            }
            positional += 1;
            continue;
        }
        // `--name=value`，以及短选项直接贴着值（`-rID`、`-mgpt`）。
        let short = arg.get(..2).zip(arg.get(2..)).filter(|(name, value)| {
            !arg.starts_with("--")
                && !value.is_empty()
                && find(name).is_some_and(|(arity, _)| arity != Flag)
        });
        let (name, inline) = match (short, arg.split_once('=')) {
            (Some((name, value)), _) => (name, Some(value)),
            (None, Some((name, value))) if name.starts_with("--") => (name, Some(value)),
            _ => (arg.as_str(), None),
        };
        // 不认识的选项后面跟着位置参数：分不清是它的值还是提示词。
        let (arity, action) =
            find(name).or_else(|| (inline.is_some() || !peek(&rest)).then_some((Flag, Keep)))?;
        if action == Refuse {
            return None;
        }
        let mut taken = vec![arg.clone()];
        if inline.is_none() {
            match arity {
                Flag => {}
                Value => taken.extend(rest.next().cloned()),
                Optional if peek(&rest) => taken.extend(rest.next().cloned()),
                Optional => {}
                Many => {
                    while peek(&rest) {
                        taken.extend(rest.next().cloned());
                    }
                }
            }
        }
        match action {
            Keep => launch.args.extend(taken),
            Moves => launch.moves = true,
            Drop | Refuse => {}
        }
    }
    Some(launch)
}

/// Claude 的子命令（`claude --help` 的 Commands）。`attach`、`agents` 是交互的，但接的是另外在
/// 跑的会话，不归这个 pane。
const CLAUDE_SUBCOMMANDS: &[&str] = &[
    "agents",
    "attach",
    "auth",
    "auto-mode",
    "doctor",
    "gateway",
    "import",
    "install",
    "logs",
    "mcp",
    "plugin",
    "plugins",
    "purge",
    "respawn",
    "rm",
    "setup-token",
    "stop",
    "kill",
    "ultrareview",
    "update",
    "upgrade",
];

/// Codex 不是交互会话的子命令（resume、fork 另算）。
const CODEX_SUBCOMMANDS: &[&str] = &[
    "agents",
    "exec",
    "e",
    "review",
    "login",
    "logout",
    "mcp",
    "plugin",
    "app-server",
    "remote-control",
    "app",
    "completion",
    "update",
    "doctor",
    "sandbox",
    "debug",
    "apply",
    "a",
    "queue",
    "archive",
    "delete",
    "migrate-rollouts",
    "migrate-nfs-db",
    "unarchive",
    "cloud",
    "exec-server",
    "features",
    "help",
];

#[cfg(test)]
mod tests {
    use super::*;

    fn words(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_owned).collect()
    }

    fn check(agent: Agent, cases: &[(&str, Option<&str>)]) {
        for &(line, want) in cases {
            assert_eq!(
                launch_args(agent, &words(line)).map(|l| l.args),
                want.map(words),
                "{line:?}"
            );
        }
    }

    /// 进了 worktree 的从 agent 所在的目录接回。
    #[test]
    fn worktrees_move_the_session() {
        let moves = |agent, line| launch_args(agent, &words(line)).map(|l| l.moves);
        assert_eq!(moves(Agent::Claude, "-w feature --verbose"), Some(true));
        assert_eq!(moves(Agent::Claude, "-wfeature"), Some(true));
        assert_eq!(moves(Agent::Claude, "--verbose"), Some(false));
        assert_eq!(moves(Agent::Codex, "--worktree -m gpt"), Some(true));
    }

    #[test]
    fn claude_keeps_options_and_drops_session_choices() {
        check(
            Agent::Claude,
            &[
                ("", Some("")),
                (
                    "--dangerously-skip-permissions",
                    Some("--dangerously-skip-permissions"),
                ),
                // 开关后面的是提示词，不是它的值。
                (
                    "--dangerously-skip-permissions fix",
                    Some("--dangerously-skip-permissions"),
                ),
                (
                    "--permission-mode bypassPermissions --model opus",
                    Some("--permission-mode bypassPermissions --model opus"),
                ),
                ("--model=opus hello", Some("--model=opus")),
                ("-c", Some("")),
                ("--resume old --verbose", Some("--verbose")),
                ("-r --verbose", Some("--verbose")),
                ("-n first --session-id x", Some("")),
                ("-w feature --ide", Some("--ide")),
                // 多值的选项吞掉后面的位置参数，Claude 自己也是这么解析的。
                ("--add-dir a b --verbose c", Some("--add-dir a b --verbose")),
                ("--verbose -- --model x", Some("--verbose")),
                // 带值的选项不管下一个是不是 `-` 开头都拿走（复查发现漏了这几个）。
                (
                    "--append-system-prompt-file rules.md --dangerously-skip-permissions",
                    Some("--append-system-prompt-file rules.md --dangerously-skip-permissions"),
                ),
                // 短选项贴着值。
                ("-rOLD --verbose", Some("--verbose")),
                ("-wfeature", Some("")),
                // 不认识的选项：后面是选项或者没有了，当开关留下；后面是位置参数，分不清，不接。
                ("--new-flag --verbose", Some("--new-flag --verbose")),
                ("--new-option=v", Some("--new-option=v")),
                ("--new-option v", None),
                ("-p hello", None),
                ("--model opus --print", None),
                ("--cloud", None),
                ("attach 0190", None),
                ("--verbose mcp", None),
            ],
        );
    }

    #[test]
    fn codex_resumes_only_interactive_sessions() {
        check(
            Agent::Codex,
            &[
                ("--yolo", Some("--yolo")),
                ("-m gpt -c k=v fix the bug", Some("-m gpt -c k=v")),
                (
                    "resume 0190 --dangerously-bypass-approvals-and-sandbox",
                    Some("--dangerously-bypass-approvals-and-sandbox"),
                ),
                (
                    "resume --last -s danger-full-access",
                    Some("-s danger-full-access"),
                ),
                ("fork --last", Some("")),
                ("-i a.png b.png --search", Some("--search")),
                ("--worktree", Some("")),
                ("exec hello", None),
                ("-m gpt review", None),
                ("--version", None),
            ],
        );
    }

    fn resume(agent: Agent, args: &[&str], cwd: &str) -> Resume {
        Resume {
            agent,
            session: "0a1b2c3d-0000-4000-8000-00000000000a".into(),
            args: args.iter().map(|a| a.to_string()).collect(),
            cwd: cwd.into(),
        }
    }

    #[test]
    fn commands_quote_what_the_shell_would_split() {
        let claude = resume(
            Agent::Claude,
            &["--append-system-prompt", "it's fine", "--model=opus", "=x"],
            "/w",
        );
        assert_eq!(
            claude.command(Path::new("/w")),
            r"claude --resume 0a1b2c3d-0000-4000-8000-00000000000a --append-system-prompt 'it'\''s fine' --model=opus '=x'"
        );
        // 恢复出来的 shell 不在启动 agent 的目录：先 cd 过去。
        let codex = resume(Agent::Codex, &[], "/w/my tree");
        assert_eq!(
            codex.command(Path::new("/w")),
            "cd '/w/my tree' && codex resume 0a1b2c3d-0000-4000-8000-00000000000a"
        );
    }

    #[test]
    fn only_typable_bounded_sessions_are_valid() {
        assert!(resume(Agent::Claude, &["--verbose"], "/w").valid());
        assert!(!resume(Agent::Claude, &[r"a\b"], "/w").valid());
        assert!(!resume(Agent::Claude, &["a\nb"], "/w").valid());
        assert!(!resume(Agent::Claude, &[], "relative").valid());
        assert!(!resume(Agent::Claude, &["-v"; MAX_ARGS + 1], "/w").valid());
        let long = "x".repeat(MAX_ARGS_BYTES + 1);
        assert!(!resume(Agent::Claude, &[&long], "/w").valid());
        let mut bad_id = resume(Agent::Claude, &[], "/w");
        bad_id.session = "../x".into();
        assert!(!bad_id.valid());
    }
}
