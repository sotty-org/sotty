//! 回看历史时，取完快照紧接着读视口下面的几行（`rows_below_viewport`，`docs/design/url-detect.md` §6）
//! 多占多久的锁。视口下面多半是压着的页，每次都要解进临时页读。
//!
//! - 停住：滚到一个位置、取快照，再把能压的全压掉（空闲压缩做的事），然后读。位置挪遍一页的长度，
//!   下面的行有时还在视口那页里，有时在压着的下一页里。
//! - 按住滚动：每次往新的方向滚 3 行，取快照、读，不压。
//!
//!   cargo run --release -p sotty-vt --example rows_below_bench

use std::time::{Duration, Instant};

use sotty_core::{
    GridSize, Identity, Palette, RenderSnapshot, Row, TermConfig, TerminalCore, ViewportScroll,
};
use sotty_vt::Terminal;

const COLS: u16 = 200;
const ROWS: u16 = 50;

fn terminal() -> Terminal {
    Terminal::new(TermConfig {
        size: GridSize {
            cols: COLS,
            rows: ROWS,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes: 50_000_000,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(1),
    })
}

/// 混着网址、路径、中文和超长软换行行的输出
fn output(lines: usize) -> String {
    let mut s = String::new();
    for i in 0..lines {
        match i % 5 {
            0 => s.push_str(&format!(
                "see https://example.com/items/{i}?page=2 for details\r\n"
            )),
            1 => s.push_str(&format!(
                "- PNG: /private/tmp/claude-501/run/{i}/shot.png\r\n"
            )),
            2 => s.push_str(&format!(
                "\x1b[32m日志\x1b[0m 第 {i} 行 中文和 ASCII 混着写\r\n"
            )),
            3 => s.push_str(&format!("{}\r\n", "x".repeat(150 + i % 400))),
            _ => s.push_str(&format!("word{i} word word word word\r\n")),
        }
    }
    s
}

fn percentiles(mut v: Vec<Duration>) -> String {
    v.sort();
    let at = |p: f64| v[((v.len() - 1) as f64 * p) as usize];
    format!(
        "p50 {:>8.2?}  p99 {:>8.2?}  max {:>8.2?}  ({} 次)",
        at(0.5),
        at(0.99),
        v[v.len() - 1],
        v.len()
    )
}

fn compress_all(t: &mut Terminal) {
    while t.compress_step() {}
}

fn main() {
    let mut t = terminal();
    for chunk in output(40_000).as_bytes().chunks(64 * 1024) {
        t.advance(chunk, Instant::now());
    }
    let mut snap = RenderSnapshot::default();
    let mut out: Vec<Row> = Vec::new();
    // 一页 60 000 格，200 列是 300 行
    for max in [11usize, 64] {
        let mut hold = Vec::new();
        let mut snapshot = Vec::new();
        for offset in (5_000..5_300).step_by(1) {
            t.scroll_viewport(ViewportScroll::Bottom);
            t.scroll_viewport(ViewportScroll::Lines(offset));
            let s = Instant::now();
            t.snapshot(&mut snap);
            snapshot.push(s.elapsed());
            compress_all(&mut t);
            let s = Instant::now();
            t.rows_below_viewport(max, &mut out);
            hold.push(s.elapsed());
            assert_eq!(out.len(), max);
        }
        println!("停住     max {max:>2} 行  读下面: {}", percentiles(hold));
        println!("                  对照，取快照: {}", percentiles(snapshot));
    }
    for max in [11usize, 64] {
        t.scroll_viewport(ViewportScroll::Bottom);
        t.scroll_viewport(ViewportScroll::Lines(12_000));
        t.snapshot(&mut snap);
        compress_all(&mut t);
        let mut hold = Vec::new();
        let mut snapshot = Vec::new();
        for _ in 0..3_000 {
            t.scroll_viewport(ViewportScroll::Lines(-3));
            let s = Instant::now();
            t.snapshot(&mut snap);
            snapshot.push(s.elapsed());
            let s = Instant::now();
            t.rows_below_viewport(max, &mut out);
            hold.push(s.elapsed());
        }
        println!("按住滚动 max {max:>2} 行  读下面: {}", percentiles(hold));
        println!("                  对照，取快照: {}", percentiles(snapshot));
    }
}
