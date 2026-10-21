//! 改列数时 reflow 的随机对照：kelp-vt 对照 libghostty。从一组片段里随机拼输入（短行、长行、宽字符、
//! 组合字符、背景色擦除、超链接、OSC 133、清屏、光标移动、DECSC……），再随机改几次尺寸，每次之后都比
//! 屏幕、光标、每行的提示符和续行标记、scrollback 的每一格，然后再写一段输入再比。种子固定，失败可以复现。
//!
//! 不 reflow（alt screen 或 DECAWM 关）时变宽，kelp 一律去掉软换行和续行标记；libghostty 只在页容量
//! 不够、逐行 cloneRowFrom 时去掉，容量够时保留（divergences.toml 的 `resize-noreflow-grow-clears-wrap`）。
//! 页的容量是建页时的列数，所以新宽度超过这一例出现过的所有宽度时两边一致；不超过时结果取决于页容量，
//! 只要有一块屏不 reflow（DECAWM 关，或者用过 alt screen，切回主屏以后它也还在），抽到这种宽度就换一个：
//! 变窄，或者比以前都宽。

#![cfg(feature = "ghostty")]

use kelp_vt_difftest::ghostty::{Ghostty, Scrollback};
use kelp_vt_difftest::kelp::Kelp;
use kelp_vt_difftest::{Compare, Reference, diff, diff_lines_of};

const PIECES: &[&str] = &[
    "a",
    "hello",
    "0123456789",
    "abcdefghijklmnopqrstuvwxyz0123456789",
    " ",
    "   ",
    "中",
    "中文字符",
    "e\u{301}",
    "\u{1f468}\u{200d}\u{1f469}\u{200d}\u{1f467}",
    "\r\n",
    "\r\n",
    "\r\n\r\n",
    "\r",
    "\t",
    "\x1b[31m",
    "\x1b[1;44m",
    "\x1b[m",
    "\x1b[41m\x1b[K\x1b[m",
    "\x1b[42m   \x1b[m",
    "\x1b]8;;http://a\x1b\\link\x1b]8;;\x1b\\",
    "\x1b]133;A\x07$ ",
    "\x1b]133;B\x07",
    "\x1b]133;C\x07",
    "\x1b[H\x1b[2J",
    "\x1b[3;5H",
    "\x1b[1;1H",
    "\x1b[A",
    "\x1b[2K",
    "\x1b[K",
    "\x1b7",
    "\x1b8",
    "\x1b[5G",
    "\x1b[3X",
    "\x1b[2P",
    "\x1b[2;4r",
    "\x1b[1;3r",
    "\x1b[r",
    "\x1b[L",
    "\x1b[2M",
    "\x1b[S",
    "\x1b[T",
    "\x1b[3J",
    "\x1b[?7l",
    "\x1b[?7h",
    "\x1b[?1049h",
    "\x1b[?1049l",
    "\x1b[?47h",
    "\x1b[?47l",
    "\x1b[?1047h",
    "\x1b[?1047l",
];

/// 切进 alt screen 的序列。用过 alt screen 以后，它就是一块不 reflow 的屏，切回主屏也还在。
const ALT_ON: &[&str] = &["\x1b[?1049h", "\x1b[?47h", "\x1b[?1047h"];

/// xorshift64*：不需要外部依赖，种子固定。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn input(rng: &mut Rng) -> String {
    (0..1 + rng.below(40))
        .map(|_| PIECES[rng.below(PIECES.len())])
        .collect()
}

/// 输入之后的 DECAWM 状态：看最后一个开关。
fn autowrap(on: bool, input: &str) -> bool {
    match (input.rfind("\x1b[?7h"), input.rfind("\x1b[?7l")) {
        (Some(h), Some(l)) => h > l,
        (Some(_), None) => true,
        (None, Some(_)) => false,
        (None, None) => on,
    }
}

