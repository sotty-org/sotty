//! 两个读者跟着同一个终端，Mac 上直接改了状态（⌘K）以后，先醒来的那个重取快照、在新位置建了日志；
//! 还停在旧位置的那个必须读不到（重取快照），不能接着读下去而漏掉这次改动。
//!
//! two-readers：打印 A 在旧位置读到的结果，读不到时退出码 0。

use std::time::Instant;

use sotty_core::TerminalCore;
use sotty_vt::Terminal;

fn main() {
    let mut host = Terminal::new(remote_replica::config(80, 24));
    let mut snap = Vec::new();
    host.mirror_snapshot(&mut snap, 1000, 1 << 20).unwrap();
    host.advance(b"hello\r\nworld\r\n", Instant::now());
    let mut frames = Vec::new();
    let caught_up = host.mirror_read(0, &mut frames, usize::MAX).unwrap();
    // 两个读者都追到了 caught_up。Mac 上按 ⌘K。
    host.clear_to_start();
    // B 先醒来：读不到，重取快照。
    assert!(host.mirror_read(caught_up, &mut frames, usize::MAX).is_none());
    snap.clear();
    let fresh = host.mirror_snapshot(&mut snap, 1000, 1 << 20).unwrap();
    // A 后醒来，还在旧位置。
    frames.clear();
    let a = host.mirror_read(caught_up, &mut frames, usize::MAX);
    println!("caught up at {caught_up}, B's new snapshot at {fresh}, A reads from {caught_up}: {a:?}");
    std::process::exit(if a.is_none() { 0 } else { 1 });
}
