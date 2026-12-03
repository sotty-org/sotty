//! 主线程拿着内核锁时攒下的积压，放锁以后也按 64 KB 一次分几次持锁解析（io.rs 的
//! `MAX_LOCKED_READ`），不一次解析完：一次解析完时持锁最多约 1 MB，卡顿之后那一帧主线程要等
//! 几毫秒（sotty-render.md §9.2）。用 feature `lock-stats` 的记录看每次持锁解析了多少；单独一个
//! 测试文件（单独的进程），免得别的测试的 PTY 线程往同一个缓冲里记。
#![cfg(all(unix, feature = "lock-stats"))]

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use sotty_core::TermEvent;
use sotty_term::io::{self, PtyHandler, PtyListener};
use sotty_term::lock_stats::{self, Summary};
use sotty_term::pty::{self, Options, PtySize, Shell};
use sotty_term::sync::FairMutex;

/// io.rs 的 `MAX_LOCKED_READ`（`u16::MAX`）。
const MAX_LOCKED_READ: usize = u16::MAX as usize;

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

#[test]
fn a_backlog_is_parsed_in_bounded_holds() {
    let _ = lock_stats::take();
    let options = Options {
        // 约 1 MB，比 READ_BUFFER_SIZE（1 MiB）小：PTY 线程不会强制加锁，全攒在积压里。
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
        // 主线程"卡住"：拿着锁，子进程的输出全攒成积压。
        let _stall = handler.lock();
        let spawned = io::spawn(pty, handler.clone(), Exit(tx), true).expect("spawn io");
        std::thread::sleep(Duration::from_millis(500));
        spawned
    };
    rx.recv_timeout(Duration::from_secs(30))
        .expect("child exited");
    thread.join().expect("io thread");

    let parsed = handler.lock().0;
    assert_eq!(parsed, 1_000_000);
    let (holds, dropped) = lock_stats::take();
    assert_eq!(dropped, 0);
    assert_eq!(holds.iter().map(|h| h.bytes).sum::<usize>(), parsed);
    let summary = Summary::of(&holds).unwrap();
    assert!(summary.bytes_max <= MAX_LOCKED_READ, "{summary}");
    assert!(holds.len() >= parsed / MAX_LOCKED_READ, "{summary}");
}