/// 两边对不上的第一处，没有就是 None。`none`：没有 scrollback，这时 libghostty 的 history 里可能留着
/// 用户看不到的行（差异清单 no-scrollback-ed2-prompt-rows），只要求 kelp 的是空的。
fn compare(k: &mut Kelp, g: &mut Ghostty, none: bool) -> Option<String> {
    let opts = Compare {
        history: !none,
        ..Compare::default()
    };
    if let Some(d) = diff(k, g, opts).first() {
        return Some(d.to_string());
    }
    let rows = g.dump().rows;
    for y in 0..rows {
        let (a, b) = (k.prompt_row(y), g.prompt_row(y));
        if a != b {
            return Some(format!(
                "第 {y} 行的提示符标记：kelp {a:?}，libghostty {b:?}"
            ));
        }
        let (a, b) = (k.wrap_continuation(y), g.wrap_continuation(y));
        if a != b {
            return Some(format!("第 {y} 行的续行标记：kelp {a}，libghostty {b}"));
        }
    }
    let kh = k.history_lines();
    if none {
        return (!kh.is_empty()).then(|| format!("没有 scrollback，kelp 却有 {} 行", kh.len()));
    }
    let gh = g.history_lines();
    if kh.len() != gh.len() {
        return Some(format!(
            "scrollback 行数：kelp {}，libghostty {}",
            kh.len(),
            gh.len()
        ));
    }
    if let Some(d) = diff_lines_of(k, &kh, g, &gh, opts).first() {
        return Some(format!("scrollback {d}"));
    }
    None
}

#[test]
fn random_reflow_matches_libghostty() {
    let mut rng = Rng(0x7e5f);
    let mut failures = Vec::new();
    // 最后 1000 例主屏没有 scrollback（上限 0）：排在后面，前 3000 例的随机序列不变。
    for i in 0..4000 {
        let none = i >= 3000;
        let (cols, rows) = (2 + rng.below(30) as u16, 1 + rng.below(10) as u16);
        let first = input(&mut rng);
        let (mut k, mut g) = if none {
            (
                Kelp::new(cols, rows, 0),
                Ghostty::new(cols, rows, Scrollback::Bytes(0)),
            )
        } else {
            (
                Kelp::new(cols, rows, 1 << 20),
                Ghostty::new(cols, rows, Scrollback::Lines(10_000)),
            )
        };
        k.feed(first.as_bytes());
        g.feed(first.as_bytes());
        let sb = if none { " 无 scrollback" } else { "" };
        let mut log = format!("{cols}x{rows}{sb} {first:?}");
        let (mut awm, mut width, mut widest) = (autowrap(true, &first), cols, cols);
        let mut alt_used = ALT_ON.iter().any(|on| first.contains(on));
        let mut marked = first.contains("\x1b]133;");
        let mut since = first.clone();
        let mut bad = compare(&mut k, &mut g, none);
        for _ in 0..1 + rng.below(5) {
            if bad.is_some() {
                break;
            }
            let (mut c, r) = (2 + rng.below(39) as u16, 1 + rng.below(12) as u16);
            // 不 reflow 的屏变宽、又没超过以前最宽的列数时两边不一样（见文件开头），换一个宽度：变窄，
            // 或者比以前都宽。
            if c > width && c <= widest && (alt_used || !awm) {
                c = if rng.below(2) == 0 {
                    2 + rng.below(width as usize - 1) as u16
                } else {
                    widest + 1 + rng.below(8) as u16
                };
            }
            // 没有 scrollback 时 libghostty 的 history 里还可能留着行（提示符下的 ED 2 推进去的），下一次
            // resize 时它们参加 reflow 再删掉，kelp 不留（差异清单 no-scrollback-ed2-prompt-rows）。在
            // alt screen 上时读不到主屏的 history：这一例里有过 OSC 133（标记可能早就在行上），上次 resize
            // 以来又在主屏上有过 ED 2，就停。最后一次切进 alt screen 之后的输入都写在 alt screen 上，不算。
            let main = ALT_ON
                .iter()
                .filter_map(|on| since.rfind(on))
                .max()
                .map_or(&since[..], |at| &since[..at]);
            if none
                && (!g.history_lines().is_empty()
                    || (g.dump().alt_screen && main.contains("\x1b[2J") && marked))
            {
                break;
            }
            since.clear();
            (width, widest) = (c, widest.max(c));
            k.resize(c, r);
            g.resize(c, r);
            log.push_str(&format!(" → {c}x{r}"));
            bad = compare(&mut k, &mut g, none);
            if bad.is_none() {
                let more = input(&mut rng);
                k.feed(more.as_bytes());
                g.feed(more.as_bytes());
                awm = autowrap(awm, &more);
                alt_used |= ALT_ON.iter().any(|on| more.contains(on));
                marked |= more.contains("\x1b]133;");
                since.push_str(&more);
                log.push_str(&format!(" {more:?}"));
                bad = compare(&mut k, &mut g, none);
            }
        }
        if let Some(d) = bad {
            failures.push(format!("{log}\n  {d}"));
            if failures.len() >= 8 {
                break;
            }
        }
    }
    assert!(
        failures.is_empty(),
        "和 libghostty 不一致：\n{}",
        failures.join("\n")
    );
}
