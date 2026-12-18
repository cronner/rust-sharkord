//! Native (tokio) transport for Sharkord.
//!
//! The protocol framing and state live in `sharkord-core`; this crate only
//! moves bytes over HTTP and WebSocket.

pub mod error;
pub mod http;
pub mod session;
pub mod trpc;

pub use error::NetError;
pub use session::{Session, CLIENT_VERSION};
pub use sharkord_core::SessionEvent;
