//! 一次性的帧测量（`frame-stats` feature，环境变量 `SOTTY_FRAME_BENCH` 给要 cat 的文件；macos-shell.md
//! §1.2 的 1b 测量）。按固定的时间表在 Session 里合成按键（直接调 [`Session::key`]，不经过系统事件
//! 队列，也不经过前端的 view），数据由 [`crate::frame_stats`] 记下，最后自己退出：
//!
//! 1. 等 shell 起来：至少 3 秒，而且屏幕上有了提示符、前台没有别的任务；
//! 2. 空闲 25 秒：前 10 秒光标可能还在闪（停闪见 `blink::IDLE_STOP`），第 10 秒记一条 `idle_steady`，
//!    汇总的空闲段从它算起；
//! 3. 停在提示符上打字：60 个键，每 150 ms 一个；等打的字都回显到屏幕上，然后 Ctrl-U 清掉这一行；
//! 4. `while :; do cat <文件> || break; done` 持续输出 12 秒，期间每 100 ms 打一个键，然后 Ctrl-C；
//! 5. 等输出停下来：至少 1.5 秒，而且前台回到 shell 已经 0.5 秒，Quit。前台还被占着时每秒再按
//!    一次 Ctrl-C。
//!
//! 每段开始时记一条 `mark`（`idle`、`idle_steady`、`typing`、`cat`、`cat_end`、`quit`），汇总按它们
//! 切段。
//!
//! "等 shell"的几步不按固定时间：机器负载高时 zsh 起得慢、Ctrl-C 以后 cat 退得慢，固定时间会让
//! Quit 撞上还没停的任务、要确认（自检里实测过偶发失败）。【实测】负载高时一次 Ctrl-C 偶尔不管
//! 用：15 个并发的自检里一个过了 15 秒 cat 还在前台，另一个 Quit 时前台是 shell、紧接着又起了
//! 一个 cat。【推断】Ctrl-C 落在两次 cat 之间，循环没停。所以 cat 失败就 `break`，前台被占着时
//! 补按 Ctrl-C，回到 shell 也要稳一会儿才 Quit。每一步都有上限（[`SETTLE_MAX`]
//! 等），到了照样往下走：提示符到上限还没出来时多记一条 `unsettled`，打的字到上限还没回显时多记
//! 一条 `unechoed`，Quit 时还有任务在跑会弹出确认。自检据此失败，开窗口测量的数据里也看得出来。
//! 每一步都等到上限时，完整的时间表要约 101 秒（`experiments/frame-bench/run.sh` 的时限要比它长，
//! 有测试看着）。
//!
//! 另设 `SOTTY_FRAME_BENCH_QUICK` 时用短得多的时间表（几秒跑完），给开窗口测量之前的无窗口自检
//! 用（sotty-ffi 的 `tests/frame_bench.rs`）。
//!
//! [`Session::key`]: crate::session::Session::key

use std::time::{Duration, Instant};

use sotty_core::{Key, KeyEvent, KeyLocation, KeyState, Modifiers, NamedKey};

use crate::input::{KeyInput, PhysicalKeyId};

/// 时间表。
#[derive(Clone, Copy, Debug)]
pub(crate) struct Timings {
    settle: Duration,
    idle: Duration,
    /// 空闲开始以后多久记 `idle_steady`。
    warmup: Duration,
    typed: u32,
    type_every: Duration,
    cat: Duration,
    cat_type_every: Duration,
    drain: Duration,
}

/// 开窗口测量用的，约 51 秒。
pub(crate) const FULL: Timings = Timings {
    settle: Duration::from_secs(3),
    idle: Duration::from_secs(25),
    warmup: Duration::from_secs(10),
    typed: 60,
    type_every: Duration::from_millis(150),
    cat: Duration::from_secs(12),
    cat_type_every: Duration::from_millis(100),
    drain: Duration::from_millis(1500),
};

/// 自检用的，约 7 秒：每一段都走到，数据够判断按键到了 shell、cat 真有输出。
pub(crate) const QUICK: Timings = Timings {
    settle: Duration::from_secs(2),
    idle: Duration::from_secs(1),
    warmup: Duration::from_millis(500),
    typed: 20,
    type_every: Duration::from_millis(50),
    cat: Duration::from_secs(2),
    cat_type_every: Duration::from_millis(100),
    drain: Duration::from_secs(1),
};

