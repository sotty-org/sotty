//! 恢复会话时把 agent 接回来：原来怎么启动，恢复时就怎么启动，只把"开哪个会话"换成
//! `--resume <id>`（Codex 是 `codex resume <id>`，agy 是 `agy --conversation <id>`）。
//!
//! 启动参数按各 CLI 的解析规则（Claude 是 commander，Codex 是 clap，agy 是 Go flag）过一遍：
//! 带值的选项连值一起留下；开新会话、接别的会话、一次性的参数去掉（提示词、`--continue`、
//! `--worktree` 这类）；不是交互会话的（`-p`、子命令）不接。不认识的选项当作不带值的开关留下；
//! 它后面跟着位置参数时分不清那是它的值还是提示词，不接。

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
    /// 从哪个目录接回：agent 进程的目录（[`crate::process::DetectedAgent::cwd`]），绝对路径。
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
    Agy,
}

impl Agent {
    pub fn from_kind(kind: &AgentKind) -> Option<Agent> {
        match kind {
            AgentKind::Claude => Some(Agent::Claude),
            AgentKind::Codex => Some(Agent::Codex),
            AgentKind::Agy => Some(Agent::Agy),
            AgentKind::Other(_) => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Agy => "agy",
        }
    }

    pub fn from_name(name: &str) -> Option<Agent> {
        [Agent::Claude, Agent::Codex, Agent::Agy]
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
    /// 程序用名字，不用探测到的路径：Claude 和 agy 装在带版本号的目录里，更新以后旧版本可能已经
    /// 删了。
    pub fn command(&self, shell_cwd: &Path) -> String {
        let mut line = String::new();
        if self.cwd != shell_cwd {
            line = format!("cd {} && ", quote(&self.cwd.to_string_lossy()));
        }
        line.push_str(match self.agent {
            Agent::Claude => "claude --resume",
            Agent::Codex => "codex resume",
            Agent::Agy => "agy --conversation",
        });
        for arg in std::iter::once(&self.session).chain(&self.args) {
            line.push(' ');
            line.push_str(&quote(arg));
        }
        line
    }
}

/// 会话 id 的写法：小写的 8-4-4-4-12 十六进制（三个 CLI 都是这样）。只认这种，敲进 shell 时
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
    /// 带一个值；给了几次时后一个生效。
    Value,
    /// 带一个值，可以给多次，每次的都算。
    Each,
    /// `[value]`：下一个不以 `-` 开头的参数是它的值。
    Optional,
    /// `<values...>`：后面不以 `-` 开头的参数都是它的值。
    Many,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Keep,
    Drop,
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
    (&["-w", "--worktree"], Optional, Drop),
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
            "--remote-control-session-name-prefix",
            "--setting-sources",
            "--settings",
            "--system-prompt",
            "--system-prompt-snapshot",
        ],
        Value,
        Keep,
    ),
    (&["--plugin-dir", "--plugin-url"], Each, Keep),
];

const CODEX: &[(&[&str], Arity, Action)] = &[
    (&["-h", "--help", "-V", "--version"], Flag, Refuse),
    (
        &["--last", "--all", "--include-non-interactive"],
        Flag,
        Drop,
    ),
    (&["--worktree"], Flag, Drop),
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
        &["-c", "--config", "--enable", "--disable", "--add-dir"],
        Each,
        Keep,
    ),
    (
        &[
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
            "-a",
            "--ask-for-approval",
        ],
        Value,
        Keep,
    ),
];

const AGY: &[(&[&str], Arity, Action)] = &[
    (&["-h", "--help", "--version"], Flag, Refuse),
    (&["-p", "--print", "--prompt"], Value, Refuse),
    (&["-c", "--continue", "--new-project"], Flag, Drop),
    (
        &["--conversation", "-i", "--prompt-interactive"],
        Value,
        Drop,
    ),
    (
        &[
            "--dangerously-skip-permissions",
            "--disable-slash-commands",
            "--remote-agent",
            "--remote-control",
            "--sandbox",
        ],
        Flag,
        Keep,
    ),
    (
        &[
            "--agent",
            "--effort",
            "--input-format",
            "--json-schema",
            "--log-file",
            "--mode",
            "--model",
            "--output-format",
            "--print-timeout",
            "--project",
            "--settings",
        ],
        Value,
        Keep,
    ),
    (&["--add-dir"], Each, Keep),
];

