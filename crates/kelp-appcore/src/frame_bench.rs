//! 一次性的帧测量（`frame-stats` feature，环境变量 `KELP_FRAME_BENCH` 给要 cat 的文件；macos-shell.md
//! §1.2 的 1b 测量）。按固定的时间表在 Session 里合成按键（直接调 [`Session::key`]，不经过系统事件
//! 队列，也不经过前端的 view），数据由 [`crate::frame_stats`] 记下，最后自己退出：
//!
//! 1. 等 3 秒，shell 起来；
//! 2. 空闲 20 秒；
//! 3. 停在提示符上打字：60 个键，每 150 ms 一个，然后 Ctrl-U 清掉这一行；
//! 4. `while :; do cat <文件>; done` 持续输出 12 秒，期间每 100 ms 打一个键，然后 Ctrl-C；
//! 5. 等 1.5 秒输出停下来，Quit。
//!
//! 每段开始时记一条 `mark`（`idle`、`typing`、`cat`、`cat_end`、`quit`），汇总按它们切段。
//!
//! [`Session::key`]: crate::session::Session::key

use std::time::{Duration, Instant};

use kelp_core::{Key, KeyEvent, KeyLocation, KeyState, Modifiers, NamedKey};

use crate::input::{KeyInput, PhysicalKeyId};

const SETTLE: Duration = Duration::from_secs(3);
const IDLE: Duration = Duration::from_secs(20);
const TYPED: u32 = 60;
const TYPE_EVERY: Duration = Duration::from_millis(150);
const CAT: Duration = Duration::from_secs(12);
const CAT_TYPE_EVERY: Duration = Duration::from_millis(100);
const DRAIN: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Settle,
    Idle,
    Typing(u32),
    Cat,
    Drain,
    Done,
}

/// 到点时要做的事。
#[derive(Debug, PartialEq)]
pub(crate) enum Step {
    /// 记一条 mark，再按顺序按这些键。
    Run(Option<&'static str>, Vec<KeyInput>),
    Quit,
}

pub(crate) struct Bench {
    file: String,
    phase: Phase,
    /// 这一段开始的时刻。
    since: Instant,
    /// 下一次要做事的时刻。
    next: Instant,
}

impl Bench {
    pub(crate) fn from_env(now: Instant) -> Option<Bench> {
        let file = std::env::var("KELP_FRAME_BENCH").ok()?;
        log::info!("frame-bench: running the timed script, then quitting");
        Some(Bench::new(file, now))
    }

    pub(crate) fn new(file: String, now: Instant) -> Bench {
        Bench {
            file,
            phase: Phase::Settle,
            since: now,
            next: now + SETTLE,
        }
    }

    pub(crate) fn wake(&self) -> Option<Instant> {
        (self.phase != Phase::Done).then_some(self.next)
    }

    /// 到点了就推进一步。没到点、或者已经做完时是 None。
    pub(crate) fn step(&mut self, now: Instant) -> Option<Step> {
        if self.phase == Phase::Done || now < self.next {
            return None;
        }
        let step = match self.phase {
            Phase::Settle => {
                self.enter(Phase::Idle, now, IDLE);
                Step::Run(Some("idle"), Vec::new())
            }
            Phase::Idle => {
                self.enter(Phase::Typing(0), now, TYPE_EVERY);
                Step::Run(Some("typing"), Vec::new())
            }
            Phase::Typing(n) if n < TYPED => {
                self.phase = Phase::Typing(n + 1);
                self.next = now + TYPE_EVERY;
                Step::Run(None, vec![letter(n)])
            }
            Phase::Typing(_) => {
                self.enter(Phase::Cat, now, CAT_TYPE_EVERY);
                let mut keys = vec![ctrl('u')];
                // 单引号括起来，路径里的单引号写成 '\''。
                let quoted = self.file.replace('\'', r"'\''");
                let command = format!("while :; do cat '{quoted}'; done");
                keys.extend(command.chars().map(char_key));
                keys.push(named(NamedKey::Enter));
                Step::Run(Some("cat"), keys)
            }
            Phase::Cat if now.duration_since(self.since) < CAT => {
                self.next = now + CAT_TYPE_EVERY;
                Step::Run(None, vec![char_key('a')])
            }
            Phase::Cat => {
                self.enter(Phase::Drain, now, DRAIN);
                Step::Run(Some("cat_end"), vec![ctrl('c')])
            }
            Phase::Drain => {
                self.phase = Phase::Done;
                Step::Quit
            }
            Phase::Done => return None,
        };
        Some(step)
    }

