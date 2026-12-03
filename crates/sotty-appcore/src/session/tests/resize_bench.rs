//! 拖窗口边缘改尺寸时每一步的耗时（手动跑，不进日常测试）：
//!
//! ```sh
//! SOTTY_RESIZE_BENCH_TABS=8 cargo test --release -p sotty-appcore --lib -- \
//!     --ignored --exact session::tests::resize_bench::resize_step_cost --nocapture
//! ```
//!
//! 窗口里开 N 个 sotty-vt 的 tab（默认 8 个），每个 pane 往内核里直接灌 60 MiB 的文字，
//! scrollback 写满（上限 50 MiB，`setup::term_config`），最后开的那个是活动 tab。宽度在两档之间
//! 来回改 [`STEPS`] 次，每次 `Session::resized`（应用网格、画一帧）单独计时。另外单独量一个 pane
//! 来回 resize 的耗时，也就是后台 tab 补一个 pane 的代价。

#![cfg(target_os = "macos")]

use super::events::open_vt_tab;
use super::*;

const STEPS: usize = 40;
const FILL: usize = 60 << 20;

fn percentiles(mut v: Vec<Duration>) -> String {
    v.sort();
    let at = |q: f64| v[((v.len() - 1) as f64 * q).round() as usize].as_secs_f64() * 1e3;
    format!(
        "p50 {:.2} ms, p90 {:.2} ms, max {:.2} ms (n={})",
        at(0.5),
        at(0.9),
        at(1.0),
        v.len()
    )
}

/// 一行长短不一、有空格的文字，reflow 时要重新折行。
fn fill(app: &Session, pane: PaneId) {
    let mut chunk = Vec::with_capacity(1 << 20);
    let mut i = 0usize;
    while chunk.len() < (1 << 20) {
        let words = 8 + i % 23;
        for w in 0..words {
            chunk.extend_from_slice(format!("word{} ", (i * 31 + w) % 997).as_bytes());
        }
        chunk.extend_from_slice(b"\r\n");
        i += 1;
    }
    let core = app.panes.get(pane).unwrap().core().clone();
    let mut written = 0;
    while written < FILL {
        core.lock().advance(&chunk, Instant::now());
        written += chunk.len();
    }
}

#[test]
#[ignore = "timing; run by hand in release"]
fn resize_step_cost() {
    let tabs: usize = std::env::var("SOTTY_RESIZE_BENCH_TABS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);
    let mut h = offscreen(session(&clipboard(), Arc::new(NoWake)));
    let mut panes = Vec::new();
    for _ in 0..tabs {
        let tab = open_vt_tab(&mut h.app, "exec sleep 600");
        panes.push(h.app.panes.focused_id(tab).unwrap());
    }
    for &pane in &panes {
        fill(&h.app, pane);
    }
    // 先按窗口排一次（开出来的是 80×24），不计时。
    h.app.resized(WIN, (790, 500));
    for _ in 0..4 {
        h.app.tick(Instant::now() + Duration::from_secs(10));
    }
    let mut steps = Vec::with_capacity(STEPS);
    for i in 0..STEPS {
        let size = if i % 2 == 0 { (780, 500) } else { (800, 500) };
        let t = Instant::now();
        h.app.resized(WIN, size);
        steps.push(t.elapsed());
    }
    // 一个后台 pane 来回 resize：补一个 pane 的代价。
    let bg = panes[0];
    let size = h.app.panes.get(bg).unwrap().size();
    let mut one = Vec::with_capacity(STEPS);
    for i in 0..STEPS {
        let cols = if i % 2 == 0 { size.cols - 2 } else { size.cols };
        let t = Instant::now();
        h.app
            .panes
            .get_mut(bg)
            .unwrap()
            .resize(GridSize { cols, ..size });
        one.push(t.elapsed());
    }
    println!("RESULT tabs={tabs} resized: {}", percentiles(steps));
    println!("RESULT tabs={tabs} one_pane_resize: {}", percentiles(one));
}