/// 启动参数（不含程序本身）里恢复时要留下的部分；不是交互会话、或者分不清时是 None。敲不敲得
/// 进 shell 由 [`Resume::valid`] 查。
pub fn launch_args(agent: Agent, args: &[String]) -> Option<Vec<String>> {
    let (table, subcommands) = match agent {
        Agent::Claude => (CLAUDE, CLAUDE_SUBCOMMANDS),
        Agent::Codex => (CODEX, CODEX_SUBCOMMANDS),
        Agent::Agy => (AGY, AGY_SUBCOMMANDS),
    };
    // agy 用 Go flag：单横杠和双横杠等价（`-model`、`--model`、`-c`、`--c`）。
    fn bare(s: &str) -> Option<&str> {
        s.strip_prefix("--").or_else(|| s.strip_prefix('-'))
    }
    let find = |name: &str| {
        table
            .iter()
            .find(|(names, ..)| {
                if agent == Agent::Agy {
                    let Some(want) = bare(name) else {
                        return false;
                    };
                    names.iter().any(|n| bare(n) == Some(want))
                } else {
                    names.contains(&name)
                }
            })
            .map(|&(_, arity, action)| (arity, action))
    };
    // 下一个参数不以 `-` 开头：可以是前一个选项的值。
    let peek = |rest: &std::slice::Iter<String>| {
        rest.as_slice()
            .first()
            .is_some_and(|next| !next.starts_with('-'))
    };
    // 每个留下的选项：名字，和它连值的原样。
    let mut kept: Vec<(&str, Vec<String>)> = Vec::new();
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
        // `--name=value`，以及短选项直接贴着值（`-rID`、`-mgpt`）；Go flag 不把短选项和值粘在一起，
        // 但认 `-name=value`。
        let short = arg.get(..2).zip(arg.get(2..)).filter(|(name, value)| {
            agent != Agent::Agy
                && !arg.starts_with("--")
                && !value.is_empty()
                && find(name).is_some_and(|(arity, _)| arity != Flag)
        });
        let (name, inline) = match (short, arg.split_once('=')) {
            (Some((name, value)), _) => (name, Some(value)),
            (None, Some((name, value))) if name.starts_with("--") || agent == Agent::Agy => {
                (name, Some(value))
            }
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
                Value | Each => taken.extend(rest.next().cloned()),
                Optional if peek(&rest) => taken.extend(rest.next().cloned()),
                Optional => {}
                Many => {
                    while peek(&rest) {
                        taken.extend(rest.next().cloned());
                    }
                }
            }
        }
        if action != Keep {
            continue;
        }
        // shell 的 alias 带的参数在每次接回的命令里又展开一遍，排在存下来的前面。只带一个值的
        // 选项只留最后一个，CLI 也是按它生效的：不然改了 alias 以后新旧两个值都存着，敲出来的
        // 一行里两个都有。别的选项一模一样的只留一份，不然每恢复一次多一份，最后超过 MAX_ARGS。
        // 同一个选项按写出来的名字认（agy 不分单双横杠）；长短两种写法混着用的认不出，都留。
        if arity == Value {
            let agy = agent == Agent::Agy;
            kept.retain(|&(k, _)| {
                if agy {
                    bare(k) != bare(name)
                } else {
                    k != name
                }
            });
        }
        if !kept.iter().any(|(_, k)| *k == taken) {
            kept.push((name, taken));
        }
    }
    Some(kept.into_iter().flat_map(|(_, taken)| taken).collect())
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

/// agy 的子命令（`agy --help` 的 Available subcommands），都不是交互会话。
const AGY_SUBCOMMANDS: &[&str] = &[
    "acp",
    "agent",
    "agents",
    "changelog",
    "help",
    "install",
    "mcp",
    "mic-serve",
    "models",
    "plugin",
    "plugins",
    "remote-control",
    "update",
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
                launch_args(agent, &words(line)),
                want.map(words),
                "{line:?}"
            );
        }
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
                // alias 带的参数在接回的命令里又展开一遍：一模一样的只留一份。
                (
                    "--model opus --effort high --resume old --model opus --effort high",
                    Some("--model opus --effort high"),
                ),
                // 只带一个值的选项留最后一个：alias 改过以后，存下来的旧值排在新值后面。
                (
                    "--model fable --effort medium --resume old --model opus --effort medium",
                    Some("--model opus --effort medium"),
                ),
                (
                    "--model opus --verbose --model=sonnet",
                    Some("--verbose --model=sonnet"),
                ),
                // 能给多次的每次都留。
                (
                    "--plugin-dir a --plugin-dir b --plugin-dir a",
                    Some("--plugin-dir a --plugin-dir b"),
                ),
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
                ("-m gpt -c a=1 -m o3 -c b=2", Some("-c a=1 -m o3 -c b=2")),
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

    #[test]
    fn agy_resumes_only_interactive_sessions() {
        check(
            Agent::Agy,
            &[
                ("", Some("")),
                (
                    "--dangerously-skip-permissions --model gemini --effort high",
                    Some("--dangerously-skip-permissions --model gemini --effort high"),
                ),
                // Go flag：单横杠、双横杠、= 赋值都认。
                (
                    "-dangerously-skip-permissions -model=gemini -sandbox=false",
                    Some("-dangerously-skip-permissions -model=gemini -sandbox=false"),
                ),
                (
                    "--conversation old --mode auto --add-dir a --add-dir b",
                    Some("--mode auto --add-dir a --add-dir b"),
                ),
                (
                    "-conversation=old -c --new-project --sandbox",
                    Some("--sandbox"),
                ),
                ("--model gemini -model=flash", Some("-model=flash")),
                ("-i fix --model gemini", Some("--model gemini")),
                (
                    "--prompt-interactive=fix --effort max",
                    Some("--effort max"),
                ),
                // `--agent` 带值、`--remote-control` 是开关，区别于同名子命令。
                (
                    "--agent reviewer --remote-control",
                    Some("--agent reviewer --remote-control"),
                ),
                ("agent", None),
                ("remote-control status", None),
                ("mcp list", None),
                ("--model gemini update", None),
                ("-p hello", None),
                ("--print=hello", None),
                ("-prompt hello", None),
                ("-version", None),
                ("--version", None),
                ("-h", None),
                // 不认识的选项后面跟位置参数不接；带 `=` 或后面没位置参数当开关留下。
                ("--future-flag --sandbox", Some("--future-flag --sandbox")),
                ("-future-opt=v", Some("-future-opt=v")),
                ("--future-opt v", None),
                // Go flag 不把短选项和值贴在一起。
                ("-ihello --sandbox", Some("-ihello --sandbox")),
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
        let agy = resume(Agent::Agy, &["--model", "gemini"], "/w");
        assert_eq!(
            agy.command(Path::new("/w")),
            "agy --conversation 0a1b2c3d-0000-4000-8000-00000000000a --model gemini"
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
