//! 选词扩展以后的边界：sotty-vt 对照 libghostty（`ghostty_terminal_select_word`）。随机拼一屏文字（词、
//! 分隔符、空格、宽字符、tab、长 URL），逐格选词比两边的边界；再选一个词、resize 一次，比 reflow 以后
//! 的边界（两边都在选的时候定下词的两端，之后跟着 reflow 走）。
//!
//! 断言的规则：点在词上（不是空白、不是分隔符）时两端和 libghostty 相同，包括跨软换行、resize 之后。
//! 有意不同的几处登记在差异清单里，按类放过：libghostty 用 sotty 的分隔符比（`word-select-separators`）；
//! 点在分隔符上时 sotty 只连相同的分隔符，范围在 libghostty 的里面（`word-select-grouping`）；点在空白上
//! 不比（`word-select-blank`）。
//!
//! `measure_word_bounds` 不断言，打印各类差异的个数，改规则时用来量：
//! `cargo test -p sotty-vt-difftest --features ghostty --test words -- --ignored --nocapture`。

#![cfg(feature = "ghostty")]

use sotty_core::{SelectOp, SelectionKind, ViewPoint};
use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
use sotty_vt_difftest::sotty::Sotty;
use sotty_vt_difftest::{Line, Reference, Wide};

const PIECES: &[&str] = &[
    "hello",
    "foo.bar",
    "a/b/c",
    "x:y",
    "$HOME",
    "(paren)",
    "[x]",
    "a,b",
    "a;b",
    "it's",
    "\"q\"",
    "https://example.com/path?q=1&r=2",
    "abcdefghijklmnopqrstuvwxyz0123456789",
    " ",
    " ",
    "   ",
    "中文字符",
    "e\u{301}",
    "\t",
    "\r\n",
    "\r\n",
    "│",
    "<a>",
    "{b}",
    "|",
];

/// sotty-vt `selection.rs` 的 `class` 里的分隔符，传给 libghostty 当边界字符，把分隔符集合的不同排除在外。
const SOTTY_SEPARATORS: &str = " \t\"'`()[]{}<>|,;│";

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

type Ends = ((usize, u16), (usize, u16));

fn sotty_word(k: &mut Sotty, top: usize, row: usize, col: u16) -> Option<Ends> {
    let point = ViewPoint {
        row: (row - top) as u16,
        col,
    };
    k.select(SelectOp::Start {
        point,
        kind: SelectionKind::Word,
    });
    k.selection_bounds()
}

fn separators() -> Vec<u32> {
    std::iter::once(0)
        .chain(SOTTY_SEPARATORS.chars().map(|c| c as u32))
        .collect()
}

