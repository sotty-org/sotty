//! 参照内核之间先互相比一遍：M0 的退出条件是框架能跑出 ghostty 和 alacritty 的对比报告。
//! 这里发现的分歧说明两个参照本身就不一致，要在差异清单里决定 kelp-vt 跟谁。

use kelp_vt_difftest::alacritty::Alacritty;
use kelp_vt_difftest::{Compare, Reference, diff, feed_chunked};

const COLS: u16 = 20;
const ROWS: u16 = 6;

/// 手写的小用例：(名字, 字节)。
const CASES: &[(&str, &[u8])] = &[
    ("plain", b"hello\r\nworld"),
    ("autowrap", b"0123456789abcdefghijKLM"),
    ("pending_wrap", b"0123456789abcdefghij"),
    ("cjk", "中文字符和ｶﾀｶﾅ".as_bytes()),
    ("wide_at_edge", "0123456789abcdefghi中".as_bytes()),
    ("combining", "e\u{301}a\u{308}".as_bytes()),
    ("sgr_16", b"\x1b[1;31mred\x1b[0m \x1b[4;92mgreen\x1b[m"),
    ("sgr_256_rgb", b"\x1b[38;5;196ma\x1b[48;2;1;2;3mb\x1b[38:2::4:5:6mc\x1b[m"),
    ("underline_styles", b"\x1b[4:3mcurly\x1b[4:2mdouble\x1b[58;5;4mcolored\x1b[m"),
    ("erase_bce", b"\x1b[44mab\x1b[K\r\n\x1b[2J\x1b[m"),
    ("cursor_moves", b"\x1b[3;5Hx\x1b[2Ay\x1b[10Cz\x1b[1;1H\x1b[2Bw"),
    ("scroll_region", b"1\r\n2\r\n3\r\n4\r\n5\r\n6\x1b[2;4r\x1b[4;1H\n\n\x1b[r"),
    ("insert_delete", b"abcdef\x1b[1;3H\x1b[2@\x1b[1P\r\nxyz\x1b[1L\x1b[1M"),
    ("alt_screen", b"main\x1b[?1049halt\x1b[?1049lback"),
    ("hide_cursor", b"x\x1b[?25l"),
    ("scrollback", b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9\r\n10"),
    ("tabs", b"a\tb\tc\x1b[3g\r\x1b[5C\x1bH\rq\tr"),
    ("dec_special_graphics", b"\x1b(0lqqk\x1b(Bx"),
    ("sync_output", b"\x1b[?2026hframe\x1b[?2026l"),
];

fn references() -> Vec<Box<dyn Reference>> {
    #[allow(unused_mut)] // 不开 ghostty feature 时只有一个参照
    let mut v: Vec<Box<dyn Reference>> = vec![Box::new(Alacritty::new(COLS, ROWS, 1000))];
    #[cfg(feature = "ghostty")]
    v.push(Box::new(kelp_vt_difftest::ghostty::Ghostty::new(
        COLS,
        ROWS,
        kelp_vt_difftest::ghostty::Scrollback::Lines(1000),
    )));
    v
}

#[test]
fn chunk_boundaries_do_not_matter() {
    for (name, bytes) in CASES {
        for make in [0usize, 1] {
            let (Some(mut whole), Some(mut split)) =
                (references().into_iter().nth(make), references().into_iter().nth(make))
            else {
                continue;
            };
            whole.feed(bytes);
            feed_chunked(split.as_mut(), bytes, 1);
            let d = diff(whole.as_mut(), split.as_mut(), Compare::default());
            assert!(d.is_empty(), "{} {name}: 按字节切块后不一致：{d:#?}", whole.name());
        }
    }
}

#[test]
fn alacritty_dump_sanity() {
    let mut a = Alacritty::new(COLS, ROWS, 1000);
    a.feed("ab中\x1b[31mc".as_bytes());
    let d = a.dump();
    assert_eq!(d.lines[0].text(), "ab中c");
    assert_eq!(d.cursor.col, 5);
    let c = &d.lines[0].cells[4];
    assert_eq!(c.text, "c");
    assert_eq!(c.style.fg, kelp_vt_difftest::Color::Indexed(1));
}

/// alacritty 和 libghostty 在每个用例上的分歧，打印成报告（不判失败：参照之间本来就会有分歧）。
#[cfg(feature = "ghostty")]
#[test]
fn report_alacritty_vs_ghostty() {
    use kelp_vt_difftest::ghostty::{Ghostty, Scrollback};
    let mut report = String::new();
    let mut agree = 0;
    for (name, bytes) in CASES {
        let mut a = Alacritty::new(COLS, ROWS, 1000);
        let mut g = Ghostty::new(COLS, ROWS, Scrollback::Lines(1000));
        a.feed(bytes);
        g.feed(bytes);
        let d = diff(&mut a, &mut g, Compare::default());
        if d.is_empty() {
            agree += 1;
        } else {
            report.push_str(&format!("== {name}\n"));
            for x in &d {
                report.push_str(&format!("  {x}\n"));
            }
        }
    }
    println!("alacritty vs ghostty：{agree}/{} 个用例一致\n{report}", CASES.len());
}

/// 带 resize 的用例：(名字, 先喂的字节, 依次改成的尺寸, 之后再喂的字节)。
#[cfg(feature = "ghostty")]
type ResizeCase = (&'static str, &'static [u8], &'static [(u16, u16)], &'static [u8]);

#[cfg(feature = "ghostty")]
const RESIZE_CASES: &[ResizeCase] = &[
    ("shrink_rows_blank_below_cursor", b"1\r\n2\r\n3", &[(20, 4)], b"x"),
    ("shrink_rows_text_below_cursor", b"1\r\n2\r\n3\r\n4\r\n5\r\n6\x1b[3;1H", &[(20, 4)], b"x"),
    ("shrink_rows_cursor_at_bottom", b"1\r\n2\r\n3\r\n4\r\n5\r\n6", &[(20, 4)], b"x"),
    ("grow_rows_with_history", b"1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\r\n9", &[(20, 9)], b"x"),
    ("grow_rows_no_history", b"1\r\n2", &[(20, 9)], b"x"),
    ("narrow_cols_no_wrap", b"short\r\nline", &[(10, 6)], b"x"),
    ("narrow_cols_long_line", b"0123456789abcdefghij", &[(10, 6)], b"x"),
    ("widen_cols_wrapped", b"0123456789abcdefghijKLMN", &[(30, 6)], b"x"),
    ("narrow_cols_wide_char", "0123456中89".as_bytes(), &[(8, 6)], b"x"),
];

#[cfg(feature = "ghostty")]
#[test]
fn report_resize_alacritty_vs_ghostty() {
    use kelp_vt_difftest::ghostty::{Ghostty, Scrollback};
    let mut report = String::new();
    for (name, before, sizes, after) in RESIZE_CASES {
        let mut a = Alacritty::new(COLS, ROWS, 1000);
        let mut g = Ghostty::new(COLS, ROWS, Scrollback::Lines(1000));
        a.feed(before);
        g.feed(before);
        for &(c, r) in *sizes {
            a.resize(c, r);
            g.resize(c, r);
        }
        let d1 = diff(&mut a, &mut g, Compare::default());
        a.feed(after);
        g.feed(after);
        let d2 = diff(&mut a, &mut g, Compare::default());
        if d1.is_empty() && d2.is_empty() {
            report.push_str(&format!("== {name}：一致\n"));
            continue;
        }
        report.push_str(&format!("== {name}\n  alacritty:\n{}  ghostty:\n{}", indent(&a.dump()), indent(&g.dump())));
        for x in d1.iter().chain(&d2).take(4) {
            report.push_str(&format!("  {x}\n"));
        }
    }
    println!("{report}");
}

#[cfg(feature = "ghostty")]
fn indent(d: &kelp_vt_difftest::Dump) -> String {
    let mut s: String = d.lines.iter().map(|l| format!("    |{}|\n", l.text())).collect();
    s.push_str(&format!("    cursor {:?} history {}\n", d.cursor, d.history));
    s
}