/// 等 shell 的几步多久看一次。
const POLL: Duration = Duration::from_millis(50);
/// 等提示符最多等多久。
pub(crate) const SETTLE_MAX: Duration = Duration::from_secs(30);
/// 打完以后等回显最多等多久。
const ECHO_MAX: Duration = Duration::from_secs(10);
/// Ctrl-C 以后等前台回到 shell 最多等多久。
const DRAIN_MAX: Duration = Duration::from_secs(15);
/// 前台还被占着时，隔多久再按一次 Ctrl-C。
const INTERRUPT_EVERY: Duration = Duration::from_secs(1);
/// 前台回到 shell 以后要稳住多久才 Quit（循环里两次 cat 之间前台也短暂是 shell）。
const QUIET: Duration = Duration::from_millis(500);

/// 等 shell 的时候看一眼（[`Bench::step`] 只在要等的那几步才调）。
#[derive(Clone, Debug, Default)]
pub(crate) struct Look {
    /// 前台有 shell 以外的任务（和 Quit 要不要确认是同一个判断）。
    pub busy: bool,
    /// 上一帧画出来的屏幕上，最后一行非空的文字（行尾空格去掉）。
    pub last_line: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Settle,
    /// 等到上限也没有提示符，记过了 `unsettled`。
    Unsettled,
    Idle,
    /// 记过了 `idle_steady`。
    Steady,
    Typing(u32),
    /// 打完了，等回显。
    Echo,
    /// 等到上限也没回显，记过了 `unechoed`。
    Unechoed,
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
    t: Timings,
    phase: Phase,
    /// 这一段开始的时刻。
    since: Instant,
    /// 下一次要做事的时刻。
    next: Instant,
    /// Drain 里：上次按 Ctrl-C 的时刻，前台从什么时候起是 shell。
    interrupted: Instant,
    quiet_since: Option<Instant>,
}

impl Bench {
    pub(crate) fn from_env(now: Instant) -> Option<Bench> {
        let file = std::env::var("SOTTY_FRAME_BENCH").ok()?;
        let quick = std::env::var_os("SOTTY_FRAME_BENCH_QUICK").is_some();
        log::info!("frame-bench: running the timed script (quick: {quick}), then quitting");
        Some(Bench::new(file, if quick { QUICK } else { FULL }, now))
    }

    pub(crate) fn new(file: String, t: Timings, now: Instant) -> Bench {
        Bench {
            file,
            t,
            phase: Phase::Settle,
            since: now,
            next: now + t.settle,
            interrupted: now,
            quiet_since: None,
        }
    }

    pub(crate) fn wake(&self) -> Option<Instant> {
        (self.phase != Phase::Done).then_some(self.next)
    }

    /// 测试用：已经打出了 cat 的命令。
    #[cfg(test)]
    pub(crate) fn started_cat(&self) -> bool {
        matches!(self.phase, Phase::Cat | Phase::Drain | Phase::Done)
    }

