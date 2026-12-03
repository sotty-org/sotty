//! 参照内核之间先互相比一遍：M0 的退出条件是框架能跑出 ghostty 和 alacritty 的对比报告。
//! 这里发现的分歧说明两个参照本身就不一致，要在差异清单里决定 sotty-vt 跟谁。

use sotty_vt_difftest::alacritty::Alacritty;
use sotty_vt_difftest::{Compare, Reference, diff, feed_chunked};

mod common;
use common::*;

fn references() -> Vec<Box<dyn Reference>> {
    #[allow(unused_mut)] // 不开 ghostty feature 时只有一个参照
    let mut v: Vec<Box<dyn Reference>> = vec![Box::new(Alacritty::new(COLS, ROWS, 1000))];
    #[cfg(feature = "ghostty")]
    v.push(Box::new(sotty_vt_difftest::ghostty::Ghostty::new(
        COLS,
        ROWS,
        sotty_vt_difftest::ghostty::Scrollback::Lines(1000),
    )));
    v
}

#[test]
fn chunk_boundaries_do_not_matter() {
    for (name, bytes) in CASES {
        for make in [0usize, 1] {
            let (Some(mut whole), Some(mut split)) = (
                references().into_iter().nth(make),
                references().into_iter().nth(make),
            ) else {
                continue;
            };
            whole.feed(bytes);
            feed_chunked(split.as_mut(), bytes, 1);
            let d = diff(whole.as_mut(), split.as_mut(), Compare::default());
            assert!(
                d.is_empty(),
                "{} {name}: 按字节切块后不一致：{d:#?}",
                whole.name()
            );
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
    assert_eq!(c.style.fg, sotty_vt_difftest::Color::Indexed(1));
}

/// alacritty 和 libghostty 在每个用例上的分歧，打印成报告（不判失败：参照之间本来就会有分歧）。
#[cfg(feature = "ghostty")]
#[test]
fn report_alacritty_vs_ghostty() {
    use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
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
    println!(
        "alacritty vs ghostty：{agree}/{} 个用例一致\n{report}",
        CASES.len()
    );
}

#[cfg(feature = "ghostty")]
#[test]
fn report_resize_alacritty_vs_ghostty() {
    use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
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
        report.push_str(&format!(
            "== {name}\n  alacritty:\n{}  ghostty:\n{}",
            indent(&a.dump()),
            indent(&g.dump())
        ));
        for x in d1.iter().chain(&d2).take(4) {
            report.push_str(&format!("  {x}\n"));
        }
    }
    println!("{report}");
}

#[cfg(feature = "ghostty")]
fn indent(d: &sotty_vt_difftest::Dump) -> String {
    let mut s: String = d
        .lines
        .iter()
        .map(|l| format!("    |{}|\n", l.text()))
        .collect();
    s.push_str(&format!(
        "    cursor {:?} history {}\n",
        d.cursor, d.history
    ));
    s
}
