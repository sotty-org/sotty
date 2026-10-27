//! 只测本地提交路径，不开窗口。与基线使用同一文件；不代表网络或屏幕端到端延迟。
use kelp_appcore::pane::{Pane, SpawnOptions, WakeupGate};
use kelp_core::{GridSize, TermEvent};
use kelp_term::io::PtyListener;
use std::time::{Duration, Instant};

struct Quiet;
impl PtyListener for Quiet {
    fn wakeup(&self) {}
    fn events(&self, _: Vec<TermEvent>) {}
    fn child_exit(&self, _: Option<std::process::ExitStatus>) {}
}

fn main() {
    let size = GridSize {
        cols: 80,
        rows: 24,
        cell_width_px: 8,
        cell_height_px: 16,
    };
    let config = kelp_appcore::setup::term_config(
        size,
        Default::default(),
        kelp_render::theme::Theme::dark().palette(),
        "bench",
    );
    let tracker = kelp_term::io::PtyTracker::default();
    let mut pane = Pane::spawn(
        Box::new(kelp_vt::Terminal::new(config)),
        size,
        SpawnOptions {
            shell: Some((
                "/bin/sh".into(),
                vec![
                    "-c".into(),
                    "stty raw -echo; printf READY; exec cat >/dev/null".into(),
                ],
            )),
            ptys: tracker.clone(),
            ..Default::default()
        },
        WakeupGate::default(),
        Quiet,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let ready = pane
            .refresh_snapshot()
            .rows
            .iter()
            .flat_map(|row| row.cells.iter().map(|c| c.ch))
            .collect::<String>()
            .contains("READY");
        if ready {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(2));
    }
    for _ in 0..1000 {
        assert!(pane.commit_text("x"));
    }
    let mut samples = Vec::with_capacity(10000);
    for _ in 0..10000 {
        let start = Instant::now();
        assert!(pane.commit_text("x"));
        samples.push(start.elapsed().as_nanos());
    }
    samples.sort_unstable();
    println!(
        "samples={} p50_ns={} p95_ns={} p99_ns={}",
        samples.len(),
        samples[5000],
        samples[9500],
        samples[9900]
    );
    drop(pane);
    assert_eq!(tracker.wait(Instant::now() + Duration::from_secs(10)), 0);
}
