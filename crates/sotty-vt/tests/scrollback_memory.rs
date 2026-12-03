//! scrollback 字节上限管不管得住页的真实内存：200×50、上限 10 MiB、不压缩，按几种输出喂，每 64 KiB 看一次
//! `memory_stats`，报页内存（在用的页加 pool，按容量算）的最大值和上限的比。最后一页（活动区）和 pool
//! 不在上限里，所以比值会大于 1；样式多的输出里一页的样式表就有几 MiB。

use std::time::{Duration, Instant};

use sotty_core::{GridSize, Identity, Palette, TermConfig, TerminalCore};
use sotty_vt::Terminal;

const COLS: usize = 200;
const LIMIT: usize = 10 << 20;

fn terminal() -> Terminal {
    Terminal::new(TermConfig {
        size: GridSize {
            cols: COLS as u16,
            rows: 50,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes: LIMIT,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(3600),
    })
}

#[derive(Clone, Copy)]
enum Kind {
    /// 每格一种 24 位颜色，整个输出里不重复。
    Rgb,
    /// 4096 种样式（256 种前景 × 16 种背景）轮着用。
    Styles4096,
    Plain,
}

/// 第 `line` 行起的 `lines` 行。
fn output(kind: Kind, line: usize, lines: usize) -> Vec<u8> {
    let mut out = Vec::new();
    for i in line..line + lines {
        match kind {
            Kind::Plain => out.extend_from_slice(&[b'y'; COLS - 1]),
            Kind::Rgb => {
                for x in 0..COLS {
                    let [_, r, g, b] = ((i * COLS + x) as u32).to_be_bytes();
                    out.extend_from_slice(format!("\x1b[38;2;{r};{g};{b}mx").as_bytes());
                }
                out.extend_from_slice(b"\x1b[m");
            }
            Kind::Styles4096 => {
                for x in 0..COLS {
                    let k = (i * COLS + x) % 4096;
                    out.extend_from_slice(
                        format!("\x1b[38;5;{};48;5;{}mx", k % 256, k / 256).as_bytes(),
                    );
                }
                out.extend_from_slice(b"\x1b[m");
            }
        }
        out.extend_from_slice(b"\r\n");
    }
    out
}

/// 按顺序喂 `(输出, 行数)`，返回页内存的最大值和喂完时样式表（在用的页加 pool 里的）的字节数。
fn run(phases: &[(Kind, usize)]) -> (usize, usize) {
    let mut t = terminal();
    let mut most = 0;
    let mut line = 0;
    for &(kind, lines) in phases {
        // 一次生成 1000 行，按 PTY 线程一次持锁的 64 KiB 切块喂。
        for start in (0..lines).step_by(1000) {
            let block = output(kind, line + start, 1000.min(lines - start));
            for chunk in block.chunks(64 << 10) {
                t.advance(chunk, Instant::now());
                let s = t.memory_stats();
                most = most.max(s.cells + s.side + s.styles + s.pool);
            }
        }
        line += lines;
    }
    (most, t.memory_stats().styles)
}

#[test]
#[ignore = "量数用：cargo test --release -p sotty-vt --test scrollback_memory -- --ignored --nocapture"]
fn report_page_memory_against_the_limit() {
    let scenarios: [(&str, &[(Kind, usize)]); 4] = [
        (
            "先每格 RGB 再 4 万行纯文本",
            &[(Kind::Rgb, 20_000), (Kind::Plain, 40_000)],
        ),
        ("一直每格 RGB", &[(Kind::Rgb, 40_000)]),
        ("4096 种样式", &[(Kind::Styles4096, 40_000)]),
        ("纯文本", &[(Kind::Plain, 40_000)]),
    ];
    for (name, phases) in scenarios {
        let (most, styles) = run(phases);
        println!(
            "{name}：页内存最大 {:.2} MiB，是上限的 {:.2}×；喂完时在用的页的样式表 {:.2} MiB",
            most as f64 / (1 << 20) as f64,
            most as f64 / LIMIT as f64,
            styles as f64 / (1 << 20) as f64,
        );
    }
}
