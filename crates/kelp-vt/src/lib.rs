//! Kelp 的终端内核：字节流进，屏幕状态、快照、事件和应答出。
//!
//! 纯内核：不带锁，不碰 PTY、线程和时钟。设计见 `docs/design/kelp-vt.md`，
//! 对外接口是 `kelp_core::TerminalCore`。

#![deny(unsafe_code)]

/// VT 解析器，vendor 自 vte 0.15（见 `parser/README.md`）。只有这个模块允许 `unsafe`。
/// 保留上游格式，方便以后和 vte 对比。
#[allow(unsafe_code)]
#[rustfmt::skip]
pub mod parser;

pub mod unicode;

mod base64;
mod charset;
mod graphics;
mod modes;
mod storage;
mod terminal;

#[doc(hidden)]
pub use graphics::{KittyImageInfo, KittyPlacementInfo};
#[doc(hidden)]
pub use terminal::MemoryStats;
pub use terminal::Terminal;
