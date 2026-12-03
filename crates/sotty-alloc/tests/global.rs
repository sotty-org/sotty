//! 装成全局分配器以后，平常的容器照常工作：按倍数长过分界线、缩回来、零大小的值（不经过分配器）。

use sotty_alloc::{BIG, BigAlloc};

#[global_allocator]
static ALLOC: BigAlloc = BigAlloc;

#[test]
fn containers_grow_and_shrink_across_the_line() {
    let mut v: Vec<u8> = Vec::new();
    let step: Vec<u8> = (0..=255).collect();
    while v.len() < 3 * BIG {
        v.extend_from_slice(&step);
    }
    assert!(v.iter().enumerate().all(|(i, &b)| b == i as u8));
    v.truncate(1000);
    v.shrink_to_fit();
    assert!(v.iter().enumerate().all(|(i, &b)| b == i as u8));

    let zeros = vec![0u64; BIG];
    assert!(zeros.iter().all(|&x| x == 0));
    let s = "x".repeat(BIG + 1);
    assert_eq!(s.len(), BIG + 1);
}

#[test]
fn zero_sized_values_do_not_allocate() {
    let empty: Vec<u8> = Vec::with_capacity(0);
    assert_eq!(empty.capacity(), 0);
    let units: Vec<()> = Vec::with_capacity(1 << 40);
    assert_eq!(units.capacity(), usize::MAX);
    let b = Box::new(());
    assert_eq!(*b, ());
    let s: Box<[u32]> = Vec::new().into_boxed_slice();
    assert!(s.is_empty());
}

/// 释放的大块马上还给系统：反复分配、写满、释放 64 MiB，常驻内存不随次数增长。
#[cfg(target_os = "macos")]
#[test]
fn freed_big_blocks_leave_the_footprint() {
    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut std::ffi::c_void) -> i32;
    }
    let footprint = || {
        let mut b = [0u64; 64];
        // SAFETY: flavor 2 是 RUSAGE_INFO_V2，结构体不到 512 字节；ri_phys_footprint 是第 10 个 u64。
        let r = unsafe { proc_pid_rusage(std::process::id() as i32, 2, b.as_mut_ptr().cast()) };
        assert_eq!(r, 0);
        b[9]
    };
    let before = footprint();
    for _ in 0..8 {
        let mut v: Vec<u8> = Vec::new();
        while v.len() < 64 << 20 {
            v.extend_from_slice(&[1; 64 << 10]);
        }
        std::hint::black_box(&v);
    }
    let grew = footprint().saturating_sub(before);
    // 系统 malloc 时这里涨 500 MiB 左右（见 `docs/design/sotty-alloc.md`）；别的测试线程同时在分配，留些余量。
    assert!(grew < 64 << 20, "footprint 涨了 {} MiB", grew >> 20);
}
