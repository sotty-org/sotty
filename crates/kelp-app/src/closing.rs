//! 关 tab、关窗口、退出之前：里面还有任务在跑时先确认，免得丢掉正在跑的 claude、服务器
//! 进程。只有纯计算；读进程信息在 `Pane::running_process`，弹窗在 app。
//!
//! "在跑"的判断：PTY 的前台进程组不是 shell 自己。shell 空闲（等输入）时它就是前台，
//! 跑命令时前台换成那条命令的进程组。子进程已经退出的 tab 不算。

use std::path::Path;

use kelp_agents::process::ProcInfo;

/// 前台进程组 `fg_pgid` 不是 shell（`shell_pid`，它自己是会话和进程组的首进程）时，算有任务
/// 在跑。拿不到前台进程组（PTY 已经关了）时不算。
pub fn is_busy(fg_pgid: Option<i32>, shell_pid: u32, exited: bool) -> bool {
    !exited && fg_pgid.is_some_and(|pgid| pgid > 0 && i64::from(pgid) != i64::from(shell_pid))
}

/// 前台进程组里给人看的名字：认得出的 agent 用它的名字（Claude 的可执行文件名是版本号），
/// 否则用组长进程的 argv[0]，再不行用可执行文件名。
pub fn process_name(procs: &[ProcInfo], pgid: i32) -> Option<String> {
    let leader = procs
        .iter()
        .find(|p| i64::from(p.pid) == i64::from(pgid))
        .or_else(|| procs.first())?;
    if let Some(agent) = kelp_agents::process::classify(&leader.exe, &leader.argv) {
        return Some(match agent.kind {
            kelp_agents::AgentKind::Claude => "claude".to_owned(),
            kelp_agents::AgentKind::Codex => "codex".to_owned(),
            kelp_agents::AgentKind::Other(name) => name,
        });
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

/// 关一个 tab 的确认（标题、正文）。名字来自进程，显示前清理过。
pub fn close_tab_prompt(name: &str) -> (&'static str, String) {
    (
        "Close tab?",
        format!(
            "A process is still running in this tab: {}.",
            crate::sanitize::clean(name, 64)
        ),
    )
}

/// 退出（关窗口、Cmd+Q）的确认；没有在跑的 tab 时不用问。
pub fn quit_prompt(busy_tabs: usize) -> Option<(&'static str, String)> {
    let body = match busy_tabs {
        0 => return None,
        1 => "1 tab has a running process.".to_owned(),
        n => format!("{n} tabs have running processes."),
    };
    Some(("Quit Kelp?", body))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn proc(pid: u32, exe: &str, argv: &[&str]) -> ProcInfo {
        ProcInfo {
            pid,
            exe: PathBuf::from(exe),
            argv: argv.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn busy_means_something_other_than_the_shell_is_in_the_foreground() {
        assert!(!is_busy(Some(100), 100, false), "idle shell");
        assert!(is_busy(Some(230), 100, false), "a command is running");
        assert!(!is_busy(Some(230), 100, true), "child already exited");
        assert!(!is_busy(None, 100, false), "no PTY");
        assert!(!is_busy(Some(0), 100, false));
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
        assert_eq!(quit_prompt(0), None);
        assert_eq!(
            quit_prompt(1),
            Some(("Quit Kelp?", "1 tab has a running process.".to_owned()))
        );
        assert_eq!(
            quit_prompt(3),
            Some(("Quit Kelp?", "3 tabs have running processes.".to_owned()))
        );
    }
}