fn input(rng: &mut Rng) -> String {
    (0..1 + rng.below(40))
        .map(|_| PIECES[rng.below(PIECES.len())])
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Click {
    Word,
    Separator,
    Blank,
}

/// 视口第 `y` 行第 `x` 格在选词时算哪一类：宽字符的右半格算左半格的字，行尾的 SpacerHead 算下一行开头的
/// 宽字符（两边的规则一样）。
fn click(lines: &[Line], y: usize, x: usize) -> Click {
    let cell = &lines[y].cells[x];
    let text = match cell.wide {
        Wide::Spacer if x > 0 => &lines[y].cells[x - 1].text,
        Wide::SpacerHead => match lines.get(y + 1).map(|l| &l.cells[0]) {
            Some(c) if c.wide == Wide::Wide => &c.text,
            _ => "",
        },
        _ => &cell.text,
    };
    match text.chars().next() {
        None | Some(' ') => Click::Blank,
        Some(c) if SOTTY_SEPARATORS.contains(c) => Click::Separator,
        Some(_) => Click::Word,
    }
}

/// 一屏随机文字，逐格选词：点在词上时和 libghostty 相同；点在分隔符上时 sotty 的范围在 libghostty 的里面。
#[test]
fn word_bounds_match_libghostty() {
    let bounds = separators();
    const SEED: u64 = 0x7a3c;
    let mut rng = Rng(SEED);
    let mut words = 0;
    for i in 0..1500 {
        sotty_vt_difftest::watchdog::case(SEED, i);
        let (cols, rows) = (2 + rng.below(36) as u16, 1 + rng.below(10) as u16);
        let input = input(&mut rng);
        let mut k = Sotty::new(cols, rows, 1 << 20);
        let mut g = Ghostty::new(cols, rows, Scrollback::Lines(10_000));
        k.feed(input.as_bytes());
        g.feed(input.as_bytes());
        let top = g.viewport_top();
        assert_eq!(top, k.viewport_top(), "{cols}x{rows} {input:?}");
        let lines = g.dump().lines;
        for y in 0..rows as usize {
            for x in 0..cols {
                let (row, kind) = (top + y, click(&lines, y, x as usize));
                let kw = sotty_word(&mut k, top, row, x);
                let gw = g.select_word((row, x), Some(&bounds));
                let at = format!("{cols}x{rows} {input:?} 点 ({row}, {x})");
                match kind {
                    Click::Word => {
                        words += 1;
                        assert_eq!(kw, gw, "{at}");
                    }
                    Click::Separator => {
                        let ((ks, ke), (gs, ge)) = (kw.expect(&at), gw.expect(&at));
                        assert!(gs <= ks && ke <= ge, "{at}：sotty {kw:?} libghostty {gw:?}");
                    }
                    Click::Blank => {}
                }
            }
        }
    }
    assert!(words > 50_000, "点在词上的格子只有 {words} 个");
}

/// 先选一个词，再 resize 1 到 3 次：选区的两端跟着 reflow 走，和 libghostty 相同。
#[test]
fn word_bounds_after_reflow_match_libghostty() {
    let bounds = separators();
    const SEED: u64 = 0x51d2;
    let mut rng = Rng(SEED);
    let mut checked = 0;
    for i in 0..1500 {
        sotty_vt_difftest::watchdog::case(SEED, i);
        let (cols, rows) = (2 + rng.below(36) as u16, 1 + rng.below(10) as u16);
        let input = input(&mut rng);
        let mut k = Sotty::new(cols, rows, 1 << 20);
        let mut g = Ghostty::new(cols, rows, Scrollback::Lines(10_000));
        k.feed(input.as_bytes());
        g.feed(input.as_bytes());
        let top = g.viewport_top();
        let lines = g.dump().lines;
        let (y, x) = (rng.below(rows as usize), rng.below(cols as usize));
        if click(&lines, y, x) != Click::Word {
            continue;
        }
        let (row, x) = (top + y, x as u16);
        let (s, e) = g.select_word((row, x), Some(&bounds)).unwrap();
        g.select(s, e, false);
        assert_eq!(sotty_word(&mut k, top, row, x), Some((s, e)));
        let mut log = format!("{cols}x{rows} {input:?} 点 ({row}, {x})");
        for _ in 0..1 + rng.below(3) {
            let (c, r) = (2 + rng.below(40) as u16, 1 + rng.below(10) as u16);
            k.resize(c, r);
            g.resize(c, r);
            log.push_str(&format!(" → {c}x{r}"));
            assert_eq!(k.selection_bounds(), g.selection_ends(), "{log}");
            checked += 1;
        }
    }
    assert!(checked > 1000, "只比了 {checked} 次");
}

#[derive(Default, Debug)]
struct Count {
    /// libghostty 选得出词的格子（写过内容的格子）。
    cells: usize,
    same: usize,
    /// libghostty 的词跨过软换行到了别的行，sotty 的只在一行里，是它的一部分（点在分隔符上时，
    /// sotty 只连相同的分隔符）。
    cross_row: usize,
    other: usize,
    /// libghostty 选不出（没写过的空格子），sotty 选得出。
    empty: usize,
}

impl Count {
    /// 记一格，返回是不是 `other`。
    fn add(&mut self, k: Option<Ends>, g: Option<Ends>) -> bool {
        let Some((gs, ge)) = g else {
            self.empty += usize::from(k.is_some());
            return false;
        };
        self.cells += 1;
        match k {
            _ if k == g => self.same += 1,
            Some((ks, ke)) if gs.0 != ge.0 && ks.0 == ke.0 && gs <= ks && ke <= ge => {
                self.cross_row += 1
            }
            _ => {
                self.other += 1;
                return true;
            }
        }
        false
    }
}

#[test]
#[ignore]
fn measure_word_bounds() {
    let sotty_b = separators();
    let mut rng = Rng(0x30d5);
    let (mut fixed_default, mut fixed_sotty) = (Count::default(), Count::default());
    let mut after = Count::default();
    let mut after_same_before = Count::default();
    let mut samples: Vec<String> = Vec::new();
    for _ in 0..400 {
        let (cols, rows) = (4 + rng.below(30) as u16, 2 + rng.below(8) as u16);
        let input = input(&mut rng);
        let mut k = Sotty::new(cols, rows, 1 << 20);
        let mut g = Ghostty::new(cols, rows, Scrollback::Lines(10_000));
        k.feed(input.as_bytes());
        g.feed(input.as_bytes());
        let top = g.viewport_top();
        assert_eq!(top, k.viewport_top());
        for row in top..top + rows as usize {
            for col in 0..cols {
                let kw = sotty_word(&mut k, top, row, col);
                let gd = g.select_word((row, col), None);
                let gk = g.select_word((row, col), Some(&sotty_b));
                fixed_default.add(kw, gd);
                if fixed_sotty.add(kw, gk) && samples.len() < 20 && rng.below(5) == 0 {
                    let text: String = g.dump().lines[row - top]
                        .cells
                        .iter()
                        .map(|c| if c.text.is_empty() { "·" } else { &c.text[..] })
                        .collect();
                    samples.push(format!(
                        "{cols}x{rows} 行 {text:?} @({row},{col}) sotty {kw:?} ghostty {gk:?}"
                    ));
                }
            }
        }
        // 选一个词再 resize，比 reflow 以后的两端。
        for _ in 0..4 {
            let (row, col) = (
                top + rng.below(rows as usize),
                rng.below(cols as usize) as u16,
            );
            let mut k2 = Sotty::new(cols, rows, 1 << 20);
            let mut g2 = Ghostty::new(cols, rows, Scrollback::Lines(10_000));
            k2.feed(input.as_bytes());
            g2.feed(input.as_bytes());
            let Some((s, e)) = g2.select_word((row, col), Some(&sotty_b)) else {
                continue;
            };
            let before = sotty_word(&mut k2, top, row, col);
            g2.select(s, e, false);
            let (c, r) = (2 + rng.below(40) as u16, 1 + rng.below(10) as u16);
            k2.resize(c, r);
            g2.resize(c, r);
            let (kb, gb) = (k2.selection_bounds(), g2.selection_ends());
            after.add(kb, gb);
            if before == Some((s, e)) {
                after_same_before.add(kb, gb);
            }
        }
    }
    eprintln!("静态，libghostty 用缺省的边界字符: {fixed_default:?}");
    eprintln!("静态，libghostty 用 sotty 的分隔符: {fixed_sotty:?}");
    eprintln!("resize 以后（sotty 的分隔符）: {after:?}");
    eprintln!("resize 以后，只算 resize 前两边相同的: {after_same_before:?}");
    eprintln!("other 的例子（静态，sotty 的分隔符；· 是没写过的格子）：");
    for s in samples {
        eprintln!("  {s}");
    }
}
