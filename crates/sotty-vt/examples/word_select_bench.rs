//! 很长的折行上双击选词、三击选行要多久：选词跨软换行接着扩（往前、往后各最多扫 `WORD_MAX_CELLS` 格，
//! 至少一整屏），选行沿着软换行往上、往下各最多扫 `LINE_MAX_ROWS` 行。量点击加复制（`selection_text`）、
//! 拖动一次，以及带选区的快照（渲染线程持锁，每一帧一次；两端选的时候就定下，快照不用再扩展）。
//!
//!   cargo run --release -p sotty-vt --example word_select_bench

use std::hint::black_box;
use std::time::{Duration, Instant};

use sotty_core::{
    GridSize, Identity, Palette, RenderSnapshot, SelectOp, SelectionKind, TermConfig, TerminalCore,
    ViewPoint,
};
use sotty_vt::Terminal;

fn terminal(cols: u16, rows: u16) -> Terminal {
    Terminal::new(TermConfig {
        size: GridSize {
            cols,
            rows,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes: 100_000_000,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(1),
    })
}

fn stats(name: &str, mut v: Vec<Duration>) {
    v.sort();
    let pct = |p: f64| v[((v.len() as f64 - 1.0) * p) as usize];
    println!(
        "{name:<36} p50 {:>9.2?}  p99 {:>9.2?}  max {:>9.2?}",
        pct(0.5),
        pct(0.99),
        v[v.len() - 1]
    );
}

fn main() {
    let now = Instant::now();
    for (kind, click_name) in [(SelectionKind::Word, "双击"), (SelectionKind::Line, "三击")] {
        for (cols, rows, word_rows) in [(80, 24, 3), (80, 24, 5000), (400, 120, 5000)] {
            let mut t = terminal(cols, rows);
            // 一屏短行，再一个折成 `word_rows` 行的长词（长 URL；5000 行的像压缩过的 JSON），后面跟一行提示符。
            let word: String = (0..cols as usize * word_rows)
                .map(|i| (b'a' + (i % 26) as u8) as char)
                .collect();
            let lines = "ls -l\r\n".repeat(rows as usize);
            t.advance(format!("{lines}{word}\r\n$ ").as_bytes(), now);
            let mut snap = RenderSnapshot::default();
            t.snapshot(&mut snap);
            // 点在词的最后一行上，拖到它上面一行。
            let at = |row| ViewPoint { row, col: cols / 2 };
            let (mut click, mut copy, mut drag) = (Vec::new(), Vec::new(), Vec::new());
            let (mut frame, mut none) = (Vec::new(), Vec::new());
            let mut len = 0;
            for _ in 0..200 {
                t.select(SelectOp::Clear);
                t.snapshot(&mut snap);
                let s = Instant::now();
                t.snapshot(&mut snap);
                none.push(s.elapsed());

                let s = Instant::now();
                t.select(SelectOp::Start {
                    point: at(rows - 2),
                    kind,
                });
                click.push(s.elapsed());
                let s = Instant::now();
                len = black_box(t.selection_text()).map_or(0, |s| s.len());
                copy.push(s.elapsed());
                t.snapshot(&mut snap);
                let s = Instant::now();
                t.snapshot(&mut snap);
                frame.push(s.elapsed());
                let s = Instant::now();
                t.select(SelectOp::Update {
                    point: at(rows - 3),
                });
                drag.push(s.elapsed());
            }
            println!("{click_name}，{cols}x{rows}，词折成 {word_rows} 行：选中 {len} 个字符");
            stats(&format!("  {click_name}（Start）"), click);
            stats("  复制（selection_text）", copy);
            stats("  拖动一次（Update）", drag);
            stats("  快照，没有选区", none);
            stats("  快照，有选区", frame);
        }
    }
}
