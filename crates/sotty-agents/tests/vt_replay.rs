//! 端到端：PTY 输出 → sotty-vt 解析出 `TermEvent::ProgramStatus` → `osc::interpret` →
//! `PaneAgent`，和 sotty-app 的 `handle_core_events` 走同一条路，确认 tab 上的状态按顺序变化。
//!
//! 合成的报文按录制结论（`docs/research/recordings-2026-10-20.md`）构造，进 CI；
//! 真实录制文件只在本地（里面有用户会话内容，不进 git），用 `--ignored` 手动跑：
//!   SOTTY_REC_DIR=~ cargo test -p sotty-agents --test vt_replay -- --ignored --nocapture

use std::time::{Duration, Instant};

use sotty_agents::{AgentKind, AgentState, BlockedReason, PaneAgent};
use sotty_core::{
    ClipboardPolicy, GridSize, Identity, Palette, TermConfig, TermEvent, TerminalCore,
};

fn terminal(cols: u16, rows: u16) -> sotty_vt::Terminal {
    sotty_vt::Terminal::new(TermConfig {
        size: GridSize {
            cols,
            rows,
            cell_width_px: 9,
            cell_height_px: 18,
        },
        scrollback_bytes: 4 << 20,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: ClipboardPolicy::default(),
        sync_timeout: Duration::from_secs(1),
    })
}

/// 喂一段输出，按 app 的规则把事件交给 `PaneAgent`。返回这段输出之后的状态。
struct Replay {
    term: sotty_vt::Terminal,
    agent: PaneAgent,
    events: Vec<TermEvent>,
    /// 去掉连续重复以后的状态序列（`None` 是没有状态，tab 上什么都不显示）。
    seen: Vec<Option<AgentState>>,
    kinds: Vec<AgentKind>,
}

impl Replay {
    fn new(cols: u16, rows: u16) -> Replay {
        Replay {
            term: terminal(cols, rows),
            agent: PaneAgent::default(),
            events: Vec::new(),
            seen: vec![None],
            kinds: Vec::new(),
        }
    }

    fn feed(&mut self, bytes: &[u8], now: Instant) {
        self.term.advance(bytes, now);
        let mut replies = Vec::new();
        self.term.take_replies(&mut replies);
        self.term.drain_events(&mut self.events);
        for event in self.events.drain(..) {
            match event {
                TermEvent::ProgramStatus(change) => {
                    if let Some(outcome) = sotty_agents::osc::interpret(&change) {
                        self.agent.on_osc(outcome, now);
                    }
                }
                TermEvent::PromptStart => self.agent.on_prompt_start(),
                _ => {}
            }
            let status = self.agent.status(now);
            if let Some(kind) = status.as_ref().and_then(|s| s.agent.clone())
                && !self.kinds.contains(&kind)
            {
                self.kinds.push(kind);
            }
            let state = status.map(|s| s.state);
            if self.seen.last() != Some(&state) {
                self.seen.push(state);
            }
        }
    }
}

/// `seen` 里按顺序出现过 `want`（中间可以有别的状态）。
fn passes_through(seen: &[Option<AgentState>], want: &[AgentState]) -> bool {
    let mut want = want.iter().peekable();
    for state in seen.iter().flatten() {
        if want.peek() == Some(&state) {
            want.next();
        }
    }
    want.peek().is_none()
}

#[test]
fn claude_style_session_goes_working_blocked_done_then_clears() {
    let t0 = Instant::now();
    let mut r = Replay::new(80, 24);
    let steps: &[&[u8]] = &[
        // 启动时的探测：7501 查询紧跟 DA1。
        b"\x1b]7501;?\x07\x1b[c",
        b"\x1b]7501;state=idle:app=claude-code\x07",
        b"\x1b]7501;state=working:app=claude-code:msg=d29ya2luZyBvbiBpdA==\x07",
        b"\x1b]7501;state=blocked:app=claude-code:kind=permission:msg=YXBwcm92ZSBCYXNoOiBscw==\x07",
        b"\x1b]7501;state=working:app=claude-code\x07",
        b"\x1b]7501;state=done:app=claude-code\x07",
        // 退出时连发 3 条 clear（录制里就是这样）。
        b"\x1b]7501;state=clear\x07\x1b]7501;state=clear\x07\x1b]7501;state=clear\x07",
    ];
    for (i, step) in steps.iter().enumerate() {
        r.feed(step, t0 + Duration::from_millis(100 * i as u64));
    }
    use AgentState::*;
    assert_eq!(
        r.seen,
        [
            None,
            Some(Idle),
            Some(Working),
            Some(Blocked(Some(BlockedReason::Permission))),
            Some(Working),
            Some(Done),
            None
        ]
    );
    assert_eq!(r.kinds, [AgentKind::Claude]);
}

