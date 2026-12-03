//! 认网址和路径的开销（`docs/design/url-detect.md` §4）：用 `LinkCache`、`BelowViewport` 读真的
//! sotty-vt 快照，200×50。不开窗口，每种情况打一行。
//!
//! - 静态整屏：整份重算取 200 次、只重算中间一行取 2000 次，报最快的和中位数。
//! - 负载：vt-bench 的数据各喂前 N MiB，每 64 KiB 取一次快照再更新（64 KiB 是 PTY 线程每次持锁的上限）；
//!   d_tui 每帧都包着 DEC 2026，改成每个 ESU 取一次。另造两种：滚动的访问日志（每行 1–3 个网址）、
//!   Claude Code 那样的列表（每行一个图片路径，有的折行）。
//! - 回看历史时按住滚动：每次往回 3 行，取快照、拷视口下面的行、更新。sotty-vt 这时每次都报整屏
//!   damage，是最坏的情况。
//! - 悬停着链接时每帧多做的一次查找（`Session::recheck_hover` 里的 `link_under`）：锁内核、
//!   `hit_test`、在缓存里按位置找认出来的链接并取出文字。静态满屏网址，指针停在第 0 行的网址上。
//!
//!   cargo run --release -p sotty-appcore --example link_bench -- <vt-bench data dir> [MiB]

use std::time::{Duration, Instant};

use sotty_appcore::url_detect::{BelowViewport, LinkCache};
use sotty_core::{
    GridSize, Identity, Palette, RenderSnapshot, TermConfig, TerminalCore, ViewPoint,
    ViewportScroll,
};
use sotty_vt::Terminal;

const COLS: u16 = 200;
const ROWS: u16 = 50;

