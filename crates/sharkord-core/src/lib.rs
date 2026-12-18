//! Shared Sharkord client core.
//!
//! This crate holds everything that does not touch the network: models,
//! tRPC message framing/parsing, login request shaping and the client state
//! reducer. It compiles for native targets and `wasm32-unknown-unknown`, so
//! the native desktop client and the web client run the same Rust logic.
//!
//! I/O lives in `sharkord-native` (tokio) and `sharkord-wasm` (JS transport).

pub mod error;
pub mod html;
pub mod model;
pub mod protocol;
pub mod state;
pub mod url;

pub use error::CoreError;
pub use state::{ClientState, SessionEvent, SubscriptionKind};