/// Codex 用 `ESC \` 结尾，blocked 不带 kind。
#[test]
fn codex_style_session_with_st_terminator() {
    let t0 = Instant::now();
    let mut r = Replay::new(80, 24);
    for (i, step) in [
        "\x1b]7501;state=idle:app=codex\x1b\\",
        "\x1b]7501;state=working:app=codex\x1b\\",
        "\x1b]7501;state=blocked:app=codex\x1b\\",
        "\x1b]7501;state=working:app=codex\x1b\\",
        "\x1b]7501;state=idle:app=codex\x1b\\",
        "\x1b]7501;state=clear\x1b\\",
    ]
    .iter()
    .enumerate()
    {
        r.feed(step.as_bytes(), t0 + Duration::from_millis(100 * i as u64));
    }
    use AgentState::*;
    assert_eq!(
        r.seen,
        [
            None,
            Some(Idle),
            Some(Working),
            Some(Blocked(None)),
            Some(Working),
            Some(Idle),
            None
        ]
    );
    assert_eq!(r.kinds, [AgentKind::Codex]);
}

/// 子记录（subagent）的设置和带 id 的 clear 不影响 tab 上的根状态；报文被切在两次 read
/// 之间也照样解析。
#[test]
fn child_records_and_split_reads_leave_the_root_alone() {
    let t0 = Instant::now();
    let mut r = Replay::new(80, 24);
    r.feed(b"\x1b]7501;state=working:app=claude-code\x07", t0);
    r.feed(b"\x1b]7501;id=task:state=blocked:kind=question\x07", t0);
    r.feed(b"\x1b]7501;id=task/a:state=working\x07", t0);
    r.feed(b"\x1b]7501;id=task:state=clear\x07", t0);
    r.feed(b"\x1b]7501;state=do", t0);
    r.feed(b"ne:app=claude-code\x07", t0);
    use AgentState::*;
    assert_eq!(r.seen, [None, Some(Working), Some(Done)]);
}

/// shell 重新显示提示符（OSC 133;A）：working 丢掉，done 留着。
#[test]
fn prompt_start_drops_working_but_keeps_done() {
    let t0 = Instant::now();
    let mut r = Replay::new(80, 24);
    r.feed(b"\x1b]7501;state=working:app=claude-code\x07", t0);
    r.feed(b"\x1b]133;A\x07", t0);
    assert_eq!(r.seen.last(), Some(&None));
    r.feed(b"\x1b]7501;state=done:app=claude-code\x07", t0);
    r.feed(b"\x1b]133;A\x07", t0);
    assert_eq!(r.seen.last(), Some(&Some(AgentState::Done)));
}

/// 本地的三段真实录制：按录制的时间和 resize 回放，打印状态序列，检查经过的状态。
#[test]
#[ignore = "需要本地录制文件（不进 git），用 SOTTY_REC_DIR 指定目录"]
fn real_recordings() {
    use sotty_rec::{Event, Recording};
    let dir = std::env::var_os("SOTTY_REC_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(std::path::PathBuf::from))
        .unwrap();
    use AgentState::*;
    let cases: &[(&str, &[AgentState])] = &[
        (
            "claude-2.sottyrec",
            &[Working, Blocked(Some(BlockedReason::Permission)), Done],
        ),
        // codex-1 这次会话没有审批（原始字节里没有 state=blocked），只有 working 和 idle。
        ("codex-1.sottyrec", &[Working, Idle]),
        ("codex-2.sottyrec", &[Working, Blocked(None)]),
    ];
    for (file, want) in cases {
        let path = dir.join(file);
        let Ok(rec) = Recording::load(&path) else {
            println!("跳过 {}：读不到", path.display());
            continue;
        };
        let t0 = Instant::now();
        let mut r = Replay::new(rec.header.cols, rec.header.rows);
        for event in &rec.events {
            let now = t0 + Duration::from_micros(event.t());
            match event {
                Event::Output { data, .. } => r.feed(data, now),
                Event::Resize { cols, rows, .. } => r.term.resize(GridSize {
                    cols: *cols,
                    rows: *rows,
                    cell_width_px: 9,
                    cell_height_px: 18,
                }),
                _ => {}
            }
        }
        println!("{file}: {:?} {:?}", r.kinds, r.seen);
        assert!(passes_through(&r.seen, want), "{file}: {:?}", r.seen);
        assert_eq!(r.seen.last(), Some(&None), "{file}: cleared on exit");
    }
}
