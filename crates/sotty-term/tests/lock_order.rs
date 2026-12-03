//! 积压分几次持锁解析（io.rs 的 `pty_read`，每次最多 `MAX_LOCKED_READ`）：内容和顺序一个字节不错
//! （afb 复查时要求补的）。两次持锁之间公平地放 lease 没有测试，原因见 io.rs 里 `unlock_fair` 那里。

#![cfg(unix)]

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use sotty_core::TermEvent;
use sotty_term::io::{self, PtyHandler, PtyListener};
use sotty_term::pty::{self, Options, PtySize, Shell};
use sotty_term::sync::FairMutex;

/// io.rs 的 `MAX_LOCKED_READ`（`u16::MAX`）。
const MAX_LOCKED_READ: usize = u16::MAX as usize;

#[derive(Default)]
struct Bytes(Vec<u8>);

impl PtyHandler for Bytes {
    fn advance(&mut self, bytes: &[u8], _now: Instant) {
        self.0.extend_from_slice(bytes);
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

/// 子进程跑 `script`。主线程先拿着锁 500 ms，输出全攒成积压，放锁以后积压分次解析。返回 handler
/// 收到的全部字节。
fn backlog_of(script: &str) -> Vec<u8> {
    let options = Options {
        shell: Some(Shell::new(
            "/bin/sh".into(),
            vec!["-c".into(), script.into()],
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
    let handler = Arc::new(FairMutex::new(Bytes::default()));
    let (tx, rx) = mpsc::channel();
    let (_sender, thread) = {
        let _stall = handler.lock();
        let spawned = io::spawn(pty, handler.clone(), Exit(tx), true).expect("spawn io");
        std::thread::sleep(Duration::from_millis(500));
        spawned
    };
    rx.recv_timeout(Duration::from_secs(30))
        .expect("child exited");
    thread.join().expect("io thread");
    std::mem::take(&mut handler.lock().0)
}

#[test]
fn a_split_backlog_keeps_every_byte_in_order() {
    // 约 870 KB，比 READ_BUFFER_SIZE（1 MiB）小：全攒在积压里，分十几次解析。行号各不相同，挪错、
    // 丢掉或重复一块都对不上。-opost：PTY 不把 \n 换成 \r\n，和直接跑 seq 的输出逐字节一样。
    let got = backlog_of("stty -opost && exec seq 1 140000");
    let want = std::process::Command::new("seq")
        .args(["1", "140000"])
        .output()
        .expect("seq")
        .stdout;
    assert!(want.len() > 10 * MAX_LOCKED_READ, "{} bytes", want.len());
    if let Some(at) = got.iter().zip(&want).position(|(a, b)| a != b) {
        panic!(
            "first difference at byte {at}: got {:?}, want {:?}",
            String::from_utf8_lossy(&got[at..(at + 16).min(got.len())]),
            String::from_utf8_lossy(&want[at..(at + 16).min(want.len())]),
        );
    }
    assert_eq!(got.len(), want.len());
}
