//! 让一个 pane 里的 agent 操作别的 pane：`sotty send`、`screen`、`chat`、`interrupt`、`wait`、`run`
//! （IPC 的 `pane` 和 `session.list`）。只能在 Sotty 的 pane 里用：要带本 pane 的 token。

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sotty_ipc::{Auth, METHOD_PANE, METHOD_SESSION_LIST};

use crate::{flag, pane, printable};

/// `sotty wait` 隔多久看一次状态。
const POLL: Duration = Duration::from_millis(500);
/// `sotty wait` 默认最多等多久。
const DEFAULT_WAIT: Duration = Duration::from_secs(30 * 60);

/// `wait` 停在了别的状态（等 done 却等来了 blocked、error，或者 pane 没了）。
const EXIT_OTHER_STATE: u8 = 2;
const EXIT_TIMEOUT: u8 = 124;
/// `sotty wait` 连着几次问不到 Sotty（主线程一时忙）才放弃。
const MAX_POLL_FAILURES: u32 = 5;

pub fn main(command: &str, rest: &[&str]) -> ExitCode {
    let result = pane().and_then(|(socket, auth)| {
        let sotty = Sotty { socket, auth };
        let done = match command {
            "send" => sotty.send(rest),
            "screen" => sotty.screen(rest),
            "chat" => sotty.chat(rest),
            "interrupt" => sotty.interrupt(rest),
            "wait" => return sotty.wait(rest),
            "run" => sotty.run(rest),
            _ => unreachable!("main only routes the commands above"),
        };
        done.map(|()| ExitCode::SUCCESS)
    });
    result.unwrap_or_else(|err| {
        eprintln!("sotty: {err}");
        ExitCode::FAILURE
    })
}

struct Sotty {
    socket: PathBuf,
    auth: Auth,
}

impl Sotty {
    fn send(&self, rest: &[&str]) -> Result<(), String> {
        let [target, text @ ..] = rest else {
            return Err("usage: sotty send <pane> <text>|-".into());
        };
        let text = match text {
            ["-"] => {
                let mut text = String::new();
                io::stdin()
                    .read_to_string(&mut text)
                    .map_err(|e| format!("could not read stdin: {e}"))?;
                text
            }
            [] => return Err("usage: sotty send <pane> <text>|-".into()),
            words => words.join(" "),
        };
        let target = self.resolve(target)?;
        self.call(json!({ "action": "send", "target": target, "text": text }))?;
        Ok(())
    }

    fn screen(&self, rest: &[&str]) -> Result<(), String> {
        let [target] = rest else {
            return Err("usage: sotty screen <pane>".into());
        };
        let target = self.resolve(target)?;
        let reply = self.call(json!({ "action": "screen", "target": target }))?;
        println!("{}", reply["text"].as_str().unwrap_or_default());
        Ok(())
    }

