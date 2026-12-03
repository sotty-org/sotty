//! 滚动缓冲搜索每次持锁多久：把整个屏幕交给 `find`，由它按工作量预算停下、返回接着扫的行，量每次
//! 调用的耗时和扫完整个 scrollback 的总耗时。目标是每次不超过 5 ms（见 `docs/design/sotty-vt-search.md`
//! §4）。最坏的是每格都是多码点的簇、不区分大小写、非 ASCII、匹配很密。`SOTTY_SEARCH_CHUNK` 设成行数
//! 时，调用方另外再按这么多行切块。
//!
//!   cargo run --release -p sotty-vt --example search_bench

use std::hint::black_box;
use std::time::{Duration, Instant};

use sotty_core::{FindOutcome, GridSize, Identity, Palette, SearchQuery, TermConfig, TerminalCore};
use sotty_vt::Terminal;

const COLS: u16 = 300;
const ROWS: u16 = 50;
/// scrollback 里的行数。
const LINES: usize = 20_000;

fn terminal() -> Terminal {
    Terminal::new(TermConfig {
        size: GridSize {
            cols: COLS,
            rows: ROWS,
            cell_width_px: 8,
            cell_height_px: 16,
        },
        scrollback_bytes: 1 << 30,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(1),
    })
}

fn stats(name: &str, mut v: Vec<Duration>, total: Duration, found: usize) {
    v.sort();
    let pct = |p: f64| v[((v.len() as f64 - 1.0) * p) as usize];
    println!(
        "{name:<40} 每次 p50 {:>9.2?}  p99 {:>9.2?}  max {:>9.2?}  {} 次共 {:>9.2?}  {found} 个匹配",
        pct(0.5),
        pct(0.99),
        v[v.len() - 1],
        v.len(),
        total,
    );
}

/// 按 `chunk` 行一块扫完整个屏幕（每次调用的匹配数上限 `max`），重复 `reps` 遍。
fn run(t: &Terminal, name: &str, q: &SearchQuery<'_>, chunk: u64, max: usize, reps: usize) {
    let s = t.search_space(q).unwrap();
    let mut times = Vec::new();
    let mut out = Vec::new();
    let start = Instant::now();
    for _ in 0..reps {
        out.clear();
        let mut row = s.first;
        while row < s.end {
            let stop = row.saturating_add(chunk).min(s.end);
            let at = Instant::now();
            let r = t.find(q, s.layout, row..stop, max, &mut out);
            times.push(at.elapsed());
            row = match black_box(r) {
                FindOutcome::Done { next: Some(n) } => n,
                FindOutcome::Done { next: None } => stop,
                FindOutcome::Stale => unreachable!(),
            };
        }
    }
    stats(name, times, start.elapsed() / reps as u32, out.len());
}

fn main() {
    let chunk: u64 = std::env::var("SOTTY_SEARCH_CHUNK")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(u64::MAX);
    let now = Instant::now();
    let fill = |cell: &str| {
        let mut t = terminal();
        let line = cell.repeat(COLS as usize / cell_width(cell));
        let mut input = String::from("\x1b[?2027h");
        for _ in 0..LINES {
            input.push_str(&line);
            input.push_str("\r\n");
        }
        t.advance(input.as_bytes(), now);
        t
    };
    println!("{COLS}x{ROWS}，scrollback {LINES} 行，调用方切块 {chunk} 行");

    // 普通的日志：ASCII，匹配稀疏。
    let mut t = terminal();
    let mut input = String::new();
    for i in 0..LINES {
        let line = format!(
            "{i:>8} INFO request handled in {}ms path=/api/v1/items/{i}",
            i % 97
        );
        input.push_str(&line);
        input.push_str(&" ".repeat(COLS as usize - line.len().min(COLS as usize)));
        input.push_str("\r\n");
    }
    t.advance(input.as_bytes(), now);
    run(
        &t,
        "ASCII 日志，\"error\" 不分大小写",
        &SearchQuery::new("error", false),
        chunk,
        256,
        5,
    );
    run(
        &t,
        "ASCII 日志，\"items/1\" 分大小写",
        &SearchQuery::new("items/1", true),
        chunk,
        256,
        5,
    );

    // 最坏：每格都是两个码点的簇，非 ASCII 大写，不分大小写，每格都匹配。
    let t = fill("É\u{301}");
    let q = SearchQuery::new("é\u{301}", false);
    run(
        &t,
        "每格多码点簇、每格都匹配、不限匹配数",
        &q,
        chunk,
        usize::MAX,
        3,
    );
    run(&t, "同上，每次最多 256 个匹配", &q, chunk, 256, 1);
    let q = SearchQuery::new("x", false);
    run(&t, "每格多码点簇、没有匹配", &q, chunk, 256, 3);

    // 宽字符。
    let t = fill("中");
    run(
        &t,
        "每格宽字符、每格都匹配、不限匹配数",
        &SearchQuery::new("中", false),
        chunk,
        usize::MAX,
        3,
    );

    // 一整条折了 LINES 行的长行（压缩过的 JSON 之类）。
    let mut t = terminal();
    let word: String = (0..COLS as usize * LINES)
        .map(|i| (b'a' + (i % 26) as u8) as char)
        .collect();
    t.advance(word.as_bytes(), now);
    run(
        &t,
        "一条折成很多行的长行，\"xyzab\"",
        &SearchQuery::new("XYZAB", false),
        chunk,
        256,
        5,
    );
}

fn cell_width(cell: &str) -> usize {
    if cell == "中" { 2 } else { 1 }
}
