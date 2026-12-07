//! 关 tab、关窗口、退出之前：里面还有任务在跑时先确认，免得丢掉正在跑的 claude、服务器
//! 进程。只有纯计算；读进程信息在 `Pane::running_process`，弹窗在 app。
//!
//! "在跑"的判断：PTY 的前台进程组不是 shell 自己。shell 空闲（等输入）时它就是前台，
//! 跑命令时前台换成那条命令的进程组。子进程已经退出的 tab 不算。
//!
//! "shell 自己"有两种：自定义 shell 时 pane 的子进程就是 shell；macOS 的默认 shell 由
//! `/usr/bin/login` 启动，login fork 出 shell 后自己留着当父进程，pane 的子进程是 login，
//! 这时前台组长的父进程是它。两种都算空闲。
//!
//! 取舍：
//! - 后台作业（`&`、Ctrl+Z 挂起的）不在前台，判为空闲，关 tab 时它们会收到 SIGHUP；
//! - shell 里 `exec` 成别的程序以后，那个程序就是 pane 的子进程（或 login 的子进程）本身，
//!   会被当成 shell，漏判。

use std::path::Path;

use sotty_agents::process::ProcInfo;

/// 有没有任务在跑。`child_pid` 是 pane 的子进程：自定义 shell 时就是 shell；
/// `login_wrapped` 时是 macOS 默认 shell 外面的 login，shell 是它的子进程。`leader_parent`
/// 是前台组长的父进程。前台组就是子进程，或者（只在 login 包装时）组长是 login 直接生出来
/// 的 shell，算空闲。自定义 shell 时不能看父进程：shell 跑的命令，父进程正好就是它。
/// 拿不到前台进程组（PTY 已经关了）时不算在跑。
pub fn is_busy(
    fg_pgid: Option<i32>,
    leader_parent: Option<u32>,
    child_pid: u32,
    login_wrapped: bool,
    exited: bool,
) -> bool {
    let Some(pgid) = fg_pgid.filter(|&g| g > 0) else {
        return false;
    };
    let is_shell = i64::from(pgid) == i64::from(child_pid)
        || (login_wrapped && leader_parent == Some(child_pid));
    !exited && !is_shell
}

/// 前台进程组里给人看的名字：认得出的 agent 用它的名字（Claude 的可执行文件名是版本号），
/// 否则用组长进程的 `argv[0]`，再不行用可执行文件名。
pub fn process_name(procs: &[ProcInfo], pgid: i32) -> Option<String> {
    let leader = procs
        .iter()
        .find(|p| i64::from(p.pid) == i64::from(pgid))
        .or_else(|| procs.first())?;
    if let Some(agent) = sotty_agents::process::classify(&leader.exe, &leader.argv) {
        return Some(agent.kind.name().to_owned());
    }
    let base = |s: &str| {
        Path::new(s)
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.trim_start_matches('-').to_owned())
            .filter(|n| !n.is_empty())
    };
    leader
        .argv
        .first()
        .and_then(|a| base(a))
        .or_else(|| leader.exe.to_str().and_then(base))
}

/// 关一个 tab 的确认（标题、正文）。名字来自进程，显示前清理过；清理完是空的就不写名字。
pub fn close_tab_prompt(name: &str) -> (&'static str, String) {
    ("Close tab?", still_running("tab", name))
}

/// 分屏后关 tab 里的一个 pane 的确认，同 [`close_tab_prompt`]。
pub fn close_pane_prompt(name: &str) -> (&'static str, String) {
    ("Close pane?", still_running("pane", name))
}

fn still_running(place: &str, name: &str) -> String {
    let name = crate::sanitize::clean(name, 64);
    if name.trim().is_empty() {
        format!("A process is still running in this {place}.")
    } else {
        format!("A process is still running in this {place}: {name}.")
    }
}

/// tab 右键菜单里一次关好几个 tab 的命令。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseMany {
    Others,
    ToTheRight,
    /// 竖排时的 "to the right"。
    Below,
}

