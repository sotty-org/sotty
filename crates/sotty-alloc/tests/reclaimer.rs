//! 起了后台线程以后：大块交给它还，footprint 照样回落；多调几次 `start_reclaimer` 没关系。单独一个测试
//! 二进制，不影响 `global.rs` 里没起后台线程的那些。

use sotty_alloc::{BigAlloc, start_reclaimer};

#[global_allocator]
static ALLOC: BigAlloc = BigAlloc;

#[test]
fn start_is_idempotent() {
    start_reclaimer().unwrap();
    start_reclaimer().unwrap();
}

/// 反复分配、写满、释放 64 MiB，后台线程还完以后 footprint 不随次数增长。
#[cfg(target_os = "macos")]
#[test]
fn freed_big_blocks_leave_the_footprint_in_the_background() {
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
    start_reclaimer().unwrap();
    let before = footprint();
    for _ in 0..8 {
        let mut v: Vec<u8> = Vec::new();
        while v.len() < 64 << 20 {
            v.extend_from_slice(&[1; 64 << 10]);
        }
        std::hint::black_box(&v);
    }
    // 后台线程还得晚一点：等它还完，最多 10 s。
    let t = std::time::Instant::now();
    let mut grew = footprint().saturating_sub(before);
    while grew >= 64 << 20 && t.elapsed() < std::time::Duration::from_secs(10) {
        std::thread::sleep(std::time::Duration::from_millis(10));
        grew = footprint().saturating_sub(before);
    }
    assert!(grew < 64 << 20, "footprint 涨了 {} MiB", grew >> 20);
}

/// `fork` 出来的子进程里没有后台线程：大块当场还，不放进没人取的环（环的锁也可能停在被父进程别的线程
/// 拿着的状态）。子进程里只做 mmap、munmap、msync，不碰别的锁。
#[cfg(unix)]
#[test]
fn a_forked_child_unmaps_on_the_spot() {
    use std::alloc::{GlobalAlloc, Layout};
    start_reclaimer().unwrap();
    let l = Layout::from_size_align(sotty_alloc::RECLAIM_AT, 8).unwrap();
    // SAFETY: fork 以后子进程只调 async-signal-safe 的系统调用和自己的分配器（大块只走 mmap、munmap），
    // 然后 _exit。
    unsafe {
        let pid = libc::fork();
        assert!(pid >= 0);
        if pid == 0 {
            let p = ALLOC.alloc(l);
            ALLOC.dealloc(p, l);
            let gone = libc::msync(p.cast(), l.size(), libc::MS_ASYNC) != 0;
            libc::_exit(if gone { 0 } else { 1 });
        }
        let mut status = 0;
        assert_eq!(libc::waitpid(pid, &mut status, 0), pid);
        assert!(libc::WIFEXITED(status));
        assert_eq!(libc::WEXITSTATUS(status), 0, "子进程里没有当场还");
    }
}