fn terminal() -> Terminal {
    Terminal::new(TermConfig {
        size: GridSize {
            cols: COLS,
            rows: ROWS,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes: 50_000_000,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(1),
    })
}

fn screen(kind: &str) -> String {
    let (cols, rows) = (COLS as usize, ROWS as usize);
    let unit: &str = match kind {
        "urls" => {
            "see https://example.com/path/to/page?id=123&x=y (https://en.wikipedia.org/wiki/Rust_(language)) 官网：https://www.baidu.com。 "
        }
        "paths" => "- PNG: /private/tmp/claude-501/run/screenshots/e18sk.png (~/Desktop/a.PNG) ",
        "plain" => "the quick brown fox jumps over the lazy dog: ratio 3/4, cost 12.5 ms; ok. ",
        "cjk" => "终端里的网址要能点开，这一行只有中文和标点，没有链接。",
        "wrapped" => "",
        _ => unreachable!(),
    };
    let mut s = String::from("\x1b[H\x1b[2J");
    if kind == "wrapped" {
        // 每条逻辑行一个 1.5 行长的网址，软换行
        let mut y = 0;
        while y + 2 <= rows {
            let mut u = String::from("https://example.com/");
            while u.len() < cols * 3 / 2 {
                u.push_str("segment/");
            }
            s.push_str(&u);
            s.push_str("\r\n");
            y += 2;
        }
        return s;
    }
    for y in 0..rows {
        let mut line = String::new();
        let mut w = 0;
        for c in unit.chars().cycle() {
            let cw = if c.is_ascii() { 1 } else { 2 };
            if w + cw > cols {
                break;
            }
            line.push(c);
            w += cw;
        }
        s.push_str(&line);
        if y + 1 < rows {
            s.push_str("\r\n");
        }
    }
    s
}

fn best_med(mut v: Vec<Duration>) -> (Duration, Duration) {
    v.sort();
    (v[0], v[v.len() / 2])
}

fn pct(mut v: Vec<Duration>) -> String {
    v.sort();
    let n = v.len();
    format!(
        "p50 {:?} p99 {:?} max {:?} ({n} 次)",
        v[n / 2],
        v[n * 99 / 100],
        v[n - 1]
    )
}

fn statics() {
    let now = Instant::now();
    for kind in ["urls", "paths", "plain", "cjk", "wrapped"] {
        let mut t = terminal();
        t.advance(screen(kind).as_bytes(), now);
        let mut snap = RenderSnapshot::default();
        t.snapshot(&mut snap);
        let mut cache = LinkCache::default();
        snap.damage.mark_full();
        cache.update(&snap, &[], true);
        let spans = cache.spans().count();
        let ids: std::collections::HashSet<u32> = cache.spans().map(|s| s.id).collect();
        let mut full = Vec::new();
        for _ in 0..200 {
            let t0 = Instant::now();
            cache.update(&snap, &[], true);
            full.push(t0.elapsed());
        }
        snap.damage.clear();
        snap.damage.mark_row(ROWS as usize / 2);
        let mut one = Vec::new();
        for _ in 0..2000 {
            let t0 = Instant::now();
            cache.update(&snap, &[], true);
            one.push(t0.elapsed());
        }
        let scanned = cache.rows_scanned();
        let (fb, fm) = best_med(full);
        let (ob, om) = best_med(one);
        println!(
            "static {kind:<8} {COLS}x{ROWS}: full {fb:?} (median {fm:?}), one row ({scanned} scanned) {ob:?} (median {om:?}), {} links in {spans} spans",
            ids.len()
        );
    }
}

fn workloads(dir: &str, mib: usize) {
    let now = Instant::now();
    for w in [
        "a_ascii", "b_sgr", "c_cjk", "d_tui", "e_scroll", "f_sgr16", "g_urls", "h_paths",
    ] {
        let data = match w {
            "g_urls" => url_log(mib << 20),
            "h_paths" => path_list(mib << 20),
            _ => std::fs::read(format!("{dir}/{w}.vt")).unwrap(),
        };
        let data = &data[..(mib << 20).min(data.len())];
        let mut t = terminal();
        let mut snap = RenderSnapshot::default();
        let mut cache = LinkCache::default();
        let (mut feed, mut snapt, mut detect) = (Duration::ZERO, Duration::ZERO, Duration::ZERO);
        let mut per = Vec::new();
        let mut scanned = 0usize;
        let chunks: Vec<&[u8]> = if w == "d_tui" {
            frames(data)
        } else {
            data.chunks(64 << 10).collect()
        };
        for chunk in chunks {
            let t0 = Instant::now();
            t.advance(chunk, now);
            let t1 = Instant::now();
            t.snapshot(&mut snap);
            let t2 = Instant::now();
            cache.update(&snap, &[], true);
            let t3 = Instant::now();
            snap.damage.clear();
            feed += t1 - t0;
            snapt += t2 - t1;
            detect += t3 - t2;
            per.push(t3 - t2);
            scanned += cache.rows_scanned();
        }
        let n = per.len();
        let ns_row = detect.as_nanos() as f64 / scanned.max(1) as f64;
        println!(
            "{w:<9} {mib} MiB, {n} snapshots: detect {:.2} ms total ({:.1}% of feed {:.1} ms, snapshot {:.2} ms), per snapshot {}, {:.1} rows/snapshot, {ns_row:.0} ns/row",
            detect.as_secs_f64() * 1e3,
            detect.as_secs_f64() / feed.as_secs_f64() * 100.0,
            feed.as_secs_f64() * 1e3,
            snapt.as_secs_f64() * 1e3,
            pct(per),
            scanned as f64 / n as f64,
        );
    }
}

/// 回看历史时按住滚动：取快照、拷视口下面的行（持锁那段）、更新（放锁以后那段），分开计时。
fn history_scroll() {
    let now = Instant::now();
    let mut t = terminal();
    for chunk in path_list(8 << 20).chunks(64 << 10) {
        t.advance(chunk, now);
    }
    let mut snap = RenderSnapshot::default();
    let mut below = BelowViewport::default();
    let mut cache = LinkCache::default();
    t.scroll_viewport(ViewportScroll::Lines(12_000));
    let (mut hold, mut detect) = (Vec::new(), Vec::new());
    let mut present = 0usize;
    for _ in 0..3_000 {
        t.scroll_viewport(ViewportScroll::Lines(-3));
        let t0 = Instant::now();
        t.snapshot(&mut snap);
        below.refresh(&t, &snap);
        let t1 = Instant::now();
        present += usize::from(!below.rows().is_empty());
        cache.update(&snap, below.rows(), true);
        let t2 = Instant::now();
        snap.damage.clear();
        hold.push(t1 - t0);
        detect.push(t2 - t1);
    }
    println!(
        "history scroll 3 rows/step: snapshot + rows below {}; detect {}; rows below the viewport in {present} of 3000 steps",
        pct(hold),
        pct(detect)
    );
}

/// 悬停着链接时每帧多做的一次查找，和 `Pane::link_at` 一样：先问内核有没有 OSC 8，没有再查缓存。
fn hover_recheck() {
    let now = Instant::now();
    let mut t = terminal();
    t.advance(screen("urls").as_bytes(), now);
    let mut snap = RenderSnapshot::default();
    t.snapshot(&mut snap);
    let mut cache = LinkCache::default();
    snap.damage.mark_full();
    cache.update(&snap, &[], true);
    let core: Box<dyn TerminalCore> = Box::new(t);
    let core = sotty_term::sync::FairMutex::new(core);
    // "see https://…"，第 6 列在网址里
    let point = ViewPoint { row: 0, col: 6 };
    assert!(cache.link_at(&snap, point).is_some());
    let mut per = Vec::new();
    for _ in 0..20_000 {
        let t0 = Instant::now();
        let osc8 = core.lock().hit_test(point).hyperlink;
        let detected = match osc8 {
            Some(_) => None,
            None => cache.link_at(&snap, point),
        };
        std::hint::black_box((osc8, detected));
        per.push(t0.elapsed());
    }
    println!("hover recheck: lock + hit_test + link_at {}", pct(per));
}

/// 滚动的访问日志，大多一行一两个网址（`tail -f` 访问日志）。
fn url_log(bytes: usize) -> Vec<u8> {
    let mut out = String::new();
    let mut i: u64 = 0;
    while out.len() < bytes {
        i += 1;
        let n = i.wrapping_mul(2654435761) % 100000;
        out.push_str(&format!(
            "2026-10-27T09:{:02}:{:02}Z GET https://api.example.com/v1/items/{n}?page={} 200 {} ms",
            (i / 60) % 60,
            i % 60,
            n % 7,
            n % 300
        ));
        if n.is_multiple_of(3) {
            out.push_str(" (see https://docs.example.com/errors#E42).");
        }
        if n.is_multiple_of(5) {
            out.push_str(" 详情：https://例子.测试/路径/页面。");
        }
        out.push_str("\r\n");
    }
    out.into_bytes()
}

/// Claude Code 那样的列表：每行一个图片路径，每 4 行有一条长到折行，每 7 行有一条按框宽硬换行、
/// 下一行缩进两格接着写。
fn path_list(bytes: usize) -> Vec<u8> {
    let mut out = String::new();
    let mut i: u64 = 0;
    while out.len() < bytes {
        i += 1;
        let n = i.wrapping_mul(2654435761) % 100000;
        if i.is_multiple_of(7) {
            out.push_str(&format!(
                "- PNG: /private/tmp/claude-501/-Users-someone-project/{n}/e18\r\n  sk.png\r\n"
            ));
        } else if i.is_multiple_of(4) {
            out.push_str(&format!(
                "  saved {}/shot-{n}.png\r\n",
                "/private/tmp/claude-501/long-directory-name".repeat(5)
            ));
        } else {
            out.push_str(&format!(
                "- PNG: /private/tmp/claude-501/run/{n}/shot.png and ~/Desktop/{n}.jpg\r\n"
            ));
        }
    }
    out.into_bytes()
}

fn frames(data: &[u8]) -> Vec<&[u8]> {
    let esu = b"\x1b[?2026l";
    let mut out = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i + esu.len() <= data.len() {
        if &data[i..i + esu.len()] == esu {
            out.push(&data[start..i + esu.len()]);
            start = i + esu.len();
            i = start;
        } else {
            i += 1;
        }
    }
    if start < data.len() {
        out.push(&data[start..]);
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    statics();
    history_scroll();
    hover_recheck();
    if let Some(dir) = args.get(1) {
        let mib = args.get(2).map_or(16, |s| s.parse().unwrap());
        workloads(dir, mib);
    }
}
