//! feature `lock-stats`：真实 PTY 线程每次持有内核锁都留下记录，字节数加起来就是子进程的
//! 全部输出。单独一个测试文件（单独的进程），免得别的测试的 PTY 线程往同一个缓冲里记。
#![cfg(all(unix, feature = "lock-stats"))]

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use sotty_core::TermEvent;
use sotty_term::io::{self, PtyHandler, PtyListener};
use sotty_term::lock_stats::{self, Summary};
use sotty_term::pty::{self, Options, PtySize, Shell};
use sotty_term::sync::FairMutex;

#[derive(Default)]
struct Count(usize);

impl PtyHandler for Count {
    fn advance(&mut self, bytes: &[u8], _now: Instant) {
        self.0 += bytes.len();
    }
    fn take_replies(&mut self, _out: &mut Vec<u8>) {}
    fn drain_events(&mut self, _out: &mut Vec<TermEvent>) {}
    fn tick(&mut self, _now: Instant) -> Option<Instant> {
        None
    }
    fn on_child_exit(&mut self) {}
}

struct Exit(mpsc::Sender<()>);

impl PtyListener for Exit {
    fn wakeup(&self) {}
    fn events(&self, _events: Vec<TermEvent>) {}
    fn child_exit(&self, _status: Option<std::process::ExitStatus>) {
        let _ = self.0.send(());
    }
}

/// 跑一个输出约 1 MB 的子进程直到退出，返回 handler 解析的字节数。
fn run_child() -> usize {
    let options = Options {
        // 约 1 MB 输出，跨好几次 64 KB 一块的持锁。
        shell: Some(Shell::new(
            "/bin/sh".into(),
            vec!["-c".into(), "head -c 1000000 /dev/zero | tr '\\0' x".into()],
        )),
        drain_on_exit: true,
        ..Default::default()
    };
    let size = PtySize {
        num_lines: 24,
        num_cols: 80,
        cell_width: 8,
        cell_height: 16,
    };
    let pty = pty::new(&options, size).expect("spawn pty");
    let handler = Arc::new(FairMutex::new(Count::default()));
    let (tx, rx) = mpsc::channel();
    let (_sender, thread) = io::spawn(pty, handler.clone(), Exit(tx), true).expect("spawn io");
    rx.recv_timeout(Duration::from_secs(30))
        .expect("child exited");
    thread.join().expect("io thread");
    handler.lock().0
}

/// 两种 lease 写在一个测试里：记录和开关都是进程级的，并行跑的测试会互相串。
#[test]
fn every_hold_is_recorded_with_its_bytes() {
    let _ = lock_stats::take();
    let _ = lock_stats::take_leases();
    let parsed = run_child();
    let (holds, dropped) = lock_stats::take();
    assert_eq!(dropped, 0);
    assert!(holds.len() > 1, "{} holds", holds.len());
    assert_eq!(holds.iter().map(|h| h.bytes).sum::<usize>(), parsed);
    assert!(
        holds
            .iter()
            .all(|h| h.cpu <= h.wall + Duration::from_millis(1))
    );
    let summary = Summary::of(&holds).unwrap();
    assert!(summary.bytes_max <= 0x10_0000, "{summary}");
    println!("data: {summary}");

    // 默认每次读、解析循环都占 lease，包括什么也没读到的那次（最后读到 EOF）。
    let (leases, dropped) = lock_stats::take_leases();
    assert_eq!(dropped, 0);
    assert_eq!(leases.iter().map(|h| h.bytes).sum::<usize>(), parsed);
    assert!(leases.len() > holds.len(), "{} leases", leases.len());
    assert!(leases.iter().any(|h| h.bytes == 0));
    println!("lease: {}", Summary::of(&leases).unwrap());

    // narrow：只在要拿数据锁时占 lease，一次 lease 对一次持锁，没有空的。
    lock_stats::set_narrow_lease(true);
    let parsed = run_child();
    lock_stats::set_narrow_lease(false);
    let (holds, _) = lock_stats::take();
    let (leases, _) = lock_stats::take_leases();
    assert_eq!(holds.iter().map(|h| h.bytes).sum::<usize>(), parsed);
    assert_eq!(leases.iter().map(|h| h.bytes).sum::<usize>(), parsed);
    assert_eq!(leases.len(), holds.len());
    assert!(leases.iter().all(|h| h.bytes > 0));
    println!("narrow lease: {}", Summary::of(&leases).unwrap());
}
