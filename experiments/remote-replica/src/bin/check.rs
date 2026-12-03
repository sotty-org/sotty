//! 副本和主副本是否逐字节相同。
//!
//! check REC [CUTS]
//!
//! 主副本按录制喂完全部输出和尺寸变化。在 CUTS 个位置（两次 PTY 读之间）各切一刀：Mac 那份在切点
//! `mirror_snapshot`，副本从这份快照导入，之后只吃 `mirror_read` 读出的帧。最后比两份都还留着的那部分：
//! 从底部往上翻，看到的每一行必须相同（seen）；导出的字节（bytes）只作参考，截掉历史以后再 resize，
//! 页的切法会不同。顺带量快照的大小和导出、导入的耗时。
//!
//! 环境变量：`RECENT=N` 快照只带最近 N 行历史；`LIMIT=字节` 是日志留多少输出（默认 1 MiB）；
//! `LAG=N` 每 N 条事件才读一次，`WINDOW=字节` 每次最多读多少，落后到日志外面就重取快照（resyncs）；
//! `SABOTAGE=1` 让副本丢掉切点之后第一帧输出的前 100 个字节，用来确认比对能发现不一致；
//! `CLEAR=i` 喂完第 i 条事件以后两边都清屏（Mac 上的 ⌘K，不经过流）；
//! `SNAPSHOT=路径` 把主副本最后的导出写进这个文件。
//!
//! 每次追上流尾都照协议比一次校验值（`mirror_digest` 对 `replica_digest`），对不上就重取快照：
//! digests 是比了几次，bad 是对不上几次。干净的回放 bad 应该是 0；SABOTAGE 时 bad 大于 0、最后照样相同，
//! 说明校验发现了漏掉的字节并且恢复了。

use std::time::{Duration, Instant};

use sotty_core::{
    GridSize, MirrorFrame, RenderSnapshot, Row, TermConfig, TerminalCore, ViewportScroll,
};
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
        Event::Resize { cols, rows, .. } => t.resize(GridSize {
            cols: *cols,
            rows: *rows,
            cell_width_px: 16,
            cell_height_px: 34,
        }),
        _ => {}
    }
}

fn export(t: &Terminal, history_rows: usize) -> Vec<u8> {
    let mut out = Vec::new();
    t.export_recent(&mut out, history_rows).unwrap();
    out
}

