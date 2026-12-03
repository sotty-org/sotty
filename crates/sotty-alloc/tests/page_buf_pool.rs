//! macOS：放进池子的格子数组不算 footprint；从池子里拿出来是全 0，写过以后重新算进去；缩小时尾部当场
//! 不算；`recycling` 里释放的留着最多 `SPARE_LIMIT`、结束时才不算，多了的当场不算；复用时用不到的尾部
//! 当场不算。footprint 是 `proc_pid_rusage` 的 `ri_phys_footprint`，和 `task_info` 的 `TASK_VM_INFO`、
//! 活动监视器的"内存"是同一个数。
//!
//! 单独一个测试二进制：footprint 是进程级的，别的测试线程会干扰。
//!
//! 余量只有 256 KiB（实测多出来的是 16–33 KB，几次跑都一样）：每块少标一页，64 块就多 1 MiB，要测得出来。

#[cfg(target_os = "macos")]
#[test]
fn pooled_pages_leave_the_footprint() {
    use sotty_alloc::{PageBuf, SPARE_LIMIT, page_buf_stats};

    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut std::ffi::c_void) -> i32;
    }
    let footprint = || {
        let mut b = [0u64; 64];
        // SAFETY: flavor 2 是 RUSAGE_INFO_V2，结构体不到 512 字节；ri_phys_footprint 是第 10 个 u64。
        let r = unsafe { proc_pid_rusage(std::process::id() as i32, 2, b.as_mut_ptr().cast()) };
        assert_eq!(r, 0);
        b[9] as usize
    };
    let mib = |n: usize| n as f64 / (1 << 20) as f64;
    // 64 块终端页大小的数组，约 30 MiB，在池子的上限以内。
    let (n, len) = (64, 60_000);
    let size = n * len * size_of::<u64>();
    let slack = 256 << 10;
    // 取页大小用的这块一直留着（没写过，不算 footprint）：放进池子的话，下面"全部从池子里拿"就不成立了。
    let probe = PageBuf::<u8>::zeroed(1);
    let page = probe.used_bytes();
    // `bytes` 字节按页取整。
    let round = |bytes: usize| bytes.div_ceil(page) * page;
    let base = footprint();

    let mut bufs: Vec<PageBuf<u64>> = (0..n).map(|_| PageBuf::zeroed(len)).collect();
    for b in &mut bufs {
        b.fill(1);
    }
    let full = footprint();
    assert!(
        full >= base + size * 9 / 10,
        "写满以后只涨了 {:.1} MiB",
        mib(full - base)
    );

    drop(bufs);
    assert!(page_buf_stats().pooled >= size);
    let pooled = footprint();
    assert!(
        pooled <= base + slack,
        "放进池子以后 footprint 还多 {:.1} MiB",
        mib(pooled.saturating_sub(base))
    );

    let mut bufs: Vec<PageBuf<u64>> = (0..n).map(|_| PageBuf::zeroed(len)).collect();
    assert_eq!(page_buf_stats().pooled, 0, "没有全部从池子里拿");
    assert!(
        bufs.iter().all(|b| b.iter().all(|&x| x == 0)),
        "拿出来的不是 0"
    );
    for b in &mut bufs {
        b.fill(2);
    }
    let again = footprint();
    assert!(
        again >= base + size * 9 / 10,
        "拿回来写满以后只涨了 {:.1} MiB",
        mib(again - base)
    );

    for b in &mut bufs {
        b.truncate(len / 10);
    }
    let cut = footprint();
    assert!(
        cut <= base + n * round(len / 10 * size_of::<u64>()) + slack,
        "缩到十分之一以后 footprint 还多 {:.1} MiB",
        mib(cut.saturating_sub(base))
    );
    drop(bufs);

    let mut bufs: Vec<PageBuf<u64>> = (0..n).map(|_| PageBuf::zeroed(len)).collect();
    for b in &mut bufs {
        b.fill(3);
    }
    // 30 MiB 里留着不标的只有 SPARE_LIMIT，其余当场放进池子。
    sotty_alloc::recycling(|| {
        drop(bufs);
        let inside = footprint();
        assert!(
            inside >= base + SPARE_LIMIT * 9 / 10,
            "recycling 里释放的提前标了"
        );
        assert!(
            inside <= base + SPARE_LIMIT + slack,
            "recycling 里留着的超过上限：footprint 多 {:.1} MiB",
            mib(inside.saturating_sub(base))
        );
    });
    let after = footprint();
    assert!(
        after <= base + slack,
        "recycling 结束以后 footprint 还多 {:.1} MiB",
        mib(after.saturating_sub(base))
    );

    // recycling 里小的拿了大的：用不到的尾部当场不算，之后放进池子也不算。每块都比要的大一倍，尾部少标
    // 一页的话 64 块多 1 MiB。
    let mut big: Vec<PageBuf<u64>> = (0..n).map(|_| PageBuf::zeroed(2 * len)).collect();
    for b in &mut big {
        b.fill(4);
    }
    sotty_alloc::recycling(|| {
        let ptrs: Vec<*const u64> = big.iter().map(|b| b.as_ptr()).collect();
        drop(big);
        // 留着的是上限以内的那几块，其余的进了池子。
        let kept = page_buf_stats().spare / round(2 * len * size_of::<u64>());
        assert!(kept > 0, "一块也没留");
        let recycled = page_buf_stats().recycled;
        let mut small: Vec<PageBuf<u64>> = (0..n).map(|_| PageBuf::zeroed(len)).collect();
        assert_eq!(
            page_buf_stats().recycled,
            recycled + kept,
            "留着的没有全部复用"
        );
        let mine = small.iter().filter(|b| ptrs.contains(&b.as_ptr())).count();
        assert!(mine >= kept, "拿的不是刚释放的那些");
        for b in &mut small {
            b.fill(5);
        }
        let inside = footprint();
        assert!(
            inside <= base + n * round(len * size_of::<u64>()) + slack,
            "复用了大的以后 footprint 还多 {:.1} MiB",
            mib(inside.saturating_sub(base))
        );
    });
    let reused = footprint();
    assert!(
        reused <= base + slack,
        "放回池子以后 footprint 还多 {:.1} MiB",
        mib(reused.saturating_sub(base))
    );
}
