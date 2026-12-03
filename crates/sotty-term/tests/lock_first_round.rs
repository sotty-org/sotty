//! 主线程拿着锁时，PTY 线程这一轮读完了 PTY 里的数据（io.rs 的 `pty_read`，手上的不到
//! `READ_BUFFER_SIZE`）：`try_lock` 失败以后直接等锁，不回去再读。回去再读的话 PTY 已经空了，
//! 读不到、再 `try_lock`，在主线程持锁的整段时间里空转（sotty-render.md §9.2）。积压那几轮由
//! lock_backlog.rs 守着。用 feature `lock-stats` 记下的 lease 记录看占着 lease 的 CPU 时间；单独
//! 一个测试文件（单独的进程），免得别的测试往同一个缓冲里记。
#![cfg(all(unix, feature = "lock-stats"))]

use std::sync::Arc;
use std::time::{Duration, Instant};

use sotty_core::TermEvent;
use sotty_term::io::{self, PtyHandler, PtyListener, PtyMsg};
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

struct Quiet;

impl PtyListener for Quiet {
    fn wakeup(&self) {}
    fn events(&self, _events: Vec<TermEvent>) {}
    fn child_exit(&self, _status: Option<std::process::ExitStatus>) {}
}

/// 主线程一开始拿着锁多久。
const MAIN_HOLD: Duration = Duration::from_millis(500);

#[test]
fn a_drained_round_waits_for_the_lock_without_spinning() {
    let _ = lock_stats::take();
    let _ = lock_stats::take_leases();
    let options = Options {
        // 100 KB，远小于 READ_BUFFER_SIZE（1 MiB）：一下就读完，之后 PTY 是空的，攒不满，
        // 不会因为满了而强制加锁。写完不退出，像开着的 agent TUI：macOS 上这时读到的是
        // WouldBlock。子进程一退出就读到 0（EOF），那条路径也会等锁，就测不出 WouldBlock 那条了。
        shell: Some(Shell::new(
            "/bin/sh".into(),
            vec![
                "-c".into(),
                "head -c 100000 /dev/zero | tr '\\0' x; exec sleep 30".into(),
            ],
        )),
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
    let (sender, thread) = {
        let _stall = handler.lock();
        let spawned = io::spawn(pty, handler.clone(), Quiet, true).expect("spawn io");
        std::thread::sleep(MAIN_HOLD);
        spawned
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    while handler.lock().0 < 100_000 {
        assert!(Instant::now() < deadline, "the output never arrived");
        std::thread::sleep(Duration::from_millis(10));
    }
    // 子进程还活着：挂断它，等 PTY 线程退出。
    sender.send(PtyMsg::Shutdown).unwrap();
    thread.join().expect("io thread");
    assert_eq!(handler.lock().0, 100_000);

    let (leases, dropped) = lock_stats::take_leases();
    assert_eq!(dropped, 0);
    // 等锁的那一轮占着 lease 差不多整个 MAIN_HOLD。空转时 CPU 也接近这么多（机器忙、被挤下 CPU
    // 时少一些），等锁时只有读和解析那一点。
    let cpu: Duration = leases.iter().map(|h| h.cpu).sum();
    let wall = leases.iter().map(|h| h.wall).max().unwrap_or_default();
    assert!(
        wall >= MAIN_HOLD / 2,
        "no lease round waited for the main thread ({wall:?}), so the drained path was not taken"
    );
    assert!(
        cpu < MAIN_HOLD / 10,
        "PTY thread used {cpu:?} of CPU in {} lease rounds while the main thread held the lock \
         for {MAIN_HOLD:?}",
        leases.len()
    );
}