    /// 到点了就推进一步。没到点、还在等 shell、或者已经做完时是 None。`look` 只在等 shell
    /// 的几步调用。
    pub(crate) fn step(&mut self, now: Instant, look: impl FnOnce() -> Look) -> Option<Step> {
        if self.phase == Phase::Done || now < self.next {
            return None;
        }
        let waited = now.duration_since(self.since);
        let step = match self.phase {
            Phase::Settle => {
                let l = look();
                let settled = !l.busy && !l.last_line.is_empty();
                if !settled && waited < SETTLE_MAX {
                    self.next = now + POLL;
                    return None;
                }
                if settled {
                    self.start_idle(now)
                } else {
                    // 记一条；下一步（已经到点）照常开始空闲。
                    self.phase = Phase::Unsettled;
                    Step::Run(Some("unsettled"), Vec::new())
                }
            }
            Phase::Unsettled => self.start_idle(now),
            Phase::Idle => {
                self.phase = Phase::Steady;
                self.next = now + self.t.idle.saturating_sub(self.t.warmup);
                Step::Run(Some("idle_steady"), Vec::new())
            }
            Phase::Steady => {
                self.enter(Phase::Typing(0), now, self.t.type_every);
                Step::Run(Some("typing"), Vec::new())
            }
            Phase::Typing(n) if n < self.t.typed => {
                self.phase = Phase::Typing(n + 1);
                self.next = now + self.t.type_every;
                Step::Run(None, vec![letter(n)])
            }
            Phase::Typing(_) => {
                self.enter(Phase::Echo, now, Duration::ZERO);
                return None;
            }
            Phase::Echo => {
                let typed: String = (0..self.t.typed).map(letter_char).collect();
                let echoed = look().last_line.ends_with(&typed);
                if !echoed && waited < ECHO_MAX {
                    self.next = now + POLL;
                    return None;
                }
                if echoed {
                    self.start_cat(now)
                } else {
                    // 记一条；下一步（已经到点）照常开始 cat。
                    self.phase = Phase::Unechoed;
                    Step::Run(Some("unechoed"), Vec::new())
                }
            }
            Phase::Unechoed => self.start_cat(now),
            Phase::Cat if now.duration_since(self.since) < self.t.cat => {
                self.next = now + self.t.cat_type_every;
                Step::Run(None, vec![char_key('a')])
            }
            Phase::Cat => {
                self.enter(Phase::Drain, now, self.t.drain);
                self.interrupted = now;
                self.quiet_since = None;
                Step::Run(Some("cat_end"), vec![ctrl('c')])
            }
            Phase::Drain => {
                if look().busy {
                    self.quiet_since = None;
                } else {
                    self.quiet_since.get_or_insert(now);
                }
                let quiet = self.quiet_since.is_some_and(|t| now >= t + QUIET);
                if quiet || waited >= DRAIN_MAX {
                    self.phase = Phase::Done;
                    return Some(Step::Quit);
                }
                self.next = now + POLL;
                if self.quiet_since.is_none() && now >= self.interrupted + INTERRUPT_EVERY {
                    self.interrupted = now;
                    return Some(Step::Run(None, vec![ctrl('c')]));
                }
                return None;
            }
            Phase::Done => return None,
        };
        Some(step)
    }

    fn start_idle(&mut self, now: Instant) -> Step {
        self.enter(Phase::Idle, now, self.t.warmup);
        Step::Run(Some("idle"), Vec::new())
    }

    /// Ctrl-U 清掉这一行，打出 cat 的循环。
    fn start_cat(&mut self, now: Instant) -> Step {
        self.enter(Phase::Cat, now, self.t.cat_type_every);
        let mut keys = vec![ctrl('u')];
        // 单引号括起来，路径里的单引号写成 '\''。
        let quoted = self.file.replace('\'', r"'\''");
        let command = format!("while :; do cat '{quoted}' || break; done");
        keys.extend(command.chars().map(char_key));
        keys.push(named(NamedKey::Enter));
        Step::Run(Some("cat"), keys)
    }

    fn enter(&mut self, phase: Phase, now: Instant, first: Duration) {
        self.phase = phase;
        self.since = now;
        self.next = now + first;
    }
}

fn letter(n: u32) -> KeyInput {
    char_key(letter_char(n))
}

