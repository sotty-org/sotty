//! 改列数时 reflow 的随机对照：sotty-vt 对照 libghostty。从一组片段里随机拼输入（短行、长行、宽字符、
//! 组合字符、背景色擦除、超链接、OSC 133、清屏、光标移动、DECSC……），再随机改几次尺寸，每次之后都比
//! 屏幕、光标、每行的提示符和续行标记、scrollback 的每一格，然后再写一段输入再比。种子固定，失败可以复现。
//!
//! 不 reflow（alt screen 或 DECAWM 关）时变宽，sotty 一律去掉软换行和续行标记；libghostty 只在页容量
//! 不够、逐行 cloneRowFrom 时去掉，容量够时保留（divergences.toml 的 `resize-noreflow-grow-clears-wrap`）。
//! 页的容量是建页时的列数，所以新宽度超过这一例出现过的所有宽度时两边一致；不超过时结果取决于页容量，
//! 只要有一块屏不 reflow（DECAWM 关，或者用过 alt screen，切回主屏以后它也还在），抽到这种宽度就换一个：
//! 变窄，或者比以前都宽。

#![cfg(feature = "ghostty")]

use sotty_core::{SelectOp, SelectionKind, ViewPoint, ViewportScroll};
use sotty_vt_difftest::ghostty::{Ghostty, Pin, Scrollback};
use sotty_vt_difftest::sotty::Sotty;
use sotty_vt_difftest::{Compare, Reference, diff, diff_kept_out, diff_view};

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
    "\x1b]133;A;redraw=1\x07$ ",
    "\x1b]133;A;redraw=last\x07> ",
    "\x1b]133;A;redraw=0\x07$ ",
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

/// 字符保护和选择性擦除，`Extra::Protect` 的例子里混进去。
const PROTECT: &[&str] = &[
    "\x1b[1\"q",
    "\x1b[1\"q",
    "\x1b[0\"q",
    "\x1b[2\"q",
    "\x1bV",
    "\x1bV",
    "\x1bW",
    "\x1b[?J",
    "\x1b[?1J",
    "\x1b[?2J",
    "\x1b[?K",
    "\x1b[?1K",
    "\x1b[?2K",
    "\x1b[!p",
];

