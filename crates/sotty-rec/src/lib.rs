//! sotty-rec：PTY 会话录制格式（`.sottyrec`）的读写库，以及录制器用到的流式工具。
//!
//! 录制文件是 NDJSON：第一行是 [`Header`]，之后每行一条 [`Event`]。
//! 差分测试 crate 可以直接依赖本库，按事件迭代：
//!
//! ```no_run
//! use sotty_rec::{Event, Reader};
//!
//! let mut reader = Reader::open("claude-1.sottyrec")?;
//! println!("初始尺寸 {}x{}", reader.header().cols, reader.header().rows);
//! for event in &mut reader {
//!     match event? {
//!         Event::Output { data, .. } => { /* 喂给 sotty-vt */ let _ = data; }
//!         Event::Resize { cols, rows, .. } => { /* 调整网格尺寸 */ let _ = (cols, rows); }
//!         _ => {}
//!     }
//! }
//! # Ok::<(), sotty_rec::Error>(())
//! ```
//!
//! 模块划分：
//! - [`format`]：录制格式本身（header、事件、读写器）。常用类型在 crate 根重新导出。
//! - [`probe`]：在输出流里识别 `OSC 7501;?` 查询的流式过滤器，处理跨 read 边界的情况。
//! - [`scan`]：把输出字节流切成 OSC/CSI/DCS 等控制序列，供 `sotty-rec info` 和测试分析用。

pub mod format;
pub mod probe;
pub mod scan;

pub use format::{Error, Event, FORMAT_VERSION, Header, HostInfo, Reader, Recording, Writer};
pub use probe::{QueryFilter, Terminator};
