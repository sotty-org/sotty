//! 内存回归测试的 L1：内核账目（`docs/design/sotty-vt-memsoak.md` §3）。照宿主的用法把合成的
//! agent 会话输出灌进内核，scrollback 满了以后，`memory_stats` 的账不能一直涨。

use std::time::{Duration, Instant};

use sotty_core::{
    GridSize, Identity, Palette, RenderSnapshot, TermConfig, TermEvent, TerminalCore,
};
use sotty_vt::{MemoryStats, Terminal};
use sotty_vt_difftest::agent_load::{AgentLoad, Rates};

const COLS: u16 = 120;
const ROWS: u16 = 40;

fn size(cols: u16) -> GridSize {
    GridSize {
        cols,
        rows: ROWS,
        cell_width_px: 8,
        cell_height_px: 16,
    }
}

fn terminal(scrollback_bytes: usize) -> Terminal {
    Terminal::new(TermConfig {
        size: size(COLS),
        scrollback_bytes,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(1),
    })
}

/// 灌 `rounds` 倍 scrollback 的输出，每 100 次 tick（10 秒）记一次账。另外返回每次 ED 3 之后马上记的账。
fn soak(scrollback_bytes: usize, rounds: usize, seed: u64) -> (Vec<MemoryStats>, Vec<MemoryStats>) {
    let mut term = terminal(scrollback_bytes);
    // 比默认的节奏重得多：每次 tick 一帧、每帧都带静态内容，好在几秒里灌满 scrollback；超链接段落
    // 调到 25%，让超链接表回收几轮。
    let rates = Rates {
        frames_per_sec: 10.0,
        content_percent: 100,
        content_bytes: 1500,
        burst_permille: 0,
        link_percent: 25,
    };
    let mut load = AgentLoad::new(seed, COLS, rates);
    let mut snap = RenderSnapshot::default();
    let (mut replies, mut events) = (Vec::new(), Vec::<TermEvent>::new());
    let mut now = Instant::now();
    let mut fed = 0;
    let mut samples = Vec::new();
    let mut erased = Vec::new();
    let mut tick = 0u64;
    while fed < rounds * scrollback_bytes {
        tick += 1;
        now += Duration::from_millis(100);
        let bytes = load.tick();
        fed += bytes.len();
        term.advance(bytes, now);
        // 宿主每块 advance 以后都取走应答和事件，渲染端每帧取一次快照。
        term.take_replies(&mut replies);
        term.drain_events(&mut events);
        replies.clear();
        events.clear();
        term.snapshot(&mut snap);
        // 记账放在 resize 之前：SOTTY_VT_COMPRESS_ALL 下 resize 把页全解开，下次 advance 才压回去，紧跟着
        // resize 记的是没压的峰值，哪一半落到更宽的尺寸，哪一半的最大值就大，比不出是不是一直在涨。
        if tick.is_multiple_of(100) {
            samples.push(term.memory_stats());
        }
        // 偶尔拖窗口、⌘K、ED 3（按 tick 号，确定性）。
        if tick.is_multiple_of(2000) {
            let cols = 80 + (tick / 2000 * 37 % 121) as u16;
            term.resize(size(cols));
            load.set_cols(cols);
        }
        if tick.is_multiple_of(7001) {
            term.clear_to_start();
            load.forget_status();
        }
        if tick.is_multiple_of(11003) {
            term.advance(b"\x1b[3J", now);
            erased.push(term.memory_stats());
        }
        if tick.is_multiple_of(1000) {
            term.check_invariants(false);
        }
    }
    (samples, erased)
}

/// 账目的上限：各个尺寸实测的峰值加 15–25% 的余量，超了就是回归（实测值写在各个测试上）。超链接表
/// 是锯齿形：至少长到 4096 项、之后长到存活数的 2 倍才回收，峰值算在上限里。
struct Limits {
    total: usize,
    links: usize,
    /// 页以外的杂项（状态记录、标题栈、应答和事件的缓冲）。
    other: usize,
}

/// ED 3 之后马上记的账：历史页要还掉，只剩活动区的页和 pool。实测两个尺寸都是 1.47 MB（活动区
/// 2 页、pool 1 页）。超链接表要等下次回收，不算在里面。
const AFTER_ED3: usize = 2 << 20;

/// 前三分之一当预热（scrollback 灌满、超链接表回收过），剩下的分成前后两半：每个样本都在上限以内，
/// 后半的最大值不比前半的大出十六分之一（一直涨的话后半会大出一截；比峰值不比均值，超链接表的锯齿
/// 在两半里都有）。另外查 ED 3 之后的账。
fn check(name: &str, limits: Limits, (samples, erased): (Vec<MemoryStats>, Vec<MemoryStats>)) {
    assert!(!erased.is_empty(), "{name}：没有走到 ED 3");
    eprintln!(
        "{name}：{} 次 ED 3，之后格子加 pool 最多 {}",
        erased.len(),
        erased.iter().map(|s| s.cells + s.pool).max().unwrap_or(0)
    );
    for s in &erased {
        assert!(
            s.cells + s.pool <= AFTER_ED3,
            "{name}：ED 3 之后历史页没还掉：{s:?}"
        );
    }
    let samples = &samples[..];
    let n = samples.len();
    let (warm, mid) = (n / 3, n / 3 + (n - n / 3) / 2);
    report(name, samples);
    report("  前半", &samples[warm..mid]);
    report("  后半", &samples[mid..]);
    for (i, s) in samples.iter().enumerate() {
        assert!(
            s.total() <= limits.total && s.links <= limits.links && s.other <= limits.other,
            "{name}：第 {i} 个样本超了上限：{s:?}"
        );
    }
    let max = |r: &[MemoryStats]| r.iter().map(MemoryStats::total).max().unwrap_or(0);
    let (first, second) = (max(&samples[warm..mid]), max(&samples[mid..]));
    assert!(
        second <= first + first / 16,
        "{name}：后半最大 {second}，前半最大 {first}，一直在涨"
    );
}

fn report(name: &str, samples: &[MemoryStats]) {
    let max = |f: fn(&MemoryStats) -> usize| samples.iter().map(f).max().unwrap_or(0);
    eprintln!(
        "{name}：{} 个样本，最大 total {} pages {} pool_pages {} cells {} side {} styles {} pool {} links {} images {} other {}",
        samples.len(),
        max(MemoryStats::total),
        max(|s| s.pages),
        max(|s| s.pool_pages),
        max(|s| s.cells),
        max(|s| s.side),
        max(|s| s.styles),
        max(|s| s.pool),
        max(|s| s.links),
        max(|s| s.images),
        max(|s| s.other),
    );
}

/// debug 构建约 5 秒。实测峰值：total 3.32 MB，links 0.77 MB，other 5 KB。
#[test]
fn agent_session_1mib() {
    let limits = Limits {
        total: 4 << 20,
        links: 1 << 20,
        other: 64 << 10,
    };
    check("1 MiB", limits, soak(1 << 20, 35, 1));
}

/// debug 构建太慢，手动跑：`cargo test --release -p sotty-vt-difftest --test memsoak -- --ignored`。
/// release 约 4 秒。实测峰值：total 13.0 MB，links 0.79 MB，other 12 KB。
#[test]
#[ignore]
fn agent_session_10mib() {
    let limits = Limits {
        total: 15 << 20,
        links: 1 << 20,
        other: 64 << 10,
    };
    check("10 MiB", limits, soak(10 << 20, 30, 2));
}