/// 视口从底部往上翻 `history_rows` 行，沿路看到的每一行（含当前屏幕）。在导出再导入的拷贝上翻，
/// 不动原来那份的视口。
fn seen_rows(t: &Terminal, history_rows: usize, config: TermConfig) -> Vec<Row> {
    let mut t = Terminal::import_state(&mut &export(t, usize::MAX)[..], config).unwrap();
    let mut rows = Vec::new();
    let mut off = 0;
    loop {
        t.scroll_viewport(ViewportScroll::Bottom);
        t.scroll_viewport(ViewportScroll::Lines(off as i32));
        let mut snap = RenderSnapshot::default();
        t.snapshot(&mut snap);
        rows.extend(snap.rows);
        if off >= history_rows {
            break;
        }
        off = (off + snap.rows_count as usize).min(history_rows);
    }
    rows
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
    // CLEAR=i：喂完第 i 条事件以后，两份都像在 Mac 上按了 ⌘K 一样清屏（不经过流）。
    let clear: Option<usize> = std::env::var("CLEAR").ok().map(|s| s.parse().unwrap());
    let cleared = |t: &mut Terminal, i: usize| {
        if clear == Some(i) {
            t.clear_to_start();
        }
    };
    for (i, e) in events.iter().enumerate() {
        feed(&mut primary, e, base);
        cleared(&mut primary, i);
    }
    let want = export(&primary, usize::MAX);
    let recent: usize = std::env::var("RECENT").map_or(usize::MAX, |s| s.parse().unwrap());
    if let Ok(path) = std::env::var("SNAPSHOT") {
        std::fs::write(path, &want).unwrap();
    }
    let sabotage = std::env::var_os("SABOTAGE").is_some();
    println!(
        "recording: {} events, {} output bytes, {} resizes; final history {} rows, export {} bytes",
        events.len(),
        total,
        events
            .iter()
            .filter(|e| matches!(e, Event::Resize { .. }))
            .count(),
        primary.history(),
        want.len()
    );
    println!("cut  seq       history  snapshot   export   import   resyncs digests bad  bytes seen");

    let var = |k: &str, d: usize| std::env::var(k).map_or(d, |s| s.parse().unwrap());
    let (limit, lag, window) = (var("LIMIT", 1 << 20), var("LAG", 1), var("WINDOW", 512 << 10));
    let (mut same, mut failed) = (0, 0);
    for i in 1..=cuts {
        let at = events.len() * i / (cuts + 1);
        let mut host = Terminal::new(config());
        for (i, e) in events[..at].iter().enumerate() {
            feed(&mut host, e, base);
            cleared(&mut host, i);
        }
        let t0 = Instant::now();
        let mut snap = Vec::new();
        let mut seq = host.mirror_snapshot(&mut snap, recent, limit).unwrap();
        let exported = t0.elapsed();
        let t1 = Instant::now();
        let mut replica = Terminal::import_state(&mut &snap[..], config()).unwrap();
        let imported = t1.elapsed();
        let (size, history) = (snap.len(), replica.history());
        // 每 LAG 条事件读一次，每次最多 WINDOW 字节、读到追上为止，像网络那头那样按顺序重放；落后到
        // 日志外面就照协议重取快照。
        let (mut frames, mut resyncs, mut sabotaged) = (Vec::new(), 0, !sabotage);
        let (mut digests, mut bad) = (0, 0);
        for (n, e) in events[at..].iter().enumerate() {
            feed(&mut host, e, base);
            cleared(&mut host, at + n);
            if (n + 1) % lag != 0 && n + 1 != events.len() - at {
                continue;
            }
            loop {
                let Some(next) = host.mirror_read(seq, &mut frames, window) else {
                    snap.clear();
                    seq = host.mirror_snapshot(&mut snap, recent, limit).unwrap();
                    replica = Terminal::import_state(&mut &snap[..], config()).unwrap();
                    resyncs += 1;
                    break;
                };
                if frames.is_empty() {
                    // 追上了：照协议比校验值。
                    if let Some((_, want)) = host.mirror_digest().filter(|&(at, _)| at == seq) {
                        digests += 1;
                        if replica.replica_digest().is_some_and(|d| d != want) {
                            bad += 1;
                            snap.clear();
                            seq = host.mirror_snapshot(&mut snap, recent, limit).unwrap();
                            replica = Terminal::import_state(&mut &snap[..], config()).unwrap();
                            resyncs += 1;
                        }
                    }
                    break;
                }
                for f in frames.drain(..) {
                    assert_eq!(f.at(), seq, "没接上");
                    seq = f.end();
                    match f {
                        MirrorFrame::Output { mut bytes, .. } => {
                            if !sabotaged {
                                bytes.drain(..bytes.len().min(100));
                                sabotaged = true;
                            }
                            replica.advance(&bytes, base);
                        }
                        MirrorFrame::Resize { size, .. } => replica.resize(size),
                    }
                }
                assert_eq!(next, seq);
            }
        }
        let kept = replica.history();
        let bytes = export(&replica, kept) == export(&primary, kept);
        let seen = seen_rows(&replica, kept, config()) == seen_rows(&primary, kept, config());
        if seen {
            same += 1
        } else {
            failed += 1
        }
        println!(
            "{at:<4} {seq:<9} {history:<8} {size:<10} {exported:<8.2?} {imported:<8.2?} {resyncs:<7} {digests:<7} {bad:<4} {:<5} {}",
            if bytes { "yes" } else { "NO" },
            if seen { "yes" } else { "NO" }
        );
    }
    println!("{same} same, {failed} different");
    std::process::exit(if failed == 0 { 0 } else { 1 });
}
