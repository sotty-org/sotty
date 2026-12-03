//! sotty-vt 对 libghostty（主参照）。不一致又不在差异清单里的，算失败。

#![cfg(feature = "ghostty")]

mod common;

use common::*;
use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
use sotty_vt_difftest::sotty::Sotty;
use sotty_vt_difftest::{Compare, Reference, diff, diff_lines_of, diff_with_history, feed_chunked};

fn pair() -> (Sotty, Ghostty) {
    (
        Sotty::new(COLS, ROWS, 1 << 20),
        Ghostty::new(COLS, ROWS, Scrollback::Lines(1000)),
    )
}

/// 每个用例在 DEC 2027 开（默认）、关下各跑一遍；sotty 整块喂一遍（PTY 读到的通常是整块，走批量
/// 写入），按 3 字节切块再喂一遍（码点、控制序列被切开）。
#[test]
fn cases_match_ghostty() {
    let mut failures = String::new();
    for (mode, prefix) in [("2027 开", ""), ("2027 关", "\x1b[?2027l")] {
        for (name, bytes) in CASES {
            let bytes = [prefix.as_bytes(), bytes].concat();
            for (feed, chunk) in [("整块", bytes.len().max(1)), ("3 字节", 3)] {
                let (mut k, mut g) = pair();
                feed_chunked(&mut k, &bytes, chunk);
                g.feed(&bytes);
                let d = diff_with_history(&mut k, &mut g, Compare::default());
                if d.is_empty() {
                    continue;
                }
                failures.push_str(&format!("== {name}（{mode}，{feed}）\n"));
                for x in d.iter().take(6) {
                    failures.push_str(&format!("  {x}\n"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "sotty ≠ ghostty：\n{failures}");
}

#[test]
fn resize_cases_match_ghostty() {
    let mut failures = String::new();
    for (name, before, sizes, after) in RESIZE_CASES {
        let (mut k, mut g) = pair();
        k.feed(before);
        g.feed(before);
        for &(c, r) in *sizes {
            k.resize(c, r);
            g.resize(c, r);
        }
        let d1 = diff_with_history(&mut k, &mut g, Compare::default());
        k.feed(after);
        g.feed(after);
        let d2 = diff_with_history(&mut k, &mut g, Compare::default());
        if !d1.is_empty() || !d2.is_empty() {
            failures.push_str(&format!("== {name}\n"));
            for x in d1.iter().chain(&d2).take(6) {
                failures.push_str(&format!("  {x}\n"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "resize 用例和 libghostty 不一致：\n{failures}"
    );
}

/// 主屏没有 scrollback 时变窄又变矮：改行数推出顶部的行要和活动区一起 reflow，接回折下来的续行；
/// 以前滚动推出去的行不参加（libghostty 滚动时已经删了）。
#[test]
fn resize_without_scrollback_matches_ghostty() {
    let mut failures = String::new();
    for (before, sizes) in [
        ("abcdefghijklmn\r\nx", &[(6, 2)][..]),
        ("abcdefghijklmn\r\nx", &[(6, 2), (10, 3)]),
        ("abcdefghijklmn\r\nx\r\ny\r\nz", &[(6, 2)]),
        // 第一行 abcdefghij 已经滚出去了，klmnopqrst 是活动区第一行的续行。
        ("abcdefghijklmnopqrstuvwxyz\r\nx", &[(6, 2)]),
        ("abcdefghijklmnopqrstuvwxyz\r\nx", &[(6, 3)]),
        ("abcdefghijklmnopqrstuvwxyz\r\nx", &[(20, 3)]),
    ] {
        let mut k = Sotty::new(10, 3, 0);
        let mut g = Ghostty::new(10, 3, Scrollback::Bytes(0));
        k.feed(before.as_bytes());
        g.feed(before.as_bytes());
        for &(c, r) in sizes {
            k.resize(c, r);
            g.resize(c, r);
        }
        let d = diff_with_history(&mut k, &mut g, Compare::default());
        if !d.is_empty() {
            failures.push_str(&format!("== {before:?} {sizes:?}\n"));
            for x in d.iter().take(4) {
                failures.push_str(&format!("  {x}\n"));
            }
        }
    }
    assert!(failures.is_empty(), "sotty ≠ ghostty：\n{failures}");
}

/// Ghostty 65ff54c6（2026-10-13）：1 行的屏，LF 把光标所在的页修剪掉以后，光标还在用旧页上的样式和
/// 超链接（libghostty 里是 use-after-free）。它的测试用行数上限 0：按页修剪，带超链接的粗体长行变宽后
/// 一页装的行数比上限多，写满后整页被修剪。sotty 只有字节上限，上限 0 时滚出去的行马上删掉，和
/// libghostty 的字节上限 0 一样，所以这里用字节上限：0，以及一个小上限（两边按页修剪的粒度不同，
/// 只比活动区）。之后写的字要照样是粗体、带同一个超链接。
#[test]
fn ghostty_10_13_pruned_cursor_page_keeps_pen() {
    for bytes in [0, 64 << 10] {
        let mut k = Sotty::new(3, 1, bytes);
        let mut g = Ghostty::new(3, 1, Scrollback::Bytes(bytes));
        let input = format!("\x1b[1m\x1b]8;;http://example.com\x1b\\{}", "a".repeat(103));
        k.feed(input.as_bytes());
        g.feed(input.as_bytes());
        k.resize(80, 1);
        g.resize(80, 1);
        // 足够把好几页写满、修剪掉。
        let lf = "\n".repeat(50_000);
        k.feed(lf.as_bytes());
        g.feed(lf.as_bytes());
        k.feed(b"b");
        g.feed(b"b");
        let opts = Compare {
            history: bytes == 0,
            ..Compare::default()
        };
        let d = diff_with_history(&mut k, &mut g, opts);
        assert!(d.is_empty(), "上限 {bytes}：sotty ≠ ghostty：{}", d[0]);
        let x = g.dump().cursor.col - 1;
        let link = Some("http://example.com".to_string());
        assert_eq!(g.hyperlink(x, 0), link, "上限 {bytes}：libghostty");
        assert_eq!(k.hyperlink(x, 0), link, "上限 {bytes}：sotty");
    }
}

/// OSC 133 的标记只丢了一半时 resize（差异清单 prompt-redraw-keeps-output）：要清的行里压着命令输出。
/// libghostty 照清，把输出清掉；sotty 不清。前两例往上找到的提示符开头是上一条命令的，中间夹着它的输出
/// （133;D 之后只发了 B；提示符那一行被 DL 删掉、重写时没带 A）。后三例输出在开头那一行上：133;C 没换行、
/// 输出接在命令后面，之后只发 B；redraw=last、输出末尾没换行就发 B；输出末尾没换行就发 133;P。最后一例
/// 不是输出：133;A 写在一行原有的输出上、用户已经输入，残留的文字在输入后面，sotty 也不清（不丢东西，
/// 只是提示符没重画干净）；还没输入时照清，见 RESIZE_CASES 的 prompt_redraw_over_stale_output。
#[test]
fn prompt_redraw_keeps_output_when_marks_half_lost() {
    const BASE: &str = "\x1b]133;A;redraw=1\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07out1\r\nout2\r\n\x1b]133;D;0\x07";
    // （名字，输入，sotty 留下的行，libghostty 清掉的文字）
    let cases: [(&str, String, &[&str], &str); 6] = [
        (
            "只发 B",
            format!("{BASE}\x1b]133;B\x07ech"),
            &["$ ls", "out1", "out2", "ech"],
            "out1",
        ),
        (
            "DL 删掉提示符",
            format!("{BASE}\x1b]133;A\x07$ \x1b]133;B\x07ech\r\x1b[M$ ech"),
            &["$ ls", "out1", "out2", "$ ech"],
            "out1",
        ),
        (
            "输出接在命令后面",
            "\x1b]133;A;redraw=1\x07$ \x1b]133;B\x07ls\x1b]133;C\x07out1\x1b]133;D;0\x07\r\n\x1b]133;B\x07ech"
                .into(),
            &["$ lsout1", "ech"],
            "out1",
        ),
        (
            "redraw=last 输出没换行",
            "\x1b]133;A;redraw=last\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07out1\x1b]133;D;0\x07\x1b]133;B\x07ech"
                .into(),
            &["$ ls", "out1ech"],
            "out1",
        ),
        (
            "输出没换行就发 P",
            "\x1b]133;A;redraw=1\x07$ \x1b]133;B\x07ls\r\n\x1b]133;C\x07out1\x1b]133;D;0\x07\x1b]133;P\x07> \x1b]133;B\x07ech"
                .into(),
            &["$ ls", "out1> ech"],
            "out1",
        ),
        (
            "残留文字后面有输入",
            "abcdefghij\r\n\x1b[A\x1b]133;A;redraw=1\x07$ \x1b]133;B\x07x".into(),
            &["$ xdefghij"],
            "defghij",
        ),
    ];
    for (name, input, want, gone) in cases {
        let mut k = Sotty::new(20, 8, 1 << 20);
        let mut g = Ghostty::new(20, 8, Scrollback::Lines(1000));
        k.feed(input.as_bytes());
        g.feed(input.as_bytes());
        k.resize(30, 8);
        g.resize(30, 8);
        let lines = |d: sotty_vt_difftest::Dump| -> Vec<String> {
            d.lines
                .iter()
                .map(|l| l.text().trim_end().to_owned())
                .collect()
        };
        let (kl, gl) = (lines(k.dump()), lines(g.dump()));
        assert!(k.terminal().prompt_redraw_keeps_output(), "{name}");
        assert_eq!(kl[..want.len()], *want, "{name}：sotty");
        assert!(
            gl.iter().all(|l| !l.contains(gone)),
            "{name}：libghostty {gl:?}"
        );
    }
}

/// R-27：scrollback 跨好几页时软换行的行改列数，再改回来。每次都逐格比较屏幕和 scrollback。
#[test]
fn resize_long_scrollback_matches_ghostty() {
    let mut input = String::new();
    for i in 0..3000 {
        // 长短交替，有的行正好填满、有的跨两三行，夹着宽字符。
        input.push_str(&format!("{i:04} {}\r\n", "中文 abc ".repeat(i % 7)));
    }
    resize_and_compare(&input, &[(13, 6), (47, 9), (20, 6)]);
}

/// 一条逻辑行里每格一种样式（1500 种）：reflow 时目标页的样式表会写满、在一段拷贝的中途压缩，
/// 已经写进这一段的格子也要算在用。
#[test]
fn resize_many_styles_matches_ghostty() {
    let mut input = String::new();
    for i in 0..1500 {
        input.push_str(&format!(
            "\x1b[38;5;{};48;5;{}m{}",
            i % 256,
            i / 256,
            (b'a' + (i % 26) as u8) as char
        ));
    }
    input.push_str("\x1b[m\r\n");
    resize_and_compare(&input, &[(30, 6), (47, 6), (20, 6)]);
}

/// 写入 `input`，依次改成 `sizes` 里的尺寸，每次都逐格比较屏幕和 scrollback。
fn resize_and_compare(input: &str, sizes: &[(u16, u16)]) {
    let mut k = Sotty::new(COLS, ROWS, 16 << 20);
    let mut g = Ghostty::new(COLS, ROWS, Scrollback::Lines(100_000));
    k.feed(input.as_bytes());
    g.feed(input.as_bytes());
    for &(c, r) in sizes {
        k.resize(c, r);
        g.resize(c, r);
        let d = diff(&mut k, &mut g, Compare::default());
        assert!(
            d.is_empty(),
            "{c}x{r} 之后屏幕不一致：{:?}",
            &d[..d.len().min(4)]
        );
        let (kh, gh) = (k.history_lines(), g.history_lines());
        assert_eq!(kh.len(), gh.len(), "{c}x{r} 之后 scrollback 行数");
        let d = diff_lines_of(&k, &kh, &g, &gh, Compare::default());
        assert!(
            d.is_empty(),
            "{c}x{r} 之后 scrollback 不一致：{:?}",
            &d[..d.len().min(4)]
        );
    }
}

/// REP 超过一屏的格子数（差异清单 rep-cap）：sotty 少推几行进 scrollback，但屏幕、光标、pending wrap
/// 和 scrollback 最后几行都要和 libghostty 一样。之后再写一个宽字符和一个窄字符，pending wrap 不对
/// 的话会盖掉最后一列。
///
/// 只比 scrollback 末尾 rows + 2 行，因为两边推进 scrollback 的行数不同。要扩大用例（比如 REP 之前
/// 先写别的内容）时，比较方法要改成"sotty 写 n 个和 libghostty 写 n' 个等价"，否则前缀会被当成差异。
#[test]
fn rep_over_the_cap_matches_ghostty() {
    let mut failures = String::new();
    for (cols, rows) in [(2u16, 1u16), (3, 2), (5, 3), (7, 2)] {
        for c in ['m', '中'] {
            for awm in ["", "\x1b[?7l"] {
                let cap = cols as usize * rows as usize;
                let per_row = cols as usize / if c == 'm' { 1 } else { 2 };
                for n in cap.saturating_sub(1)..=cap + 2 * per_row + 1 {
                    let s = format!("{awm}{c}\x1b[{n}b👨x");
                    let mut k = Sotty::new(cols, rows, 1 << 20);
                    let mut g = Ghostty::new(cols, rows, Scrollback::Lines(10_000));
                    k.feed(s.as_bytes());
                    g.feed(s.as_bytes());
                    let opts = Compare {
                        history: false,
                        ..Compare::default()
                    };
                    let mut d: Vec<String> = diff(&mut k, &mut g, opts)
                        .iter()
                        .map(|x| x.to_string())
                        .collect();
                    let (kh, gh) = (k.history_lines(), g.history_lines());
                    let tail = kh.len().min(gh.len()).min(rows as usize + 2);
                    let (kt, gt) = (&kh[kh.len() - tail..], &gh[gh.len() - tail..]);
                    d.extend(
                        diff_lines_of(&k, kt, &g, gt, opts)
                            .iter()
                            .map(|x| format!("scrollback 末尾 {x}")),
                    );
                    if let Some(x) = d.first() {
                        failures.push_str(&format!("== {cols}x{rows} {s:?}\n  {x}\n"));
                    }
                }
            }
        }
    }
    assert!(failures.is_empty(), "sotty ≠ ghostty：\n{failures}");
}

/// DCH 在第 0 行、上一行是 scrollback 的最后一行时，那一行可能在上一页里（换页时活动区整个
/// 搬进新页）。前面垫的行数扫过一次换页，每次都和 libghostty 比。
#[test]
fn dch_row0_after_history_head_across_pages() {
    let mut bad = Vec::new();
    for k in 2960..3020 {
        let mut s: String = (0..k).map(|i| format!("{i}\r\n")).collect();
        s.push_str("\t\tabc叠\r\n\r\n\r\n\r\n\r\n\x1b[1;2H\x1b[P\x1b[6;1H");
        let mut sotty = Sotty::new(COLS, ROWS, 16 << 20);
        let mut g = Ghostty::new(COLS, ROWS, Scrollback::Lines(100_000));
        sotty.feed(s.as_bytes());
        g.feed(s.as_bytes());
        sotty.resize(COLS, ROWS + 1);
        g.resize(COLS, ROWS + 1);
        if !diff_with_history(&mut sotty, &mut g, Compare::default()).is_empty() {
            bad.push(k);
        }
    }
    assert!(bad.is_empty(), "垫这么多行时 sotty ≠ ghostty：{bad:?}");
}

/// 计数参数显式写 0（差异清单 zero-count-as-one）：sotty 跟 xterm 和 alacritty 按 1 处理，libghostty 对这几个
/// 什么都不做。写 1 时两边一致，所以差别只在 0 上。libghostty 改成按 1 处理时第二个断言会失败，那时删掉这条差异。
#[test]
fn zero_count_is_one() {
    let mut setup: String = (0..10)
        .map(|i| format!("{i}abcdefghijklmnop\r\n"))
        .collect();
    setup.push_str("tail\x1b[3;8H");
    let run = |op: &str| {
        let s = format!("{setup}{op}Q");
        let (mut k, mut g) = pair();
        k.feed(s.as_bytes());
        g.feed(s.as_bytes());
        (k, g)
    };
    let (_, mut untouched) = run("");
    for f in ['I', 'L', 'M', 'P', 'S', 'T', 'Z', 'a', 'e'] {
        let (mut k0, mut g0) = run(&format!("\x1b[0{f}"));
        let (mut k1, mut g1) = run(&format!("\x1b[1{f}"));
        let none = |d: Vec<_>| d.is_empty();
        assert!(
            none(diff_with_history(&mut k0, &mut k1, Compare::default())),
            "CSI 0 {f}：sotty 和 CSI 1 {f} 一样"
        );
        assert!(
            none(diff_with_history(
                &mut g0,
                &mut untouched,
                Compare::default()
            )),
            "CSI 0 {f}：libghostty 什么都不做"
        );
        assert!(
            none(diff_with_history(&mut k1, &mut g1, Compare::default())),
            "CSI 1 {f}：sotty 和 libghostty 一样"
        );
    }
}

/// zsh 集成下的一段会话：40 条命令，每条一行输出（80 列放得下，40 列要折行），然后在提示符下运行
/// `clear`，`clear` 发出 `after`，最后是新的提示符。
fn clear_session(after: &[u8]) -> Vec<u8> {
    let mut s = String::new();
    for i in 0..40 {
        s.push_str(&format!(
            "\x1b]133;A\x07$ \x1b]133;B\x07echo {i}\r\n\x1b]133;C\x07line {i} of old output, long enough to wrap\r\n\x1b]133;D;0\x07"
        ));
    }
    s.push_str("\x1b]133;A\x07$ \x1b]133;B\x07clear\r\n\x1b]133;C\x07");
    let mut s = s.into_bytes();
    s.extend_from_slice(after);
    s.extend_from_slice(b"\x1b]133;D;0\x07\x1b]133;A\x07$ \x1b]133;B\x07");
    s
}

fn texts(d: &sotty_vt_difftest::Dump) -> Vec<String> {
    let mut v: Vec<String> = d.lines.iter().map(|l| l.text()).collect();
    while v.last().is_some_and(|l| l.is_empty()) {
        v.pop();
    }
    v
}

/// macOS 的 `clear`（ESC[3J ESC[H ESC[2J）：ED 3 之后没写过字，ED 2 不把屏幕推进 scrollback，清完
/// scrollback 是空的（差异清单 ed2-after-ed3，libghostty 推进去 23 行）。中间只有光标移动也算紧挨着；
/// 写过字、或者不带 ED 3 的老式 clear，照旧走提示符启发式，和 libghostty 一致。
#[test]
fn clear_after_ed3_keeps_scrollback_empty() {
    let only_prompt = vec!["$".to_owned()];
    for after in [
        &b"\x1b[3J\x1b[H\x1b[2J"[..],
        b"\x1b[3J\x1b[5;9H\x1b[H\x1b[2J",
    ] {
        let name = String::from_utf8_lossy(after);
        let (mut k, mut g) = (
            Sotty::new(80, 24, 1 << 20),
            Ghostty::new(80, 24, Scrollback::Lines(1000)),
        );
        let s = clear_session(after);
        k.feed(&s);
        g.feed(&s);
        let (kd, gd) = (k.dump(), g.dump());
        assert_eq!(
            (kd.history, texts(&kd)),
            (0, only_prompt.clone()),
            "{name:?}"
        );
        assert_eq!(
            (gd.history, texts(&gd)),
            (23, only_prompt.clone()),
            "{name:?}"
        );
        assert_eq!(k.terminal().ed2_after_ed3_hits(), 1, "{name:?}");
        // 随机差分用的开关：打开时和 libghostty 一样推进去。
        let mut k = Sotty::new(80, 24, 1 << 20);
        k.terminal().set_ed2_after_ed3_pushes(true);
        k.feed(&s);
        let d = diff_with_history(&mut k, &mut g, Compare::default());
        assert!(d.is_empty(), "{name:?}：{}", d[0]);
    }
    // 写过字（在 `clear` 那一行末尾写 y；或者写一个非法字节，打出 U+FFFD，这一行还是提示符）；
    // 不带 ED 3。
    for after in [
        &b"\x1b[3J\x1b[A\x1b[20Gy\x1b[H\x1b[2J"[..],
        b"\x1b[3J\x1b[A\x1b[20G\xff\x1b[H\x1b[2J",
        b"\x1b[H\x1b[2J",
    ] {
        let name = String::from_utf8_lossy(after);
        let (mut k, mut g) = (
            Sotty::new(80, 24, 1 << 20),
            Ghostty::new(80, 24, Scrollback::Lines(1000)),
        );
        let s = clear_session(after);
        k.feed(&s);
        g.feed(&s);
        assert!(
            g.dump().history > 0,
            "{name:?}：libghostty 推进了 scrollback"
        );
        assert_eq!(k.terminal().ed2_after_ed3_hits(), 0, "{name:?}");
        let d = diff_with_history(&mut k, &mut g, Compare::default());
        assert!(d.is_empty(), "{name:?}：{}", d[0]);
    }
}

/// `clear` 之后缩窄窗口，历史不进屏幕（差异清单 reflow-keeps-history-out）。一次缩到 40 列、逐列拖到
/// 40 列、再拖回 80 列、缩窄同时变高，屏幕上都只有提示符。不带 ED 3 的 clear 留着 scrollback：缩窄后
/// 它照样都在 scrollback 里，libghostty 把它的末尾几行拉进了屏幕；拖回 80 列后和 clear 之后一样。只
/// 变高时光标在顶上，两边都不从 scrollback 拉行。
#[test]
fn clear_then_narrow_keeps_history_off_screen() {
    let narrow: Vec<(u16, u16)> = vec![(40, 24)];
    let drag: Vec<(u16, u16)> = (40..80).rev().map(|c| (c, 24)).collect();
    let back: Vec<(u16, u16)> = drag
        .iter()
        .copied()
        .chain((41..=80).map(|c| (c, 24)))
        .collect();
    let only_prompt = vec!["$".to_owned()];
    let text = |lines: &[sotty_vt_difftest::Line]| -> Vec<String> {
        lines.iter().map(|l| l.text()).collect()
    };
    for after in [&b"\x1b[3J\x1b[H\x1b[2J"[..], b"\x1b[H\x1b[2J"] {
        for (name, sizes) in [
            ("缩到 40", &narrow),
            ("拖到 40", &drag),
            ("拖回 80", &back),
            ("缩窄同时变高", &vec![(40, 30)]),
            ("只变高", &vec![(80, 30)]),
        ] {
            let what = format!("{:?} {name}", String::from_utf8_lossy(after));
            let (mut k, mut g) = (
                Sotty::new(80, 24, 1 << 20),
                Ghostty::new(80, 24, Scrollback::Lines(1000)),
            );
            let s = clear_session(after);
            k.feed(&s);
            g.feed(&s);
            let before = text(&k.history_lines());
            for &(c, r) in sizes.iter() {
                k.resize(c, r);
                g.resize(c, r);
            }
            let kd = k.dump();
            assert_eq!(
                (texts(&kd), kd.cursor.row),
                (only_prompt.clone(), 0),
                "{what}"
            );
            let kh = text(&k.history_lines());
            if name == "只变高" {
                assert_eq!(texts(&g.dump()), only_prompt, "{what}");
            }
            if matches!(name, "拖回 80" | "只变高") || before.is_empty() {
                assert_eq!(kh, before, "{what}");
                continue;
            }
            // libghostty 屏幕上提示符以上的行，在 sotty 里接在 scrollback 末尾。带 ED 3 时两边的
            // scrollback 本来就不同（ed2-after-ed3），不比。
            let gd = g.dump();
            assert!(gd.cursor.row > 0, "{what}：libghostty 把历史拉进了屏幕");
            let mut want = text(&g.history_lines());
            want.extend(text(&gd.lines[..gd.cursor.row as usize]));
            assert_eq!(kh, want, "{what}");
            assert!(k.terminal().reflow_kept_out() > 0, "{what}");
        }
    }
}

/// 按光标补行时从原来那一屏的第一行数起（reflow-keeps-history-out）。第一行接在欠着的空行后面时从下一行
/// 算；第一行是从上一行中间接着写的续行时，从它和上一行共用的那一行算。
#[test]
fn reflow_counts_wraps_from_the_old_screen_top() {
    // 没有 shell 集成，ESC[H ESC[2J 不推屏幕：scrollback 末尾是折出来的续行，不算。
    let mut s = String::new();
    for i in 0..40 {
        s.push_str(&format!(
            "$ echo {i}\r\nline {i} of old output, long enough to wrap\r\n"
        ));
    }
    s.push_str("$ clear\r\n\x1b[H\x1b[2J$ ");
    let mut k = Sotty::new(80, 24, 1 << 20);
    k.feed(s.as_bytes());
    k.resize(40, 24);
    let d = k.dump();
    assert_eq!((texts(&d), d.cursor.row), (vec!["$".to_owned()], 0));
    // 屏幕顶行 NNNNN 是 MMMMMMMMMMNNNNN 的续行；缩到 7 列后它从 MMMNNNN 那一行的中间开始，这一行
    // 留在屏幕上。
    let mut s = "0123456789abcdefghij\r\n".repeat(6);
    s.push_str("MMMMMMMMMMNNNNN\r\n\r\n\r\n\x1b[1;6H");
    let mut k = Sotty::new(10, 4, 1 << 20);
    k.feed(s.as_bytes());
    assert_eq!(texts(&k.dump()), vec!["NNNNN".to_owned()]);
    k.resize(7, 4);
    let d = k.dump();
    assert_eq!(
        (texts(&d), d.cursor.row, d.cursor.col),
        (vec!["MMMNNNN".to_owned(), "N".to_owned()], 1, 1)
    );
    // 缩到 5 列时 MMMMMMMMMM 正好写满两行（pending wrap），NNNNN 从新的一行开始。
    let mut k = Sotty::new(10, 4, 1 << 20);
    k.feed(s.as_bytes());
    k.resize(5, 4);
    let d = k.dump();
    assert_eq!(
        (texts(&d), d.cursor.row, d.cursor.col),
        (vec!["NNNNN".to_owned()], 1, 0)
    );
    // scrollback 末尾一行（不是软换行）缩到 5 列折出续行，屏幕顶行 xy 从新的一行开始：正好写满
    // （pending wrap）、宽字符放不下折到下一行、两者都有。少加 1 时把末尾的续行算进去，历史进屏幕。
    // 屏幕顶行从上一行中间接着写、共用的那一行有宽字符：总是加 1 时漏掉这一行的续行。
    // 期望的屏幕行用 | 连起来。
    let cases = [
        (
            "full",
            "AAAAABBBBB\r\nxy\r\n\r\n\r\n\x1b[1;3H",
            5,
            "xy",
            (0, 2),
        ),
        ("wide", "AAAA中\r\nxy\r\n\r\n\r\n\x1b[1;3H", 5, "xy", (0, 2)),
        (
            "full_wide",
            "AAAA中BBBB中\r\nxy\r\n\r\n\r\n\x1b[1;3H",
            5,
            "xy",
            (0, 2),
        ),
        (
            "shared_wide",
            "MMMMMMMM中NNNNN\r\n\r\n\r\n\x1b[1;6H",
            7,
            "M中NNNN|N",
            (1, 1),
        ),
        (
            "shared_spacer_head",
            "MMMMMMMMM中NNNN\r\n\r\n\r\n\x1b[1;6H",
            7,
            "MM中NNN|N",
            (1, 0),
        ),
    ];
    for (name, tail, cols, want, cursor) in cases {
        let mut s = "0123456789abcdefghij\r\n".repeat(6);
        s.push_str(tail);
        let mut k = Sotty::new(10, 4, 1 << 20);
        k.feed(s.as_bytes());
        k.resize(cols, 4);
        let d = k.dump();
        assert_eq!(
            (texts(&d).join("|"), (d.cursor.row, d.cursor.col)),
            (want.to_owned(), cursor),
            "{name}"
        );
    }
}

/// `clear` 之后输出几行，有一行在 40 列时折行，缩到 40 列再变宽回 80 列：变宽时上面的内容变短，光标
/// 跟着上移，不从 scrollback 补（差异清单 reflow-keeps-history-out）。屏幕回到 resize 之前的样子。
/// libghostty 让光标留在原来的行号，从 scrollback 补；逐列拖回时整屏都是历史。
#[test]
fn clear_then_narrow_and_widen_restores_the_screen() {
    let output = "out1\r\nout2 long long long long long long long long long\r\nout3\r\n";
    let there_and_back: Vec<(u16, u16)> = vec![(40, 24), (80, 24)];
    let drag: Vec<(u16, u16)> = (40..80).rev().chain(41..=80).map(|c| (c, 24)).collect();
    for clear in [&b"\x1b[3J\x1b[H\x1b[2J"[..], b"\x1b[H\x1b[2J"] {
        for (name, sizes) in [("缩窄再变宽", &there_and_back), ("拖到 40 再拖回", &drag)]
        {
            let what = format!("{:?} {name}", String::from_utf8_lossy(clear));
            let mut after = clear.to_vec();
            after.extend_from_slice(output.as_bytes());
            let mut k = Sotty::new(80, 24, 1 << 20);
            k.feed(&clear_session(&after));
            let d = k.dump();
            let before = (texts(&d), d.cursor.row, d.cursor.col);
            for &(c, r) in sizes.iter() {
                k.resize(c, r);
            }
            let d = k.dump();
            assert_eq!((texts(&d), d.cursor.row, d.cursor.col), before, "{what}");
        }
    }
}

/// 变宽时光标不在最后一行：活动区顶行不高于原来那一屏的第一行，光标跟着内容上移，底部多出空行，
/// 不从 scrollback 补（libghostty 补 1 行 line 16）。光标在倒数第二行是边界。光标在最后一行时和
/// libghostty 一样从 scrollback 补。屏幕第一行是 scrollback 里某行的续行时，变宽后它和上一行合成一行，
/// 顶行是合成的那一行：按续行数的差把光标上移会把这一行挤进 scrollback。
#[test]
fn widen_keeps_the_old_screen_top_unless_cursor_on_last_row() {
    let out: String = (0..20)
        .map(|i| {
            format!(
                "line {i:02} {}\r\n",
                "w".repeat(if i % 2 == 0 { 20 } else { 3 })
            )
        })
        .collect();
    let (l15, l16, l17) = ("line 15 www", "line 16 wwwwwwwwwwwwwwwwwwww", "line 17 www");
    let (l18, l19) = ("line 18 wwwwwwwwwwwwwwwwwwww", "line 19 www");
    // (名字, 输入, (列, 行, 变宽到), sotty 的屏幕, sotty 的光标, libghostty 的第一行)
    let cases = [
        (
            "最后一行",
            out.clone() + "$ ",
            (20, 6, 40),
            &[l15, l16, l17, l18, l19, "$"][..],
            (5, 2),
            l15,
        ),
        (
            "倒数第二行",
            out.clone() + "$ \r\n\x1b[A\x1b[2C",
            (20, 6, 40),
            &[l17, l18, l19, "$"][..],
            (3, 2),
            l16,
        ),
        (
            "中间",
            out.clone() + "$ \r\n\r\n\r\n\x1b[3A\x1b[2C",
            (20, 8, 40),
            &[l17, l18, l19, "$"][..],
            (3, 2),
            l16,
        ),
    ];
    for (name, input, (cols, rows, to), want, cursor, ghostty_top) in cases {
        let mut k = Sotty::new(cols, rows, 1 << 20);
        let mut g = Ghostty::new(cols, rows, Scrollback::Lines(1000));
        k.feed(input.as_bytes());
        g.feed(input.as_bytes());
        k.resize(to, rows);
        g.resize(to, rows);
        let d = k.dump();
        assert_eq!(
            (texts(&d), (d.cursor.row, d.cursor.col)),
            (want.iter().map(|s| s.to_string()).collect(), cursor),
            "{name}"
        );
        let gd = g.dump();
        assert_eq!(
            texts(&gd).first().map(String::as_str),
            Some(ghostty_top),
            "{name}"
        );
    }
    let mut k = Sotty::new(10, 4, 1 << 20);
    let mut s = "0123456789abcdefghij\r\n".repeat(6);
    s.push_str("MMMMMMMMMMNNNNN\r\n\r\n\r\n\x1b[1;6H");
    k.feed(s.as_bytes());
    assert_eq!(texts(&k.dump()), ["NNNNN"]);
    k.resize(20, 4);
    let d = k.dump();
    assert_eq!(
        (texts(&d), d.cursor.row, d.cursor.col),
        (vec!["MMMMMMMMMMNNNNN".to_owned()], 0, 15)
    );
}

/// 带超链接、行尾有 spacer head 的行来回 reflow（ac7 的探针 link_resize，抓到过变异"reflow 搬链接时
/// 不加 LINK 行标志"）。每次 resize 后再写几个宽字符，屏幕、scrollback 和每格的超链接都要和 libghostty
/// 一样；sotty 一侧每次比较都查内部约定。
#[test]
fn link_resize_matches_ghostty() {
    let input = "\x1b]8;;http://a\x1b\\abcdefghi中xyz\x1b]8;;\x1b\\";
    for scrollback in [false, true] {
        let mut k = Sotty::new(10, 4, if scrollback { 1 << 20 } else { 0 });
        let mut g = Ghostty::new(
            10,
            4,
            if scrollback {
                Scrollback::Lines(1000)
            } else {
                Scrollback::Bytes(0)
            },
        );
        feed_chunked(&mut k, input.as_bytes(), 3);
        g.feed(input.as_bytes());
        for (c, r) in [(7, 4), (13, 4)] {
            k.resize(c, r);
            g.resize(c, r);
            k.feed("中中q".as_bytes());
            g.feed("中中q".as_bytes());
            let mut d: Vec<String> = diff_with_history(&mut k, &mut g, Compare::default())
                .iter()
                .map(|x| x.to_string())
                .collect();
            for y in 0..r {
                for x in 0..c {
                    let (a, b) = (k.hyperlink(x, y), g.hyperlink(x, y));
                    if a != b {
                        d.push(format!(
                            "({x}, {y}) 的超链接：sotty {a:?}，libghostty {b:?}"
                        ));
                    }
                }
            }
            assert!(d.is_empty(), "{c}x{r}（scrollback {scrollback}）：{d:?}");
        }
    }
}