/// 一次关好几个 tab 的确认：要关的 tab 里有 `busy_tabs` 个有任务在跑。合成一次问，不逐个
/// 弹；一个都没有就不用问。
pub fn close_many_prompt(kind: CloseMany, busy_tabs: usize) -> Option<(&'static str, String)> {
    let title = match kind {
        CloseMany::Others => "Close other tabs?",
        CloseMany::ToTheRight => "Close tabs to the right?",
        CloseMany::Below => "Close tabs below?",
    };
    Some((title, running_tabs(busy_tabs)?))
}

/// "N tabs have running processes."，没有时是 None。
fn running_tabs(busy_tabs: usize) -> Option<String> {
    match busy_tabs {
        0 => None,
        1 => Some("1 tab has a running process.".to_owned()),
        n => Some(format!("{n} tabs have running processes.")),
    }
}

/// 关一个窗口的确认：`busy_tabs` 是这个窗口里有任务在跑的 tab；没有时不用问。
pub fn close_window_prompt(busy_tabs: usize) -> Option<(&'static str, String)> {
    Some(("Close window?", running_tabs(busy_tabs)?))
}

/// 退出（Cmd+Q、系统发起的退出）的确认；没有在跑的 tab 时不用问。`unresumable`：agent 在跑、
/// 再打开时接不回会话的 tab 的标题（[`crate::pane::Pane::agent_unresumable`]）。
pub fn quit_prompt(busy_tabs: usize, unresumable: &[String]) -> Option<(&'static str, String)> {
    Some((
        "Quit Sotty?",
        with_unresumable(running_tabs(busy_tabs)?, unresumable),
    ))
}

/// 重启要不要问、怎么问：和退出一样，有任务在跑的 tab 时才问。重启以后窗口和 tab 恢复，agent
/// 按记下的会话接回；接不回的在 `unresumable` 里点名。
pub fn restart_prompt(busy_tabs: usize, unresumable: &[String]) -> Option<(&'static str, String)> {
    Some((
        "Restart Sotty?",
        with_unresumable(running_tabs(busy_tabs)?, unresumable),
    ))
}

