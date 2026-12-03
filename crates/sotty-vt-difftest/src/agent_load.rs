//! 合成的 agent 会话输出，给内存回归测试用（`docs/design/sotty-vt-memsoak.md` §2）。
//!
//! 照 Claude Code 那类界面：底部有 6 行状态区，每帧包在 DEC 2026 同步更新里。大多数帧只重画 spinner
//! 那一行；带静态内容的帧先擦掉整个状态区，写正文、代码、diff 这些，再把状态区画在下面。每次
//! [`AgentLoad::tick`] 代表 100 ms，帧数和字节数按 [`Rates`]。按种子生成，结果确定。resize、⌘K、
//! ED 3 由驱动方决定什么时候做。

/// 底部状态区的行数：spinner、空行、输入框三行、提示行。
const STATUS_ROWS: usize = 6;
/// OSC 7501 用的不同 id 数，超过内核记录数的上限（256），淘汰路径也要走到。
const STATUS_IDS: u64 = 300;
/// 每帧改标题（OSC 0）的百分比：每秒 3 帧时约每秒 0.45 次，录制里约 0.5 次。
const TITLE_PERCENT: u64 = 15;
/// 每帧发 OSC 7501 的百分比：每秒 3 帧时约每秒 0.15 次，录制里 0.03–0.3 次。
const STATUS_PERCENT: u64 = 5;
/// 突发：持续 10 次 tick（1 秒），每次 tick 3 帧，一半带静态内容。
const BURST_TICKS: u32 = 10;
const BURST_FRAMES: u32 = 3;

#[rustfmt::skip]
const WORDS: &[&str] = &[
    "the", "terminal", "kernel", "reads", "bytes", "from", "a", "pty", "and", "renders", "cells",
    "scrollback", "memory", "should", "stay", "flat", "after", "one", "hour", "of", "output",
    "终端", "内存", "测试", "滚动缓冲", "渲染", "页面", "样式表", "回收", "不应该", "一直涨",
    "naïve", "café", "e\u{301}", "n\u{303}", "Ω", "→", "…",
];
#[rustfmt::skip]
const EMOJI: &[&str] = &[
    "👍", "🚀", "❤\u{fe0f}", "✔\u{fe0f}", "👋🏽", "🧑🏿\u{200d}💻", "👨\u{200d}👩\u{200d}👧\u{200d}👦",
    "🇯🇵", "🇨🇳", "🏳\u{fe0f}\u{200d}🌈",
];
#[rustfmt::skip]
const CODE: &[&str] = &[
    "fn", "let", "mut", "self", "pub", "impl", "match", "Some", "None", "return", "&[u8]",
    "Vec::new()", "=>", "{", "}", "(", ")", ";", "// 注释", "\"字符串\"", "0x1b", "u64",
];
/// 代码高亮主题的几种颜色，大部分 token 用它们；偶尔用随机颜色，让样式表满了要压缩。
const THEME: &[(u8, u8, u8)] = &[
    (198, 120, 221),
    (97, 175, 239),
    (152, 195, 121),
    (229, 192, 123),
    (224, 108, 117),
    (171, 178, 191),
];

/// 输出的节奏和比例。默认值按 3 份 2026-10-20 的录制（Claude Code 1 份、Codex 2 份，各 1–7 分钟）
/// 的计数定，见 `docs/design/sotty-vt-memsoak.md` §2。
#[derive(Clone, Copy, Debug)]
pub struct Rates {
    /// 平时每秒几帧，每帧一次 DEC 2026 同步更新。录制里平均 1.7–4.3 次/s。
    pub frames_per_sec: f64,
    /// 带静态内容的帧占的百分比，其余的帧只重画 spinner 行。
    pub content_percent: u64,
    /// 带静态内容的帧里，静态内容的平均字节数（实际在 0 到两倍之间随机）。
    pub content_bytes: usize,
    /// 每次 tick 开始一段突发的千分比。突发持续 1 秒、每秒 30 帧，录制里单秒最多 16–34 次同步更新、
    /// 12–40 KB。
    pub burst_permille: u64,
    /// 静态内容里超链接段落的百分比。录制里没有 OSC 8，这是压测超链接表用的。
    pub link_percent: u64,
}

impl Default for Rates {
    fn default() -> Self {
        Rates {
            frames_per_sec: 3.0,
            content_percent: 15,
            content_bytes: 400,
            burst_permille: 1,
            link_percent: 3,
        }
    }
}

