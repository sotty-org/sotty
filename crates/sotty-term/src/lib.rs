//! sotty-term：PTY、PTY I/O 线程和内核共享锁（设计草案 §1、§2）。
//!
//! 内核本身（sotty-vt）不在这里；它实现 `sotty_core::TerminalCore`，经 [`io::PtyHandler`] 接入。

pub mod input;
pub mod io;
#[cfg(feature = "lock-stats")]
pub mod lock_stats;
// 下面两个模块从 alacritty_terminal vendor 而来，保持上游格式，方便以后对比上游改动。
#[rustfmt::skip]
#[allow(clippy::question_mark)]
pub mod pty;
#[rustfmt::skip]
pub mod sync;

#[cfg(feature = "alacritty")]
pub mod alacritty;
