//! 渲染端模型测试：模拟一个只按 `damage`（`full`、`scroll_up`、`rows`）重建画面的渲染端，
//! 随机输入之后，它看到的画面必须和只读的整份快照（`Terminal::snapshot_full`）一致。
//! 有一部分帧故意不吸收 damage，检查累加。
//!
//! 改编自 M1 审查方写的 probe（damage.rs）。默认跑 200 组种子，设 `SOTTY_DAMAGE_SEEDS`
//! 可以跑更多（审查时 release 跑过 3000 组）。不依赖 libghostty。

use std::time::{Duration, Instant};

use sotty_core::{
    GridSize, Identity, Palette, RenderSnapshot, Row, TermConfig, TerminalCore, ViewportScroll,
};
use sotty_vt::Terminal;

/// xorshift，种子固定，失败可以复现。
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn n(&mut self, k: u64) -> u64 {
        self.next() % k
    }
}

const PIECES: &[&str] = &[
    "abc",
    "hello world ",
    "中文",
    "e\u{301}",
    "\r\n",
    "\n",
    "\r",
    "\x1b[2;4r",
    "\x1b[r",
    "\x1b[3;8r",
    // 从第 1 行开始、不到最后一行：推出去的行进 scrollback，下面的行不动。
    "\x1b[1;5r",
    "\x1b[L",
    "\x1b[2M",
    "\x1b[S",
    "\x1b[2T",
    "\x1bM",
    "\x1bD",
    "\x1b[?1049h",
    "\x1b[?1049l",
    "\x1b[?47h",
    "\x1b[?47l",
    "\x1b[?1047h",
    "\x1b[?1047l",
    "\x1b[J",
    "\x1b[1J",
    "\x1b[2J",
    "\x1b[3J",
    "\x1b[K",
    "\x1b[1K",
    "\x1b[3@",
    "\x1b[2P",
    "\x1b[4X",
    "\x1b[H",
    "\x1b[5;3H",
    "\x1b[10;1H",
    "\x1b[A",
    "\x1b[B",
    "\x1b[?2026h",
    "\x1b[?2026l",
    "\x1b[41m",
    "\x1b[m",
    "\x1b[38;2;1;2;3m",
    "\x1b#8",
    "\x1bc",
    "\x1b[?6h",
    "\x1b[?6l",
    "\x1b[?7l",
    "\x1b[?7h",
    "\x1b[4h",
    "\x1b[4l",
    "\x1b7",
    "\x1b8",
    "\x1b[3b",
    "\t",
    "\x08",
    "\x1b[?5h",
    "\x1b[?5l",
    "\x1b]8;;https://x\x1b\\link\x1b]8;;\x1b\\",
    "\x1b]133;A\x07$ ",
    "\x1b]133;C\x07",
    "0123456789012345678901234567",
];

fn terminal(cols: u16, rows: u16, scrollback_bytes: usize) -> Terminal {
    Terminal::new(TermConfig {
        size: GridSize {
            cols,
            rows,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(3600),
    })
}

/// 跑一组种子，返回第一处不一致的描述。
fn run_seed(seed: u64) -> Option<String> {
    let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let (mut cols, mut rows) = (20u16, 10u16);
    // 五分之一没有 scrollback（上限 0），五分之一上限 1500 字节（不到一页，scrollback 只剩最后一页里
    // 的行）。随机数照样取一次，其余种子的序列不变。
    let limit = 4000 + rng.n(50_000) as usize;
    let limit = match seed % 5 {
        0 => 0,
        1 => 1500,
        _ => limit,
    };
    let mut t = terminal(cols, rows, limit);
    let mut snap = RenderSnapshot::default();
    let mut view: Vec<Row> = Vec::new();
    let mut log = Vec::new();
    let now = Instant::now();
    for step in 0..300 {
        if rng.n(12) == 0 && rng.n(8) == 0 {
            cols = 5 + rng.n(250) as u16;
            rows = 2 + rng.n(14) as u16;
            t.resize(GridSize {
                cols,
                rows,
                cell_width_px: 8,
                cell_height_px: 16,
            });
            log.push(format!("RESIZE {cols}x{rows}"));
        } else {
            let mut b = String::new();
            for _ in 0..1 + rng.n(6) {
                b.push_str(PIECES[rng.n(PIECES.len() as u64) as usize]);
            }
            if rng.n(10) == 0 {
                for _ in 0..rng.n(40) {
                    b.push_str("x\r\n");
                }
            }
            if rng.n(30) == 0 {
                for _ in 0..rng.n(800) {
                    b.push_str("\x1b[44myy\x1b[m\r\n");
                }
            }
            if rng.n(15) == 0 {
                use ViewportScroll::*;
                let v = [
                    Lines(3),
                    Lines(-2),
                    Pages(1),
                    Top,
                    Bottom,
                    PrevPrompt,
                    NextPrompt,
                ][rng.n(7) as usize];
                t.scroll_viewport(v);
                log.push(format!("VIEW {v:?}"));
            }
            t.advance(b.as_bytes(), now);
            log.push(format!("{b:?}"));
        }
        if rng.n(3) == 0 {
            continue;
        }
        t.snapshot(&mut snap);
        // 有 1/4 的帧不吸收 damage：变化要累加到下一次。
        if rng.n(4) == 0 || snap.sync_held {
            continue;
        }
        let d = &snap.damage;
        if d.full || view.len() != snap.rows.len() {
            view = snap.rows.clone();
        } else {
            let len = view.len() as i32;
            if d.scroll_up != 0 {
                view.rotate_left(d.scroll_up.rem_euclid(len) as usize);
            }
            for y in d.rows.iter() {
                view[y] = snap.rows[y].clone();
            }
        }
        snap.damage.clear();
        let mut full = RenderSnapshot::default();
        t.snapshot_full(&mut full);
        let bad_view = (0..full.rows.len()).find(|&y| view[y] != full.rows[y]);
        let bad_snap = (0..full.rows.len()).find(|&y| snap.rows[y] != full.rows[y]);
        if bad_view.is_some()
            || bad_snap.is_some()
            || snap.cursor != full.cursor
            || snap.viewport != full.viewport
        {
            let recent: Vec<_> = log.iter().rev().take(6).rev().cloned().collect();
            return Some(format!(
                "seed {seed} step {step}: 按 damage 重建的画面第 {bad_view:?} 行、增量快照第 {bad_snap:?} 行不一致\n  最近的输入：{recent:#?}"
            ));
        }
    }
    None
}

#[test]
fn renderer_model_matches_full_snapshot() {
    let seeds: u64 = std::env::var("SOTTY_DAMAGE_SEEDS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(200);
    let failures: Vec<String> = (1..=seeds).filter_map(run_seed).collect();
    assert!(
        failures.is_empty(),
        "{} / {seeds} 组种子失败：\n{}",
        failures.len(),
        failures
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