pub struct AgentLoad {
    rng: u64,
    cols: u16,
    rates: Rates,
    /// 平时的帧数按 tick 累加，攒够 1 出一帧。
    frame_debt: f64,
    burst_left: u32,
    frames: u64,
    status_drawn: bool,
    links: u64,
    out: Vec<u8>,
}

impl AgentLoad {
    pub fn new(seed: u64, cols: u16, rates: Rates) -> Self {
        AgentLoad {
            // xorshift 的状态不能是 0。
            rng: seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1,
            cols,
            rates,
            frame_debt: 0.0,
            burst_left: 0,
            frames: 0,
            status_drawn: false,
            links: 0,
            out: Vec::new(),
        }
    }

    /// 终端改了列数以后告诉生成器，之后按新宽度排版。
    pub fn set_cols(&mut self, cols: u16) {
        self.cols = cols;
    }

    /// 驱动方清了屏（⌘K、ED 3）以后调：上次的状态区已经不在了，下次不擦。
    pub fn forget_status(&mut self) {
        self.status_drawn = false;
    }

    /// 生成 100 ms 的输出，可能是空的。
    pub fn tick(&mut self) -> &[u8] {
        self.out.clear();
        if self.burst_left == 0 && self.below(1000) < self.rates.burst_permille {
            self.burst_left = BURST_TICKS;
        }
        let (frames, content_percent) = if self.burst_left > 0 {
            self.burst_left -= 1;
            (BURST_FRAMES, 50)
        } else {
            self.frame_debt += self.rates.frames_per_sec / 10.0;
            let n = self.frame_debt as u32;
            self.frame_debt -= f64::from(n);
            (n, self.rates.content_percent)
        };
        for _ in 0..frames {
            let content = self.below(100) < content_percent;
            self.frame(content);
        }
        &self.out
    }

    fn frame(&mut self, content: bool) {
        self.frames += 1;
        self.push("\x1b[?2026h");
        if content || !self.status_drawn {
            if self.status_drawn {
                self.push("\r");
                for _ in 1..STATUS_ROWS {
                    self.push("\x1b[2K\x1b[1A");
                }
                self.push("\x1b[2K");
            }
            if content {
                self.content();
            }
            self.status();
        } else {
            // 只有 spinner 行变了：上去改这一行，再回到提示行。
            self.push(&format!("\r\x1b[{}A\x1b[2K", STATUS_ROWS - 1));
            self.spinner();
            self.push(&format!("\r\x1b[{}B", STATUS_ROWS - 1));
        }
        if self.below(100) < TITLE_PERCENT {
            let n = self.below(50);
            self.push(&format!("\x1b]0;✳ Task {n} · 内存测试\x07"));
        }
        if self.below(100) < STATUS_PERCENT {
            self.program_status();
        }
        self.push("\x1b[?2026l");
    }

