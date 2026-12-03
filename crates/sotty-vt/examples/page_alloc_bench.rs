//! sotty-vt.md §9 第 9 项（大屏幕的 scrollback 字节预算）用的两组测量，结果见 sotty-vt-reflow.md §6.5。
//!
//! 不给参数时跑微基准，只用标准库，按 PageList 的节奏模拟：每轮分配一页、整页写满，留下的行缩到
//! 实际大小后放进 scrollback，超过 10 MiB 就丢掉最老的；和页池的做法（清空后复用，不缩）对照。
//! 看两笔代价：
//!
//! - 缩小：格子数组 realloc 到留下的行数，是不是原地完成（指针不变）、要多久。`Page::shrink_to_rows`
//!   靠的就是这个；
//! - 分配：缩过的页容量不再是标准容量，修剪下来以后，要新开的最后一页从池里拿不到它，只能新分配，
//!   第一次写满时有缺页。M1 试过页离开末尾就缩，e_scroll 掉了三分之一（sotty-vt.md 附：M1 结果），
//!   所以现在只缩 resize 留下的页，换页时改成把历史行拷进大小正好的页（`PageList::split_tail`）。
//!
//! 每个操作单独计时，报中位数、p99 和最大值。
//!
//! 给了 vt-bench 的数据文件时，整体跑一遍：sotty-vt 的 Terminal（20 MB scrollback，和 vt-bench
//! 一样）按 64 KiB 一块喂进去，每种尺寸跑 5 次，报 MB/s 的中位数和留下的 scrollback 行数。
//! PAB_SIZE=400x120 只跑一种尺寸。
//!
//!   cargo run --release -p sotty-vt --example page_alloc_bench [数据文件……]

use std::collections::VecDeque;
use std::hint::black_box;
use std::time::{Duration, Instant};

use sotty_core::{GridSize, Identity, Palette, TermConfig, TerminalCore};
use sotty_vt::Terminal;

const BUDGET: usize = 10 << 20;
const ROUNDS: usize = 2000;

/// 和 `page_cap` 相同。
fn page_cap(cols: usize, rows: usize) -> usize {
    (60_000 / cols).max(rows * 2 + 8)
}

struct Stats(Vec<Duration>);

impl Stats {
    fn show(&mut self, name: &str) {
        self.0.sort_unstable();
        let n = self.0.len();
        println!(
            "    {name:<22} 中位数 {:>9.2?}  p99 {:>9.2?}  最大 {:>9.2?}",
            self.0[n / 2],
            self.0[n * 99 / 100],
            self.0[n - 1]
        );
    }
}

/// 像终端写满一页那样把每个格子写一遍。
/// 和 sotty-vt 的 `Cell` 一样是包着 u64 的结构体。`vec![C(0); n]` 逐个写，不走 calloc（标准库只对
/// 整数这类类型做全零分配的特化），和 `Page::new` 的 `vec![Cell::BLANK; n]` 一样。
#[derive(Clone, Copy)]
struct C(u64);

fn fill(cells: &mut [C], round: usize) {
    for (i, c) in cells.iter_mut().enumerate() {
        *c = C((i + round) as u64 | 1);
    }
}