    fn enter(&mut self, phase: Phase, now: Instant, first: Duration) {
        self.phase = phase;
        self.since = now;
        self.next = now + first;
    }
}

fn letter(n: u32) -> KeyInput {
    char_key(['a', 's', 'd', 'f'][n as usize % 4])
}

/// 字符键要带上 `text`：内核的旧式编码发的是 text，没有 text 的字符键什么也不发。
fn char_key(c: char) -> KeyInput {
    key(Key::Char(c), Modifiers::empty(), Some(c.to_string()))
}

fn ctrl(c: char) -> KeyInput {
    key(Key::Char(c), Modifiers::CTRL, None)
}

fn named(k: NamedKey) -> KeyInput {
    key(Key::Named(k), Modifiers::empty(), None)
}

fn key(logical: Key, mods: Modifiers, text: Option<String>) -> KeyInput {
    KeyInput {
        event: KeyEvent {
            logical,
            unmodified: logical,
            base_layout: None,
            location: KeyLocation::Standard,
            state: KeyState::Press,
            mods,
            text,
        },
        mods,
        physical: PhysicalKeyId(0),
        modifier_only: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 走完整个时间表：mark、按键总数、cat 那一步打出的字符、结束的时刻。
    fn marks_and_keys(
        bench: &mut Bench,
        mut now: Instant,
    ) -> (Vec<&'static str>, usize, String, Instant) {
        let mut marks = Vec::new();
        let mut keys = 0;
        let mut typed = String::new();
        while let Some(at) = bench.wake() {
            now = now.max(at);
            match bench.step(now).expect("due") {
                Step::Run(mark, k) => {
                    if mark == Some("cat") {
                        typed = k
                            .iter()
                            .filter_map(|k| match k.event.logical {
                                Key::Char(c) if k.mods.is_empty() => Some(c),
                                _ => None,
                            })
                            .collect();
                    }
                    marks.extend(mark);
                    keys += k.len();
                }
                Step::Quit => marks.push("quit"),
            }
        }
        (marks, keys, typed, now)
    }

    /// 每一步的按键经内核编码以后，shell 收到的正是想打的字：字母、整条 cat 命令、Ctrl-U、Ctrl-C。
    #[test]
    fn the_keys_reach_the_shell_as_typed() {
        use kelp_core::{ClipboardPolicy, GridSize, Identity, Palette, TermConfig, TerminalCore};
        let term = kelp_vt::Terminal::new(TermConfig {
            size: GridSize {
                cols: 80,
                rows: 24,
                cell_width_px: 8,
                cell_height_px: 16,
            },
            scrollback_bytes: 0,
            palette: Palette::xterm(),
            identity: Identity {
                name: "Kelp".into(),
                version: "0".into(),
            },
            clipboard: ClipboardPolicy::default(),
            sync_timeout: Duration::from_millis(150),
        });
        let t0 = Instant::now();
        let mut bench = Bench::new("/tmp/it's".into(), t0);
        let mut now = t0;
        let mut steps: Vec<(Option<&str>, Vec<u8>)> = Vec::new();
        while let Some(at) = bench.wake() {
            now = now.max(at);
            if let Step::Run(mark, keys) = bench.step(now).expect("due") {
                let mut bytes = Vec::new();
                for k in &keys {
                    let before = bytes.len();
                    assert!(term.encode_key(&k.event, &mut bytes), "{:?}", k.event);
                    assert!(bytes.len() > before, "{:?} sends nothing", k.event);
                }
                steps.push((mark, bytes));
            }
        }
        let typed: Vec<u8> = steps
            .iter()
            .filter(|(mark, _)| mark.is_none())
            .take(TYPED as usize)
            .flat_map(|(_, b)| b.clone())
            .collect();
        assert_eq!(typed, "asdf".repeat(15).as_bytes());
        let step = |name| &steps.iter().find(|(m, _)| *m == Some(name)).unwrap().1;
        assert_eq!(
            step("cat").as_slice(),
            b"\x15while :; do cat '/tmp/it'\\''s'; done\r"
        );
        assert_eq!(step("cat_end").as_slice(), b"\x03");
    }

    #[test]
    fn the_script_runs_its_phases_in_order_then_quits() {
        let t0 = Instant::now();
        let mut bench = Bench::new("/tmp/it's".into(), t0);
        assert_eq!(bench.step(t0), None, "not due yet");
        let (marks, keys, typed, end) = marks_and_keys(&mut bench, t0);
        assert_eq!(marks, ["idle", "typing", "cat", "cat_end", "quit"]);
        // 路径里的单引号按 shell 的写法转义。
        assert_eq!(typed, r"while :; do cat '/tmp/it'\''s'; done");
        let command = typed.len();
        // 60 个字母，Ctrl-U、命令和回车，cat 期间约 120 个键，Ctrl-C。
        let during_cat = keys - TYPED as usize - 1 - command - 1 - 1;
        assert!((115..=121).contains(&during_cat), "{during_cat}");
        let total = end.duration_since(t0);
        assert!(
            total > Duration::from_secs(45) && total < Duration::from_secs(47),
            "{total:?}"
        );
        assert_eq!(bench.wake(), None);
        assert_eq!(bench.step(end + Duration::from_secs(60)), None);
    }
}