fn input(rng: &mut Rng, protect: bool) -> String {
    let n = PIECES.len() + if protect { PROTECT.len() } else { 0 };
    (0..1 + rng.below(40))
        .map(|_| {
            let i = rng.below(n);
            *PIECES.get(i).unwrap_or_else(|| &PROTECT[i - PIECES.len()])
        })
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
/// 用户看不到的行（差异清单 no-scrollback-ed2-prompt-rows），只要求 sotty 的是空的，视口在底部。
fn compare(k: &mut Sotty, g: &mut Ghostty, none: bool) -> Option<String> {
    if none {
        let opts = Compare {
            history: false,
            ..Compare::default()
        };
        if let Some(d) = diff(k, g, opts).first() {
            return Some(d.to_string());
        }
        // libghostty 的滚动条 offset 和 history 行数不总是对得上（看不见的行），只看视口是不是活动区。
        if k.viewport_top() != 0 || g.viewport_lines() != g.dump().lines {
            return Some("没有 scrollback，视口不在底部".into());
        }
    } else if let Some(d) = diff_view(k, g, Compare::default()).first() {
        return Some(d.to_string());
    }
    let rows = g.dump().rows;
    for y in 0..rows {
        let (a, b) = (k.prompt_row(y), g.prompt_row(y));
        if a != b {
            return Some(format!(
                "第 {y} 行的提示符标记：sotty {a:?}，libghostty {b:?}"
            ));
        }
        let (a, b) = (k.wrap_continuation(y), g.wrap_continuation(y));
        if a != b {
            return Some(format!("第 {y} 行的续行标记：sotty {a}，libghostty {b}"));
        }
    }
    let kh = k.history_lines();
    if none && !kh.is_empty() {
        return Some(format!("没有 scrollback，sotty 却有 {} 行", kh.len()));
    }
    None
}

/// sotty 按光标补行时多补了 `n` 行（差异清单 reflow-keeps-history-out）：主屏照
/// [`diff_kept_out`] 比，在 alt screen 上时主屏看不见，照常比 alt screen。
fn kept_out_matches(k: &mut Sotty, g: &mut Ghostty, n: usize, none: bool) -> Option<String> {
    if k.dump().alt_screen || g.dump().alt_screen {
        return compare(k, g, none);
    }
    diff_kept_out(k, g, n, none)
}

/// 随机滚动视口（有 scrollback 时），不滚动时是 None。
fn scroll(rng: &mut Rng, rows: u16) -> Option<ViewportScroll> {
    let n = 1 + rng.below(2 * rows as usize + 3) as i32;
    Some(match rng.below(9) {
        0 | 1 => ViewportScroll::Lines(n),
        2 => ViewportScroll::Lines(-n),
        3 => ViewportScroll::Pages(1 + rng.below(2) as i32),
        4 => ViewportScroll::Top,
        5 => ViewportScroll::Bottom,
        6 => ViewportScroll::PrevPrompt,
        7 => ViewportScroll::NextPrompt,
        _ => return None,
    })
}

/// resize 之前随机加进来的操作。
#[derive(Clone, Copy, PartialEq)]
enum Extra {
    None,
    /// 滚动视口。
    Scroll,
    /// 滚动视口，并在视口里随机放一个选区，resize 之后比较两端。
    ScrollAndSelect,
    /// 滚动视口，输入里混进字符保护（DECSCA、SPA、EPA）和选择性擦除：受保护标记要跟着 reflow、滚动、
    /// 插入删除、alt screen 切换走。
    Protect,
}

#[test]
fn random_reflow_matches_libghostty() {
    random(0x7e5f, Extra::None);
}

/// 回看时 resize：视口顶行跟着内容走（R-29），滚动过的视口 pin 留在原处。
#[test]
fn random_reflow_scrolled_matches_libghostty() {
    random(0x51ce, Extra::Scroll);
}

/// 选区两端跟着内容走。Block 选区在列数变了时清掉（差异清单 block-selection-cleared-on-cols）。
#[test]
fn random_reflow_selection_matches_libghostty() {
    random(0x5e1e, Extra::ScrollAndSelect);
}

#[test]
fn random_reflow_protected_matches_libghostty() {
    random(0x9a0d, Extra::Protect);
}

/// 下一次 resize 的尺寸。`fixed`：有不 reflow 的屏（用过 alt screen 或 DECAWM 关）。这样的屏变宽、
/// 又没超过以前最宽的列数时两边不一样（见文件开头），换一个宽度：变窄，或者比以前都宽。
fn next_size(rng: &mut Rng, width: u16, widest: u16, fixed: bool) -> (u16, u16) {
    let (mut c, r) = (2 + rng.below(39) as u16, 1 + rng.below(12) as u16);
    if c > width && c <= widest && fixed {
        c = if rng.below(2) == 0 {
            2 + rng.below(width as usize - 1) as u16
        } else {
            widest + 1 + rng.below(8) as u16
        };
    }
    (c, r)
}

fn random(seed: u64, extra: Extra) {
    let mut rng = Rng(seed);
    let mut failures = Vec::new();
    let (mut kept, mut ed3_hits, mut kept_out, mut would_keep) = (0, 0, 0, 0);
    // 最后 1000 例主屏没有 scrollback（上限 0）：排在后面，前 3000 例的随机序列不变。
    for i in 0..4000 {
        sotty_vt_difftest::watchdog::case(seed, i);
        let none = i >= 3000;
        let (cols, rows) = (2 + rng.below(30) as u16, 1 + rng.below(10) as u16);
        let first = input(&mut rng, extra == Extra::Protect);
        let sotty = || {
            let mut k = Sotty::new(cols, rows, if none { 0 } else { 1 << 20 });
            // ED 3 之后紧跟着的 ED 2 照 libghostty 走提示符启发式（差异清单 ed2-after-ed3）。只放过这
            // 一条规则，开关打开时 sotty 走的是改之前的代码，其余部分照常比。
            k.terminal().set_ed2_after_ed3_pushes(true);
            k
        };
        let mut g = if none {
            Ghostty::new(cols, rows, Scrollback::Bytes(0))
        } else {
            Ghostty::new(cols, rows, Scrollback::Lines(10_000))
        };
        // 按光标补行时 sotty 多补行（差异清单 reflow-keeps-history-out）：`k` 照 libghostty 数续行，整段
        // 比到底；`own` 照 sotty 自己的数法，和 `k` 收一样的输入和操作，多补了行的那次 resize 按
        // `diff_kept_out` 比，之后两边的屏幕错开了，不再用它。没多补行时两个实例完全一样。
        let mut k = sotty();
        k.terminal().set_reflow_counts_from_active_top(true);
        let mut own = Some(sotty());
        for t in std::iter::once(&mut k).chain(own.as_mut()) {
            t.feed(first.as_bytes());
        }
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
            let (c, r) = next_size(&mut rng, width, widest, alt_used || !awm);
            // 没有 scrollback 时 libghostty 的 history 里还可能留着行（提示符下的 ED 2 推进去的），下一次
            // resize 时它们参加 reflow 再删掉，sotty 不留（差异清单 no-scrollback-ed2-prompt-rows）。在
            // alt screen 上时读不到主屏的 history：这一例里有过 OSC 133（标记可能早就在行上），上次 resize
            // 以来又在主屏上有过 ED 2 或 DECSED 2（走同一条提示符规则），就停。最后一次切进 alt screen 之后的输入都写在 alt screen 上，不算。
            let main = ALT_ON
                .iter()
                .filter_map(|on| since.rfind(on))
                .max()
                .map_or(&since[..], |at| &since[..at]);
            if none
                && (!g.history_lines().is_empty()
                    || (g.dump().alt_screen
                        && (main.contains("\x1b[2J") || main.contains("\x1b[?2J"))
                        && marked))
            {
                break;
            }
            if extra != Extra::None
                && let Some(s) = scroll(&mut rng, r)
            {
                for t in std::iter::once(&mut k).chain(own.as_mut()) {
                    t.scroll_viewport(s);
                }
                g.scroll_viewport(s);
                log.push_str(&format!(" 滚动 {s:?}"));
                bad = compare(&mut k, &mut g, none);
                if bad.is_some() {
                    break;
                }
            }
            // 没有 scrollback 时 libghostty 的 history 里可能留着看不见的行，屏幕行号对不上，不放选区。
            let mut sel: Option<(Pin, Pin, SelectionKind)> = None;
            if extra == Extra::ScrollAndSelect && !none && rng.below(2) == 0 {
                let (rows, top) = (g.dump().rows, g.viewport_top());
                let mut point = || {
                    (
                        rng.below(rows as usize) as u16,
                        rng.below(width as usize) as u16,
                    )
                };
                let (a, b) = (point(), point());
                let kind = [
                    SelectionKind::Char,
                    SelectionKind::Line,
                    SelectionKind::Block,
                ][rng.below(3)];
                let at = |(row, col)| ViewPoint { row, col };
                for t in std::iter::once(&mut k).chain(own.as_mut()) {
                    t.select(SelectOp::Start { point: at(a), kind });
                    t.select(SelectOp::Update { point: at(b) });
                }
                sel = Some((
                    g.track(top + a.0 as usize, a.1),
                    g.track(top + b.0 as usize, b.1),
                    kind,
                ));
                log.push_str(&format!(" 选区 {kind:?} {a:?}–{b:?}"));
            }
            since.clear();
            // 有选区时连着 resize 1 到 3 次，选区一直留着，每次都比两端。
            let (mut c, mut r) = (c, r);
            let mut block = sel.as_ref().is_some_and(|s| s.2 == SelectionKind::Block);
            let times = if sel.is_some() { 1 + rng.below(3) } else { 1 };
            for n in 0..times {
                if n > 0 {
                    (c, r) = next_size(&mut rng, width, widest, alt_used || !awm);
                }
                let cols_changed = c != width;
                let resized = (c, r) != (width, g.dump().rows);
                (width, widest) = (c, widest.max(c));
                for t in std::iter::once(&mut k).chain(own.as_mut()) {
                    t.resize(c, r);
                }
                g.resize(c, r);
                log.push_str(&format!(" → {c}x{r}"));
                // 提示符下面压着命令输出时 sotty 不清提示符，libghostty 清（差异清单
                // prompt-redraw-keeps-output）。sotty 这边照 libghostty 补清一遍，再照常比较。尺寸没变时
                // 两边都不清。
                let keeps = resized && k.terminal().prompt_redraw_keeps_output();
                if keeps {
                    kept += 1;
                }
                for t in std::iter::once(&mut k).chain(own.as_mut()) {
                    if resized && t.terminal().prompt_redraw_keeps_output() {
                        t.terminal().clear_prompt_ignoring_output();
                    }
                }
                if k.terminal().reflow_kept_out() > 0 {
                    would_keep += 1;
                }
                // `own` 多补了行：只差这几行，其余逐格比完就不再用它。
                if let Some(t) = own.as_mut() {
                    let n_out = t.terminal().reflow_kept_out();
                    if n_out > 0 {
                        kept_out += 1;
                        bad = kept_out_matches(t, &mut g, n_out, none);
                        own = None;
                        if bad.is_some() {
                            break;
                        }
                    }
                }
                // Block 选区改列数时 sotty 清掉（差异清单 block-selection-cleared-on-cols），这次 resize
                // 时两端照样是跟踪点。libghostty 那边这时放掉跟踪点，之后的 resize 两边都没有它们。
                if block && cols_changed {
                    sel = None;
                    block = false;
                }
                bad = compare(&mut k, &mut g, none);
                if bad.is_some() {
                    break;
                }
                let gs = sel.as_ref().and_then(|(a, b, _)| a.point().zip(b.point()));
                let ks = k.selection_ends();
                if ks != gs {
                    bad = Some(format!("选区两端：sotty {ks:?}，libghostty {gs:?}"));
                    break;
                }
            }
            // 选区不跨过后面的输入：sotty 在滚动区里滚动时会挪或清选区，libghostty 的跟踪点没有这一套。
            if sel.take().is_some() {
                for t in std::iter::once(&mut k).chain(own.as_mut()) {
                    t.select(SelectOp::Clear);
                }
            }
            if bad.is_none() {
                let more = input(&mut rng, extra == Extra::Protect);
                for t in std::iter::once(&mut k).chain(own.as_mut()) {
                    t.feed(more.as_bytes());
                }
                g.feed(more.as_bytes());
                awm = autowrap(awm, &more);
                alt_used |= ALT_ON.iter().any(|on| more.contains(on));
                marked |= more.contains("\x1b]133;");
                since.push_str(&more);
                log.push_str(&format!(" {more:?}"));
                bad = compare(&mut k, &mut g, none);
            }
        }
        ed3_hits += k.terminal().ed2_after_ed3_hits();
        if let Some(d) = bad {
            failures.push(format!("{log}\n  {d}"));
            if failures.len() >= 8 {
                break;
            }
        }
    }
    // 随机输入里 OSC 133 的标记常常只发一半。sotty 补清以后照常比，不跳过比较；次数是给规则变宽留的
    // 警戒线（现在每个测试 4000 例里 226–255 次）。
    assert!(kept < 300, "{kept} 次 resize 因为提示符下面压着输出没清");
    // 随机输入要碰得到这条规则，开关才算测过（现在每个测试 4000 例里 70–87 次）。
    println!("ED 3 之后紧跟着提示符下的 ED 2：{ed3_hits} 次");
    assert!(ed3_hits > 0);
    // 次数是给规则变宽留的警戒线（现在每个测试 4000 例里 310–459 例多补了行，照 sotty 的数法会多补行
    // 的 resize 340–573 次）。
    println!(
        "按光标补行时 sotty 多补了行：{kept_out} 例，照 sotty 的数法会多补行的 resize {would_keep} 次"
    );
    assert!(kept_out > 0 && kept_out < 700, "{kept_out} 例多补了行");
    assert!(
        failures.is_empty(),
        "和 libghostty 不一致：\n{}",
        failures.join("\n")
    );
}
