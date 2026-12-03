//! 渲染侧持锁时间：`TerminalCore::snapshot` 一次要多久（设计文档 §5.1 的目标：
//! 1 行脏 ≤ 10 µs，400×120 整屏 ≤ 200 µs）。
//!
//!   cargo run --release -p sotty-vt --example snapshot_bench

use std::hint::black_box;
use std::time::{Duration, Instant};

use sotty_core::{GridSize, Identity, Palette, RenderSnapshot, TermConfig, TerminalCore};
use sotty_vt::Terminal;

fn terminal(cols: u16, rows: u16) -> Terminal {
    Terminal::new(TermConfig {
        size: GridSize {
            cols,
            rows,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes: 20_000_000,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(1),
    })
}

/// 整屏彩色文字（每 4 个字符换一次 256 色，夹杂中文），最坏情况的一屏。
fn fill(t: &mut Terminal, cols: u16, rows: u16, now: Instant) {
    let mut s = String::from("\x1b[H");
    let mut n = 0u32;
    for y in 0..rows {
        s.push_str(&format!("\x1b[{};1H", y + 1));
        let mut x = 0;
        while x < cols {
            if x % 4 == 0 {
                n = n.wrapping_mul(1103515245).wrapping_add(12345);
                s.push_str(&format!("\x1b[38;5;{};48;5;{}m", n % 256, (n >> 8) % 256));
            }
            if x % 13 == 0 && x + 2 <= cols {
                s.push('中');
                x += 2;
            } else {
                s.push((b'a' + (x % 26) as u8) as char);
                x += 1;
            }
        }
    }
    t.advance(s.as_bytes(), now);
}

fn stats(name: &str, mut v: Vec<Duration>) {
    v.sort();
    let pct = |p: f64| v[((v.len() as f64 - 1.0) * p) as usize];
    println!(
        "{name:<28} p50 {:>8.2?}  p99 {:>8.2?}  max {:>8.2?}",
        pct(0.5),
        pct(0.99),
        v[v.len() - 1]
    );
}

fn main() {
    let now = Instant::now();
    for (cols, rows) in [(200u16, 50u16), (400, 120)] {
        println!("== {cols}x{rows}");
        let n = 300;

        // 整屏：每次都给一份新的快照，内核整份重写。
        let mut t = terminal(cols, rows);
        fill(&mut t, cols, rows, now);
        let mut times = Vec::with_capacity(n);
        for _ in 0..n {
            let mut snap = RenderSnapshot::default();
            let t0 = Instant::now();
            t.snapshot(&mut snap);
            times.push(t0.elapsed());
            black_box(&snap);
        }
        stats("full rewrite", times);

        // 同一份快照反复用（稳态不分配），每次整屏都脏。
        let mut snap = RenderSnapshot::default();
        t.snapshot(&mut snap);
        let mut times = Vec::with_capacity(n);
        for _ in 0..n {
            fill(&mut t, cols, rows, now);
            snap.damage.clear();
            let t0 = Instant::now();
            t.snapshot(&mut snap);
            times.push(t0.elapsed());
        }
        stats("all rows dirty, reused", times);

        // 打字：每次一个字符，一行脏。
        let mut times = Vec::with_capacity(n);
        for i in 0..n {
            t.advance(
                format!("\x1b[{};{}Hx", rows / 2, i % cols as usize + 1).as_bytes(),
                now,
            );
            snap.damage.clear();
            let t0 = Instant::now();
            t.snapshot(&mut snap);
            times.push(t0.elapsed());
            assert_eq!(snap.damage.rows.iter().count(), 1);
        }
        stats("one row dirty (typing)", times);

        // 刷屏：每次输出一行并滚动一行，快照报告 scroll，只重写新露出的一行。
        let mut times = Vec::with_capacity(n);
        t.advance(format!("\x1b[{};1H", rows).as_bytes(), now);
        t.snapshot(&mut snap);
        for i in 0..n {
            t.advance(format!("\r\nline {i} with some text").as_bytes(), now);
            snap.damage.clear();
            let t0 = Instant::now();
            t.snapshot(&mut snap);
            times.push(t0.elapsed());
            assert_eq!(snap.damage.scroll_up, 1);
        }
        stats("scroll one line", times);
    }
}
