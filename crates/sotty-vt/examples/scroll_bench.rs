//! 没有 scrollback 的屏幕（alt screen）逐行滚动的吞吐：less、man 就是这样滚的。每滚一行的开销
//! 必须是摊还 O(1)，和活动区有多少行无关（复查发现每行都挪一遍活动区的行元数据时，短行在
//! 300×1000 下慢到 6 倍）。
//!
//!   cargo run --release -p sotty-vt --example scroll_bench

use std::time::{Duration, Instant};

use sotty_core::{GridSize, Identity, Palette, TermConfig, TerminalCore};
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

fn main() {
    // 短行几乎只剩滚动本身的开销；80 字符的行里写字的开销占大头。
    let loads = [
        ("短行 x\\r\\n", "x\r\n".repeat(2_000_000)),
        (
            "80 字符的行",
            format!("{}\r\n", "y".repeat(80)).repeat(200_000),
        ),
    ];
    for (cols, rows) in [(80u16, 24u16), (200, 60), (300, 1000)] {
        for (name, body) in &loads {
            let data = format!("\x1b[?1049h{body}");
            let mut best = Duration::MAX;
            for _ in 0..5 {
                let mut t = terminal(cols, rows);
                let now = Instant::now();
                let start = Instant::now();
                for chunk in data.as_bytes().chunks(64 * 1024) {
                    t.advance(chunk, now);
                }
                best = best.min(start.elapsed());
            }
            let lines = body.matches('\n').count();
            println!(
                "{cols:>3}×{rows:<4} {name:<12} {:>8.2?}  {:>6.1} ns/行",
                best,
                best.as_nanos() as f64 / lines as f64
            );
        }
    }
}
