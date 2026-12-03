//! 副本和主副本是否逐字节相同。
//!
//! check REC [CUTS]
//!
//! 主副本按录制喂完全部输出和尺寸变化。在 CUTS 个位置（两次 PTY 读之间，Mac 发快照的地方）各切一刀：
//! 从切点的导出建副本，再喂剩下的；最后两份的导出必须逐字节相同。顺带量快照的大小和导出、导入的耗时。
//!
//! 环境变量：`SABOTAGE=1` 让副本漏掉切点之后的第一次改尺寸，用来确认比对能发现不一致；
//! `SNAPSHOT=路径` 把主副本最后的导出写进这个文件。

use std::time::{Duration, Instant};

use sotty_core::{GridSize, TerminalCore};
use sotty_rec::{Event, Recording};
use sotty_vt::Terminal;

/// 喂一条事件。时间都从同一个起点算，两份终端看到的时刻相同。
fn feed(t: &mut Terminal, e: &Event, base: Instant) {
    let mut sink = Vec::new();
    match e {
        Event::Output { t: us, data } => {
            let now = base + Duration::from_micros(*us);
            t.tick(now);
            t.advance(data, now);
            t.take_replies(&mut sink);
        }
        Event::Resize { cols, rows, .. } => {
            t.resize(GridSize { cols: *cols, rows: *rows, cell_width_px: 16, cell_height_px: 34 })
        }
        _ => {}
    }
}

fn export(t: &Terminal) -> Vec<u8> {
    let mut out = Vec::new();
    t.export_state(&mut out).unwrap();
    out
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rec = Recording::load(&args[0]).unwrap();
    let cuts: usize = args.get(1).map_or(12, |s| s.parse().unwrap());
    let events: Vec<&Event> = rec
        .events
        .iter()
        .filter(|e| matches!(e, Event::Output { .. } | Event::Resize { .. }))
        .collect();
    let total: usize = rec.output_bytes().len();
    let (cols, rows) = (rec.header.cols, rec.header.rows);
    let base = Instant::now();
    let config = || remote_replica::config(cols, rows);

    let mut primary = Terminal::new(config());
    for e in &events {
        feed(&mut primary, e, base);
    }
    let want = export(&primary);
    if let Ok(path) = std::env::var("SNAPSHOT") {
        std::fs::write(path, &want).unwrap();
    }
    let sabotage = std::env::var_os("SABOTAGE").is_some();
    println!(
        "recording: {} events, {} output bytes, {} resizes; final history {} rows, export {} bytes",
        events.len(),
        total,
        events.iter().filter(|e| matches!(e, Event::Resize { .. })).count(),
        primary.history(),
        want.len()
    );
    println!("cut  seq       history  snapshot   export   import   dropped  same");

    let (mut same, mut failed) = (0, 0);
    for i in 1..=cuts {
        let at = events.len() * i / (cuts + 1);
        let mut host = Terminal::new(config());
        let mut seq = 0;
        for e in &events[..at] {
            feed(&mut host, e, base);
            if let Event::Output { data, .. } = e {
                seq += data.len();
            }
        }
        let t0 = Instant::now();
        let mut snap = Vec::new();
        let report = host.export_state(&mut snap).unwrap();
        let exported = t0.elapsed();
        let t1 = Instant::now();
        let mut replica = Terminal::import_state(&mut &snap[..], config()).unwrap();
        let imported = t1.elapsed();
        let history = replica.history();
        let mut skipped = !sabotage;
        for e in &events[at..] {
            feed(&mut host, e, base);
            if !skipped && matches!(e, Event::Resize { .. }) {
                skipped = true;
                continue;
            }
            feed(&mut replica, e, base);
        }
        let ok = export(&replica) == want && export(&host) == want;
        let dropped = report.apc || report.dcs || report.transfers > 0 || report.notifications > 0;
        if ok { same += 1 } else { failed += 1 }
        println!(
            "{at:<4} {seq:<9} {history:<8} {:<10} {:<8.2?} {:<8.2?} {:<8} {}",
            snap.len(),
            exported,
            imported,
            if dropped { "yes" } else { "no" },
            if ok { "yes" } else { "NO" }
        );
    }
    println!("{same} same, {failed} different");
    std::process::exit(if failed == 0 { 0 } else { 1 });
}
