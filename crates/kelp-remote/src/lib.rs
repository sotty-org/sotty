//! 明确启用的 TLS 直连传输。宿主拥有会话状态，本 crate 只认证、限流和搬运消息。
#[cfg(any(test, feature = "client"))]
pub mod client;
pub mod font;
mod identity;
mod server;
pub mod wire;

pub use identity::Identity;
pub use server::{
    Incoming, Pairing, PeerId, Responses, SendError, Server, ServerHandle, Sink, TabSlot,
};
