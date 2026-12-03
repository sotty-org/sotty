//! 把 experiments/vt-bench 的合成负载喂给参照内核，比较最终屏幕。
//!
//! 负载每个 64 MiB，debug 构建太慢，所以标成 ignored：
//!   cargo test --release -p sotty-vt-difftest --features ghostty --test vt_bench -- --ignored --nocapture

#![cfg(feature = "ghostty")]

use std::path::PathBuf;

use sotty_vt_difftest::alacritty::Alacritty;
use sotty_vt_difftest::{Compare, Reference, diff, feed_chunked};

/// 和 vt-bench 一致：200 × 50，64 KiB 一块。
const COLS: u16 = 200;
const ROWS: u16 = 50;
const CHUNK: usize = 64 * 1024;
const WORKLOADS: &[&str] = &["a_ascii", "b_sgr", "c_cjk", "d_tui", "e_scroll", "f_sgr16"];

fn data_dir() -> Option<PathBuf> {
    let dir = std::env::var_os("SOTTY_VT_BENCH_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../experiments/vt-bench/data")
        });
    dir.join("a_ascii.vt").exists().then_some(dir)
}

fn run(make_a: impl Fn() -> Box<dyn Reference>, make_b: impl Fn() -> Box<dyn Reference>) {
    let Some(dir) = data_dir() else {
        eprintln!(
            "跳过：找不到 vt-bench 负载（设置 SOTTY_VT_BENCH_DATA，或先生成 experiments/vt-bench/data）"
        );
        return;
    };
    let mut failed = Vec::new();
    for w in WORKLOADS {
        let data = std::fs::read(dir.join(format!("{w}.vt"))).unwrap();
        let mut a = make_a();
        let mut b = make_b();
        feed_chunked(a.as_mut(), &data, CHUNK);
        feed_chunked(b.as_mut(), &data, CHUNK);
        // scrollback 的修剪粒度不同（alacritty 按行，libghostty 和 sotty 按页），行数不比。
        let d = diff(
            a.as_mut(),
            b.as_mut(),
            Compare {
                history: false,
                ..Compare::default()
            },
        );
        println!("{w}: {} 处差异", d.len());
        for x in d.iter().take(5) {
            println!("  {x}");
        }
        if !d.is_empty() {
            failed.push(*w);
        }
    }
    assert!(failed.is_empty(), "有差异的负载：{failed:?}");
}

#[test]
#[ignore = "64 MiB 负载，用 --release 跑"]
fn workloads_alacritty_vs_ghostty() {
    use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
    run(
        || Box::new(Alacritty::new(COLS, ROWS, 10_000)),
        || Box::new(Ghostty::new(COLS, ROWS, Scrollback::Bytes(20_000_000))),
    );
}

#[test]
#[ignore = "64 MiB 负载，用 --release 跑"]
fn workloads_sotty_vs_ghostty() {
    use sotty_vt_difftest::ghostty::{Ghostty, Scrollback};
    use sotty_vt_difftest::sotty::Sotty;
    run(
        || Box::new(Sotty::new(COLS, ROWS, 20_000_000)),
        || Box::new(Ghostty::new(COLS, ROWS, Scrollback::Bytes(20_000_000))),
    );
}
