//! iPhone 版是 Sotty 的第二个外壳（`docs/design/remote-replica.md` §2）：这里是它的 Rust 核心，C 接口在
//! `include/sotty_mobile.h`。
//!
//! - [`Replica`]：只读的副本终端。Mac 发来的快照、输出、改尺寸按位置接上；接不上时返回 false，外壳
//!   重新订阅，拿新快照。程序的查询只由 Mac 回答，副本的应答丢掉。
//! - [`View`]：Mac 用的同一个渲染器，画在一个 CAMetalLayer 上。
//!
//! 全部在主线程上调。

mod replica;
#[cfg(target_vendor = "apple")]
mod view;

pub use replica::Replica;
#[cfg(target_vendor = "apple")]
pub use view::View;
