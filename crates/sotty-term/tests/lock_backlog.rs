//! 上一次持锁剩下的积压（io.rs 的 `pty_read`），下一轮拿锁之前不读 PTY，直接等锁：主线程这时
//! 正拿着锁，先读再 `try_lock` 的话 PTY 线程在主线程持锁的整段时间里空转（sotty-d9 复查发现；
//! Linux 上子进程退出以后那次读还会报 EIO，把积压丢掉）。用 feature `lock-stats` 记下的 lease
//! 记录看：每轮占着 lease 的 CPU 时间。单独一个测试文件（单独的进程），免得别的测试往同一个缓冲里记。
#![cfg(all(unix, feature = "lock-stats"))]

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use sotty_core::TermEvent;
use sotty_term::io::{self, PtyHandler, PtyListener};
use sotty_term::lock_stats;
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

/// 主线程每次拿着锁多久，以及拿几次。
const MAIN_HOLD: Duration = Duration::from_millis(40);
const MAIN_HOLDS: usize = 8;

#[test]
fn backlog_rounds_wait_for_the_lock_without_spinning() {
    let _ = lock_stats::take();
    let _ = lock_stats::take_leases();
    let options = Options {
        // 约 1 MB，比 READ_BUFFER_SIZE（1 MiB）小：主线程卡着的时候全攒在积压里，约 16 轮才解析完。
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
    let (_sender, thread) = {
        let _stall = handler.lock();
        let spawned = io::spawn(pty, handler.clone(), Exit(tx), true).expect("spawn io");
        std::thread::sleep(Duration::from_millis(500));
        spawned
    };
    // 积压开始分轮解析以后，主线程接连拿锁：每轮放锁时主线程在排队，拿到以后多待一会儿，
    // 这段时间 PTY 线程处在"有积压、等锁"的那一轮。
    for _ in 0..MAIN_HOLDS {
        let _frame = handler.lock();
        std::thread::sleep(MAIN_HOLD);
    }
    rx.recv_timeout(Duration::from_secs(30))
        .expect("child exited");
    thread.join().expect("io thread");
    assert_eq!(handler.lock().0, 1_000_000);

    let (leases, dropped) = lock_stats::take_leases();
    assert_eq!(dropped, 0);
    // 第一条是主线程卡着时的那一轮（读满、try_lock 失败、再读，和上游一样会空转），不算。
    let backlog_cpu: Duration = leases.iter().skip(1).map(|h| h.cpu).sum();
    let main_held = MAIN_HOLD * MAIN_HOLDS as u32;
    assert!(
        backlog_cpu < main_held / 4,
        "PTY thread used {backlog_cpu:?} of CPU in {} later lease rounds while the main thread \
         held the lock for {main_held:?}",
        leases.len() - 1
    );
}