    fn chat(&self, rest: &[&str]) -> Result<(), String> {
        let target = rest.first().filter(|t| !t.starts_with('-'));
        let target = self.resolve(target.ok_or("usage: sotty chat <pane> [--last N] [--json]")?)?;
        let last = flag(rest, "--last")
            .map(|n| n.parse::<usize>().map_err(|_| "--last takes a number"))
            .transpose()?
            .unwrap_or(20);
        let reply = self.call(json!({ "action": "chat", "target": target, "last": last }))?;
        let mut out = io::stdout().lock();
        if rest.contains(&"--json") {
            serde_json::to_writer_pretty(&mut out, &reply["entries"]).map_err(|e| e.to_string())?;
            writeln!(out).map_err(|e| e.to_string())?;
            return Ok(());
        }
        for entry in reply["entries"].as_array().into_iter().flatten() {
            if let Some(line) = chat_line(entry) {
                writeln!(out, "{line}").map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    fn interrupt(&self, rest: &[&str]) -> Result<(), String> {
        let [target] = rest else {
            return Err("usage: sotty interrupt <pane>".into());
        };
        let target = self.resolve(target)?;
        self.call(json!({ "action": "interrupt", "target": target }))?;
        Ok(())
    }

    fn run(&self, rest: &[&str]) -> Result<(), String> {
        let split = rest.iter().position(|a| *a == "--");
        let (options, command) = match split {
            Some(i) if i + 1 < rest.len() => (&rest[..i], &rest[i + 1..]),
            _ => return Err("usage: sotty run [--cwd DIR] -- <command>...".into()),
        };
        let cwd = flag(options, "--cwd")
            .map(|dir| std::path::absolute(dir).map_err(|e| format!("--cwd: {e}")))
            .transpose()?;
        let line = command.iter().map(|a| shell_quote(a)).collect::<Vec<_>>().join(" ");
        let reply = self.call(json!({ "action": "run", "line": line, "cwd": cwd }))?;
        println!("{}", reply["pane_id"].as_str().unwrap_or_default());
        Ok(())
    }

    /// 等 pane 里的 agent 到 `--until` 的状态。发过消息的 pane 只认发完以后才开始的状态（上一轮的
    /// done 不算）；没发过的看现在的状态。
    fn wait(&self, rest: &[&str]) -> Result<ExitCode, String> {
        const USAGE: &str = "usage: sotty wait <pane> --until done|blocked|idle [--timeout SECONDS]";
        let target = rest.first().filter(|t| !t.starts_with('-')).ok_or(USAGE)?;
        let until = flag(rest, "--until").ok_or(USAGE)?;
        if !matches!(until, "done" | "blocked" | "idle") {
            return Err(USAGE.into());
        }
        let timeout = flag(rest, "--timeout")
            .map(|s| s.parse::<u64>().map(Duration::from_secs).map_err(|_| USAGE))
            .transpose()?
            .unwrap_or(DEFAULT_WAIT);
        let target = self.resolve(target)?;
        let deadline = Instant::now() + timeout;
        let mut failures = 0;
        // 这次等的时候见过这个 pane 里的 agent：之后它没了就是退出了，不是还没起来。
        let mut seen = false;
        loop {
            let list = match self.list() {
                Ok(list) => list,
                Err(_) if failures + 1 < MAX_POLL_FAILURES => {
                    failures += 1;
                    std::thread::sleep(POLL);
                    continue;
                }
                Err(err) => return Err(err),
            };
            failures = 0;
            let pane = list.iter().find(|p| p["pane_id"] == target.as_str());
            let Some(pane) = pane.filter(|p| p["exited"] != true) else {
                eprintln!("sotty: the pane is gone or its process exited");
                return Ok(ExitCode::from(EXIT_OTHER_STATE));
            };
            seen |= pane["agent"].is_object();
            match wait_verdict(&pane["agent"], until, seen) {
                Verdict::Reached => {
                    println!("{until}");
                    return Ok(ExitCode::SUCCESS);
                }
                Verdict::Stopped(state) => {
                    println!("{state}");
                    print_prompt(&pane["agent"]["prompt"]);
                    return Ok(ExitCode::from(EXIT_OTHER_STATE));
                }
                Verdict::Waiting => {}
            }
            if Instant::now() >= deadline {
                eprintln!("sotty: timed out waiting for {until}");
                return Ok(ExitCode::from(EXIT_TIMEOUT));
            }
            std::thread::sleep(POLL);
        }
    }

    fn list(&self) -> Result<Vec<Value>, String> {
        let list = sotty_ipc::request(
            &self.socket,
            METHOD_SESSION_LIST,
            &self.auth,
            Duration::from_secs(2),
        )
        .map_err(|e| format!("could not reach Sotty: {e}"))?;
        Ok(list.as_array().cloned().unwrap_or_default())
    }

    /// pane 的完整编号；给的是开头一段时要能唯一认出来（和 git 的短哈希一样）。
    fn resolve(&self, prefix: &str) -> Result<String, String> {
        let ids: Vec<String> = self
            .list()?
            .iter()
            .filter_map(|p| p["pane_id"].as_str().map(str::to_owned))
            .collect();
        if ids.iter().any(|id| id == prefix) {
            return Ok(prefix.to_owned());
        }
        match ids.iter().filter(|id| id.starts_with(prefix)).collect::<Vec<_>>()[..] {
            [id] => Ok(id.clone()),
            [] => Err(format!("no pane {}", printable(prefix))),
            _ => Err(format!("{} matches more than one pane", printable(prefix))),
        }
    }

    fn call(&self, command: Value) -> Result<Value, String> {
        sotty_ipc::request(
            &self.socket,
            METHOD_PANE,
            &json!({ "auth": self.auth, "command": command }),
            Duration::from_secs(3),
        )
        .map_err(|e| e.to_string())
    }
}

enum Verdict {
    Reached,
    /// 等 done 的时候 agent 停在了要人处理的状态。
    Stopped(String),
    Waiting,
}

/// `session.list` 里一个 pane 的 `agent` 对 `wait --until` 来说算不算到了。发过消息就只认发完以后
/// 开始的状态；没发过时 `said_ms` 没有，现在的状态就算。等到的是别的终止状态（等 done 来了 blocked，
/// agent 退出、被打断回到 idle）就停下，不白等到超时。等 idle 时 agent 还没起来（`seen` 之前）、
/// 还没报状态算在等：`sotty run` 刚开的 tab 用它等 agent 就绪（Claude Code 和 Codex 一启动就报 idle）。
fn wait_verdict(agent: &Value, until: &str, seen: bool) -> Verdict {
    let Some(state) = agent["state"].as_str() else {
        if until == "idle" && (agent.is_object() || !seen) {
            return Verdict::Waiting;
        }
        let why = if agent.is_object() { "no status" } else { "no agent" };
        return Verdict::Stopped(why.to_owned());
    };
    let fresh = agent["said_ms"].is_null() || agent["after_send"] == true;
    match state {
        _ if !fresh => Verdict::Waiting,
        s if s == until => Verdict::Reached,
        "working" => Verdict::Waiting,
        _ => Verdict::Stopped(state.to_owned()),
    }
}

fn print_prompt(prompt: &Value) {
    if let Some(question) = prompt["question"].as_str() {
        println!("{}", printable(question));
        for (i, option) in prompt["options"].as_array().into_iter().flatten().enumerate() {
            println!("  {}. {}", i + 1, printable(option.as_str().unwrap_or_default()));
        }
    }
}

/// `sotty chat` 的一条，给人和 agent 读：`user: …`、`agent: …`、`tool: Bash cargo build`、
/// `result: …`（只给第一行）。
fn chat_line(entry: &Value) -> Option<String> {
    // 记录里的文字（尤其是命令输出）可能带控制序列，原样打出去会改调用方终端的颜色、标题、剪贴板。
    let text = |key: &str| {
        let text = entry[key].as_str().unwrap_or_default();
        text.split('\n').map(printable).collect::<Vec<_>>().join("\n")
    };
    Some(match entry["kind"].as_str()? {
        "user" => format!("user: {}", text("text")),
        "agent" => format!("agent: {}", text("text")),
        "tool" => format!("tool: {} {}", text("name"), text("detail")),
        "result" => {
            let first = text("output").lines().next().unwrap_or_default().to_owned();
            let error = if entry["error"] == true { " (error)" } else { "" };
            format!("result{error}: {first}")
        }
        "done" => "done".to_owned(),
        _ => return None,
    })
}

/// 一个参数在 shell 里原样传过去：只有安全字符时照写，否则用单引号括起来。
fn shell_quote(arg: &str) -> String {
    let safe = |c: char| c.is_ascii_alphanumeric() || "-_./=:@%+,".contains(c);
    if !arg.is_empty() && arg.chars().all(safe) {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verdict(agent: Value, until: &str) -> &'static str {
        verdict_after(agent, until, true)
    }

    fn verdict_after(agent: Value, until: &str, seen: bool) -> &'static str {
        match wait_verdict(&agent, until, seen) {
            Verdict::Reached => "reached",
            Verdict::Stopped(_) => "stopped",
            Verdict::Waiting => "waiting",
        }
    }

    #[test]
    fn wait_ignores_the_turn_before_the_send() {
        // 发过消息，done 是上一轮的。
        let stale = json!({ "state": "done", "said_ms": 100 });
        assert_eq!(verdict(stale, "done"), "waiting");
        let fresh = json!({ "state": "done", "said_ms": 100, "after_send": true });
        assert_eq!(verdict(fresh, "done"), "reached");
        // 没发过消息：现在的状态就算。
        assert_eq!(verdict(json!({ "state": "done" }), "done"), "reached");
    }

    #[test]
    fn waiting_for_done_stops_on_states_that_need_a_person() {
        let blocked = json!({ "state": "blocked", "said_ms": 5, "after_send": true });
        assert_eq!(verdict(blocked, "done"), "stopped");
        let error = json!({ "state": "error", "said_ms": 5, "after_send": true });
        assert_eq!(verdict(error, "done"), "stopped");
        let working = json!({ "state": "working", "said_ms": 5, "after_send": true });
        assert_eq!(verdict(working, "done"), "waiting");
        // 上一轮留下的 blocked 不算。
        assert_eq!(verdict(json!({ "state": "blocked", "said_ms": 5 }), "done"), "waiting");
    }

    #[test]
    fn wait_stops_when_the_agent_goes_away() {
        // 被打断、退出：不再有 done 可等。
        assert_eq!(verdict(Value::Null, "done"), "stopped");
        // 刚 `sotty run` 的 tab：agent 还没起来、还没报状态，等 idle 时接着等。
        assert_eq!(verdict_after(Value::Null, "idle", false), "waiting");
        // 等的时候见过 agent，后来没了：退出了，不白等。
        assert_eq!(verdict_after(Value::Null, "idle", true), "stopped");
        assert_eq!(verdict(json!({ "kind": "codex" }), "idle"), "waiting");
        assert_eq!(verdict(json!({ "kind": "codex", "state": "idle" }), "idle"), "reached");
        assert_eq!(verdict(json!({ "kind": "claude" }), "done"), "stopped");
        let idle = json!({ "state": "idle", "said_ms": 5, "after_send": true });
        assert_eq!(verdict(idle, "done"), "stopped");
        // 等 idle 也只认发完以后的：发之前的 idle 不算。
        let before = json!({ "state": "idle", "said_ms": 5 });
        assert_eq!(verdict(before, "idle"), "waiting");
        let done = json!({ "state": "done", "said_ms": 5, "after_send": true });
        assert_eq!(verdict(done, "blocked"), "stopped");
    }

    #[test]
    fn run_quotes_arguments_for_the_shell() {
        assert_eq!(shell_quote("codex"), "codex");
        assert_eq!(shell_quote("fix the tests"), "'fix the tests'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote(""), "''");
    }
}