/// 在说明后面点名接不回会话的 tab，最多列五个。
fn with_unresumable(body: String, tabs: &[String]) -> String {
    const UNRESUMABLE_NAMED: usize = 5;
    if tabs.is_empty() {
        return body;
    }
    let mut names = tabs
        .iter()
        .take(UNRESUMABLE_NAMED)
        .map(|t| format!("“{t}”"))
        .collect::<Vec<_>>()
        .join(", ");
    if tabs.len() > UNRESUMABLE_NAMED {
        names += &format!(" and {} more", tabs.len() - UNRESUMABLE_NAMED);
    }
    let what = if tabs.len() == 1 {
        "This tab's agent session"
    } else {
        "The agent sessions in these tabs"
    };
    format!("{body}\n\n{what} can't be resumed and will be lost: {names}.")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn prompts_name_tabs_whose_agent_session_is_lost() {
        let (_, body) = restart_prompt(2, &[]).unwrap();
        assert_eq!(body, "2 tabs have running processes.");
        let (_, body) = quit_prompt(2, &["Repo".to_owned()]).unwrap();
        assert!(
            body.ends_with("This tab's agent session can't be resumed and will be lost: “Repo”.")
        );
        let tabs: Vec<String> = (1..=7).map(|i| format!("t{i}")).collect();
        let (_, body) = restart_prompt(7, &tabs).unwrap();
        assert!(body.ends_with("“t1”, “t2”, “t3”, “t4”, “t5” and 2 more."));
        assert!(
            restart_prompt(0, &tabs).is_none(),
            "nothing running, nothing to ask"
        );
    }

    fn proc(pid: u32, exe: &str, argv: &[&str]) -> ProcInfo {
        ProcInfo {
            pid,
            exe: PathBuf::from(exe),
            argv: argv.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn busy_means_something_other_than_the_shell_is_in_the_foreground() {
        // 自定义 shell：子进程 100 就是 shell；它跑的命令，父进程就是 100。
        assert!(
            !is_busy(Some(100), Some(1), 100, false, false),
            "idle shell"
        );
        assert!(
            is_busy(Some(230), Some(100), 100, false, false),
            "a command"
        );
        assert!(!is_busy(Some(230), Some(100), 100, false, true), "exited");
        assert!(!is_busy(None, None, 100, false, false), "no PTY");
        assert!(!is_busy(Some(0), None, 100, false, false));
        // 复查发现：macOS 默认 shell 外面套着 login（子进程 100 是 login，zsh 是 150）。
        // zsh 空闲时前台是 zsh 自己，它的父进程是 login：不算在跑。
        assert!(
            !is_busy(Some(150), Some(100), 100, true, false),
            "idle login shell"
        );
        // zsh 跑 sleep：sleep 的父进程是 zsh，不是 login：算在跑。
        assert!(
            is_busy(Some(230), Some(150), 100, true, false),
            "under login"
        );
        // 父进程查不到（进程刚退出）：按在跑算，宁可多问一次。
        assert!(is_busy(Some(230), None, 100, true, false));
    }

    #[test]
    fn names_come_from_agents_argv_or_the_executable() {
        let claude = proc(
            230,
            "/Users/u/.local/share/claude/versions/2.1.304",
            &["claude", "--resume"],
        );
        assert_eq!(process_name(&[claude], 230).as_deref(), Some("claude"));
        // Codex 的 node 包装：不认出来的话会显示成 "node"。
        let codex = proc(
            235,
            "/opt/homebrew/bin/node",
            &[
                "node",
                "/opt/homebrew/lib/node_modules/@openai/codex/bin/codex.js",
            ],
        );
        assert_eq!(process_name(&[codex], 235).as_deref(), Some("codex"));
        let agy = proc(
            236,
            "/opt/homebrew/Caskroom/antigravity-cli/1.5.12/antigravity",
            &["antigravity"],
        );
        assert_eq!(process_name(&[agy], 236).as_deref(), Some("agy"));
        let server = [
            proc(
                231,
                "/usr/bin/python3",
                &["/usr/bin/python3", "-m", "http.server"],
            ),
            proc(232, "/bin/sh", &["sh"]),
        ];
        assert_eq!(process_name(&server, 231).as_deref(), Some("python3"));
        // 组长不在列表里（拿不到路径）：用组里第一个。
        assert_eq!(process_name(&server, 999).as_deref(), Some("python3"));
        // 没有 argv：用可执行文件名。
        assert_eq!(
            process_name(&[proc(240, "/opt/bin/node", &[])], 240).as_deref(),
            Some("node")
        );
        assert_eq!(process_name(&[], 240), None);
    }

    #[test]
    fn prompts_use_the_agreed_copy() {
        assert_eq!(
            close_tab_prompt("claude"),
            (
                "Close tab?",
                "A process is still running in this tab: claude.".to_owned()
            )
        );
        // 进程名来自程序，控制字符和 bidi 字符要清掉。
        assert_eq!(
            close_tab_prompt("ev\u{202E}il\u{1b}").1,
            "A process is still running in this tab: evil."
        );
        // 复查发现：名字清理完是空的，不能显示成 "tab: ."。
        assert_eq!(
            close_tab_prompt("\u{1b}\u{202E}").1,
            "A process is still running in this tab."
        );
        assert_eq!(
            close_pane_prompt("htop"),
            (
                "Close pane?",
                "A process is still running in this pane: htop.".to_owned()
            )
        );
        assert_eq!(
            close_pane_prompt("\u{1b}").1,
            "A process is still running in this pane."
        );
        assert_eq!(quit_prompt(0), None);
        assert_eq!(
            quit_prompt(1),
            Some(("Quit Sotty?", "1 tab has a running process.".to_owned()))
        );
        assert_eq!(
            quit_prompt(3),
            Some(("Quit Sotty?", "3 tabs have running processes.".to_owned()))
        );
        assert_eq!(close_window_prompt(0), None);
        assert_eq!(
            close_window_prompt(2),
            Some(("Close window?", "2 tabs have running processes.".to_owned()))
        );
        assert_eq!(close_many_prompt(CloseMany::Others, 0), None);
        assert_eq!(
            close_many_prompt(CloseMany::Others, 1),
            Some((
                "Close other tabs?",
                "1 tab has a running process.".to_owned()
            ))
        );
        assert_eq!(
            close_many_prompt(CloseMany::ToTheRight, 2),
            Some((
                "Close tabs to the right?",
                "2 tabs have running processes.".to_owned()
            ))
        );
        assert_eq!(
            close_many_prompt(CloseMany::Below, 1).map(|p| p.0),
            Some("Close tabs below?")
        );
    }
}