    fn next(&mut self) -> u64 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        x
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }

    fn pick<'a>(&mut self, list: &[&'a str]) -> &'a str {
        list[self.below(list.len() as u64) as usize]
    }

    fn push(&mut self, s: &str) {
        self.out.extend_from_slice(s.as_bytes());
    }

    /// 一帧的静态内容：按比例选段落，直到写够随机的字节数。
    fn content(&mut self) {
        let target = self.below(2 * self.rates.content_bytes as u64 + 1) as usize;
        let start = self.out.len();
        while self.out.len() - start < target {
            if self.below(100) < self.rates.link_percent {
                self.link();
                continue;
            }
            // 正文 50、代码 25、diff 17；提示符周期 2、进度 1 是压测用的（录制里没有）。
            match self.below(95) {
                0..=49 => self.prose(),
                50..=74 => self.code(),
                75..=91 => self.diff(),
                92..=93 => self.prompt_cycle(),
                _ => self.progress(),
            }
        }
    }

    /// 一段正文。大多数行比列数短（agent 自己折行），少数是一整段长行，靠终端软换行。
    fn prose(&mut self) {
        let words = if self.below(5) == 0 {
            40 + self.below(80)
        } else {
            4 + self.below(12)
        };
        for i in 0..words {
            if i > 0 {
                self.push(" ");
            }
            match self.below(20) {
                0 => {
                    let e = self.pick(EMOJI);
                    self.push(e);
                }
                1 => {
                    let w = self.pick(WORDS);
                    self.push("\x1b[1m");
                    self.push(w);
                    self.push("\x1b[22m");
                }
                2 => {
                    let w = self.pick(WORDS);
                    self.push("\x1b[3m`");
                    self.push(w);
                    self.push("`\x1b[23m");
                }
                _ => {
                    let w = self.pick(WORDS);
                    self.push(w);
                }
            }
        }
        self.push("\r\n");
    }

    fn fg(&mut self) {
        let (r, g, b) = if self.below(10) == 0 {
            (self.below(256), self.below(256), self.below(256))
        } else {
            let (r, g, b) = THEME[self.below(THEME.len() as u64) as usize];
            (r.into(), g.into(), b.into())
        };
        self.push(&format!("\x1b[38;2;{r};{g};{b}m"));
    }

    /// 高亮过的代码，每个 token 都改前景色。
    fn code(&mut self) {
        let lines = 1 + self.below(8);
        for _ in 0..lines {
            self.push("  ");
            for _ in 0..2 + self.below(8) {
                self.fg();
                let t = self.pick(CODE);
                self.push(t);
                self.push(" ");
            }
            self.push("\x1b[0m\r\n");
        }
    }

    /// diff 的增删行：背景色补满整行（Claude Code 用空格补）。
    fn diff(&mut self) {
        let lines = 1 + self.below(6);
        let width = usize::from(self.cols);
        for _ in 0..lines {
            let (sign, bg) = if self.below(2) == 0 {
                ('+', "\x1b[48;2;34;92;43m")
            } else {
                ('-', "\x1b[48;2;122;41;54m")
            };
            self.push(bg);
            self.push(&format!("{:>5} {sign} ", self.frames % 10_000));
            let mut used = 8;
            for _ in 0..1 + self.below(6) {
                let t = self.pick(CODE);
                // CODE 里都是窄字符。
                if used + t.chars().count() + 1 >= width {
                    break;
                }
                self.fg();
                self.push(t);
                self.push(" ");
                used += t.chars().count() + 1;
            }
            self.push(&" ".repeat(width.saturating_sub(used)));
            self.push("\x1b[0m\r\n");
        }
    }

    /// URI 各不相同的超链接，超链接表要能回收。
    fn link(&mut self) {
        self.links += 1;
        let n = self.links;
        self.push(&format!(
            "See \x1b]8;id=l{n};https://example.com/issues/{n}?ref=memsoak\x1b\\issue #{n}\x1b]8;;\x1b\\ for details.\r\n"
        ));
    }

    /// agent 跑了一条命令，shell 的提示符周期（OSC 133）。
    fn prompt_cycle(&mut self) {
        self.push("\x1b]133;A\x07$ \x1b]133;B\x07cargo test -p sotty-vt\r\n\x1b]133;C\x07");
        self.push("test result: ok. 1800 passed; 0 failed\r\n\x1b]133;D;0\x07");
    }

    /// OSC 7501，id 有 300 种，超过 256 条的上限。msg 是 base64 的 "Running tests"。
    fn program_status(&mut self) {
        let id = self.below(STATUS_IDS);
        let state = ["working", "idle", "blocked"][self.below(3) as usize];
        self.push(&format!(
            "\x1b]7501;state={state}:app=claude-code:id=s{id}:msg=UnVubmluZyB0ZXN0cw==\x07"
        ));
    }

    fn progress(&mut self) {
        let p = self.below(101);
        self.push(&format!("\x1b]9;4;1;{p}\x07"));
    }

    /// 状态区的宽度：所有字符都是窄的；留一列，免得最后一格触发 pending wrap 以后行数算错。
    fn width(&self) -> usize {
        usize::from(self.cols).saturating_sub(1).max(4)
    }

    /// spinner 行：一段 8 个字符宽的高光从左往右扫，高光里逐字改色。
    fn spinner(&mut self) {
        let width = self.width();
        let f = self.frames;
        let glyph = ["·", "✢", "✳", "✶", "✻", "✽"][(f % 6) as usize];
        let line = format!(
            "{glyph} Thinking… ({}s · ↑ {} tokens · esc to interrupt)",
            f / 3,
            f * 37 % 100_000
        );
        let len = line.chars().count().min(width);
        let at = (f as usize) % len;
        for (i, c) in line.chars().take(width).enumerate() {
            if (at..at + 8).contains(&i) {
                let t = (i - at) as u32;
                let (r, g) = (200 + 6 * t, 120 + 12 * t);
                self.push(&format!("\x1b[38;2;{r};{g};90m{c}"));
            } else {
                if i == at + 8 || i == 0 {
                    self.push("\x1b[0;2m");
                }
                self.out
                    .extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            }
        }
        self.push("\x1b[0m");
    }

    /// 整个状态区：spinner 行、空行、输入框、提示行。光标停在最后一行。
    fn status(&mut self) {
        let width = self.width();
        self.spinner();
        self.push("\r\n\r\n");
        let inner = width.min(100) - 2;
        self.push(&format!("\x1b[2m╭{}╮\x1b[0m\r\n", "─".repeat(inner)));
        let prompt: String = "> "
            .chars()
            .chain(std::iter::repeat(' '))
            .take(inner)
            .collect();
        self.push(&format!("\x1b[2m│\x1b[0m{prompt}\x1b[2m│\x1b[0m\r\n"));
        self.push(&format!("\x1b[2m╰{}╯\x1b[0m\r\n", "─".repeat(inner)));
        let hint: String = "  ? for shortcuts".chars().take(width).collect();
        self.push(&format!("\x1b[2m{hint}\x1b[0m"));
        self.status_drawn = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_seed_same_bytes() {
        let mut a = AgentLoad::new(7, 120, Rates::default());
        let mut b = AgentLoad::new(7, 120, Rates::default());
        for _ in 0..500 {
            assert_eq!(a.tick(), b.tick());
        }
    }

    /// 每帧都把上次画的状态区擦干净，只改 spinner 的帧也改对了行：屏幕上只有一个 spinner 行和一个
    /// 输入框，提示行在 spinner 行下面 5 行。隔一段查一次，两种帧结尾的时候都查得到。
    #[test]
    fn status_area_is_redrawn_in_place() {
        use crate::Reference;
        let mut t = crate::sotty::Sotty::new(120, 40, 1 << 20);
        let mut load = AgentLoad::new(3, 120, Rates::default());
        for i in 1..=600u32 {
            t.feed(load.tick());
            if !i.is_multiple_of(30) {
                continue;
            }
            let lines: Vec<String> = t.dump().lines.iter().map(|l| l.text()).collect();
            let at = |pat: &str| -> Vec<usize> {
                (0..lines.len())
                    .filter(|&y| lines[y].contains(pat))
                    .collect()
            };
            let text = lines.join("\n");
            let spinner = at("Thinking");
            assert_eq!(spinner.len(), 1, "{text}");
            assert_eq!(at("╭").len(), 1, "{text}");
            assert_eq!(
                at("? for shortcuts"),
                [spinner[0] + STATUS_ROWS - 1],
                "{text}"
            );
        }
    }

    /// 默认节奏落在录制的计数范围里（§2 的表）：一小时里平均每秒的字节数、同步更新数、标题数，
    /// 以及单秒的最大值。
    #[test]
    fn default_rates_match_the_recordings() {
        let mut load = AgentLoad::new(5, 120, Rates::default());
        let secs = 3600;
        let (mut bytes, mut syncs, mut titles) = (0, 0, 0);
        let (mut max_bytes, mut max_syncs) = (0, 0);
        for _ in 0..secs {
            let (mut b, mut s) = (0, 0);
            for _ in 0..10 {
                let out = load.tick();
                b += out.len();
                s += count(out, b"\x1b[?2026h");
                titles += count(out, b"\x1b]0;");
            }
            bytes += b;
            syncs += s;
            max_bytes = max_bytes.max(b);
            max_syncs = max_syncs.max(s);
        }
        let per_sec = |n: usize| n as f64 / f64::from(secs);
        let report = format!(
            "{:.0} B/s，{:.2} 次同步更新/s，{:.2} 次标题/s，单秒最多 {max_bytes} B、{max_syncs} 次",
            per_sec(bytes),
            per_sec(syncs),
            per_sec(titles)
        );
        eprintln!("{report}");
        assert!((300.0..=2000.0).contains(&per_sec(bytes)), "{report}");
        assert!((2.0..=4.5).contains(&per_sec(syncs)), "{report}");
        assert!((0.3..=0.7).contains(&per_sec(titles)), "{report}");
        assert!((10_000..=60_000).contains(&max_bytes), "{report}");
        assert!((20..=40).contains(&max_syncs), "{report}");
    }

    fn count(hay: &[u8], needle: &[u8]) -> usize {
        hay.windows(needle.len()).filter(|w| *w == needle).count()
    }
}