fn shrink_scheme(cols: usize, rows: usize) {
    let cap = page_cap(cols, rows);
    let kept = cap - (rows - 1);
    let (mut alloc, mut write, mut shrink) = (Vec::new(), Vec::new(), Vec::new());
    let mut in_place = 0;
    let mut history: VecDeque<Box<[C]>> = VecDeque::new();
    let mut bytes = 0;
    for round in 0..ROUNDS {
        let t = Instant::now();
        let mut page = vec![C(0); cap * cols].into_boxed_slice();
        alloc.push(t.elapsed());
        let t = Instant::now();
        fill(&mut page, round);
        write.push(t.elapsed());
        let t = Instant::now();
        let before = page.as_ptr();
        let mut v = page.into_vec();
        v.truncate(kept * cols);
        let page = v.into_boxed_slice();
        shrink.push(t.elapsed());
        in_place += usize::from(page.as_ptr() == before);
        bytes += page.len() * 8;
        history.push_back(page);
        while bytes > BUDGET {
            bytes -= history.pop_front().unwrap().len() * 8;
        }
    }
    // 读一下格子，免得写入被优化掉。
    black_box(history.iter().map(|p| p[0].0).sum::<u64>());
    println!(
        "  缩小（新分配 {:.0} KB，缩到 {:.0} KB，原地 {in_place}/{ROUNDS}）",
        (cap * cols * 8) as f64 / 1024.0,
        (kept * cols * 8) as f64 / 1024.0
    );
    Stats(alloc).show("分配");
    Stats(write).show("写满一页");
    Stats(shrink).show("缩小");
}

fn pool_scheme(cols: usize, rows: usize) {
    let cap = page_cap(cols, rows);
    let (mut alloc, mut write) = (Vec::new(), Vec::new());
    let mut history: VecDeque<Box<[C]>> = VecDeque::new();
    let mut pool: Vec<Box<[C]>> = Vec::new();
    let mut bytes = 0;
    for round in 0..ROUNDS {
        let t = Instant::now();
        let mut page = match pool.pop() {
            Some(mut p) => {
                p.fill(C(0));
                p
            }
            None => vec![C(0); cap * cols].into_boxed_slice(),
        };
        alloc.push(t.elapsed());
        let t = Instant::now();
        fill(&mut page, round);
        write.push(t.elapsed());
        bytes += page.len() * 8;
        history.push_back(page);
        while bytes > BUDGET {
            let old = history.pop_front().unwrap();
            bytes -= old.len() * 8;
            if pool.len() < 2 {
                pool.push(old);
            }
        }
    }
    // 读一下格子，免得写入被优化掉。
    black_box(history.iter().map(|p| p[0].0).sum::<u64>());
    println!("  现在（pool 复用，清空后再写）");
    Stats(alloc).show("取页（含清空）");
    Stats(write).show("写满一页");
}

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

fn feed_file(path: &str) {
    let data = std::fs::read(path).expect("读数据文件");
    // PAB_SIZE=400x120 只跑这一个尺寸（采样剖析时用）。
    let only = std::env::var("PAB_SIZE").ok();
    for (cols, rows) in [
        (400u16, 120u16),
        (250, 111),
        (250, 81),
        (200, 50),
        (120, 40),
        (80, 24),
    ] {
        if only
            .as_ref()
            .is_some_and(|s| *s != format!("{cols}x{rows}"))
        {
            continue;
        }
        let (mut runs, mut kept) = (Vec::new(), 0);
        for _ in 0..5 {
            let mut t = terminal(cols, rows);
            let now = Instant::now();
            let start = Instant::now();
            for chunk in data.chunks(64 * 1024) {
                t.advance(chunk, now);
            }
            runs.push(start.elapsed());
            kept = t.history();
            black_box(&t);
        }
        runs.sort_unstable();
        let mb = |d: Duration| data.len() as f64 / 1e6 / d.as_secs_f64();
        println!(
            "  {path:>12} {cols}×{rows}：中位数 {:.0} MB/s（{:.0}–{:.0}），留下 {kept} 行 scrollback",
            mb(runs[2]),
            mb(runs[4]),
            mb(runs[0])
        );
    }
}

fn main() {
    let files: Vec<String> = std::env::args().skip(1).collect();
    if !files.is_empty() {
        for f in &files {
            feed_file(f);
        }
        return;
    }
    for (cols, rows) in [(200, 50), (400, 120), (600, 200)] {
        println!("{cols}×{rows}，每页 {} 行：", page_cap(cols, rows));
        shrink_scheme(cols, rows);
        pool_scheme(cols, rows);
    }
}