fn letter_char(n: u32) -> char {
    ['a', 's', 'd', 'f'][n as usize % 4]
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

    /// shell 一切照常：没有别的任务，提示符后面是打过的字。
    fn ready(t: Timings) -> Look {
        Look {
            busy: false,
            last_line: format!("% {}", (0..t.typed).map(letter_char).collect::<String>()),
        }
    }

    /// 走完整个时间表：mark、按键总数、cat 那一步打出的字符、结束的时刻。`look(now)` 是那一刻
    /// shell 的样子。
    fn marks_and_keys(
        bench: &mut Bench,
        mut now: Instant,
        look: impl Fn(Instant) -> Look,
    ) -> (Vec<&'static str>, usize, String, Instant) {
        let mut marks = Vec::new();
        let mut keys = 0;
        let mut typed = String::new();
        while let Some(at) = bench.wake() {
            now = now.max(at);
            let Some(step) = bench.step(now, || look(now)) else {
                continue;
            };
            match step {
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
        use sotty_core::{ClipboardPolicy, GridSize, Identity, Palette, TermConfig, TerminalCore};
        let term = sotty_vt::Terminal::new(TermConfig {
            size: GridSize {
                cols: 80,
                rows: 24,
                cell_width_px: 8,
                cell_height_px: 16,
            },
            scrollback_bytes: 0,
            palette: Palette::xterm(),
            identity: Identity {
                name: "Sotty".into(),
                version: "0".into(),
            },
            clipboard: ClipboardPolicy::default(),
            sync_timeout: Duration::from_millis(150),
        });
        let t0 = Instant::now();
        let mut bench = Bench::new("/tmp/it's".into(), FULL, t0);
        let mut now = t0;
        let mut steps: Vec<(Option<&str>, Vec<u8>)> = Vec::new();
        while let Some(at) = bench.wake() {
            now = now.max(at);
            if let Some(Step::Run(mark, keys)) = bench.step(now, || ready(FULL)) {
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
            .take(FULL.typed as usize)
            .flat_map(|(_, b)| b.clone())
            .collect();
        assert_eq!(typed, "asdf".repeat(15).as_bytes());
        let step = |name| &steps.iter().find(|(m, _)| *m == Some(name)).unwrap().1;
        assert_eq!(
            step("cat").as_slice(),
            b"\x15while :; do cat '/tmp/it'\\''s' || break; done\r"
        );
        assert_eq!(step("cat_end").as_slice(), b"\x03");
    }

    /// 两份时间表都按顺序走完每一段再退出。完整的约 51 秒（字母 60 个、cat 期间约 120 个键），
    /// 自检的约 7 秒（字母 20 个、cat 期间约 20 个键）。
    #[test]
    fn the_script_runs_its_phases_in_order_then_quits() {
        let cases = [(FULL, 115..=121, 50.5..52.5), (QUICK, 18..=21, 7.0..8.0)];
        for (t, during, secs) in cases {
            let t0 = Instant::now();
            let mut bench = Bench::new("/tmp/it's".into(), t, t0);
            assert_eq!(bench.step(t0, || ready(t)), None, "not due yet");
            let (marks, keys, typed, end) = marks_and_keys(&mut bench, t0, |_| ready(t));
            assert_eq!(
                marks,
                ["idle", "idle_steady", "typing", "cat", "cat_end", "quit"]
            );
            // 路径里的单引号按 shell 的写法转义。
            assert_eq!(typed, r"while :; do cat '/tmp/it'\''s' || break; done");
            let command = typed.len();
            // 字母，Ctrl-U、命令和回车，cat 期间的键，Ctrl-C。
            let during_cat = keys - t.typed as usize - 1 - command - 1 - 1;
            assert!(during.contains(&during_cat), "{t:?}: {during_cat}");
            let total = end.duration_since(t0).as_secs_f64();
            assert!(secs.contains(&total), "{t:?}: {total}");
            assert_eq!(bench.wake(), None);
            assert_eq!(bench.step(end + Duration::from_secs(60), || ready(t)), None);
        }
    }

    /// 等 shell 的三步跟着 shell 走：提示符出来才开始空闲，打的字回显了才开始 cat，前台回到
    /// shell 才 Quit。shell 一直慢的时候各等到上限，照样往下走；没回显时多记一条 `unechoed`。
    #[test]
    fn the_script_waits_for_the_shell() {
        let t0 = Instant::now();
        let at = |secs: f64| t0 + Duration::from_secs_f64(secs);
        let marks_at = |look: &dyn Fn(Instant) -> Look| {
            let mut bench = Bench::new("/tmp/f".into(), QUICK, t0);
            let mut now = t0;
            let mut marks = Vec::new();
            while let Some(due) = bench.wake() {
                now = now.max(due);
                match bench.step(now, || look(now)) {
                    Some(Step::Run(Some(mark), _)) => marks.push((mark, now)),
                    Some(Step::Quit) => marks.push(("quit", now)),
                    _ => {}
                }
            }
            marks
        };
        let when = |marks: &[(&str, Instant)], name| {
            let t = marks.iter().find(|(m, _)| *m == name).unwrap().1;
            t.duration_since(t0).as_secs_f64()
        };

        // zsh 5 秒才出提示符；cat 从开始到第 12 秒都在前台（Ctrl-C 以后约 3 秒才退）。
        let marks = marks_at(&|now| {
            let mut l = ready(QUICK);
            if now < at(5.0) {
                l.last_line.clear();
            }
            l.busy = (at(7.0)..at(12.0)).contains(&now);
            l
        });
        let names: Vec<&str> = marks.iter().map(|(m, _)| *m).collect();
        assert_eq!(
            names,
            ["idle", "idle_steady", "typing", "cat", "cat_end", "quit"]
        );
        assert!((5.0..5.1).contains(&when(&marks, "idle")), "{marks:?}");
        let quit = when(&marks, "quit");
        assert!((12.5..12.6).contains(&quit), "{marks:?}");

        // 一直没回显：等到上限，记 unechoed，照常 cat。前台一直有任务：等到上限 Quit。
        let marks = marks_at(&|_| Look {
            busy: false,
            last_line: "% ".into(),
        });
        let names: Vec<&str> = marks.iter().map(|(m, _)| *m).collect();
        assert_eq!(
            names,
            [
                "idle",
                "idle_steady",
                "typing",
                "unechoed",
                "cat",
                "cat_end",
                "quit"
            ]
        );
        let typed_for = when(&marks, "unechoed") - when(&marks, "typing");
        assert!(typed_for >= ECHO_MAX.as_secs_f64(), "{marks:?}");

        let stuck = marks_at(&|now| Look {
            busy: now > at(QUICK.settle.as_secs_f64() + 0.5),
            ..ready(QUICK)
        });
        let drained = when(&stuck, "quit") - when(&stuck, "cat_end");
        assert!(drained >= DRAIN_MAX.as_secs_f64(), "{stuck:?}");

        // Ctrl-C 没让前台回到 shell：每秒再按一次，回到 shell 以后不再按。
        let mut bench = Bench::new("/tmp/f".into(), QUICK, t0);
        let (mut now, mut cat_end, mut interrupts) = (t0, None, Vec::new());
        while let Some(due) = bench.wake() {
            now = now.max(due);
            let back = cat_end.is_some_and(|t: Instant| now >= t + Duration::from_millis(3500));
            let look = Look {
                busy: cat_end.is_some() && !back,
                ..ready(QUICK)
            };
            match bench.step(now, || look) {
                Some(Step::Run(Some("cat_end"), _)) => cat_end = Some(now),
                Some(Step::Run(None, keys)) if cat_end.is_some() => {
                    assert_eq!(keys, vec![ctrl('c')]);
                    interrupts.push(now.duration_since(cat_end.unwrap()).as_secs_f64());
                }
                _ => {}
            }
        }
        assert_eq!(interrupts.len(), 3, "{interrupts:?}");
        assert!((1.0..1.1).contains(&interrupts[0]), "{interrupts:?}");
    }

    /// shell 什么都不做时，等 shell 的每一步都等到上限，各记一条，照样走完。完整的时间表这时
    /// 最长（约 101 秒），run.sh 的时限（`limit=` 那一行）要再留出启动、退出的余量。
    #[test]
    fn run_sh_outlasts_the_slowest_full_script() {
        let t0 = Instant::now();
        let mut bench = Bench::new("/tmp/f".into(), FULL, t0);
        let stuck = |_: Instant| Look {
            busy: true,
            last_line: String::new(),
        };
        let (marks, _, _, end) = marks_and_keys(&mut bench, t0, stuck);
        assert_eq!(
            marks,
            [
                "unsettled",
                "idle",
                "idle_steady",
                "typing",
                "unechoed",
                "cat",
                "cat_end",
                "quit"
            ]
        );
        let slowest = end.duration_since(t0);
        assert!(
            (Duration::from_secs(101)..Duration::from_secs(102)).contains(&slowest),
            "{slowest:?}"
        );
        let limit: u64 = include_str!("../../../experiments/frame-bench/run.sh")
            .lines()
            .find_map(|l| l.strip_prefix("limit="))
            .and_then(|s| s.parse().ok())
            .expect("run.sh sets limit=<seconds>");
        assert!(
            slowest + Duration::from_secs(15) <= Duration::from_secs(limit),
            "{slowest:?} against run.sh's {limit} s"
        );
    }
}
