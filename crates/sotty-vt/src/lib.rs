//! Sotty 的终端内核：字节流进，屏幕状态、快照、事件和应答出。
//!
//! 纯内核：不带锁，不碰 PTY、线程和时钟。设计见 `docs/design/sotty-vt.md`，
//! 对外接口是 `sotty_core::TerminalCore`。

#![deny(unsafe_code)]

/// VT 解析器，vendor 自 vte 0.15（见 `parser/README.md`）。允许 `unsafe` 的只有这个模块、
/// `storage/cell.rs` 里给 `Cell` 实现 `ZeroBits` 的那一行，和只在测试里编的计数分配器
/// （`storage/page/heap_tests.rs`）。
/// 保留上游格式，方便以后和 vte 对比。
#[allow(unsafe_code)]
#[rustfmt::skip]
pub mod parser;

pub mod unicode;

mod base64;
mod charset;
mod graphics;
pub mod handoff;
mod modes;
mod storage;
mod terminal;

#[doc(hidden)]
pub use graphics::{KittyImageInfo, KittyPlacementInfo};
#[doc(hidden)]
pub use terminal::MemoryStats;
pub use terminal::{Terminal, ViewRead, ViewRequest, ViewStart};

/// 远程副本的版本：这个 crate、sotty-core 的源码和 Cargo.lock 的哈希（`build.rs`）。手机上的副本只订阅版本
/// 相同的 Mac：两边是同一份源码，重放才得到同样的状态。
pub const REPLICA_VERSION: &str = env!("SOTTY_REPLICA_VERSION");
