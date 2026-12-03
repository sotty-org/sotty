//! 重排时新页的格子数组复用刚释放的旧页的（sotty-alloc 的 `PageBuf` 池子，macOS）。新映射的页第一次写
//! 要缺页、由内核清零，每页都新映射的话，缺页次数和页数成正比。
//!
//! 单独一个测试二进制：缺页次数是进程级的，别的测试线程会干扰。

#![cfg(target_os = "macos")]

use std::time::{Duration, Instant};

use sotty_core::{GridSize, Identity, Palette, TermConfig, TerminalCore};
use sotty_vt::Terminal;

fn size(cols: u16) -> GridSize {
    GridSize {
        cols,
        rows: 24,
        cell_width_px: 8,
        cell_height_px: 16,
    }
}

/// 进程到现在的缺页次数（不用读盘的那种）。
fn faults() -> usize {
    // SAFETY: getrusage 只写传进去的结构体。
    let mut u: libc::rusage = unsafe { std::mem::zeroed() };
    assert_eq!(unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) }, 0);
    u.ru_minflt as usize
}

#[test]
fn reflow_reuses_the_pages_it_frees() {
    // 全压模式（开 invariants、设 SOTTY_VT_COMPRESS_ALL）下历史页都压着，不占格子数组，重排时几乎没有
    // 刚释放的可以直接复用（实测 0 次），这个模式下测的东西不成立。
    if cfg!(feature = "invariants") && std::env::var_os("SOTTY_VT_COMPRESS_ALL").is_some() {
        eprintln!("全压模式下跳过");
        return;
    }
    let limit = 10 << 20;
    let mut t = Terminal::new(TermConfig {
        size: size(80),
        scrollback_bytes: limit,
        palette: Palette::xterm(),
        identity: Identity {
            name: "Sotty".into(),
            version: "0.1.0".into(),
        },
        clipboard: Default::default(),
        sync_timeout: Duration::from_secs(3600),
    });
    // 写到上限的好几倍，scrollback 是满的，每页都写过。
    let line = b"0123456789 abcdefghij 0123456789 abcdefghij\r\n";
    let input = line.repeat(4 * limit / (80 * 8));
    t.advance(&input, Instant::now());
    drop(input);
    let pages = t.memory_stats().pages;
    // SAFETY: sysconf 没有前置条件。
    let vm_page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) } as usize;
    // 一页终端约 60000 格 × 8 字节。
    let fresh = pages * 60_000 * 8 / vm_page;
    let before = faults();
    let recycled = sotty_alloc::page_buf_stats().recycled;
    t.resize(size(79));
    let n = faults() - before;
    assert!(
        n * 4 < fresh,
        "{pages} 页重排了一遍，缺页 {n} 次；每页都新映射的话约 {fresh} 次"
    );
    // 池子也能复用，但每次进出都要 madvise；同一次 resize 里释放的应该直接给后面的页。
    let recycled = sotty_alloc::page_buf_stats().recycled - recycled;
    eprintln!("{pages} 页，直接复用 {recycled} 次");
    assert!(
        recycled * 2 > pages,
        "{pages} 页重排了一遍，只有 {recycled} 次直接复用了同一次 resize 里释放的"
    );
}
